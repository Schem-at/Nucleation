import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.mojang.authlib.GameProfile;
import com.mojang.brigadier.exceptions.CommandSyntaxException;
import com.mojang.serialization.Dynamic;

import java.lang.invoke.MethodHandle;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.MethodType;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.UUID;
import java.util.function.BooleanSupplier;

import net.minecraft.SharedConstants;
import net.minecraft.commands.arguments.blocks.BlockStateParser;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.UUIDUtil;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.gametest.framework.GameTestServer;
import net.minecraft.resources.Identifier;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.TicketType;
import net.minecraft.server.packs.repository.PackRepository;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.util.Util;
import net.minecraft.util.datafix.DataFixers;
import net.minecraft.util.worldupdate.UpgradeProgress;
import net.minecraft.world.Container;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.InteractionResult;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityReference;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.animal.chicken.Chicken;
import net.minecraft.world.entity.decoration.ArmorStand;
import net.minecraft.world.entity.item.ItemEntity;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.entity.projectile.Projectile;
import net.minecraft.world.entity.projectile.arrow.AbstractArrow;
import net.minecraft.world.entity.projectile.arrow.Arrow;
import net.minecraft.world.entity.projectile.hurtingprojectile.windcharge.AbstractWindCharge;
import net.minecraft.world.entity.projectile.hurtingprojectile.windcharge.BreezeWindCharge;
import net.minecraft.world.entity.projectile.hurtingprojectile.windcharge.WindCharge;
import net.minecraft.world.entity.vehicle.minecart.AbstractMinecart;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.GameType;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.entity.ComparatorBlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.storage.LevelStorageSource;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;

/**
 * Runs an oracle world through real Minecraft and records what every plot does.
 *
 * <p>The save is opened the way the dedicated server opens one, file fixers and
 * data fixers included, and the plots run where they stand: nothing is pasted,
 * so nothing is disturbed. Server construction and the reflective tick loop
 * follow {@code minecraft/gametest/src/TraceCapture.java}.
 *
 * <pre>
 *   --universe DIR   folder holding the save
 *   --world NAME     the save's folder name in it; it is modified
 *   --plan FILE      plan.json from `oracle-world export`
 *   --out DIR        one capture per plot
 *   --upgrade-only   convert the save to this version and stop
 *   --via-datapack   drive with the exported datapack's functions, not clicks
 * </pre>
 */
public final class VanillaOracle {
    private VanillaOracle() {}

    /** Ticks a loaded plot must sit unchanged before it is touched. */
    private static final int REST_TICKS = 40;

    private static final Gson GSON = new GsonBuilder().setPrettyPrinting().disableHtmlEscaping().create();

    /** What can be seen of a plot between two ticks, keyed as Rust's `Frame` is. */
    private static final class Frame {
        final TreeMap<String, String> blocks = new TreeMap<>();
        final TreeMap<String, String> signals = new TreeMap<>();
        final TreeMap<String, String> inventories = new TreeMap<>();
        final TreeMap<String, String> carts = new TreeMap<>();
        final TreeMap<String, String> items = new TreeMap<>();
        final TreeMap<String, String> projectiles = new TreeMap<>();
        final TreeMap<String, String> bodies = new TreeMap<>();

        JsonObject toJson() {
            JsonObject json = new JsonObject();
            json.add("blocks", GSON.toJsonTree(blocks));
            json.add("signals", GSON.toJsonTree(signals));
            json.add("inventories", GSON.toJsonTree(inventories));
            if (!carts.isEmpty()) {
                json.add("carts", GSON.toJsonTree(carts));
            }
            if (!items.isEmpty()) {
                json.add("items", GSON.toJsonTree(items));
            }
            if (!projectiles.isEmpty()) {
                json.add("projectiles", GSON.toJsonTree(projectiles));
            }
            if (!bodies.isEmpty()) {
                json.add("bodies", GSON.toJsonTree(bodies));
            }
            return json;
        }
    }

    private static final class Plot {
        String id;
        BlockPos origin;
        BlockPos low;
        BlockPos high;
        /** The whole plot, where `low` and `high` may be only the watched part. */
        AABB box;
        List<String> fields = new ArrayList<>();
        long setup;
        Long seed;
        long horizon;
        JsonArray actions;
        /** Entities authored in an unseeded plot or added by its actions so far. */
        int entities;

        Frame first;
        Frame last;
        final JsonArray ticks = new JsonArray();
        final JsonArray signals = new JsonArray();
        final JsonArray carts = new JsonArray();
        final JsonArray items = new JsonArray();
        final JsonArray projectiles = new JsonArray();
        final JsonArray bodies = new JsonArray();
        final TreeSet<String> unrest = new TreeSet<>();
    }

