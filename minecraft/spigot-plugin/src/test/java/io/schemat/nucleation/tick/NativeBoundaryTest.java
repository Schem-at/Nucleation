package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.Set;
import java.util.TreeMap;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledIfSystemProperty;
import org.junit.jupiter.api.io.TempDir;

/**
 * Calls every native method with broken arguments. A Rust panic must arrive as a Java
 * exception: one that does not is an abort, which takes the whole server with it, and here
 * the test JVM. {@code last-native-call.txt} in the working directory then names the call.
 */
@EnabledIfSystemProperty(named = "nucleation.native.path", matches = ".+")
final class NativeBoundaryTest {
    private static final int SECONDS_PER_CALL = 30;
    private static final Path LAST_CALL = Path.of("build", "last-native-call.txt");

    private static final byte[] GRID = NucleationBlockGrid.fromBlocks(
            10, 64, -10, 6, 3, 6,
            new String[] {
                "minecraft:stone",
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
                "minecraft:repeater[delay=2,facing=west,locked=false,powered=false]",
                "minecraft:lever[face=floor,facing=east,powered=false]",
                "minecraft:chest[facing=north,type=single,waterlogged=false]"
            },
            new int[] {
                0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0,
                0, 1, 0, 3, 1, 1, 0, 1, 2, 1, 0, 2, 3, 1, 0, 1, 5, 2, 5, 4
            },
            "{}").encode();

    private static final String SNBT = "{size:[4,2,1],DataVersion:4000,entities:[],"
            + "palette:[{Name:\"minecraft:stone\"},{Name:\"minecraft:lever\",Properties:{face:\"floor\","
            + "facing:\"east\",powered:\"false\"}},{Name:\"minecraft:redstone_lamp\",Properties:{lit:\"false\"}}],"
            + "blocks:[{pos:[0,0,0],state:0},{pos:[0,1,0],state:1},{pos:[1,0,0],state:2}]}";

    private static final String STACK = "{\"mode\":\"1d\",\"vectors\":[[2,0,0]],\"coverage\":1.0,"
            + "\"region_min\":[0,0,0],\"region_max\":[5,0,0],\"cell_min\":[0,0,0],\"cell_max\":[1,0,0],"
            + "\"label\":\"\"}";

    private static final String[] STRINGS = {
        null, "", " ", "{", "{}", "[]", "[[[[[[", "null", "\0", "é\u202e\uD83D\uDE00", "\uD800",
        "minecraft:", "minecraft:nope", "minecraft:chest{", "x".repeat(100_000), "[".repeat(100_000),
        "{\"width\":2147483647,\"radius\":1e300,\"size\":[2147483647,2147483647,2147483647]}",
        STACK.replace("[2,0,0]", "[0,0,0]"), STACK.replace("[2,0,0]", "[2147483647,0,0]"),
        "sphere(p, 1e300)", "sphere(p, 0/0)", "/no/such/file.schem", "schem", "glb"
    };
    private static final int[] INTS = {0, 1, -1, 7, 1 << 30, Integer.MAX_VALUE, Integer.MIN_VALUE};
    /** Also used as tick counts, so none that would honestly take forever. */
    private static final long[] LONGS = {0, 1, -1, 40, Long.MIN_VALUE};
    private static final double[] DOUBLES = {
        0, -0.0, 1.5, -1e9, 1e300, Double.NaN, Double.POSITIVE_INFINITY, Double.NEGATIVE_INFINITY
    };

