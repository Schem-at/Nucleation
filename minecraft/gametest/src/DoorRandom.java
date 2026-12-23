package org.nucleation.oracle;

import java.io.PrintWriter;
import java.lang.instrument.ClassFileTransformer;
import java.lang.instrument.Instrumentation;
import java.nio.file.Path;
import java.security.ProtectionDomain;
import java.util.HashMap;
import java.util.Map;
import java.util.Random;
import jdk.internal.org.objectweb.asm.ClassReader;
import jdk.internal.org.objectweb.asm.ClassVisitor;
import jdk.internal.org.objectweb.asm.ClassWriter;
import jdk.internal.org.objectweb.asm.MethodVisitor;
import static jdk.internal.org.objectweb.asm.Opcodes.*;

/**
 * Optional test-only random source for the three checksum-pinned egg doors.
 * Only reroute individual draws at the named call sites. Keep vanilla slot
 * selection, trajectory, impact, hatching, entity ticks and piston moves.
 * The server jars remain untouched. Without -javaagent no calls are redirected.
 */
public final class DoorRandom implements ClassFileTransformer {
    private static final String OWNER = "org/nucleation/oracle/DoorRandom";
    private static final Map<String, String> sites = new HashMap<>();
    private static String randomSource;
    private static String moveOut;
    private static String itemClass;
    private static String nextFloat;
    private static Random rng, ejection;
    private static PrintWriter log;

    public static void premain(String mappings, Instrumentation agent) throws Exception {
        var names = new TraceCapture12111.Names(Path.of(mappings));
        randomSource = names.classes.get("net.minecraft.util.RandomSource");
        sites.put(names.classes.get("net.minecraft.world.level.block.entity.DispenserBlockEntity"), "slot");
        sites.put(names.classes.get("net.minecraft.world.entity.projectile.Projectile"), "trajectory");
        sites.put(names.classes.get("net.minecraft.world.entity.projectile.ThrownEgg"), "hatch");
        sites.put(names.classes.get("net.minecraft.world.entity.animal.Chicken"), "timer");
        itemClass = names.classes.get("net.minecraft.world.entity.item.ItemEntity");
        sites.put(itemClass, "item");
        sites.put(names.classes.get(DoorCapture.ENTITY), "ejection");
        moveOut = names.methods.get(DoorCapture.ENTITY + "#moveTowardsClosestSpace(double,double,double)");
        nextFloat = names.methods.get("net.minecraft.util.RandomSource#nextFloat()");
        if (sites.containsKey(null) || randomSource == null) throw new IllegalArgumentException("Missing RNG mappings");
        long seed = Long.parseLong(System.getProperty("door.seed"));
        rng = new Random(seed);
        // A loose item can get trapped inside a trapdoor. Vanilla draws
        // its escape impulses from the item's own RNG, independent of the
        // dispenser and chicken. Preserve this independence in the test.
        ejection = new Random(seed);
        log = new PrintWriter("draws.tsv");
        log.println("seed\t" + seed);
        agent.addTransformer(new DoorRandom());
    }

    private static void record(String site, double argument, Number value) {
        log.println(DoorCapture.inputTick + "\t" + site + "\t" + argument + "\t" + value);
        log.flush();
    }

    public static int bounded(Object original, int bound, String site) {
        int value = rng.nextInt(bound);
        record(site, bound, value);
        return value;
    }

    public static double velocity(Object original) {
        double value = rng.nextDouble();
        record("item", 1, value);
        return value;
    }

    public static float eject(Object original, Object entity) throws ReflectiveOperationException {
        if (!entity.getClass().getName().equals(itemClass)) {
            return (float) Class.forName(randomSource).getMethod(nextFloat).invoke(original);
        }
        float value = ejection.nextFloat();
        record("ejection", 1, value);
        return value;
    }

    public static double triangle(Object original, double mean, double spread) {
        double value = mean + spread * (rng.nextDouble() - rng.nextDouble());
        record("trajectory", spread, value);
        return value;
    }

    @Override
    public byte[] transform(ClassLoader loader, String name, Class<?> changed, ProtectionDomain domain, byte[] original) {
        String site = sites.get(name);
        if (site == null) return null;
        ClassReader in = new ClassReader(original);
        ClassWriter out = new ClassWriter(in, ClassWriter.COMPUTE_MAXS);
        int[] count = {0};
        in.accept(new ClassVisitor(ASM8, out) {
            @Override
            public MethodVisitor visitMethod(int flags, String method, String desc, String sig, String[] exceptions) {
                var visitor = super.visitMethod(flags, method, desc, sig, exceptions);
                // Chicken construction chooses an initial timer, overwritten
                // by NBT. Only a later lay resets the timer we simulate.
                if (site.equals("timer") && method.equals("<init>")) return visitor;
                if (site.equals("ejection") && !(method.equals(moveOut) && desc.equals("(DDD)V"))) return visitor;
                return new MethodVisitor(ASM8, visitor) {
                    @Override
                    public void visitMethodInsn(int opcode, String owner, String member, String type, boolean itf) {
                        if (owner.equals(randomSource) && opcode == INVOKEINTERFACE) {
                            if (site.equals("trajectory") && type.equals("(DD)D")) {
                                super.visitMethodInsn(INVOKESTATIC, OWNER, "triangle", "(Ljava/lang/Object;DD)D", false);
                            } else if (site.equals("item") && method.equals("<init>") && type.equals("()D")) {
                                super.visitMethodInsn(INVOKESTATIC, OWNER, "velocity", "(Ljava/lang/Object;)D", false);
                            } else if (site.equals("ejection") && type.equals("()F") && member.equals(nextFloat)) {
                                super.visitVarInsn(ALOAD, 0);
                                super.visitMethodInsn(INVOKESTATIC, OWNER, "eject", "(Ljava/lang/Object;Ljava/lang/Object;)F", false);
                            } else if (type.equals("(I)I") && !site.equals("trajectory") && !site.equals("item")) {
                                super.visitLdcInsn(site);
                                super.visitMethodInsn(INVOKESTATIC, OWNER, "bounded", "(Ljava/lang/Object;ILjava/lang/String;)I", false);
                            } else {
                                super.visitMethodInsn(opcode, owner, member, type, itf);
                                return;
                            }
                            count[0]++;
                        } else {
                            super.visitMethodInsn(opcode, owner, member, type, itf);
                        }
                    }
                };
            }
        }, 0);
        log.println("sites\t" + site + "\t" + count[0]);
        log.flush();
        return out.toByteArray();
    }
}