    public static void main(String[] args) {
        int status = 0;
        try {
            drive(args);
        } catch (Throwable error) {
            error.printStackTrace();
            status = 1;
        }
        System.out.flush();
        System.err.flush();
        // Server threads would keep a finished run alive, and an orderly
        // shutdown would only write a scratch save back.
        Runtime.getRuntime().halt(status);
    }

    private static void drive(String[] args) throws Exception {
        Path universe = Path.of(Objects.requireNonNull(arg(args, "--universe"), "--universe"));
        String world = Objects.requireNonNull(arg(args, "--world"), "--world");

        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        Util.startTimerHackThread();
        String version = SharedConstants.getCurrentVersion().name();
        int dataVersion = SharedConstants.getCurrentVersion().dataVersion().version();
        // run_oracle.py reads this line.
        System.out.println("ORACLE version=" + version + " data_version=" + dataVersion);

        LevelStorageSource storage = LevelStorageSource.createDefault(universe);
        LevelStorageSource.LevelStorageAccess access = storage.createAccess(world);
        openSave(access);

        MinecraftServer server;
        PackRepository packs = ServerPacksSource.createPackRepository(access);
        server = GameTestServer.create(Thread.currentThread(), access, packs, Optional.empty(), false, 1);
        Method init = MinecraftServer.class.getDeclaredMethod("initServer");
        init.setAccessible(true);
        init.invoke(server);

        if (has(args, "--upgrade-only")) {
            upgradeChunks(access, server);
            System.out.println("ORACLE upgraded");
            return;
        }

        List<Plot> plots = readPlan(Path.of(Objects.requireNonNull(arg(args, "--plan"), "--plan")));
        Path out = Path.of(Objects.requireNonNull(arg(args, "--out"), "--out"));
        Files.createDirectories(out);
        run(server, plots, has(args, "--via-datapack"));
        String engine = has(args, "--via-datapack") ? "vanilla/datapack" : "vanilla";
        for (Plot plot : plots) {
            Files.writeString(out.resolve(plot.id + ".json"), GSON.toJson(capture(plot, version, engine)) + "\n");
        }
        System.out.println("ORACLE captured=" + plots.size());
    }

    /** `net.minecraft.server.Main`'s opening moves: level.dat, then the folder layout. */
    private static void openSave(LevelStorageSource.LevelStorageAccess access) throws Exception {
        Dynamic<?> tag = access.getUnfixedDataTagWithFallback();
        var summary = access.fixAndGetSummaryFromTag(tag);
        if (summary.requiresManualConversion() || !summary.isCompatible()) {
            throw new IllegalStateException("this version cannot open the save: " + summary.getInfo().getString());
        }
        DataFixers.getFileFixer().fix(access, tag, new UpgradeProgress());
    }

    /** `--forceUpgrade`: put every chunk through the data fixers and write it back. */
    private static void upgradeChunks(LevelStorageSource.LevelStorageAccess access, MinecraftServer server)
            throws Exception {
        for (Method method : net.minecraft.server.Main.class.getDeclaredMethods()) {
            if (method.getName().equals("forceUpgrade")) {
                method.setAccessible(true);
                method.invoke(null, access, DataFixers.getDataFixer(), false,
                        (BooleanSupplier) () -> true, server.registryAccess(), false);
                return;
            }
        }
        throw new NoSuchMethodException("Main.forceUpgrade");
    }

    private static List<Plot> readPlan(Path path) throws Exception {
        JsonObject plan = JsonParser.parseString(Files.readString(path)).getAsJsonObject();
        if (plan.get("format").getAsInt() != 1) {
            throw new IllegalArgumentException("unknown plan format " + plan.get("format"));
        }
        List<Plot> plots = new ArrayList<>();
        for (JsonElement element : plan.getAsJsonArray("plots")) {
            JsonObject json = element.getAsJsonObject();
            Plot plot = new Plot();
            plot.id = json.get("id").getAsString();
            plot.origin = pos(json.getAsJsonArray("origin"));
            BlockPos size = pos(json.getAsJsonArray("size"));
            plot.box = new AABB(plot.origin.getX(), plot.origin.getY(), plot.origin.getZ(),
                    plot.origin.getX() + size.getX(), plot.origin.getY() + size.getY(),
                    plot.origin.getZ() + size.getZ());
            JsonArray watch = json.getAsJsonArray("watch");
            plot.low = plot.origin.offset(pos(watch.get(0).getAsJsonArray()));
            plot.high = plot.origin.offset(pos(watch.get(1).getAsJsonArray()));
            json.getAsJsonArray("fields").forEach(field -> plot.fields.add(field.getAsString()));
            plot.setup = json.get("setup").getAsLong();
            plot.seed = (json.has("seed") && !json.get("seed").isJsonNull())
                    ? json.get("seed").getAsLong()
                    : null;
            plot.horizon = json.get("horizon").getAsLong();
            plot.actions = json.getAsJsonArray("actions");
            plots.add(plot);
        }
        return plots;
    }