    /** Working arguments per {@link NucleationCoreBridge} method; each is broken in turn. */
    private static Map<String, Object[]> workingCalls(Path dir) throws Exception {
        Path schem = dir.resolve("in.schem");
        byte[] schemBytes = NucleationCoreBridge.nativeExportSchematicBytes(GRID, "schem");
        Files.write(schem, schemBytes);
        byte[] obj = "v 0 0 0\nv 4 0 0\nv 0 4 0\nv 0 0 4\nf 1 3 2\nf 1 2 4\nf 1 4 3\nf 2 3 4\n"
                .getBytes(StandardCharsets.UTF_8);
        Path mesh = dir.resolve("in.obj");
        Files.write(mesh, obj);
        Map<String, Object[]> calls = new TreeMap<>();
        calls.put("nativePing", new Object[] {});
        calls.put("nativeLoadSchematic", new Object[] {schem.toString()});
        calls.put("nativeLoadSchematicBytes", new Object[] {schemBytes, "in.schem"});
        calls.put("nativeSaveSchematic", new Object[] {GRID, dir.resolve("out.schem").toString(), "schem"});
        calls.put("nativeExportSchematicBytes", new Object[] {GRID, "litematic"});
        calls.put("nativeNormalizeGrid", new Object[] {GRID, "canonical"});
        calls.put("nativeGenerateSdf",
                new Object[] {"sphere(p, 3)", new int[] {-4, -4, -4, 4, 4, 4}, "\"minecraft:stone\""});
        calls.put("nativeGenerateShape",
                new Object[] {"{\"shape\":\"sphere\",\"radius\":3,\"block\":\"minecraft:stone\"}"});
        calls.put("nativeVoxelizeMesh", new Object[] {mesh.toString(), 8f, "concrete", "", 0f});
        calls.put("nativeVoxelizeMeshBytes", new Object[] {obj, "obj", 8f, "concrete", "", 0f});
        calls.put("nativeExportMeshBytes", new Object[] {GRID, "glb", "{}"});
        calls.put("nativeBlockInfo", new Object[] {"minecraft:stone"});
        calls.put("nativePaletteGradient",
                new Object[] {"minecraft:white_concrete", "minecraft:black_concrete", 5, "concrete", true});
        calls.put("nativeRecolorGrid", new Object[] {GRID, "wool", "oklab"});
        calls.put("nativeDetectAutoStack", new Object[] {GRID});
        calls.put("nativeResizeAutoStack", new Object[] {GRID, STACK, new int[] {3}});
        calls.put("nativeDiffGrids", new Object[] {GRID, GRID, "exact", false});
        calls.put("nativeInspectGrid", new Object[] {GRID});
        calls.put("nativeRouteNet",
                new Object[] {GRID, new int[] {0, 0, 0}, new int[] {8, 0, 0}, "net", "{}"});
        calls.put("nativeRouteBus",
                new Object[] {GRID, new int[] {0, 0, 0, 0, 0, 2}, new int[] {8, 0, 0, 8, 0, 2}, "{}"});
        calls.put("nativeRunDrc", new Object[] {GRID});
        return calls;
    }

    @BeforeAll
    static void load() {
        assertDoesNotThrow(NativeTickBridge::ensureLoaded);
        assertTrue(NucleationCoreBridge.isAvailable());
    }

    @Test
    void theCoreBridgeSurvivesBrokenArguments(@TempDir Path dir) throws Exception {
        Map<String, Object[]> calls = workingCalls(dir);
        assertEquals(names(NucleationCoreBridge.class), calls.keySet(), "every native method is covered");
        Set<String> worked = new HashSet<>();
        try (Caller caller = new Caller()) {
            for (Method method : natives(NucleationCoreBridge.class)) {
                Object[] working = calls.get(method.getName());
                if (caller.call(method, working)) {
                    worked.add(method.getName());
                }
                for (int i = 0; i < working.length; i++) {
                    boolean path = method.getName().equals("nativeSaveSchematic") && i == 1;
                    for (Object broken : broken(method.getParameterTypes()[i], working[i])) {
                        if (path && broken != null && !((String) broken).startsWith("/no/such")) {
                            continue; // would write files into the working directory
                        }
                        if (method.getName().equals("nativePaletteGradient") && broken instanceof Integer steps
                                && steps > 1000) {
                            continue; // a billion colours take that long; callers allow at most 24
                        }
                        Object[] args = working.clone();
                        args[i] = broken;
                        caller.call(method, args);
                    }
                }
            }
            caller.report();
        }
        // An argument list that never worked would stop every broken one at the same check.
        Set<String> never = new HashSet<>(calls.keySet());
        never.removeAll(worked);
        assertEquals(Set.of(), never, "these should work");
    }

