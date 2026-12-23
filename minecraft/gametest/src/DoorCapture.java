package org.nucleation.oracle;

import java.io.PrintWriter;
import java.lang.invoke.MethodHandle;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.MethodType;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.*;
import java.util.function.BooleanSupplier;
import java.util.function.Consumer;

import static org.nucleation.oracle.TraceCapture12111.descriptor;
import static org.nucleation.oracle.TraceCapture12111.json;

/**
 * Playerless capture of saved overworld chunks, at the original world positions.
 * Run via run_door_capture.py, which verifies inputs and isolates each server.
 * By default the server is unmodified. --egg-seed redirects mechanical RNG calls.
 */
public final class DoorCapture {
    static final String MC = "net.minecraft.server.MinecraftServer";
    static final String SERVER_LEVEL = "net.minecraft.server.level.ServerLevel";
    static final String LEVEL = "net.minecraft.world.level.Level";
    static final String SOURCE = "net.minecraft.world.level.storage.LevelStorageSource";
    static final String ACCESS = SOURCE + "$LevelStorageAccess";
    static final String PACKS = "net.minecraft.server.packs.repository.";
    static final String GAME_TEST = "net.minecraft.gametest.framework.";
    static final String WORLD_DATA = "net.minecraft.world.level.storage.WorldData";
    static final String TAG = "net.minecraft.nbt.CompoundTag";
    static final String POS = "net.minecraft.core.BlockPos";
    static final String BLOCK = "net.minecraft.world.level.block.";
    static final String STATE = BLOCK + "state.BlockState";
    static final String ENTITY = "net.minecraft.world.entity.Entity";
    static final String CONTAINER = "net.minecraft.world.Container";
    static final String STACK = "net.minecraft.world.item.ItemStack";
    static final String BOX = "net.minecraft.world.phys.AABB";
    static final String SHAPE = "net.minecraft.world.phys.shapes.VoxelShape";

    record Point(int x, int y, int z) {
        Object pos() throws Exception { return names.construct(POS, "int,int,int", x, y, z); }
        String key() { return x + "," + y + "," + z; }
    }
    record Bounds(int x, int y, int z, int maxX, int maxY, int maxZ) {
        // Inclusive block coordinates. AABBs end at the far faces of the last cells.
        Object aabb() throws Exception {
            return names.type(BOX).getConstructor(double.class, double.class, double.class,
                    double.class, double.class, double.class)
                .newInstance(x, y, z, maxX + 1, maxY + 1, maxZ + 1);
        }
    }

    static int inputTick;
    static TraceCapture12111.Names names;
    static Object server, world, aperture;
    static Method getBlockState;
    static MethodHandle serverTick;
    static final Map<Point, Object> cells = new LinkedHashMap<>();
    static final Map<Object, String> labels = new IdentityHashMap<>();
    static final Map<String, Object> shapes = new TreeMap<>();

    static Object field(Object instance, String owner, String key) throws Exception {
        Field field = names.type(owner).getDeclaredField(names.fields.get(owner + "#" + key));
        field.setAccessible(true);
        return field.get(instance);
    }