    private static void run(MinecraftServer server, List<Plot> plots, boolean viaDatapack) throws Exception {
        ServerLevel level = server.overworld();
        for (String rule : List.of("random_tick_speed 0", "spawn_mobs false", "advance_weather false",
                "advance_time false")) {
            command(server, "gamerule " + rule);
        }
        long started = System.nanoTime();
        loadChunks(server, level, plots);
        holdHens(level);
        System.out.printf("ORACLE chunks ready after %d ms%n", (System.nanoTime() - started) / 1_000_000);

        // The save claims to be at rest. Hold it to that before touching anything.
        for (Plot plot : plots) {
            plot.last = look(level, plot);
        }
        // Nor may anything at rest draw from the world random, or no seeded plot
        // would start where its seed says. (An idle hopper under a container
        // minecart does, on every tick.) Eight ticks cover a hopper's cooldown.
        for (int i = 0; i < REST_TICKS; i++) {
            if (i == REST_TICKS - 8) {
                level.getRandom().setSeed(0);
            }
            tick(server);
            for (Plot plot : plots) {
                Frame now = look(level, plot);
                note(plot.unrest, plot.last.blocks, now.blocks);
                note(plot.unrest, plot.last.signals, now.signals);
                note(plot.unrest, plot.last.inventories, now.inventories);
                note(plot.unrest, plot.last.carts, now.carts);
                note(plot.unrest, plot.last.items, now.items);
                note(plot.unrest, plot.last.projectiles, now.projectiles);
                note(plot.unrest, plot.last.bodies, now.bodies);
                plot.last = now;
            }
        }
        long next = level.getRandom().nextLong();
        level.getRandom().setSeed(0);
        if (next != level.getRandom().nextLong() && plots.stream().anyMatch(plot -> plot.seed != null)) {
            throw new IllegalStateException("something in the resting world draws from its random,"
                    + " which would shift every seeded plot");
        }

        List<Plot> unseeded = new ArrayList<>();
        List<Plot> seeded = new ArrayList<>();
        for (Plot plot : plots) {
            if (plot.seed == null) {
                unseeded.add(plot);
            } else {
                seeded.add(plot);
            }
        }

        // Seeded plots run FIRST, one at a time, while every unseeded plot is
        // still completely at rest (no clocks, furnaces, or flyers running),
        // with `level.random` reset to each plot's exact seed so Java's
        // LegacyRandomSource matches mc-tick's JavaRandom draw-for-draw.
        for (Plot plot : seeded) {
            level.getRandom().setSeed(plot.seed);
            alignEntityIds(level, entitiesIn(level, plot));
            releaseHens(level, plot);
            if (viaDatapack) {
                command(server, "function oracle:" + plot.id + "/start");
            }
            long plotEnd = plot.setup + plot.horizon;
            for (long now = 0; now <= plotEnd; now++) {
                long tick = now - plot.setup;
                if (tick >= 0 && tick <= plot.horizon) {
                    Frame frame = look(level, plot);
                    if (tick == 0) {
                        plot.first = frame;
                    } else {
                        record(plot, tick - 1, plot.last, frame);
                    }
                    plot.last = frame;
                    if (!viaDatapack && tick < plot.horizon) {
                        act(server, level, plot, tick);
                    }
                }
                tick(server);
            }
        }

        if (!unseeded.isEmpty()) {
            alignEntityIds(level, 0);
            long end = 0;
            for (Plot plot : unseeded) {
                plot.entities = entitiesIn(level, plot);
                releaseHens(level, plot);
                end = Math.max(end, plot.setup + plot.horizon);
                if (viaDatapack) {
                    command(server, "function oracle:" + plot.id + "/start");
                }
            }
            for (long now = 0; now <= end; now++) {
                for (Plot plot : unseeded) {
                    long tick = now - plot.setup;
                    if (tick < 0 || tick > plot.horizon) {
                        continue;
                    }
                    Frame frame = look(level, plot);
                    if (tick == 0) {
                        plot.first = frame;
                    } else {
                        record(plot, tick - 1, plot.last, frame);
                    }
                    plot.last = frame;
                    if (!viaDatapack && tick < plot.horizon) {
                        act(server, level, plot, tick);
                    }
                }
                tick(server);
            }
        }
    }

    /**
     * Burn entity ids until the next one is `count` modulo four.
     *
     * An item at rest only looks about it every fourth tick, counted from its
     * entity id. Ids come from one counter for the whole server, so without
     * this a plot's items would depend on how many entities ran before it. With
     * `count` the entities a plot already has, they act as if it were alone.
     */
    private static void alignEntityIds(ServerLevel level, int count) {
        player(level);
        while (Math.floorMod(level.getNextEntityId() + 1 - count, 4) != 0) {
            // Every call takes one id.
        }
    }