    @Test
    void theEngineSurvivesBrokenArguments() throws Exception {
        Random random = new Random(1);
        Set<String> lifecycle = Set.of(
                "nativeDestroy", "nativeFreeFuzzSnapshot", "nativeFreeEvolveSnapshot",
                "nativeRunFuzzSnapshot", "nativeRunEvolveSnapshot");
        try (Caller caller = new Caller()) {
            for (Method method : natives(NativeTickBridge.class)) {
                Class<?>[] types = method.getParameterTypes();
                // A handle is a raw pointer. The only wrong one Java code can hold is 0.
                boolean takesHandle = types.length > 0 && types[0] == long.class;
                for (int round = 0; round < 40; round++) {
                    long handle = 0;
                    if (takesHandle && !lifecycle.contains(method.getName()) && round % 10 != 0) {
                        Files.writeString(LAST_CALL, "nativeCreateFromSnbt[SNBT, 0, 64, 0] (for "
                                + method.getName() + " round " + round + ")");
                        handle = NativeTickBridge.nativeCreateFromSnbt(SNBT, 0, 64, 0)[0];
                    }
                    Object[] args = new Object[types.length];
                    for (int i = 0; i < types.length; i++) {
                        List<Object> pool = broken(types[i], null);
                        args[i] = pool.get(random.nextInt(pool.size()));
                    }
                    if (takesHandle) {
                        args[0] = handle;
                    }
                    if (method.getName().equals("nativeAddWindCharge")) {
                        // The engine never finishes an infinite path. The plugins refuse such
                        // speeds before calling it: see EntityLimits.
                        for (int i = 5; i < 9; i++) {
                            args[i] = Math.clamp((double) args[i], -100, 100);
                            args[i] = Double.isNaN((double) args[i]) ? 0.0 : args[i];
                        }
                    }
                    int hangs = caller.hangs.size();
                    caller.call(method, args);
                    if (handle != 0 && caller.hangs.size() == hangs) {
                        // Whatever it was told, the engine must still run and be freed.
                        caller.call(named("nativeStep"), new Object[] {handle, 5L, false});
                        if (caller.hangs.size() == hangs) {
                            caller.call(named("nativeDestroy"), new Object[] {handle});
                        }
                    }
                }
            }
            caller.report();
        }
    }

    @Test
    void snapshotsSurviveBrokenSettings() throws Exception {
        Random random = new Random(2);
        long engine = NativeTickBridge.nativeCreateFromSnbt(SNBT, 0, 64, 0)[0];
        long fuzz = NativeTickBridge.nativeExportFuzzSnapshot(engine);
        long evolve = NativeTickBridge.nativeExportEvolveSnapshot(engine);
        // Counts stay small: a million seeds is slow, not broken.
        int[] counts = {0, 1, 2, -1, Integer.MIN_VALUE};
        int[] positions = {0, 1, -1, Integer.MAX_VALUE, Integer.MIN_VALUE};
        long[] ticks = {0, 1, 40, -1, Long.MIN_VALUE};
        String[] presets = {"door", "storage", "", "nope", null, "{"};
        try (Caller caller = new Caller()) {
            Method runFuzz = named("nativeRunFuzzSnapshot");
            Method runEvolve = named("nativeRunEvolveSnapshot");
            for (int round = 0; round < 200; round++) {
                caller.call(runFuzz, new Object[] {
                    round % 20 == 0 ? 0L : fuzz, presets[random.nextInt(presets.length)],
                    pick(counts, random), ticks[random.nextInt(ticks.length)],
                    pick(counts, random), pick(counts, random), pick(counts, random),
                    random.nextBoolean() ? null : new int[] {pick(positions, random) % 50},
                    random.nextBoolean(), pick(positions, random), pick(positions, random),
                    pick(positions, random), pick(counts, random), ticks[random.nextInt(ticks.length)],
                    ticks[random.nextInt(ticks.length)], random.nextBoolean()
                });
                caller.call(runEvolve, new Object[] {
                    round % 20 == 0 ? 0L : evolve, presets[random.nextInt(presets.length)],
                    pick(counts, random), pick(counts, random), random.nextLong(),
                    random.nextBoolean(), pick(positions, random), pick(positions, random),
                    pick(positions, random)
                });
            }
            caller.report();
        }
        NativeTickBridge.nativeFreeFuzzSnapshot(fuzz);
        NativeTickBridge.nativeFreeEvolveSnapshot(evolve);
        NativeTickBridge.nativeDestroy(engine);
    }