    // Only the simulation settings are read. The world is never allowed to supply packs.
    static int restoreSettings(boolean experimental) throws Exception {
        String io = "net.minecraft.nbt.NbtIo", acc = "net.minecraft.nbt.NbtAccounter";
        Path file = Path.of("source.dat");
        Object root = names.methods.containsKey(io + "#readCompressed(java.io.File)")
            ? names.call(null, io, "readCompressed", "java.io.File", file.toFile())
            : names.call(null, io, "readCompressed", "java.nio.file.Path," + acc,
                file, names.call(null, acc, "unlimitedHeap", ""));
        boolean newer = names.methods.containsKey(TAG + "#getCompoundOrEmpty(java.lang.String)");
        String compound = newer ? "getCompoundOrEmpty" : "getCompound";
        Object data = names.call(root, TAG, compound, "java.lang.String", "Data");
        Object wd = names.call(server, MC, "getWorldData", "");
        if (experimental) {
            // This 24w33a save enables all five features registered by that snapshot.
            String config = "net.minecraft.world.level.WorldDataConfiguration";
            Object flags = names.call(names.field("net.minecraft.world.flag.FeatureFlags", "REGISTRY"),
                "net.minecraft.world.flag.FeatureFlagRegistry", "allFlags", "");
            Object old = names.call(wd, WORLD_DATA, "getDataConfiguration", "");
            Object expanded = names.call(old, config, "expandFeatures", "net.minecraft.world.flag.FeatureFlagSet", flags);
            names.call(wd, WORLD_DATA, "setDataConfiguration", config, expanded);
        }
        Object rules = names.call(wd, WORLD_DATA, "getGameRules", "");
        Object tag = names.call(data, TAG, compound, "java.lang.String", "GameRules");
        Object dynamic = names.construct("com.mojang.serialization.Dynamic",
            "com.mojang.serialization.DynamicOps,java.lang.Object", names.field("net.minecraft.nbt.NbtOps", "INSTANCE"), tag);
        names.call(rules, "net.minecraft.world.level.GameRules", "loadFromTag", "com.mojang.serialization.DynamicLike", dynamic);
        Object level = names.call(wd, WORLD_DATA, "overworldData", "");
        for (String key : List.of("DayTime", "Time")) {
            Object time = newer
                ? names.call(data, TAG, "getLongOr", "java.lang.String,long", key, 0L)
                : names.call(data, TAG, "getLong", "java.lang.String", key);
            names.call(level, "net.minecraft.world.level.storage.ServerLevelData",
                key.equals("Time") ? "setGameTime" : "setDayTime", "long", time);
        }
        if (newer) return (int) names.call(data, TAG, "getIntOr", "java.lang.String,int", "Difficulty", 1);
        return (int) names.call(data, TAG, "getInt", "java.lang.String", "Difficulty");
    }

    static void start(Point input, boolean experimental) throws Exception {
        names.call(null, "net.minecraft.SharedConstants", "tryDetectVersion", "");
        names.call(null, "net.minecraft.server.Bootstrap", "bootStrap", "");
        Object storage = names.call(null, SOURCE, "createDefault", "java.nio.file.Path", Path.of("universe"));
        Object access = names.call(storage, SOURCE, "createAccess", "java.lang.String", "world");
        Object packs = names.call(null, PACKS + "ServerPacksSource", "createPackRepository", ACCESS, access);
        String factory = "java.lang.Thread," + ACCESS + "," + PACKS + "PackRepository,java.util.Optional,boolean";
        if (names.methods.containsKey(GAME_TEST + "GameTestServer#create(" + factory + ")")) {
            server = names.call(null, GAME_TEST + "GameTestServer", "create", factory,
                Thread.currentThread(), access, packs, Optional.empty(), false);
        } else {
            // The factory requires a nonempty collection. No structure is placed or test run.
            Object test = names.construct(GAME_TEST + "TestFunction",
                "java.lang.String,java.lang.String,java.lang.String,int,long,boolean,java.util.function.Consumer",
                "door", "door", "door", 1, 0L, true, (Consumer<Object>) ignored -> {});
            server = names.call(null, GAME_TEST + "GameTestServer", "create",
                "java.lang.Thread," + ACCESS + "," + PACKS + "PackRepository,java.util.Collection," + POS,
                Thread.currentThread(), access, packs, List.of(test), input.pos());
        }
        int difficulty = restoreSettings(experimental);
        names.call(server, MC, "initServer", "");
        world = names.call(server, MC, "overworld", "");
        String diff = "net.minecraft.world.Difficulty";
        names.call(server, MC, "setDifficulty", diff + ",boolean",
            names.call(null, diff, "byId", "int", difficulty), true);
        Object flags = names.call(world, SERVER_LEVEL, "enabledFeatures", "");
        String registry = "net.minecraft.world.flag.FeatureFlags";
        for (String key : List.of("REDSTONE_EXPERIMENTS", "MINECART_IMPROVEMENTS")) {
            if (!names.fields.containsKey(registry + "#" + key)) continue;
            boolean active = (boolean) names.call(flags, "net.minecraft.world.flag.FeatureFlagSet",
                "contains", "net.minecraft.world.flag.FeatureFlag", names.field(registry, key));
            if (active != experimental) throw new IllegalStateException("Unexpected " + key);
        }
        // Run the normal MinecraftServer tick without GameTestServer's test scheduler.
        Class<?> type = server.getClass();
        serverTick = MethodHandles.privateLookupIn(type, MethodHandles.lookup()).findSpecial(names.type(MC),
            names.methods.get(MC + "#tickServer(java.util.function.BooleanSupplier)"),
            MethodType.methodType(void.class, BooleanSupplier.class), type).bindTo(server);
        getBlockState = names.type(LEVEL).getDeclaredMethod(names.methods.get(LEVEL + "#getBlockState(" + POS + ")"),
            names.type(POS));
    }