    /** The laying time each hen was saved with, until its plot starts. */
    private static final Map<Chicken, Integer> HENS = new IdentityHashMap<>();

    /**
     * Stop the clock of every hen not yet held. It runs from the moment a hen is
     * loaded, so she would lay while her plot waits for its turn. A loaded hen
     * counts her own ticks from zero, which tells what the save said.
     */
    private static void holdHens(ServerLevel level) {
        for (Entity entity : level.getAllEntities()) {
            if (entity instanceof Chicken hen && !HENS.containsKey(hen)) {
                HENS.put(hen, hen.eggTime + hen.tickCount);
                hen.eggTime = Integer.MAX_VALUE;
            }
        }
    }

    /** Give a plot's hens back their time as it starts. */
    private static void releaseHens(ServerLevel level, Plot plot) {
        for (Chicken hen : level.getEntitiesOfClass(Chicken.class, plot.box)) {
            hen.eggTime = HENS.get(hen);
        }
    }

    private static int entitiesIn(ServerLevel level, Plot plot) {
        return level.getEntitiesOfClass(Entity.class, plot.box, e -> !(e instanceof Player)).size();
    }

    /**
     * Ready the id of an entity an action is about to add. A seeded plot has
     * the counter to itself, so there the ids simply run on.
     */
    private static void nextEntityOf(ServerLevel level, Plot plot) {
        if (plot.seed == null) {
            alignEntityIds(level, plot.entities++);
        }
    }

    /**
     * Raise every plot's chunks to entity-ticking and wait until all are there.
     * A chunk short of that keeps its scheduled ticks in the queue, which looks
     * exactly like redstone that ignores its input.
     */
    private static void loadChunks(MinecraftServer server, ServerLevel level, List<Plot> plots) throws Exception {
        TreeSet<Long> covered = new TreeSet<>();
        for (Plot plot : plots) {
            for (int x = plot.low.getX() >> 4; x <= plot.high.getX() >> 4; x++) {
                for (int z = plot.low.getZ() >> 4; z <= plot.high.getZ() >> 4; z++) {
                    covered.add(new ChunkPos(x, z).pack());
                    ChunkPos chunk = new ChunkPos(x, z);
                    level.getChunkSource().addTicketWithRadius(TicketType.PLAYER_SIMULATION, chunk, 2);
                    level.getChunkSource().addTicketWithRadius(TicketType.FORCED, chunk, 2);
                    level.setChunkForced(x, z, true);
                }
            }
        }
        // Loading is asynchronous and ticks here run flat out, so wait by the clock.
        // A busy machine has needed most of a minute.
        long deadline = System.nanoTime() + 300_000_000_000L;
        while (System.nanoTime() < deadline) {
            if (covered.stream().allMatch(level::isPositionTickingWithEntitiesLoaded)) {
                return;
            }
            tick(server);
            holdHens(level);
            // The server's own loop does this in its spare time between ticks,
            // which a hand-driven loop does not have.
            while (level.getChunkSource().pollTask()) {
                Thread.onSpinWait();
            }
            Thread.sleep(1);
        }
        throw new IllegalStateException("some plot chunks never reached entity-ticking");
    }

    private static MethodHandle tickServer;
    private static Method waitUntilNextTick;
    private static Method arrowIsInGround;
    private static Method projectileSetOwner;

    private static boolean isArrowInGround(AbstractArrow arrow) throws Exception {
        if (arrowIsInGround == null) {
            arrowIsInGround = AbstractArrow.class.getDeclaredMethod("isInGround");
            arrowIsInGround.setAccessible(true);
        }
        return (boolean) arrowIsInGround.invoke(arrow);
    }

    private static void setProjectileOwner(Projectile projectile, EntityReference<Entity> owner) throws Exception {
        if (projectileSetOwner == null) {
            projectileSetOwner = Projectile.class.getDeclaredMethod("setOwner", EntityReference.class);
            projectileSetOwner.setAccessible(true);
        }
        projectileSetOwner.invoke(projectile, owner);
    }

    private static void tick(MinecraftServer server) throws Exception {
        if (tickServer == null) {
            // `super.tickServer`: GameTestServer's override would also run the
            // framework's own tests in this world, then shut the server down.
            tickServer = MethodHandles.privateLookupIn(GameTestServer.class, MethodHandles.lookup())
                    .findSpecial(MinecraftServer.class, "tickServer",
                            MethodType.methodType(void.class, BooleanSupplier.class), GameTestServer.class);
            // Chunk and entity loading complete on the server's task queue.
            waitUntilNextTick = MinecraftServer.class.getDeclaredMethod("waitUntilNextTick");
            waitUntilNextTick.setAccessible(true);
        }
        try {
            tickServer.invoke((GameTestServer) server, (BooleanSupplier) () -> true);
        } catch (Throwable error) {
            throw new IllegalStateException("the server failed to tick", error);
        }
        waitUntilNextTick.invoke(server);
    }