    private static int pick(int[] from, Random random) {
        return from[random.nextInt(from.length)];
    }

    /** Values of a parameter's type that a caller should never pass. */
    private static List<Object> broken(Class<?> type, Object working) {
        List<Object> out = new ArrayList<>();
        if (type == String.class) {
            Collections.addAll(out, (Object[]) STRINGS);
        } else if (type == int.class) {
            Arrays.stream(INTS).forEach(out::add);
        } else if (type == long.class) {
            Arrays.stream(LONGS).forEach(out::add);
        } else if (type == double.class) {
            Arrays.stream(DOUBLES).forEach(out::add);
        } else if (type == float.class) {
            Arrays.stream(DOUBLES).forEach(d -> out.add((float) d));
        } else if (type == boolean.class) {
            Collections.addAll(out, true, false);
        } else if (type == int[].class) {
            Collections.addAll(out, null, new int[0], new int[] {1}, new int[] {-1, -1, -1},
                    new int[] {Integer.MAX_VALUE, Integer.MAX_VALUE, Integer.MAX_VALUE},
                    new int[] {Integer.MIN_VALUE, 0, 0, Integer.MAX_VALUE, 0, 0}, new int[1000],
                    new int[] {0, 0, 0, 2, 2, 2, 4000}, INTS);
        } else if (type == String[].class) {
            Collections.addAll(out, null, new String[0], new String[] {null}, new String[] {"minecraft:stone"},
                    STRINGS);
        } else if (type == ByteBuffer.class) {
            Collections.addAll(out, null, ByteBuffer.allocate(64), ByteBuffer.allocateDirect(0),
                    ByteBuffer.allocateDirect(3), ByteBuffer.allocateDirect(1 << 16));
        } else if (type == byte[].class) {
            Collections.addAll(out, null, new byte[0], new byte[] {'N', 'B', 'G', '1'}, new byte[4096]);
            if (working != null) {
                damaged((byte[]) working, out);
            }
        } else {
            throw new AssertionError("no broken values for " + type);
        }
        return out;
    }

    private static void damaged(byte[] whole, List<Object> out) {
        Random random = new Random(3);
        for (int round = 0; round < 60; round++) {
            byte[] bytes = whole.clone();
            int at = random.nextInt(bytes.length);
            switch (round % 3) {
                case 0 -> bytes = Arrays.copyOf(bytes, at);
                case 1 -> bytes[at] = (byte) random.nextInt();
                default -> {
                    if (at + 4 <= bytes.length) {
                        ByteOrder order = random.nextBoolean() ? ByteOrder.LITTLE_ENDIAN : ByteOrder.BIG_ENDIAN;
                        ByteBuffer.wrap(bytes).order(order).putInt(at, pick(INTS, random));
                    }
                }
            }
            addUnlessStretched(bytes, out);
        }
        // Every field of the header at its extremes.
        for (int at = 4; at < Math.min(whole.length - 4, 40); at += 4) {
            for (int value : new int[] {Integer.MAX_VALUE, Integer.MIN_VALUE, -1}) {
                byte[] bytes = whole.clone();
                ByteBuffer.wrap(bytes).order(ByteOrder.BIG_ENDIAN).putInt(at, value);
                addUnlessStretched(bytes, out);
                byte[] little = whole.clone();
                ByteBuffer.wrap(little).order(ByteOrder.LITTLE_ENDIAN).putInt(at, value);
                addUnlessStretched(little, out);
            }
        }
    }

    /**
     * Known bug: crates/mc-tick-jni does not limit a grid's extent. schematic_from_grid
     * allocates the whole box around the blocks, so one stray offset exhausts the memory, and
     * inspect_grid trusts the size in the header. Drop this filter once they have a limit.
     */
    private static void addUnlessStretched(byte[] bytes, List<Object> out) {
        try {
            NucleationBlockGrid grid = NucleationBlockGrid.decode(bytes);
            for (int size : new int[] {grid.sizeX(), grid.sizeY(), grid.sizeZ()}) {
                if (size < 0 || size > 256) {
                    return;
                }
            }
            for (int i = 0; i < grid.blockCount(); i++) {
                long far = Math.max(Math.abs((long) grid.worldXAt(i)),
                        Math.max(Math.abs((long) grid.worldYAt(i)), Math.abs((long) grid.worldZAt(i))));
                if (far > 256) {
                    return;
                }
            }
        } catch (RuntimeException notAGrid) {
            // The native side must refuse it as well.
        }
        out.add(bytes);
    }