    static void tick() throws Throwable {
        serverTick.invoke((BooleanSupplier) () -> true);
        names.call(server, MC, "waitUntilNextTick", "");
    }

    static void load(Bounds area, boolean distant, boolean synchronous) throws Throwable {
        List<Long> chunks = new ArrayList<>();
        for (int x = area.x >> 4; x <= area.maxX >> 4; x++) {
            for (int z = area.z >> 4; z <= area.maxZ >> 4; z++) {
                names.call(world, SERVER_LEVEL, "setChunkForced", "int,int,boolean", x, z, true);
                if (distant) {
                    // Saved contraptions can be several chunks beyond spawn.
                    for (int i = x - 2; i <= x + 2; i++) {
                        for (int j = z - 2; j <= z + 2; j++) names.call(world, LEVEL, "getChunk", "int,int", i, j);
                    }
                }
                chunks.add((x & 0xffffffffL) | ((long) z << 32));
            }
        }
        for (int y = area.y; y <= area.maxY; y++) {
            for (int x = area.x; x <= area.maxX; x++) {
                for (int z = area.z; z <= area.maxZ; z++) {
                    Point p = new Point(x, y, z);
                    cells.put(p, p.pos());
                }
            }
        }
        Object source = distant ? names.call(world, SERVER_LEVEL, "getChunkSource", "") : null;
        // In 24w33a the two chunks become ready asynchronously. Hold
        // gameplay during loading so neither chicken nor cart gets a head start.
        Object rate = synchronous ? names.call(server, MC, "tickRateManager", "") : null;
        String manager = "net.minecraft.server.ServerTickRateManager";
        if (synchronous) names.call(rate, manager, "setFrozen", "boolean", true);
        for (int n = 0; n < (distant ? 1600 : 600); n++) {
            if (distant) {
                for (int j = 0; j < 10000 && (boolean) names.call(server, MC, "pollTask", ""); j++) {}
                String cache = "net.minecraft.server.level.ServerChunkCache";
                for (int j = 0; j < 3000 && (boolean) names.call(source, cache, "pollTask", ""); j++) {}
            }
            boolean ready = true;
            for (long chunk : chunks) {
                ready &= (boolean) names.call(world, SERVER_LEVEL, "isPositionTickingWithEntitiesLoaded", "long", chunk);
            }
            if (ready) {
                if (synchronous) names.call(rate, manager, "setFrozen", "boolean", false);
                System.out.println("Chunks ready after " + n + (synchronous ? " frozen ticks" : " ticks"));
                return;
            }
            // Chunk I/O is asynchronous. This server loop is uncapped and
            // can otherwise exhaust the tick budget before a worker runs.
            Thread.sleep(distant ? 1 : 10);
            tick();
        }
        throw new IllegalStateException("Entity chunks never became ready");
    }

    static void use(Point input) throws Exception {
        Object pos = input.pos(), state = getBlockState.invoke(world, pos);
        boolean stone = descriptor(state).startsWith("minecraft:stone_button[");
        boolean button = stone || descriptor(state).startsWith("minecraft:polished_blackstone_button[");
        if (!button && !descriptor(state).startsWith("minecraft:lever[")) {
            throw new IllegalStateException("Invalid input " + state);
        }
        Object block = names.field(BLOCK + "Blocks", stone ? "STONE_BUTTON" : button ? "POLISHED_BLACKSTONE_BUTTON" : "LEVER");
        String owner = BLOCK + (button ? "ButtonBlock" : "LeverBlock");
        String action = button ? "press" : "pull";
        String sig = STATE + "," + LEVEL + "," + POS;
        if (names.methods.containsKey(owner + "#" + action + "(" + sig + ")")) {
            names.call(block, owner, action, sig, state, world, pos);
        } else {
            names.call(block, owner, action, sig + ",net.minecraft.world.entity.player.Player", state, world, pos, null);
        }
        if (state == getBlockState.invoke(world, pos)) throw new IllegalStateException("Input did not toggle");
    }