    private static void act(MinecraftServer server, ServerLevel level, Plot plot, long tick)
            throws Exception {
        for (JsonElement element : plot.actions) {
            JsonObject action = element.getAsJsonObject();
            if (action.get("tick").getAsLong() != tick) {
                continue;
            }
            if (action.has("use")) {
                click(level, plot.origin.offset(pos(action.getAsJsonArray("use"))));
            } else if (action.has("place")) {
                BlockState state = BlockStateParser.parseForBlock(
                        level.holderLookup(Registries.BLOCK), action.get("state").getAsString(), false).blockState();
                level.setBlock(plot.origin.offset(pos(action.getAsJsonArray("place"))), state, 3);
            } else if (action.has("insert")) {
                JsonObject insert = action.getAsJsonObject("insert");
                BlockPos at = plot.origin.offset(pos(insert.getAsJsonArray("at")));
                if (!(level.getBlockEntity(at) instanceof Container container)) {
                    throw new IllegalStateException(plot.id + ": no container at " + at);
                }
                container.setItem(insert.get("slot").getAsInt(), stack(insert));
                container.setChanged();
            } else if (action.has("drop")) {
                JsonObject drop = action.getAsJsonObject("drop");
                JsonArray at = drop.getAsJsonArray("at");
                nextEntityOf(level, plot);
                ItemEntity item = new ItemEntity(level,
                        plot.origin.getX() + at.get(0).getAsDouble(),
                        plot.origin.getY() + at.get(1).getAsDouble(),
                        plot.origin.getZ() + at.get(2).getAsDouble(),
                        stack(drop), 0, 0, 0);
                item.setPickUpDelay(10);
                level.addFreshEntity(item);
            } else if (action.has("stand")) {
                BlockPos at = plot.origin.offset(pos(action.getAsJsonArray("stand")));
                nextEntityOf(level, plot);
                ArmorStand stand = new ArmorStand(level, at.getX() + 0.5, at.getY(), at.getZ() + 0.5);
                stand.setNoGravity(true);
                level.addFreshEntity(stand);
            } else if (action.has("arrow")) {
                JsonObject spec = action.getAsJsonObject("arrow");
                JsonArray at = spec.getAsJsonArray("at");
                JsonArray motion = spec.has("motion") ? spec.getAsJsonArray("motion") : null;
                nextEntityOf(level, plot);
                Arrow arrow = new Arrow(EntityTypes.ARROW, level);
                arrow.setPos(
                        plot.origin.getX() + at.get(0).getAsDouble(),
                        plot.origin.getY() + at.get(1).getAsDouble(),
                        plot.origin.getZ() + at.get(2).getAsDouble());
                if (motion != null) {
                    arrow.setDeltaMovement(
                            motion.get(0).getAsDouble(),
                            motion.get(1).getAsDouble(),
                            motion.get(2).getAsDouble());
                }
                if (spec.has("owner") && !spec.get("owner").isJsonNull()) {
                    JsonArray owner = spec.getAsJsonArray("owner");
                    int[] ints = new int[] {
                            owner.get(0).getAsInt(), owner.get(1).getAsInt(),
                            owner.get(2).getAsInt(), owner.get(3).getAsInt()
                    };
                    setProjectileOwner(arrow, EntityReference.of(UUIDUtil.uuidFromIntArray(ints)));
                }
                level.addFreshEntity(arrow);
            } else if (action.has("wind_charge")) {
                JsonObject spec = action.getAsJsonObject("wind_charge");
                JsonArray at = spec.getAsJsonArray("at");
                JsonArray motion = spec.has("motion") ? spec.getAsJsonArray("motion") : null;
                String kind = spec.has("kind") ? spec.get("kind").getAsString() : "minecraft:wind_charge";
                nextEntityOf(level, plot);
                AbstractWindCharge wc;
                if ("breeze_wind_charge".equals(kind) || "minecraft:breeze_wind_charge".equals(kind)) {
                    wc = new BreezeWindCharge(EntityTypes.BREEZE_WIND_CHARGE, level);
                } else if ("wind_charge".equals(kind) || "minecraft:wind_charge".equals(kind)) {
                    wc = new WindCharge(EntityTypes.WIND_CHARGE, level);
                } else {
                    throw new IllegalArgumentException(plot.id + ": unknown wind_charge kind " + kind);
                }
                wc.setPos(
                        plot.origin.getX() + at.get(0).getAsDouble(),
                        plot.origin.getY() + at.get(1).getAsDouble(),
                        plot.origin.getZ() + at.get(2).getAsDouble());
                if (motion != null) {
                    wc.setDeltaMovement(
                            motion.get(0).getAsDouble(),
                            motion.get(1).getAsDouble(),
                            motion.get(2).getAsDouble());
                }
                level.addFreshEntity(wc);
            } else {
                throw new IllegalArgumentException(plot.id + ": unknown action " + action);
            }
        }
    }