    private static List<Method> natives(Class<?> bridge) {
        return Arrays.stream(bridge.getDeclaredMethods())
                .filter(method -> Modifier.isNative(method.getModifiers()))
                .sorted((a, b) -> a.getName().compareTo(b.getName()))
                .toList();
    }

    private static Set<String> names(Class<?> bridge) {
        Set<String> names = new java.util.TreeSet<>();
        natives(bridge).forEach(method -> names.add(method.getName()));
        return names;
    }

    private static Method named(String name) {
        return natives(NativeTickBridge.class).stream()
                .filter(method -> method.getName().equals(name))
                .findFirst()
                .orElseThrow();
    }

    /** Runs calls on one thread, as the server does, and notices the ones that never return. */
    private static final class Caller implements AutoCloseable {
        private ExecutorService thread = newThread();
        private final Map<String, String> panics = new TreeMap<>();
        private final List<String> hangs = new ArrayList<>();
        private String previous = "";
        private int count;

        private static ExecutorService newThread() {
            return Executors.newSingleThreadExecutor(task -> {
                Thread made = new Thread(task, "native-caller");
                made.setDaemon(true);
                return made;
            });
        }

        /** Whether the call returned a result: not null, and no exception. */
        boolean call(Method method, Object[] args) throws Exception {
            String shown = method.getName() + show(args);
            Files.write(LAST_CALL, shown.getBytes(StandardCharsets.UTF_8)); // takes lone surrogates too
            count++;
            CompletableFuture<Object> running = CompletableFuture.supplyAsync(() -> {
                try {
                    return new Object[] {method.invoke(null, args)};
                } catch (InvocationTargetException e) {
                    return e.getCause();
                } catch (IllegalAccessException e) {
                    throw new AssertionError(e);
                }
            }, thread);
            Object result;
            try {
                result = running.get(SECONDS_PER_CALL, TimeUnit.SECONDS);
            } catch (TimeoutException e) {
                // Native code cannot be interrupted, so leave that thread behind.
                hangs.add(shown + " after " + previous);
                thread = newThread();
                return false;
            } catch (ExecutionException e) {
                throw new AssertionError(shown, e.getCause());
            }
            previous = shown;
            if (result instanceof Throwable thrown) {
                if (!(thrown instanceof RuntimeException)) {
                    throw new AssertionError(shown, thrown);
                }
                String message = String.valueOf(thrown.getMessage());
                if (message.startsWith("native panic")) {
                    // Without the values, so that one missing check is listed once.
                    String kind = message.replaceAll("\\[.*?]|\\d+", "#");
                    panics.putIfAbsent(method.getName() + ": " + kind, shown);
                }
                return false;
            }
            return method.getReturnType() == void.class || ((Object[]) result)[0] != null;
        }

        /** Caught panics do not take the server down, but each is a missing check. */
        void report() {
            System.out.println(count + " native calls, " + panics.size() + " kinds of caught panic");
            panics.forEach((panic, call) -> System.out.println("  " + panic + "\n      " + call));
            assertEquals(List.of(), hangs, "still running after " + SECONDS_PER_CALL + " s");
        }

        private static String show(Object[] args) {
            List<String> parts = new ArrayList<>();
            for (Object arg : args) {
                String part = switch (arg) {
                    case null -> "null";
                    case byte[] bytes -> "byte[" + bytes.length + "]#" + Arrays.hashCode(bytes);
                    case int[] ints -> Arrays.toString(Arrays.copyOf(ints, Math.min(ints.length, 9)));
                    case String[] strings -> "String[" + strings.length + "]";
                    case String string -> '"' + string + '"';
                    default -> arg.toString();
                };
                parts.add(part.length() > 80 ? part.substring(0, 80) + "..." : part);
            }
            return parts.toString();
        }

        @Override
        public void close() {
            thread.shutdownNow();
        }
    }
}