    static void recordShape(Object state, Object pos, String label) throws Exception {
        // Moving piston geometry depends on the tick and block entity, not only the state.
        if (shapes.containsKey(label) || label.startsWith("minecraft:moving_piston")) return;
        Object shape = names.call(state, BLOCK + "state.BlockBehaviour$BlockStateBase", "getCollisionShape",
            "net.minecraft.world.level.BlockGetter," + POS, world, pos);
        List<Object> boxes = new ArrayList<>();
        for (Object box : (List<?>) names.call(shape, SHAPE, "toAabbs", "")) {
            List<Object> row = new ArrayList<>();
            for (String key : List.of("minX", "minY", "minZ", "maxX", "maxY", "maxZ")) {
                row.add(field(box, BOX, key));
            }
            boxes.add(row);
        }
        String axis = "net.minecraft.core.Direction$Axis";
        List<Object> coords = new ArrayList<>();
        for (Object direction : names.type(axis).getEnumConstants()) {
            coords.add(new ArrayList<>((List<?>) names.call(shape, SHAPE, "getCoords", axis, direction)));
        }
        Object conductor = names.call(state, BLOCK + "state.BlockBehaviour$BlockStateBase",
            "isRedstoneConductor", "net.minecraft.world.level.BlockGetter," + POS, world, pos);
        shapes.put(label, Map.of("boxes", boxes, "coords", coords, "conductor", conductor));
    }

    static void inventory(Map<String, Object> result, String key, Object container) throws Exception {
        if (!names.type(CONTAINER).isInstance(container)) return;
        List<Object> slots = new ArrayList<>();
        int size = (int) names.call(container, CONTAINER, "getContainerSize", "");
        for (int i = 0; i < size; i++) {
            Object stack = names.call(container, CONTAINER, "getItem", "int", i);
            int count = (int) names.call(stack, STACK, "getCount", "");
            if (count > 0) slots.add(List.of(i, names.call(stack, STACK, "getItem", "").toString(), count));
        }
        result.put(key, slots);
    }

    static List<Object> entities(Map<String, Object> inventories) throws Exception {
        List<Object> rows = new ArrayList<>();
        for (Object e : (Iterable<?>) names.call(world, SERVER_LEVEL, "getAllEntities", "")) {
            Object type = names.call(e, ENTITY, "getType", "");
            Object kind = names.call(null, ENTITY + "Type", "getKey", ENTITY + "Type", type);
            String id = names.call(e, ENTITY, "getUUID", "").toString();
            Object v = names.call(e, ENTITY, "getDeltaMovement", "");
            String vec = "net.minecraft.world.phys.Vec3";
            rows.add(List.of(id, kind.toString(), names.call(e, ENTITY, "getX", ""),
                names.call(e, ENTITY, "getY", ""), names.call(e, ENTITY, "getZ", ""),
                field(v, vec, "x"), field(v, vec, "y"), field(v, vec, "z")));
            inventory(inventories, id, e);
        }
        return rows;
    }

    static String frame(int tick, int expected) throws Exception {
        if ((int) names.call(server, MC, "getPlayerCount", "") != 0) throw new IllegalStateException("Player present");
        List<Object> blocks = new ArrayList<>();
        Map<String, Object> inventories = new LinkedHashMap<>();
        for (var cell : cells.entrySet()) {
            Point p = cell.getKey();
            Object pos = cell.getValue(), state = getBlockState.invoke(world, pos);
            String label = labels.computeIfAbsent(state, TraceCapture12111::descriptor);
            if (label.equals("minecraft:air")) continue;
            blocks.add(List.of(p.x, p.y, p.z, label));
            recordShape(state, pos, label);
            Object be = names.call(world, LEVEL, "getBlockEntity", POS, pos);
            if (be == null) continue;
            inventory(inventories, p.key(), be);
            String comparator = BLOCK + "entity.ComparatorBlockEntity";
            if (names.type(comparator).isInstance(be)) {
                inventories.put(p.key() + ":output", names.call(be, comparator, "getOutputSignal", ""));
            }
        }
        List<Object> bodies = entities(inventories);
        if (expected >= 0 && tick == 0 && bodies.size() != expected) throw new IllegalStateException("Unexpected entities " + bodies.size());
        Iterable<?> hits = (Iterable<?>) names.call(world, "net.minecraft.world.level.CollisionGetter",
            "getBlockCollisions", ENTITY + "," + BOX, null, aperture);
        return json(Map.of("tick", tick, "blocks", blocks, "inventories", inventories,
            "entities", bodies, "passable", !hits.iterator().hasNext()));
    }

    static int[] coordinates(Properties config, String name) {
        return Arrays.stream(config.getProperty(name).split(",")).mapToInt(Integer::parseInt).toArray();
    }

    static Bounds bounds(Properties config, String name) {
        int[] b = coordinates(config, name);
        return new Bounds(b[0], b[1], b[2], b[3], b[4], b[5]);
    }