    private static ItemStack stack(JsonObject json) {
        int count = json.get("count").getAsInt();
        if (count == 0) {
            return ItemStack.EMPTY;
        }
        Identifier id = Identifier.parse(json.get("id").getAsString());
        return new ItemStack(BuiltInRegistries.ITEM.getOptional(id).orElseThrow(), count);
    }

    private static ServerLevel cachedPlayerLevel;
    private static Player cachedPlayer;

    /** The player that does the clicking. Creating it takes an entity id. */
    private static Player player(ServerLevel level) {
        if (cachedPlayer == null || cachedPlayerLevel != level) {
            cachedPlayerLevel = level;
            cachedPlayer = new Player(level, new GameProfile(new UUID(0, 0), "oracle")) {
                @Override
                public GameType gameMode() {
                    return GameType.CREATIVE;
                }

                @Override
                public boolean isClientAuthoritative() {
                    return false;
                }
            };
        }
        return cachedPlayer;
    }

    /** `GameTestHelper.useBlock`: a creative player's empty hand, facing north. */
    private static void click(ServerLevel level, BlockPos pos) {
        Player player = player(level);
        // A new entity faces a random way, and which way a fence gate swings
        // depends on it. South, always.
        player.setYRot(0);
        player.setYHeadRot(0);
        BlockState state = level.getBlockState(pos);
        InteractionHand hand = InteractionHand.MAIN_HAND;
        BlockHitResult hit = new BlockHitResult(Vec3.atCenterOf(pos), Direction.NORTH, pos, true);
        InteractionResult result = state.useItemOn(player.getItemInHand(hand), level, player, hand, hit);
        if (!result.consumesAction() && result instanceof InteractionResult.TryEmptyHandInteraction) {
            state.useWithoutItem(level, player, hit);
        }
    }

