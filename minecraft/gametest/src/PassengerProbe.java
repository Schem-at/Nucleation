package org.nucleation.oracle;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Locale;
import java.util.Optional;

/**
 * Measure registry dimensions, the actual seated offset and the minecart collision
 * predicate using a vanilla server jar and the matching official server mappings.
 * No client, network listener, world save or third-party build is needed.
 *
 * Compile alongside TraceCapture12111.java. Run in a scratch directory with the
 * extracted server and its bundled libraries on the classpath, e.g.
 *
 * java -Djava.awt.headless=true -cp "$CP:classes" org.nucleation.oracle.PassengerProbe server.txt
 */
public final class PassengerProbe {
    static final String ENTITY = "net.minecraft.world.entity.Entity";
    static final String TYPE = ENTITY + "Type";
    static final String REASON = ENTITY + "SpawnReason";
    static final String LEVEL = "net.minecraft.world.level.Level";
    static final String MC = "net.minecraft.server.MinecraftServer";
    static final String SOURCE = "net.minecraft.world.level.storage.LevelStorageSource";
    static final String ACCESS = SOURCE + "$LevelStorageAccess";
    static final String POS = "net.minecraft.core.BlockPos";
    static final String PACKS = "net.minecraft.server.packs.repository.";
    static TraceCapture12111.Names names;
    static Object level;

    public static void main(String[] args) {
        try {
            run(Path.of(args[0]));
        } catch (Throwable t) {
            t.printStackTrace();
            System.exit(1);
        }
        System.exit(0);
    }

    static Object create(String kind) throws Exception {
        Object type = names.field(TYPE, kind);
        if (names.classes.containsKey(REASON)) {
            return names.call(type, TYPE, "create", LEVEL + "," + REASON, level, names.field(REASON, "COMMAND"));
        }
        return names.call(type, TYPE, "create", LEVEL, level);
    }

    static void run(Path mappings) throws Exception {
        names = new TraceCapture12111.Names(mappings);
        names.call(null, "net.minecraft.SharedConstants", "tryDetectVersion", "");
        names.call(null, "net.minecraft.server.Bootstrap", "bootStrap", "");
        Path universe = Files.createTempDirectory(Path.of("."), "probe-");
        Object storage = names.call(null, SOURCE, "createDefault", "java.nio.file.Path", universe);
        Object access = names.call(storage, SOURCE, "createAccess", "java.lang.String", "gametestworld");
        Object packs = names.call(null, PACKS + "ServerPacksSource", "createPackRepository", ACCESS, access);
        // Only initServer runs. The game test scheduler is never ticked.
        String factory = "net.minecraft.gametest.framework.GameTestServer";
        String base = "java.lang.Thread," + ACCESS + "," + PACKS + "PackRepository,";
        Object server;
        if (names.methods.containsKey(factory + "#create(" + base + "java.util.Optional,boolean)")) {
            server = names.call(null, factory, "create", base + "java.util.Optional,boolean",
                Thread.currentThread(), access, packs, Optional.empty(), false);
        } else {
            Object test = names.construct("net.minecraft.gametest.framework.TestFunction",
                "java.lang.String,java.lang.String,java.lang.String,int,long,boolean,java.util.function.Consumer",
                "probe", "probe", "probe", 1, 0L, true, (java.util.function.Consumer<Object>) ignored -> {});
            server = names.call(null, factory, "create", base + "java.util.Collection," + POS,
                Thread.currentThread(), access, packs, List.of(test), names.field(POS, "ZERO"));
        }
        try {
            names.call(server, MC, "initServer", "");
            level = names.call(server, MC, "overworld", "");
            for (String kind : List.of("PIG", "CHICKEN", "ZOMBIFIED_PIGLIN", "PILLAGER", "SKELETON",
                    "WITHER_SKELETON", "SHULKER", "BLAZE", "VILLAGER", "WITCH", "ALLAY", "STRIDER",
                    "GOAT", "ENDERMAN", "COW", "LLAMA", "WOLF", "PARROT", "GLOW_SQUID", "ARMOR_STAND")) {
                measure(kind);
            }
            if (names.fields.containsKey(TYPE + "#CREAKING")) measure("CREAKING");
        } finally {
            names.call(server, MC, "stopServer", "");
        }
    }

    static void measure(String kind) throws Exception {
        Object type = names.field(TYPE, kind);
        Object cart = create("MINECART"), rider = create(kind);
        if (!(boolean) names.call(rider, ENTITY, "startRiding", ENTITY + ",boolean", cart, true)) {
            throw new IllegalStateException("Failed to mount " + kind);
        }
        names.call(cart, ENTITY, "positionRider", ENTITY, rider);
        for (String axis : List.of("getX", "getZ")) {
            if (!names.call(cart, ENTITY, axis, "").equals(names.call(rider, ENTITY, axis, ""))) {
                throw new IllegalStateException("Horizontal offset on " + kind);
            }
        }
        double y = (double) names.call(rider, ENTITY, "getY", "") - (double) names.call(cart, ENTITY, "getY", "");
        if (!names.call(type, TYPE, "getWidth", "").equals(names.call(rider, ENTITY, "getBbWidth", ""))
                || !names.call(type, TYPE, "getHeight", "").equals(names.call(rider, ENTITY, "getBbHeight", ""))) {
            throw new IllegalStateException("Runtime dimensions differ for " + kind);
        }
        boolean hard = (boolean) (names.methods.containsKey(ENTITY + "#canBeCollidedWith(" + ENTITY + ")")
                ? names.call(rider, ENTITY, "canBeCollidedWith", ENTITY, create("ARMOR_STAND"))
                : names.call(rider, ENTITY, "canBeCollidedWith", ""));
        System.out.printf("SEAT %s width=%s height=%s dy=%s otherCart=%s ownCart=%s hard=%s%n",
            kind.toLowerCase(Locale.ROOT), names.call(type, TYPE, "getWidth", ""),
            names.call(type, TYPE, "getHeight", ""), y,
            names.call(create("MINECART"), ENTITY, "canCollideWith", ENTITY, rider),
            names.call(cart, ENTITY, "canCollideWith", ENTITY, rider), hard);
    }
}