    // Long cycles could otherwise write gigabytes per door. Check block
    // collisions every tick and keep panel counts on changes. Save complete
    // frames only at the endpoints and first clearance of each open interval.
    static void measure(PrintWriter out, Bounds b, Point input, Set<Integer> actions,
                        int ticks, String panel) throws Throwable {
        // The all-glass doors briefly fill the aperture with a quartz row.
        // Require the final material at every position in the closed panel.
        Map<Object, String> opening = new LinkedHashMap<>();
        for (int x = b.x; x <= b.maxX; x++) {
            for (int y = b.y; y <= b.maxY; y++) {
                for (int z = b.z; z <= b.maxZ; z++) {
                    boolean edge = y == b.y || y == b.maxY
                        || (b.x != b.maxX && (x == b.x || x == b.maxX))
                        || (b.z != b.maxZ && (z == b.z || z == b.maxZ));
                    boolean glass = switch (panel) {
                        case "glass" -> true;
                        case "center" -> !edge;
                        case "quartz" -> false;
                        default -> throw new IllegalArgumentException("Unknown panel " + panel);
                    };
                    opening.put(new Point(x, y, z).pos(),
                        glass ? "minecraft:white_stained_glass" : "minecraft:quartz_block");
                }
            }
        }
        int reopen = Collections.max(actions);
        int clear = 0;
        boolean lastPass = false;
        int lastPanel = -1;
        for (int i = 0; i <= ticks; i++) {
            if (actions.contains(i)) use(input);
            if (i > 0) tick();
            Iterable<?> hits = (Iterable<?>) names.call(world, "net.minecraft.world.level.CollisionGetter",
                "getBlockCollisions", ENTITY + "," + BOX, null, aperture);
            boolean pass = !hits.iterator().hasNext();
            clear = i >= reopen && pass ? clear + 1 : 0;
            boolean done = clear >= 2000 || i == ticks;
            int filled = 0;
            for (var cell : opening.entrySet()) {
                Object state = getBlockState.invoke(world, cell.getKey());
                String name = labels.computeIfAbsent(state, TraceCapture12111::descriptor);
                if (name.equals(cell.getValue())) filled++;
            }
            if (done || lastPass != pass || lastPanel != filled) {
                out.println(json(Map.of("tick", i, "passable", pass, "panel", filled, "size", opening.size())));
            }
            if (i == 0 || i == reopen - 1 || pass && !lastPass || done) {
                Files.writeString(Path.of("frame" + i + ".json"), frame(i, -1));
            }
            if (done) break;
            lastPass = pass;
            lastPanel = filled;
        }
    }

    static void capture(Path mappings) throws Throwable {
        Properties config = new Properties();
        try (var reader = Files.newBufferedReader(Path.of("capture.properties"))) { config.load(reader); }
        int[] input = coordinates(config, "input");
        Point lever = new Point(input[0], input[1], input[2]);
        int expected = Integer.parseInt(config.getProperty("entities"));
        int ticks = Integer.parseInt(config.getProperty("ticks"));
        Set<Integer> actions = new HashSet<>();
        for (int time : coordinates(config, "actions")) actions.add(time);
        names = new TraceCapture12111.Names(mappings);
        start(lever, Boolean.parseBoolean(config.getProperty("experimental")));
        try (PrintWriter out = new PrintWriter("frames.jsonl")) {
            boolean synchronous = Boolean.parseBoolean(config.getProperty("experimental"));
            load(bounds(config, "area"), expected < 0 || synchronous, synchronous);
            Bounds opening = bounds(config, "aperture");
            aperture = opening.aabb();
            for (int i = 0; i < 40; i++) tick();
            if (expected < 0) {
                measure(out, opening, lever, actions, ticks, config.getProperty("panel"));
            } else {
                out.println(frame(0, expected));
                for (int i = 1; i <= ticks; i++) {
                    inputTick = i;
                    if (actions.contains(i)) use(lever);
                    tick();
                    out.println(frame(i, expected));
                }
            }
            if (out.checkError()) throw new java.io.IOException("Frame write failed");
            Files.writeString(Path.of("aabbs.json"), json(shapes));
        } finally {
            names.call(server, MC, "stopServer", "");
        }
        System.out.println("CAPTURED " + ticks);
    }

    public static void main(String[] args) {
        try {
            capture(Path.of(args[0]));
            System.exit(0);
        } catch (Throwable ex) {
            ex.printStackTrace();
            System.exit(1);
        }
    }
}