    private static Frame look(ServerLevel level, Plot plot) throws Exception {
        Frame frame = new Frame();
        for (BlockPos pos : BlockPos.betweenClosed(plot.low, plot.high)) {
            BlockState state = level.getBlockState(pos);
            if (state.isAir()) {
                continue;
            }
            BlockPos cell = pos.subtract(plot.origin);
            String key = cell.getX() + "," + cell.getY() + "," + cell.getZ();
            if (plot.fields.contains("blocks")) {
                frame.blocks.put(key, describe(state));
            }
            BlockEntity entity = state.hasBlockEntity() ? level.getBlockEntity(pos) : null;
            if (plot.fields.contains("signals") && entity instanceof ComparatorBlockEntity comparator
                    && comparator.getOutputSignal() > 0) {
                frame.signals.put(key, Integer.toString(comparator.getOutputSignal()));
            }
            if (plot.fields.contains("inventories") && entity instanceof Container container) {
                for (int slot = 0; slot < container.getContainerSize(); slot++) {
                    ItemStack stack = container.getItem(slot);
                    if (!stack.isEmpty()) {
                        frame.inventories.put(key + "#" + slot,
                                stack.getCount() + "x " + BuiltInRegistries.ITEM.getKey(stack.getItem()));
                    }
                }
            }
        }
        if (plot.fields.contains("carts")) {
            // Around the plot too: one that leaves should be seen leaving.
            List<AbstractMinecart> carts = level.getEntitiesOfClass(AbstractMinecart.class, plot.box.inflate(1.5));
            carts.sort(Comparator.comparingInt(Entity::getId));
            Map<String, Integer> seen = new TreeMap<>();
            for (AbstractMinecart cart : carts) {
                String kind = BuiltInRegistries.ENTITY_TYPE.getKey(cart.getType()).getPath();
                StringBuilder text = new StringBuilder()
                        .append(thousandths(cart.getX() - plot.origin.getX())).append(',')
                        .append(thousandths(cart.getY() - plot.origin.getY())).append(',')
                        .append(thousandths(cart.getZ() - plot.origin.getZ()));
                if (cart instanceof Container container) {
                    for (int slot = 0; slot < container.getContainerSize(); slot++) {
                        ItemStack stack = container.getItem(slot);
                        if (!stack.isEmpty()) {
                            text.append(' ').append(slot).append(':').append(stack.getCount()).append('x')
                                    .append(BuiltInRegistries.ITEM.getKey(stack.getItem()));
                        }
                    }
                }
                frame.carts.put(kind + "#" + (seen.merge(kind, 1, Integer::sum) - 1), text.toString());
            }
        }
        if (plot.fields.contains("items")) {
            List<ItemEntity> items = level.getEntitiesOfClass(ItemEntity.class, plot.box.inflate(1.5),
                    e -> !e.isRemoved() && !e.getItem().isEmpty());
            items.sort(Comparator.comparingInt(Entity::getId));
            Map<String, Integer> seen = new TreeMap<>();
            for (ItemEntity item : items) {
                ItemStack stack = item.getItem();
                Identifier key = BuiltInRegistries.ITEM.getKey(stack.getItem());
                String kind = key.getPath();
                String text = thousandths(item.getX() - plot.origin.getX()) + ","
                        + thousandths(item.getY() - plot.origin.getY()) + ","
                        + thousandths(item.getZ() - plot.origin.getZ()) + " "
                        + stack.getCount() + "x " + key;
                frame.items.put(kind + "#" + (seen.merge(kind, 1, Integer::sum) - 1), text);
            }
        }
        if (plot.fields.contains("projectiles")) {
            List<Entity> projectiles = level.getEntitiesOfClass(Entity.class, plot.box.inflate(1.5),
                    e -> !e.isRemoved() && (e instanceof AbstractArrow || e instanceof AbstractWindCharge));
            projectiles.sort(Comparator.comparingInt(Entity::getId));
            Map<String, Integer> seen = new TreeMap<>();
            for (Entity entity : projectiles) {
                String kind = BuiltInRegistries.ENTITY_TYPE.getKey(entity.getType()).getPath();
                String pos = thousandths(entity.getX() - plot.origin.getX()) + ","
                        + thousandths(entity.getY() - plot.origin.getY()) + ","
                        + thousandths(entity.getZ() - plot.origin.getZ());
                String text = (entity instanceof AbstractArrow arrow)
                        ? (pos + " ground=" + isArrowInGround(arrow))
                        : pos;
                frame.projectiles.put(kind + "#" + (seen.merge(kind, 1, Integer::sum) - 1), text);
            }
        }
        if (plot.fields.contains("bodies")) {
            List<Entity> bodies = level.getEntitiesOfClass(Entity.class, plot.box.inflate(1.5),
                    e -> !e.isRemoved()
                            && !(e instanceof AbstractMinecart)
                            && !(e instanceof ItemEntity)
                            && !(e instanceof Projectile)
                            && !(e instanceof Player));
            bodies.sort(Comparator.comparingInt(Entity::getId));
            Map<String, Integer> seen = new TreeMap<>();
            for (Entity entity : bodies) {
                String kind = BuiltInRegistries.ENTITY_TYPE.getKey(entity.getType()).getPath();
                String text = thousandths(entity.getX() - plot.origin.getX()) + ","
                        + thousandths(entity.getY() - plot.origin.getY()) + ","
                        + thousandths(entity.getZ() - plot.origin.getZ());
                frame.bodies.put(kind + "#" + (seen.merge(kind, 1, Integer::sum) - 1), text);
            }
        }
        return frame;
    }

    /** Rounded exactly as `capture.rs` rounds. */
    private static String thousandths(double value) {
        long n = (long) Math.floor(value * 1000.0 + 0.5 + 1e-6);
        return (n < 0 ? "-" : "") + Math.abs(n) / 1000 + "." + String.format("%03d", Math.abs(n) % 1000);
    }

    /** States are interned, and every cell of every plot is described on every tick. */
    private static final Map<BlockState, String> DESCRIBED = new IdentityHashMap<>();

    /** `minecraft:name[a=b,c=d]`: `BlockState.toString` without its wrapper, keys sorted. */
    private static String describe(BlockState state) {
        return DESCRIBED.computeIfAbsent(state, VanillaOracle::spell);
    }

    private static String spell(BlockState state) {
        String text = state.toString();
        int close = text.indexOf('}');
        String name = text.substring(text.indexOf('{') + 1, close);
        String props = text.substring(close + 1);
        if (props.isEmpty()) {
            return name;
        }
        TreeSet<String> sorted = new TreeSet<>(List.of(props.substring(1, props.length() - 1).split(",")));
        return name + "[" + String.join(",", sorted) + "]";
    }

    private interface Change {
        void accept(String key, String from, String to);
    }

    private static void diff(Map<String, String> before, Map<String, String> after, String absent, Change change) {
        TreeSet<String> keys = new TreeSet<>(before.keySet());
        keys.addAll(after.keySet());
        for (String key : keys) {
            String from = before.getOrDefault(key, absent);
            String to = after.getOrDefault(key, absent);
            if (!from.equals(to)) {
                change.accept(key, from, to);
            }
        }
    }

    private static void note(TreeSet<String> unrest, Map<String, String> before, Map<String, String> after) {
        diff(before, after, "nothing", (key, from, to) -> unrest.add(key + ": " + from + " -> " + to));
    }

    private static void record(Plot plot, long tick, Frame before, Frame after) {
        JsonArray events = new JsonArray();
        diff(before.blocks, after.blocks, "minecraft:air", (key, from, to) -> {
            JsonObject event = event("block_changed", key);
            event.addProperty("from", from);
            event.addProperty("to", to);
            events.add(event);
        });
        diff(before.inventories, after.inventories, "", (key, from, to) -> {
            String[] parts = key.split("#");
            JsonObject event = event("inventory_changed", parts[0]);
            event.addProperty("slot", Integer.parseInt(parts[1]));
            event.addProperty("from", from);
            event.addProperty("to", to);
            events.add(event);
        });
        if (!events.isEmpty()) {
            JsonObject record = new JsonObject();
            record.addProperty("tick", tick);
            record.add("events", events);
            plot.ticks.add(record);
        }
        diff(before.signals, after.signals, "0", (key, from, to) -> {
            JsonObject change = new JsonObject();
            change.addProperty("tick", tick);
            change.add("pos", cell(key));
            change.addProperty("from", Integer.parseInt(from));
            change.addProperty("to", Integer.parseInt(to));
            plot.signals.add(change);
        });
        diff(before.carts, after.carts, "", (key, from, to) -> {
            JsonObject change = new JsonObject();
            change.addProperty("tick", tick);
            change.addProperty("cart", key);
            change.addProperty("from", from);
            change.addProperty("to", to);
            plot.carts.add(change);
        });
        recordEntityChanges(plot.items, tick, before.items, after.items);
        recordEntityChanges(plot.projectiles, tick, before.projectiles, after.projectiles);
        recordEntityChanges(plot.bodies, tick, before.bodies, after.bodies);
    }

    private static void recordEntityChanges(
            JsonArray out, long tick, Map<String, String> before, Map<String, String> after) {
        diff(before, after, "", (key, from, to) -> {
            JsonObject change = new JsonObject();
            change.addProperty("tick", tick);
            change.addProperty("entity", key);
            change.addProperty("from", from);
            change.addProperty("to", to);
            out.add(change);
        });
    }

    private static JsonObject event(String kind, String cell) {
        JsonObject event = new JsonObject();
        // Seen between ticks, so the phase inside the tick is unknown.
        event.addProperty("phase", "tick_end");
        event.addProperty("kind", kind);
        event.add("pos", cell(cell));
        return event;
    }

    private static JsonArray cell(String key) {
        JsonArray cell = new JsonArray();
        for (String part : key.split(",")) {
            cell.add(Integer.parseInt(part));
        }
        return cell;
    }

    /** The shape `mc_test::oracle_world::capture::Capture` reads. */
    private static JsonObject capture(Plot plot, String version, String engine) {
        JsonObject json = new JsonObject();
        json.addProperty("format_version", 1);
        json.addProperty("mc_version", version);
        json.addProperty("structure", plot.id);
        json.addProperty("detail", "normal");
        json.addProperty("engine", engine);
        JsonArray origin = new JsonArray();
        origin.add(plot.origin.getX());
        origin.add(plot.origin.getY());
        origin.add(plot.origin.getZ());
        json.add("origin", origin);
        json.addProperty("horizon", plot.horizon);
        json.add("initial", plot.first.toJson());
        json.add("ticks", plot.ticks);
        json.add("signals", plot.signals);
        json.add("carts", plot.carts);
        if (!plot.items.isEmpty()) {
            json.add("items", plot.items);
        }
        if (!plot.projectiles.isEmpty()) {
            json.add("projectiles", plot.projectiles);
        }
        if (!plot.bodies.isEmpty()) {
            json.add("bodies", plot.bodies);
        }
        if (!plot.unrest.isEmpty()) {
            json.add("unrest", GSON.toJsonTree(plot.unrest));
        }
        return json;
    }

    private static void command(MinecraftServer server, String command) {
        server.getCommands().performPrefixedCommand(server.createCommandSourceStack(), command);
    }

    private static BlockPos pos(JsonArray json) {
        return new BlockPos(json.get(0).getAsInt(), json.get(1).getAsInt(), json.get(2).getAsInt());
    }

    private static boolean has(String[] args, String name) {
        return List.of(args).contains(name);
    }

    private static String arg(String[] args, String name) {
        int at = List.of(args).indexOf(name);
        return at >= 0 && at + 1 < args.length ? args[at + 1] : null;
    }
}
