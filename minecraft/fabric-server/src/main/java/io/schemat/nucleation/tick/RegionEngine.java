package io.schemat.nucleation.tick;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.mojang.brigadier.exceptions.CommandSyntaxException;
import io.schemat.nucleation.tick.mixin.AbstractArrowAccessor;
import io.schemat.nucleation.tick.mixin.MinecartFurnaceAccessor;
import io.schemat.nucleation.tick.mixin.PistonMovingBlockEntityAccessor;
import io.schemat.nucleation.tick.mixin.ProjectileAccessor;
import it.unimi.dsi.fastutil.longs.Long2ObjectOpenHashMap;
import it.unimi.dsi.fastutil.longs.LongIterator;
import it.unimi.dsi.fastutil.longs.LongOpenHashSet;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicLong;
import java.util.concurrent.atomic.AtomicReference;
import java.util.concurrent.locks.Condition;
import java.util.concurrent.locks.ReentrantLock;
import java.util.function.Consumer;
import net.minecraft.ChatFormatting;
import net.minecraft.SharedConstants;
import net.minecraft.commands.arguments.blocks.BlockStateParser;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.SectionPos;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.particles.DustParticleOptions;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.network.chat.ClickEvent;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.HoverEvent;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.protocol.game.ClientboundBlockEventPacket;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.level.ChunkHolder;
import net.minecraft.server.level.ChunkMap;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.block.piston.MovingPistonBlock;
import net.minecraft.world.level.block.piston.PistonBaseBlock;
import net.minecraft.world.level.block.piston.PistonMovingBlockEntity;
import net.minecraft.server.level.ServerBossEvent;
import net.minecraft.server.level.ServerChunkCache;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;
import net.minecraft.util.RandomSource;
import net.minecraft.world.BossEvent;
import net.minecraft.world.Clearable;
import net.minecraft.world.Container;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityReference;
import net.minecraft.world.entity.EntitySpawnReason;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.Mob;
import net.minecraft.world.entity.ai.village.poi.PoiTypes;
import net.minecraft.world.entity.animal.chicken.Chicken;
import net.minecraft.world.entity.decoration.ArmorStand;
import net.minecraft.world.entity.item.ItemEntity;
import net.minecraft.world.entity.monster.breeze.Breeze;
import net.minecraft.world.entity.projectile.Projectile;
import net.minecraft.world.entity.projectile.arrow.AbstractArrow;
import net.minecraft.world.entity.projectile.hurtingprojectile.LargeFireball;
import net.minecraft.world.entity.projectile.hurtingprojectile.SmallFireball;
import net.minecraft.world.entity.projectile.hurtingprojectile.windcharge.AbstractWindCharge;
import net.minecraft.world.entity.vehicle.boat.AbstractBoat;
import net.minecraft.world.entity.vehicle.minecart.AbstractMinecart;
import net.minecraft.world.entity.vehicle.minecart.AbstractMinecartContainer;
import net.minecraft.world.entity.vehicle.minecart.MinecartFurnace;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.component.ItemContainerContents;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.levelgen.Heightmap;
import net.minecraft.world.level.lighting.LightEngine;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.LiquidBlock;
import net.minecraft.world.level.block.ButtonBlock;
import net.minecraft.world.level.block.ComparatorBlock;
import net.minecraft.world.level.block.CopperBulbBlock;
import net.minecraft.world.level.block.DetectorRailBlock;
import net.minecraft.world.level.block.LeverBlock;
import net.minecraft.world.level.block.NoteBlock;
import net.minecraft.world.level.block.ObserverBlock;
import net.minecraft.world.level.block.PoweredRailBlock;
import net.minecraft.world.level.block.RedstoneLampBlock;
import net.minecraft.world.level.block.RedstoneTorchBlock;
import net.minecraft.world.level.block.RepeaterBlock;
import net.minecraft.world.level.block.TargetBlock;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.entity.ComparatorBlockEntity;
import net.minecraft.world.level.block.entity.CrafterBlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.chunk.LevelChunkSection;
import net.minecraft.world.level.gamerules.GameRules;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.level.material.FluidState;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.ticks.LevelChunkTicks;
import net.minecraft.world.ticks.ScheduledTick;
import net.minecraft.world.ticks.TickContainerAccess;

/**
 * One bound 3D world region simulated natively by Rust {@code mc-tick}
 * ({@code live-wire-plans}) + {@code mc-tick-jit} (Cranelift native JIT).
 *
 * <p>Boundary &amp; visual optimization stack:
 * <ul>
 *   <li><b>Chunk-section direct bind:</b> Skips empty 4,096-block air sections via
 *       {@code LevelChunkSection.hasOnlyAir()} and scans {@code chunk.getBlockEntities()}
 *       once per chunk (5–10× faster bind on 13M–25M cell worlds).</li>
 *   <li><b>Zero-copy DirectByteBuffer JNI + Rust dirty-page bitset:</b> O(dirty) delta
 *       drains (~5 µs even on 25M-cell worlds) in one allocation-free JNI call.</li>
 *   <li><b>Visual block-class filtering:</b> Skip flushing internal redstone dust,
 *       diodes, torches, or buried guts ({@code nodust}, {@code display}, {@code map})
 *       while keeping simulation 100% vanilla tick-exact, outer boundary faces live, and
 *       lossless catch-up on {@code /nucleation sync} or {@code unbind}.</li>
 *   <li><b>Async worker + time-budgeted chunk-cached flush:</b> High rates and warps run
 *       off-thread in ~2 ms slices; Java flushes directly to {@code LevelChunk}
 *       (preserving heightmaps for Minecraft maps, lighting, and batched client packets)
 *       within a configurable per-tick MSPT budget.</li>
 * </ul>
 */
public final class RegionEngine {
    public record StepStats(
            long ticksRun,
            int stopReason,
            int tier,
            long compiledCompiles,
            long jitCodeBytes,
            long elapsedNs,
            long totalTicks
    ) {
        public String modeName() {
            return switch (tier) {
                case 3 -> "Cached";
                case 2 -> "Turbo";
                case 1 -> "Fast";
                default -> "Live";
            };
        }

        public String tierName() {
            return modeName();
        }

        public String technicalTierName() {
            return switch (tier) {
                case 3 -> "Tier 3 · Transition Graph";
                case 2 -> "Tier 2 · Native JIT";
                case 1 -> "Tier 1 · Compiled Plan";
                default -> "Tier 0 · Dynamic";
            };
        }

        public String stopReasonName() {
            return switch (stopReason) {
                case 0 -> "Done";
                case 1 -> "Settled";
                case 2 -> "Paused (time limit)";
                case 3 -> "Stopped (loop guard)";
                case 4 -> "Unsupported block";
                default -> "Done";
            };
        }
    }

    /**
     * Interior flush flags: update clients, keep shape (no neighbor cascade),
     * suppress drops, and skip vanilla {@code onPlace} tick scheduling.
     * {@code LevelChunk.setBlockState} still updates heightmaps (so Minecraft
     * maps update natively!) and lighting.
     */
    private static final int FLUSH_FLAGS =
            Block.UPDATE_CLIENTS
                    | Block.UPDATE_KNOWN_SHAPE
                    | Block.UPDATE_SUPPRESS_DROPS
                    | Block.UPDATE_SKIP_ON_PLACE;

    private static final long INLINE_RATE_THRESHOLD = 8L;
    private static final long WORKER_SLICE_TARGET_NS = 2_000_000L;
    private static final int INITIAL_DIRECT_BUFFER_BYTES = 256 * 1024;
    public static final int DEFAULT_HISTORY_CAPACITY = 512;
    private static final Direction[] ALL_DIRECTIONS = Direction.values();

    private static final java.util.concurrent.atomic.AtomicInteger NEXT_REGION_ID =
            new java.util.concurrent.atomic.AtomicInteger(1);

    private final int regionId = NEXT_REGION_ID.getAndIncrement();
    private final String name;
    private final ResourceKey<Level> dimension;
    private volatile BoundingBox box;
    private volatile BoundingBox haloBox;
    private final int originX;
    private final int originY;
    private final int originZ;
    private final int initialSizeX;
    private final int initialSizeY;
    private final int initialSizeZ;
    private volatile int simMinX;
    private volatile int simMinY;
    private volatile int simMinZ;
    private volatile int simMaxX;
    private volatile int simMaxY;
    private volatile int simMaxZ;

    private record RemoteFrame(
            byte[] buffer,
            int blockPaletteBase,
            String[] addedBlockPalette,
            int itemPaletteBase,
            String[] addedItemPalette,
            int[] blockEvents,
            int[] movingBlocks,
            double[] entities,
            String[] exitedItems,
            String[] exitedArrows,
            String[] exitedCarts
    ) {
        /** Deltas and events accumulate; positions of entities and pistons only matter once. */
        RemoteFrame followedBy(RemoteFrame next) {
            return new RemoteFrame(
                    StepFrames.merge(buffer, next.buffer),
                    addedBlockPalette != null ? blockPaletteBase : next.blockPaletteBase,
                    StepFrames.concat(addedBlockPalette, next.addedBlockPalette),
                    addedItemPalette != null ? itemPaletteBase : next.itemPaletteBase,
                    StepFrames.concat(addedItemPalette, next.addedItemPalette),
                    StepFrames.concat(blockEvents, next.blockEvents),
                    next.movingBlocks,
                    next.entities != null ? next.entities : entities,
                    StepFrames.concat(exitedItems, next.exitedItems),
                    StepFrames.concat(exitedArrows, next.exitedArrows),
                    StepFrames.concat(exitedCarts, next.exitedCarts));
        }
    }

    private final ReentrantLock nativeLock = new ReentrantLock();
    private final Condition workerWake = nativeLock.newCondition();
    private final AtomicBoolean yieldRequested = new AtomicBoolean(false);
    private final AtomicLong pendingRemoteTicks = new AtomicLong(0L);
    private final java.util.concurrent.ConcurrentLinkedQueue<int[]> pendingRemoteUses =
            new java.util.concurrent.ConcurrentLinkedQueue<>();
    private final AtomicReference<RemoteFrame> readyRemoteFrame = new AtomicReference<>(null);
    private final AtomicBoolean needsRemoteRecovery = new AtomicBoolean(false);
    private ByteBuffer workerRemoteBuf = null;
    private int remoteKnownBlockPalLen = 0;
    private int remoteKnownItemPalLen = 0;
    private long remoteStepCounter = 0L;
    private volatile boolean closed = false;
    private Thread workerThread;

    private final RegionBackend backend;
    private long handle;
    private ByteBuffer directBuf = ByteBuffer.allocateDirect(INITIAL_DIRECT_BUFFER_BYTES)
            .order(ByteOrder.LITTLE_ENDIAN);
    private final List<String> paletteDescriptors = new ArrayList<>();
    private final List<BlockState> paletteCache = new ArrayList<>();
    private final Map<String, BlockState> knownBlockStates = new HashMap<>(256);
    private final List<ItemStack> itemPaletteCache = new ArrayList<>();

    private volatile double rate = 1.0;
    private double rateAccumulator = 0.0;
    private volatile boolean paused = false;
    private volatile boolean jitEnabled = true;
    private volatile boolean fastWire = false;
    private volatile boolean pulseStretch = false;
    private volatile boolean autocompile = true;
    private volatile boolean keepLoaded = false;
    private volatile boolean autoFollow = false;
    private static final int FOLLOW_MARGIN = 6;
    private static final int FOLLOW_STEP = 16;
    private volatile boolean hasCheckpoint = false;
    private volatile long checkpointTick = -1L;
    /** What Auto-Follow has taken over since the checkpoint. Guarded by {@link #nativeLock}. */
    private final FollowCheckpoint<BlockState> followCheckpoint = new FollowCheckpoint<>();
    /** Largest extent the engine has simulated; it grows with Auto-Follow and never shrinks. */
    private BoundingBox simulatedExtent;
    /** Requested and granted length of the current or last recording, in ticks. */
    private volatile int historyRequested = DEFAULT_HISTORY_CAPACITY;
    private volatile int historyCapacity = DEFAULT_HISTORY_CAPACITY;
    private volatile boolean cachedHistoryRecording = false;
    private volatile long cachedHistoryFrames = 0L;
    private volatile long cachedHistoryCursor = -1L;
    private volatile int flushInterval = 1;
    private volatile int visualSkipMask = NativeTickBridge.VISUAL_PRESET_ALL;
    /** Max ms spent flushing visual block deltas per server tick (0 = unlimited). */
    private volatile int flushBudgetMs = 12;
    private long serverTickCounter = 0;
    private long lastEntitySyncTick = -1L;
    private final int[] hudSparkline = new int[NucleationHudAssets.SCOPE_BAR_COUNT];
    private int hudSparkIdx = 0;
    private int hudSparkWindowDeltas = 0;

    // Batched external interior edits (always flushed immediately on every server tick).
    private final Map<BlockPos, BlockState> pendingInteriorEdits = new LinkedHashMap<>();
    // Silent interior mutations produced by region-scaled random ticks / precipitation
    // (synced into native mc-tick without triggering player edit notices or shader ripples).
    private final Map<BlockPos, BlockState> pendingSilentInteriorEdits = new LinkedHashMap<>();
    private final RandomTickScheduler randomTickScheduler = new RandomTickScheduler();
    // Batched external halo signal updates (silent; for slow rate < 1.0 regions, held until the
    // next sim tick with rising-edge latching so brief 20 TPS vanilla pulses are never dropped).
    private final Map<BlockPos, BlockState> pendingHaloEdits = new LinkedHashMap<>();
    private final Map<BlockPos, BlockState> deferredHaloFollowup = new LinkedHashMap<>();
    // Scratch lists for outgoing boundary notifications fired AFTER endFlush() (when isFlushing() == false).
    private final List<BlockPos> deferredBoundaryPositions = new ArrayList<>(32);
    private final List<BlockState> deferredBoundaryStates = new ArrayList<>(32);
    private final List<BlockPos> deferredComparatorPositions = new ArrayList<>(16);
    private final List<BlockPos> deferredHaloContainerPositions = new ArrayList<>(8);
    // Containers newly placed or externally edited inside the region whose items should sync on next tick.
    private final Map<BlockPos, Boolean> pendingContainerSyncs = new LinkedHashMap<>();
    private final Map<BlockPos, String> lastSyncedContainerDigest = new HashMap<>();
    private final Map<UUID, double[]> lastSyncedPlayerPose = new HashMap<>();
    private final Map<Integer, UUID> nativeEntityToUuid = new LinkedHashMap<>();
    private final Set<UUID> ownedEntityUuids = new HashSet<>();
    private final Map<BlockPos, Long> mirroredMovingPistons = new HashMap<>();
    private boolean recordingBlockEvents = false;
    private volatile boolean hasOwnedEntities = false;
    /** Marks the puppets that show the entities of an SNBT-managed region. */
    private static final String MIRROR_TAG = "nucleation_mirror";
    private String sourceSnbtPath = null;
    private int snbtDataVersion = 0;
    private SavedEntities finalEntities = null;
    private volatile boolean hasPlayerSensitiveBlocks = false;
    private int lastAnnouncedTier = -1;
    private boolean awaitingAutocompileNotice = false;

    // Hardware debugger auto-breakpoint state (single-shot trigger -> auto-pause + history scrub)
    private volatile boolean breakpointArmed = false;
    private volatile int breakpointChannel = 0;
    private volatile int breakpointMode = 0;
    private volatile int breakpointThreshold = 0;
    private volatile boolean lastProbeFrozen = false;

    // Visual UX: particle outline timer, shader field overlay, probe/scope overlay, map syncer, warp BossBar, and smart flush hint.
    private final RegionShaderOverlay shaderOverlay;
    private final ProbeScopeOverlay probeOverlay;
    private final PinnedHudOverlay pinnedHudOverlay;
    private final MapDisplaySyncer mapSyncer;
    private volatile int activeProbeCount = 0;
    private int outlineTicksRemaining = 0;
    private ServerBossEvent warpBossBar = null;
    private UUID warpInitiatorUuid = null;
    private int consecutiveOverBudgetFlushes = 0;
    private boolean flushHintShown = false;

    private String[] prefetchedExitedItems = null;
    private String[] prefetchedExitedArrows = null;
    private String[] prefetchedExitedCarts = null;
    private boolean hasPrefetchedExited = false;
    private boolean randomTickHasActiveSections = true;
    private long lastRandomTickEmptyScanTick = -100L;

    // Deferred block-delta overflow queue when a massive warp exceeds flushBudgetMs.
    private int[] overflowBlockDeltas = null;
    private int overflowCursor = 0;
    private int overflowCount = 0;
    // Chunks whose skylight propagation was skipped during high-rate / warp / remote-map fast-flush;
    // asynchronously re-lit via ThreadedLevelLightEngine when pausing, slowing down, or a player approaches.
    private final LongOpenHashSet deferredRelightChunks = new LongOpenHashSet(64);

    // Zero-allocation per-flush chunk metadata cache (cleared in finally after every flush so
    // no LevelChunk / ChunkHolder references are ever retained across server ticks).
    private static final class FlushChunkEntry {
        LevelChunk chunk;
        Heightmap hmMotionBlocking;
        Heightmap hmMotionBlockingNoLeaves;
        Heightmap hmOceanFloor;
        Heightmap hmWorldSurface;
        ChunkHolder holder;
        boolean holderRegistered;
        boolean markedUnsaved;
        boolean trackedByPlayer;
        boolean viewedByPlayer;

        void init(LevelChunk ch, boolean tracked, boolean viewed) {
            this.chunk = ch;
            this.hmMotionBlocking = ch.getOrCreateHeightmapUnprimed(Heightmap.Types.MOTION_BLOCKING);
            this.hmMotionBlockingNoLeaves = ch.getOrCreateHeightmapUnprimed(Heightmap.Types.MOTION_BLOCKING_NO_LEAVES);
            this.hmOceanFloor = ch.getOrCreateHeightmapUnprimed(Heightmap.Types.OCEAN_FLOOR);
            this.hmWorldSurface = ch.getOrCreateHeightmapUnprimed(Heightmap.Types.WORLD_SURFACE);
            this.holder = null;
            this.holderRegistered = false;
            this.markedUnsaved = false;
            this.trackedByPlayer = tracked;
            this.viewedByPlayer = viewed;
        }

        void clear() {
            this.chunk = null;
            this.hmMotionBlocking = null;
            this.hmMotionBlockingNoLeaves = null;
            this.hmOceanFloor = null;
            this.hmWorldSurface = null;
            this.holder = null;
            this.holderRegistered = false;
            this.markedUnsaved = false;
            this.trackedByPlayer = false;
            this.viewedByPlayer = false;
        }
    }

    private final Long2ObjectOpenHashMap<FlushChunkEntry> flushChunkCache =
            new Long2ObjectOpenHashMap<>(64);
    private final List<FlushChunkEntry> flushChunkPool = new ArrayList<>(64);
    private int flushChunkPoolUsed = 0;

    // Background stepping / warp state (guarded by nativeLock).
    private long queuedBgTicks = 0;
    private boolean activeWarp = false;
    private boolean warpStopOnQuiescent = false;
    private long warpRequestedTicks = 0;
    private long warpExecutedTicks = 0;
    private long warpStartNs = 0;
    private int warpStopReason = 0;
    private Consumer<String> warpCompletionCallback = null;
    private volatile String pendingWarpCompletionMessage = null;
    private long workerSliceTicks = 32;

    // Telemetry (volatile / updated on server thread).
    private static final int TPS_WINDOW = 20;
    private static final int ADV_WINDOW = 32;
    private final long[] sampleWallNs = new long[TPS_WINDOW];
    private final long[] sampleSimTicks = new long[TPS_WINDOW];
    private final long[] sampleFlushNs = new long[TPS_WINDOW];
    private final long[] sampleSimNs = new long[TPS_WINDOW];
    private final long[] advWallNs = new long[ADV_WINDOW];
    private final long[] advSimTicks = new long[ADV_WINDOW];
    private int advIdx = 0;
    private int advCount = 0;
    private long lastAdvTicks = -1L;
    private long lastAdvWallNs = 0L;
    private int sampleIdx = 0;
    private int sampleCount = 0;
    private volatile double actualTps = 0.0;
    private volatile double avgFlushMs = 0.0;
    private volatile double avgSimMs = 0.0;
    private volatile long lastQueuedBgTicks = 0L;
    private volatile StepStats lastStats = new StepStats(0, 0, 0, 0, 0, 0, 0);
    private volatile int lastBlockDeltas = 0;
    private volatile long lastFlushNs = 0;

    private RegionEngine(
            String name,
            ServerLevel level,
            BoundingBox box,
            RegionBackend backend,
            long handle,
            Map<String, BlockState> preseededStates
    ) {
        this.name = name;
        this.dimension = level.dimension();
        this.box = box;
        this.simulatedExtent = box;
        this.haloBox = box.inflatedBy(2);
        this.originX = box.minX();
        this.originY = box.minY();
        this.originZ = box.minZ();
        this.initialSizeX = box.getXSpan();
        this.initialSizeY = box.getYSpan();
        this.initialSizeZ = box.getZSpan();
        this.simMinX = 0;
        this.simMinY = 0;
        this.simMinZ = 0;
        this.simMaxX = this.initialSizeX - 1;
        this.simMaxY = this.initialSizeY - 1;
        this.simMaxZ = this.initialSizeZ - 1;
        this.backend = backend;
        this.handle = handle;
        if (preseededStates != null) {
            this.knownBlockStates.putAll(preseededStates);
        }
        this.shaderOverlay = new RegionShaderOverlay(box);
        this.probeOverlay = new ProbeScopeOverlay(box);
        this.pinnedHudOverlay = new PinnedHudOverlay(box);
        this.mapSyncer = new MapDisplaySyncer(box);
        this.mapSyncer.maybeRefreshMaps(level, 0L);
        NucleationConfig cfg = NucleationConfig.get();
        this.flushBudgetMs = cfg.defaultFlushBudgetMs;
        this.shaderOverlay.setStyle(cfg.defaultShaderStyleCode(), level);
        int defaultVis = cfg.defaultVisualSkipMask();
        if (defaultVis != NativeTickBridge.VISUAL_PRESET_ALL) {
            this.visualSkipMask = defaultVis;
            backend.nativeSetVisualSkipMask(handle, defaultVis);
        }
        syncPalettes(level, Integer.MAX_VALUE, Integer.MAX_VALUE);
    }

    public boolean isRemoteBackend() {
        return backend.isRemote();
    }

    public String getBackendDescription() {
        return backend.describe();
    }

    public long getLastBackendRttMicros() {
        return backend.getLastRttMicros();
    }

    public boolean consumeNeedsRemoteRecovery() {
        return needsRemoteRecovery.getAndSet(false);
    }

    public String getSourceSnbtPath() {
        return sourceSnbtPath;
    }

    public boolean isSnbtManaged() {
        return sourceSnbtPath != null;
    }

    /**
     * The entities an {@link #isSnbtManaged SNBT-managed} region had when it was unbound, for
     * {@link #restoreSnbtManaged}. Null for other regions, and if a remote worker was lost.
     */
    SavedEntities getFinalEntities() {
        return finalEntities;
    }

    /**
     * Load a lossless Vanilla Structure {@code .snbt} directly into native {@code mc-tick}
     * (preserving its exact original DataVersion, NaN minecarts, EggLayTime, creaking hearts,
     * and ticker order), flush all initial blocks/containers into {@code level}, and spawn
     * synced visual mirror entities.
     */
    public static RegionEngine loadFromSnbt(
            String name,
            ServerLevel level,
            BlockPos origin,
            String snbt,
            String snbtPath,
            Consumer<BoundingBox> beforeClearing
    ) {
        RegionBackend backend = NucleationWorkerManager.openDefaultBackend();
        try {
            return loadFromSnbt(name, level, origin, snbt, snbtPath, backend, beforeClearing);
        } catch (RuntimeException e) {
            backend.close();
            throw e;
        }
    }

    public static RegionEngine loadFromSnbt(
            String name,
            ServerLevel level,
            BlockPos origin,
            String snbt,
            String snbtPath,
            RegionBackend backend,
            Consumer<BoundingBox> beforeClearing
    ) {
        int ox = origin.getX();
        int oy = origin.getY();
        int oz = origin.getZ();
        long[] meta = backend.nativeCreateFromSnbt(snbt, ox, oy, oz);
        if (meta == null || meta.length < 5 || meta[0] == 0) {
            throw new IllegalStateException("Failed to create native engine from SNBT.");
        }
        long handle = meta[0];
        int sx = (int) meta[1];
        int sy = (int) meta[2];
        int sz = (int) meta[3];
        BoundingBox box = new BoundingBox(ox, oy, oz, ox + sx - 1, oy + sy - 1, oz + sz - 1);

        // The size is only known now, and from here on the area is erased.
        try {
            beforeClearing.accept(box);
        } catch (RuntimeException e) {
            backend.nativeDestroy(handle);
            throw e;
        }

        // Ensure chunks covering the region are loaded.
        for (int cx = box.minX() >> 4; cx <= box.maxX() >> 4; cx++) {
            for (int cz = box.minZ() >> 4; cz <= box.maxZ() >> 4; cz++) {
                level.getChunk(cx, cz);
            }
        }

        // Silently clear existing blocks (clearing container contents first so vanilla
        // preRemoveSideEffects never drops phantom ItemEntities!) and non-player entities.
        discardEntities(level, box);
        int silentFlags = Block.UPDATE_CLIENTS
                | Block.UPDATE_KNOWN_SHAPE
                | Block.UPDATE_SUPPRESS_DROPS
                | Block.UPDATE_SKIP_ON_PLACE;
        NucleationRegionManager.beginFlush();
        try {
            BlockPos.MutableBlockPos mp = new BlockPos.MutableBlockPos();
            for (int y = box.minY(); y <= box.maxY(); y++) {
                for (int z = box.minZ(); z <= box.maxZ(); z++) {
                    for (int x = box.minX(); x <= box.maxX(); x++) {
                        mp.set(x, y, z);
                        BlockState existingState = level.getBlockState(mp);
                        if (!existingState.isAir()) {
                            if (existingState.hasBlockEntity()) {
                                BlockEntity be = level.getBlockEntity(mp);
                                if (be instanceof Clearable clearable) {
                                    clearable.clearContent();
                                }
                            }
                            level.setBlock(mp, Blocks.AIR.defaultBlockState(), silentFlags);
                        }
                    }
                }
            }
        } finally {
            NucleationRegionManager.endFlush();
        }
        discardEntities(level, box);
        level.getBlockTicks().clearArea(box);
        level.clearBlockEvents(box);

        RegionEngine engine = new RegionEngine(name, level, box, backend, handle, null);
        engine.sourceSnbtPath = snbtPath;
        engine.snbtDataVersion = (int) meta[4];

        // Flush all initial blocks, comparators, and container inventories to ServerLevel.
        engine.nativeLock.lock();
        try {
            engine.drainIntoDirectBufferLocked(0L, false, true, true);
        } finally {
            engine.nativeLock.unlock();
        }
        engine.applyDirectBufferToLevel(level, true);
        // Clear any vanilla ticks or piston block events triggered while populating initial containers/blocks.
        level.getBlockTicks().clearArea(box);
        level.clearBlockEvents(box);
        engine.pendingInteriorEdits.clear();
        engine.pendingHaloEdits.clear();
        engine.deferredHaloFollowup.clear();
        engine.pendingContainerSyncs.clear();

        engine.spawnMirrorEntities(level);
        return engine;
    }

    private static void discardEntities(ServerLevel level, BoundingBox box) {
        AABB area = new AABB(box.minX() - 1, box.minY() - 1, box.minZ() - 1,
                box.maxX() + 2, box.maxY() + 2, box.maxZ() + 2);
        for (Entity e : level.getEntities((Entity) null, area, e -> !(e instanceof ServerPlayer))) {
            e.discard();
        }
    }

    /**
     * Continues an SNBT-managed region where it was unbound: blocks, containers and pending ticks
     * from the world, entities from {@code saved}. Loading the {@code .snbt} again would put the
     * contraption back to how it was first pasted.
     */
    static RegionEngine restoreSnbtManaged(
            String name, ServerLevel level, BoundingBox box, String snbtPath, SavedEntities saved,
            RegionBackend backend
    ) {
        RegionEngine engine = bind(name, level, box, backend, saved);
        engine.sourceSnbtPath = snbtPath;
        engine.snbtDataVersion = saved.dataVersion();
        engine.spawnMirrorEntities(level);
        return engine;
    }

    /** Spawns 1:1 visual mirror entities in topological order (vehicles before riders). */
    private void spawnMirrorEntities(ServerLevel level) {
        String[] specs = backend.nativeFetchEntitySpecs(handle);
        if (specs != null && specs.length > 0) {
            Map<Integer, Entity> spawnedByNativeId = new HashMap<>(specs.length * 2);
            for (String spec : specs) {
                if (spec == null || spec.isEmpty()) {
                    continue;
                }
                String[] parts = spec.split("\\|");
                if (parts.length < 7) {
                    continue;
                }
                try {
                    int nid = Integer.parseInt(parts[0]);
                    String kind = parts[1];
                    double lx = Double.parseDouble(parts[2]);
                    double ly = Double.parseDouble(parts[3]);
                    double lz = Double.parseDouble(parts[4]);
                    float yaw = Float.parseFloat(parts[5]);
                    int vehicleId = Integer.parseInt(parts[6]);

                    boolean isBaby = false;
                    String spawnKind = kind;
                    if ("minecraft:baby_zombified_piglin".equals(kind)) {
                        spawnKind = "minecraft:zombified_piglin";
                        isBaby = true;
                    }
                    EntityType<?> type = BuiltInRegistries.ENTITY_TYPE
                            .getOptional(Identifier.parse(spawnKind))
                            .orElse(null);
                    if (type == null) {
                        continue;
                    }
                    Entity ent = type.create(level, EntitySpawnReason.LOAD);
                    if (ent == null) {
                        continue;
                    }
                    ent.setPos(originX + lx, originY + ly, originZ + lz);
                    ent.setYRot(yaw);
                    ent.setNoGravity(true);
                    ent.setSilent(true);
                    ent.addTag(MIRROR_TAG);
                    if (ent instanceof Mob mob) {
                        mob.setNoAi(true);
                        if (isBaby) {
                            mob.setBaby(true);
                        }
                    }
                    level.addFreshEntity(ent);
                    spawnedByNativeId.put(nid, ent);
                    nativeEntityToUuid.put(nid, ent.getUUID());
                    ownedEntityUuids.add(ent.getUUID());
                    hasOwnedEntities = true;
                    if (vehicleId >= 0) {
                        Entity veh = spawnedByNativeId.get(vehicleId);
                        if (veh != null) {
                            ent.startRiding(veh, true, false);
                        }
                    }
                } catch (Exception ex) {
                    NucleationTickMod.LOGGER.warn(
                            "[nucleation-tick] Failed to spawn mirror entity '{}' in '{}': {}",
                            spec, name, ex.getMessage());
                }
            }
        }
    }

    public static RegionEngine bind(String name, ServerLevel level, BoundingBox box) {
        RegionBackend backend = NucleationWorkerManager.openDefaultBackend();
        try {
            return bind(name, level, box, backend);
        } catch (RuntimeException e) {
            backend.close();
            throw e;
        }
    }

    static void checkVolume(BoundingBox box) {
        long area = (long) box.getXSpan() * box.getZSpan();
        long maxVol = NucleationConfig.get().maxRegionVolume;
        if (box.getXSpan() <= 0 || box.getYSpan() <= 0 || box.getZSpan() <= 0
                || area > maxVol || area * box.getYSpan() > maxVol) {
            throw new IllegalArgumentException(
                    "Region of " + box.getXSpan() + "x" + box.getYSpan() + "x" + box.getZSpan()
                            + " must have between 1 and " + maxVol + " blocks.");
        }
    }

    public static RegionEngine bind(String name, ServerLevel level, BoundingBox box, RegionBackend backend) {
        return bind(name, level, box, backend, null);
    }

    /** @param saved entities to use instead of those in the world, or null */
    private static RegionEngine bind(
            String name, ServerLevel level, BoundingBox box, RegionBackend backend, SavedEntities saved) {
        int ox = box.minX();
        int oy = box.minY();
        int oz = box.minZ();
        int sx = box.getXSpan();
        int sy = box.getYSpan();
        int sz = box.getZSpan();
        checkVolume(box);

        // 1. Ultra-fast chunk-section snapshot of interior blocks + 1-block outer halo.
        //    Skips empty 16x16x16 air sections in 1 ns and scans chunk.getBlockEntities()
        //    once per chunk instead of querying level.getBlockEntity() per voxel!
        Map<BlockState, Integer> stateToPalette = new HashMap<>(256);
        Map<String, BlockState> descToState = new HashMap<>(256);
        List<String> palette = new ArrayList<>(256);
        stateToPalette.put(Blocks.AIR.defaultBlockState(), 0);
        descToState.put("minecraft:air", Blocks.AIR.defaultBlockState());
        palette.add("minecraft:air");

        IntBuffer blocks = new IntBuffer(4096);
        IntBuffer blockEntities = new IntBuffer(256);
        IntBuffer comparators = new IntBuffer(256);
        IntBuffer containerHeaders = new IntBuffer(256);
        Map<String, Integer> containerNameIds = new HashMap<>();
        List<String> containerNames = new ArrayList<>();
        IntBuffer containerSlots = new IntBuffer(512);
        Map<String, Integer> itemNameIds = new HashMap<>();
        List<String> itemNames = new ArrayList<>();
        IntBuffer pendingTicks = new IntBuffer(256);

        int haloMinX = ox - 2;
        int haloMaxX = ox + sx + 1;
        int haloMinY = oy - 2;
        int haloMaxY = oy + sy + 1;
        int haloMinZ = oz - 2;
        int haloMaxZ = oz + sz + 1;

        int minCx = haloMinX >> 4;
        int maxCx = haloMaxX >> 4;
        int minCz = haloMinZ >> 4;
        int maxCz = haloMaxZ >> 4;
        int worldMinY = level.getMinY();
        long gameTime = level.getGameTime();

        for (int cx = minCx; cx <= maxCx; cx++) {
            int chunkX0 = cx << 4;
            int xStart = Math.max(haloMinX, chunkX0);
            int xEnd = Math.min(haloMaxX, chunkX0 + 15);
            for (int cz = minCz; cz <= maxCz; cz++) {
                int chunkZ0 = cz << 4;
                int zStart = Math.max(haloMinZ, chunkZ0);
                int zEnd = Math.min(haloMaxZ, chunkZ0 + 15);

                LevelChunk chunk = level.getChunk(cx, cz);
                LevelChunkSection[] sections = chunk.getSections();
                for (int secIdx = 0; secIdx < sections.length; secIdx++) {
                    int secY0 = worldMinY + (secIdx << 4);
                    int secY1 = secY0 + 15;
                    if (secY1 < haloMinY || secY0 > haloMaxY) {
                        continue;
                    }
                    LevelChunkSection section = sections[secIdx];
                    if (section == null || section.hasOnlyAir()) {
                        continue;
                    }
                    int yStart = Math.max(haloMinY, secY0);
                    int yEnd = Math.min(haloMaxY, secY1);
                    for (int wy = yStart; wy <= yEnd; wy++) {
                        int syLocal = wy & 15;
                        int ly = wy - oy;
                        for (int wz = zStart; wz <= zEnd; wz++) {
                            int szLocal = wz & 15;
                            int lz = wz - oz;
                            for (int wx = xStart; wx <= xEnd; wx++) {
                                BlockState state = section.getBlockState(wx & 15, syLocal, szLocal);
                                if (!state.isAir()) {
                                    int pidx = stateToPalette.computeIfAbsent(state, s -> {
                                        int id = palette.size();
                                        String desc = BlockStateParser.serialize(s);
                                        palette.add(desc);
                                        descToState.put(desc, s);
                                        return id;
                                    });
                                    blocks.add4(wx - ox, ly, lz, pidx);
                                }
                            }
                        }
                    }
                }

                // Scan ONLY existing block entities in this chunk (zero empty-cell lookups!).
                // Include containers/comparators in the 2-block outer halo so interior
                // comparators can read vanilla chests/barrels/comparators outside the seam.
                for (Map.Entry<BlockPos, BlockEntity> entry : chunk.getBlockEntities().entrySet()) {
                    BlockPos pos = entry.getKey();
                    boolean inside = box.isInside(pos);
                    if (!inside && !haloBoxForBind(ox, oy, oz, sx, sy, sz, pos)) {
                        continue;
                    }
                    BlockEntity be = entry.getValue();
                    int lx = pos.getX() - ox;
                    int ly = pos.getY() - oy;
                    int lz = pos.getZ() - oz;
                    if (inside) {
                        blockEntities.add3(lx, ly, lz);
                    }

                    if (be instanceof ComparatorBlockEntity comp) {
                        int sig = comp.getOutputSignal();
                        if (sig != 0) {
                            comparators.add4(lx, ly, lz, sig);
                        }
                    }
                    if (be instanceof Container container) {
                        BlockState state = chunk.getBlockState(pos);
                        Identifier blockId = BuiltInRegistries.BLOCK.getKey(state.getBlock());
                        String blockName = blockId.toString();
                        int cnameIdx = containerNameIds.computeIfAbsent(blockName, k -> {
                            int id = containerNames.size();
                            containerNames.add(k);
                            return id;
                        });
                        int blockedMask = 0;
                        if (be instanceof CrafterBlockEntity crafter) {
                            for (int s = 0; s < 9; s++) {
                                if (crafter.isSlotDisabled(s)) {
                                    blockedMask |= (1 << s);
                                }
                            }
                        }
                        int stackCount = 0;
                        int size = container.getContainerSize();
                        for (int slot = 0; slot < size; slot++) {
                            ItemStack stack = container.getItem(slot);
                            if (!stack.isEmpty()) {
                                String itemId = encodeItemSpec(stack);
                                int itemIdx = itemNameIds.computeIfAbsent(itemId, k -> {
                                    int id = itemNames.size();
                                    itemNames.add(k);
                                    return id;
                                });
                                containerSlots.add3(slot, stack.getCount(), itemIdx);
                                stackCount++;
                            }
                        }
                        containerHeaders.add6(lx, ly, lz, cnameIdx, blockedMask, stackCount);
                    }
                }

                // Snapshot live pending scheduled block ticks inside the region.
                TickContainerAccess<Block> ticks = chunk.getBlockTicks();
                if (ticks instanceof LevelChunkTicks<Block> chunkTicks) {
                    chunkTicks.getAll().forEach((ScheduledTick<Block> t) -> {
                        BlockPos p = t.pos();
                        if (box.isInside(p)) {
                            long rem = Math.max(1L, t.triggerTick() - gameTime);
                            pendingTicks.add5(
                                    p.getX() - ox,
                                    p.getY() - oy,
                                    p.getZ() - oz,
                                    (int) Math.min(rem, Integer.MAX_VALUE),
                                    t.priority().getValue()
                            );
                        }
                    });
                }
            }
        }

        int dataVersion = SharedConstants.getCurrentVersion().dataVersion().version();
        // An SNBT-managed region keeps the physics of its file: that version's, at the origin.
        int[] originSizeDv = saved != null
                ? new int[]{0, 0, 0, sx, sy, sz, saved.dataVersion()}
                : new int[]{ox, oy, oz, sx, sy, sz, dataVersion};
        long handle = backend.nativeCreate(
                originSizeDv,
                palette.toArray(String[]::new),
                blocks.toArray(),
                blockEntities.toArray(),
                comparators.toArray(),
                containerHeaders.toArray(),
                containerNames.toArray(String[]::new),
                containerSlots.toArray(),
                itemNames.toArray(String[]::new),
                pendingTicks.toArray()
        );

        // 2. Snapshot supported entities inside the region (single query!).
        AABB aabb = new AABB(ox, oy, oz, ox + sx, oy + sy, oz + sz);
        boolean foundOwnedEntities = false;
        Map<Integer, UUID> trackedEntities = new LinkedHashMap<>();
        Set<UUID> ownedUuids = new HashSet<>();
        if (saved != null) {
            // What the world holds are the previous mirrors and the items handed back on unbinding.
            discardEntities(level, box);
            saved.addTo(backend, handle, ox, oy, oz, skipped -> NucleationTickMod.LOGGER.warn(
                    "[nucleation-tick] Could not restore an entity of region '{}': {}", name, skipped));
        }
        for (Entity ent : level.getEntities((Entity) null, aabb, e -> saved == null && !(e instanceof ServerPlayer))) {
            if (ent.removeTag(MIRROR_TAG)) {
                // Left by an SNBT-managed region that never shut down properly. It is real from here on.
                ent.setNoGravity(false);
                ent.setSilent(false);
            }
            if (ent instanceof AbstractArrow || ent instanceof AbstractWindCharge || ent instanceof Breeze) {
                foundOwnedEntities = true;
            }
            // Skip passengers here — they are attached to their parent vehicle below!
            if (ent.isPassenger()) {
                continue;
            }
            Vec3 p = ent.position();
            Vec3 v = ent.getDeltaMovement();
            double lx = p.x - ox;
            double ly = p.y - oy;
            double lz = p.z - oz;
            try {
                EntityLimits.requireSpeed(v.x, v.y, v.z);
                if (ent instanceof AbstractMinecart cart) {
                    String kind = BuiltInRegistries.ENTITY_TYPE.getKey(cart.getType()).toString();
                    int fuel = 0;
                    double pushX = 0.0;
                    double pushZ = 0.0;
                    if (cart instanceof MinecartFurnace fc) {
                        fuel = ((MinecartFurnaceAccessor) fc).nucleation$getFuel();
                        pushX = fc.push.x;
                        pushZ = fc.push.z;
                    }
                    IntBuffer scBuf = new IntBuffer(16);
                    List<String> cartItems = new ArrayList<>();
                    if (cart instanceof AbstractMinecartContainer cont) {
                        int csize = cont.getContainerSize();
                        for (int slot = 0; slot < csize; slot++) {
                            ItemStack st = cont.getItem(slot);
                            if (!st.isEmpty()) {
                                scBuf.add2(slot, st.getCount());
                                cartItems.add(encodeItemSpec(st));
                            }
                        }
                    }
                    List<String> passengerKinds = new ArrayList<>();
                    for (Entity rider : cart.getPassengers()) {
                        String rk = BuiltInRegistries.ENTITY_TYPE.getKey(rider.getType()).toString();
                        if ("minecraft:zombified_piglin".equals(rk)
                                && rider instanceof LivingEntity le && le.isBaby()) {
                            rk = "minecraft:baby_zombified_piglin";
                        }
                        passengerKinds.add(rk);
                    }
                    int nid = backend.nativeAddMinecart(
                            handle,
                            kind,
                            lx, ly, lz,
                            v.x, v.y, v.z,
                            cart.getYRot(),
                            cart.isNoGravity(),
                            cart.onGround(),
                            fuel, pushX, pushZ,
                            scBuf.toArray(),
                            cartItems.toArray(String[]::new),
                            passengerKinds.toArray(String[]::new)
                    );
                    if (nid >= 0) {
                        trackedEntities.put(nid, cart.getUUID());
                        ownedUuids.add(cart.getUUID());
                        for (Entity rider : cart.getPassengers()) {
                            ownedUuids.add(rider.getUUID());
                        }
                        foundOwnedEntities = true;
                    }
                } else if (ent instanceof ArmorStand stand) {
                    double vx = Math.abs(v.x) < 1e-4 ? 0.0 : v.x;
                    double vz = Math.abs(v.z) < 1e-4 ? 0.0 : v.z;
                    // Preserve vanilla resting gravity (-0.08 * 0.98f) so mc-tick
                    // activates real ballistic falling when support moves away!
                    double vy = (stand.onGround() && vx == 0.0 && vz == 0.0 && !stand.isNoGravity())
                            ? (-0.08 * (double) 0.98f)
                            : v.y;
                    int nid = backend.nativeAddTrackedBody(
                            handle,
                            "minecraft:armor_stand",
                            lx, ly, lz,
                            vx, vy, vz,
                            false
                    );
                    if (nid >= 0) {
                        trackedEntities.put(nid, stand.getUUID());
                        ownedUuids.add(stand.getUUID());
                        foundOwnedEntities = true;
                    }
                } else if (ent instanceof LargeFireball) {
                    int nid = backend.nativeAddTrackedBody(
                            handle,
                            "minecraft:fireball",
                            lx, ly, lz,
                            0.0, 0.0, 0.0,
                            false
                    );
                    if (nid >= 0) {
                        trackedEntities.put(nid, ent.getUUID());
                        ownedUuids.add(ent.getUUID());
                        foundOwnedEntities = true;
                    }
                } else if (ent instanceof SmallFireball) {
                    int nid = backend.nativeAddTrackedBody(
                            handle,
                            "minecraft:small_fireball",
                            lx, ly, lz,
                            0.0, 0.0, 0.0,
                            false
                    );
                    if (nid >= 0) {
                        trackedEntities.put(nid, ent.getUUID());
                        ownedUuids.add(ent.getUUID());
                        foundOwnedEntities = true;
                    }
                } else if (ent instanceof AbstractArrow arrow) {
                    AbstractArrowAccessor acc = (AbstractArrowAccessor) arrow;
                    UUID ownerUuid = extractProjectileOwnerUuid(arrow);
                    int[] u = ownerUuid != null ? uuidToInts(ownerUuid) : new int[4];
                    BlockState lastState = acc.nucleation$getLastState();
                    String inBlock = lastState != null ? BlockStateParser.serialize(lastState) : "";
                    backend.nativeAddArrow(
                            handle,
                            lx, ly, lz,
                            v.x, v.y, v.z,
                            ownerUuid != null, u[0], u[1], u[2], u[3],
                            acc.nucleation$isInGround(),
                            inBlock,
                            acc.nucleation$getLife(),
                            arrow.pickup != null ? arrow.pickup.ordinal() : 0,
                            acc.nucleation$getBaseDamage(),
                            true
                    );
                } else if (ent instanceof AbstractWindCharge wc) {
                    UUID ownerUuid = extractProjectileOwnerUuid(wc);
                    int[] u = ownerUuid != null ? uuidToInts(ownerUuid) : new int[4];
                    String kind = BuiltInRegistries.ENTITY_TYPE.getKey(ent.getType()).toString();
                    backend.nativeAddWindCharge(
                            handle,
                            kind,
                            lx, ly, lz,
                            v.x, v.y, v.z,
                            wc.accelerationPower,
                            ownerUuid != null, u[0], u[1], u[2], u[3]
                    );
                } else if (ent instanceof AbstractBoat) {
                    String kind = BuiltInRegistries.ENTITY_TYPE.getKey(ent.getType()).toString();
                    List<String> passengerKinds = new ArrayList<>();
                    for (Entity rider : ent.getPassengers()) {
                        passengerKinds.add(BuiltInRegistries.ENTITY_TYPE.getKey(rider.getType()).toString());
                    }
                    double vx = Math.abs(v.x) < 1e-4 ? 0.0 : v.x;
                    double vy = (ent.onGround() || Math.abs(v.y) < 0.08) ? 0.0 : v.y;
                    double vz = Math.abs(v.z) < 1e-4 ? 0.0 : v.z;
                    backend.nativeAddBodyWithPassengers(
                            handle,
                            kind,
                            lx, ly, lz,
                            vx, vy, vz,
                            false,
                            passengerKinds.toArray(String[]::new)
                    );
                } else if (ent instanceof Breeze breeze) {
                    double vx = v.x;
                    double vy = v.y;
                    double vz = v.z;
                    boolean restingGravity = Math.abs(vx) < 1e-4 && Math.abs(vz) < 1e-4
                            && (breeze.onGround() || breeze.isNoAi() || Math.abs(vy + 0.0784) < 0.01);
                    if (restingGravity) {
                        vx = 0.0;
                        vy = 0.0;
                        vz = 0.0;
                    }
                    backend.nativeAddBody(
                            handle,
                            "minecraft:breeze",
                            lx, ly, lz,
                            vx, vy, vz,
                            false
                    );
                } else if (ent instanceof Chicken chicken) {
                    int nid = backend.nativeAddConfinedMob(
                            handle, "minecraft:chicken", lx, ly, lz, chicken.eggTime);
                    if (nid >= 0) {
                        trackedEntities.put(nid, chicken.getUUID());
                        ownedUuids.add(chicken.getUUID());
                        foundOwnedEntities = true;
                    }
                } else if ("minecraft:armadillo".equals(
                        BuiltInRegistries.ENTITY_TYPE.getKey(ent.getType()).toString())) {
                    int nid = backend.nativeAddConfinedMob(
                            handle, "minecraft:armadillo", lx, ly, lz, -1);
                    if (nid >= 0) {
                        trackedEntities.put(nid, ent.getUUID());
                        ownedUuids.add(ent.getUUID());
                        foundOwnedEntities = true;
                    }
                } else if (ent instanceof ItemEntity itemEnt) {
                    ItemStack stack = itemEnt.getItem();
                    if (!stack.isEmpty()) {
                        String itemId = BuiltInRegistries.ITEM.getKey(stack.getItem()).toString();
                        backend.nativeAddItem(
                                handle,
                                itemId,
                                stack.getCount(),
                                lx, ly, lz,
                                v.x, v.y, v.z,
                                0,
                                itemEnt.getAge(),
                                itemEnt.onGround()
                        );
                    }
                }
            } catch (RuntimeException ex) {
                NucleationTickMod.LOGGER.warn(
                        "[nucleation-tick] Skipped unsupported entity {} in region '{}': {}",
                        BuiltInRegistries.ENTITY_TYPE.getKey(ent.getType()), name, ex.getMessage());
            }
        }

        // Clear vanilla scheduled ticks inside the bound region now that native owns them.
        level.getBlockTicks().clearArea(box);
        RegionEngine engine = new RegionEngine(name, level, box, backend, handle, descToState);
        engine.hasOwnedEntities = foundOwnedEntities;
        engine.nativeEntityToUuid.putAll(trackedEntities);
        engine.ownedEntityUuids.addAll(ownedUuids);
        for (String desc : palette) {
            if (isPlayerSensitiveBlockDesc(desc)) {
                engine.hasPlayerSensitiveBlocks = true;
                break;
            }
        }
        return engine;
    }

    private static boolean isPlayerSensitiveBlockDesc(String desc) {
        return desc.contains("pressure_plate")
                || desc.contains("tripwire")
                || desc.contains("sculk_sensor")
                || desc.contains("detector_rail");
    }

    public int getRegionId() {
        return regionId;
    }

    public String getName() {
        return name;
    }

    public ResourceKey<Level> getDimension() {
        return dimension;
    }

    public BoundingBox getBox() {
        return box;
    }

    public boolean contains(BlockPos pos) {
        return box.isInside(pos);
    }

    public boolean containsColumn(int blockX, int blockZ) {
        return blockX >= box.minX() && blockX <= box.maxX()
                && blockZ >= box.minZ() && blockZ <= box.maxZ();
    }

    public boolean containsWithHalo(BlockPos pos) {
        return haloBox.isInside(pos);
    }

    public boolean ownsEntity(UUID uuid) {
        return !ownedEntityUuids.isEmpty() && ownedEntityUuids.contains(uuid);
    }

    public double getRate() {
        return rate;
    }

    public void setRate(double rate) {
        double clamped = Double.isFinite(rate) ? Math.max(0.0, Math.min(100_000.0, rate)) : 1.0;
        this.rate = clamped;
        this.rateAccumulator = 0.0;
        resetTpsWindow();
        if (this.rate > INLINE_RATE_THRESHOLD) {
            ensureWorkerStarted();
        }
        NucleationClientSync.markDirty();
    }

    private void resetTpsWindow() {
        this.sampleIdx = 0;
        this.sampleCount = 0;
        this.advIdx = 0;
        this.advCount = 0;
        this.lastAdvTicks = -1L;
        this.lastAdvWallNs = 0L;
        this.actualTps = 0.0;
    }

    private void recordTpsSample() {
        long nowNs = System.nanoTime();
        long curTicks = lastStats.totalTicks();
        long flushNs = lastFlushNs;
        long simNs = lastStats.elapsedNs();

        int slot = sampleIdx;
        sampleWallNs[slot] = nowNs;
        sampleSimTicks[slot] = curTicks;
        sampleFlushNs[slot] = flushNs;
        sampleSimNs[slot] = simNs;
        sampleIdx = (slot + 1) % TPS_WINDOW;
        if (sampleCount < TPS_WINDOW) {
            sampleCount++;
        }

        // Arrival-aligned TPS meter: record samples ONLY when curTicks actually advances.
        // Eliminates sawtooth quantization jitter (e.g. 13 <-> 27 TPS around 20 TPS) caused
        // by discrete remote-worker RTT batches or slow-motion (<20 TPS) tick intervals.
        if (lastAdvTicks < 0L || curTicks < lastAdvTicks) {
            advIdx = 0;
            advCount = 1;
            advWallNs[0] = nowNs;
            advSimTicks[0] = curTicks;
            lastAdvTicks = curTicks;
            lastAdvWallNs = nowNs;
        } else if (curTicks > lastAdvTicks) {
            advIdx = (advIdx + 1) % ADV_WINDOW;
            advWallNs[advIdx] = nowNs;
            advSimTicks[advIdx] = curTicks;
            if (advCount < ADV_WINDOW) {
                advCount++;
            }
            lastAdvTicks = curTicks;
            lastAdvWallNs = nowNs;

            if (advCount >= 2) {
                // Span up to ~2.5s of actual tick arrivals so WAN RTT batches average smoothly
                long windowNs = backend.isRemote() ? 2_500_000_000L : 1_500_000_000L;
                int oldest = advIdx;
                for (int i = 1; i < advCount; i++) {
                    int cand = (advIdx - i + ADV_WINDOW) % ADV_WINDOW;
                    oldest = cand;
                    if (nowNs - advWallNs[cand] >= windowNs) {
                        break;
                    }
                }
                double dtSec = (nowNs - advWallNs[oldest]) / 1e9;
                long dTicks = Math.max(0L, curTicks - advSimTicks[oldest]);
                if (dtSec > 0.02) {
                    double rawTps = dTicks / dtSec;
                    this.actualTps = (this.actualTps <= 0.0)
                            ? rawTps
                            : (this.actualTps * 0.55 + rawTps * 0.45);
                }
            }
        } else if (!paused && advCount >= 2) {
            // Only decay TPS if no tick advance arrived within the expected arrival grace window
            double rttSec = backend.isRemote() ? Math.max(0.1, backend.getLastRttMicros() / 1e6) : 0.0;
            double target = Math.max(0.1, getTargetTps());
            double graceSec = Math.max(1.0, Math.max(3.0 * rttSec, 2.0 / target));
            if ((nowNs - lastAdvWallNs) / 1e9 > graceSec) {
                int oldest = (advIdx - advCount + 1 + ADV_WINDOW) % ADV_WINDOW;
                double dtSec = (nowNs - advWallNs[oldest]) / 1e9;
                long dTicks = Math.max(0L, curTicks - advSimTicks[oldest]);
                this.actualTps = dtSec > 0.02 ? (dTicks / dtSec) : 0.0;
            }
        }
        long sumFlush = 0L;
        long sumSim = 0L;
        for (int i = 0; i < sampleCount; i++) {
            int idx = (sampleIdx - 1 - i + TPS_WINDOW) % TPS_WINDOW;
            sumFlush += sampleFlushNs[idx];
            sumSim += sampleSimNs[idx];
        }
        this.avgFlushMs = (sumFlush / (double) sampleCount) / 1e6;
        this.avgSimMs = (sumSim / (double) sampleCount) / 1e6;

        // Push one oscilloscope bar sample every 4 ticks (5 Hz) for the live Cockpit HUD.
        hudSparkWindowDeltas += Math.max(0, lastBlockDeltas);
        if ((serverTickCounter & 3L) == 0L && !paused) {
            double pct = getHoldUpPct();
            int level;
            int state;
            if (hasTpsMeasurement() && pct < 70.0) {
                level = Math.max(1, (int) Math.round(pct / 10.0));
                state = 3; // red lag
            } else if (hasTpsMeasurement() && pct < 92.0) {
                level = Math.max(2, (int) Math.round(pct / 10.0));
                state = 2; // amber warn
            } else if (hudSparkWindowDeltas > 0) {
                // Logarithmic activity meter: 1 block -> lvl 4, 10 -> lvl 7, 100+ -> lvl 10
                level = Math.max(3, Math.min(10, 3 + (int) Math.round(Math.log10(hudSparkWindowDeltas + 1.0) * 3.4)));
                state = rate < 1.0 ? 4 : 1; // cyan slow-mo or bright emerald active
            } else {
                // Calm heartbeat baseline when region is holding 100% and currently quiet
                level = ((serverTickCounter >> 2) & 3L) == 0L ? 2 : 1;
                state = 0; // calm idle
            }
            hudSparkline[hudSparkIdx] = (state << 8) | level;
            hudSparkIdx = (hudSparkIdx + 1) % hudSparkline.length;
            hudSparkWindowDeltas = 0;
        }
    }

    /** Copies the last 12 oscilloscope bars (oldest -> newest) into {@code out}. */
    public void copyHudSparkline(int[] out) {
        int n = Math.min(out.length, hudSparkline.length);
        int start = hudSparkIdx;
        for (int i = 0; i < n; i++) {
            out[i] = hudSparkline[(start + i) % hudSparkline.length];
        }
    }

    public double getTargetTps() {
        return paused ? 0.0 : rate * 20.0;
    }

    public double getActualTps() {
        return actualTps;
    }

    public boolean hasTpsMeasurement() {
        return sampleCount >= 6;
    }

    public double getHoldUpPct() {
        double target = getTargetTps();
        if (paused || target <= 0.0) {
            return 100.0;
        }
        if (sampleCount < 6) {
            return 100.0;
        }
        return Math.max(0.0, Math.min(100.0, (actualTps / target) * 100.0));
    }

    public double getAvgFlushMs() {
        return avgFlushMs;
    }

    public double getAvgSimMs() {
        return avgSimMs;
    }

    public long getQueuedBgTicks() {
        return lastQueuedBgTicks;
    }

    public String getBottleneckLabel() {
        if (getPendingOverflowBlocks() > 0) {
            return "flush queue";
        }
        if (!paused && hasTpsMeasurement() && getHoldUpPct() < 90.0) {
            if (avgFlushMs >= 3.0 && avgFlushMs >= avgSimMs) {
                return "flush-bound";
            }
            return "sim-bound";
        }
        return "holding";
    }

    public int getOverlappingMapCount() {
        return mapSyncer.getOverlappingMapCount();
    }

    public List<Integer> getOverlappingMapIds() {
        return mapSyncer.getOverlappingMapIds();
    }

    public int getLastMapPixelsUpdated() {
        return mapSyncer.getLastPixelsUpdated();
    }

    public long getLastMapSyncNs() {
        return mapSyncer.getLastSyncNs();
    }

    public int forceSyncMaps(ServerLevel level) {
        return mapSyncer.forceSyncRegionMaps(level);
    }

    public static String formatTps(double tps) {
        if (tps >= 1_000_000.0) {
            return String.format(Locale.ROOT, "%.2fM", tps / 1_000_000.0);
        }
        if (tps >= 10_000.0) {
            return String.format(Locale.ROOT, "%.1fk", tps / 1_000.0);
        }
        if (tps >= 1_000.0) {
            return String.format(Locale.ROOT, "%.2fk", tps / 1_000.0);
        }
        if (tps >= 20.0 || Math.abs(tps - Math.rint(tps)) < 0.05) {
            return String.format(Locale.ROOT, "%.0f", tps);
        }
        return String.format(Locale.ROOT, "%.1f", tps);
    }

    public static ChatFormatting holdUpColor(double pct) {
        if (pct >= 95.0) return ChatFormatting.GREEN;
        if (pct >= 65.0) return ChatFormatting.YELLOW;
        return ChatFormatting.RED;
    }

    public static String formatHoldUpBar(double pct) {
        int filled = (int) Math.round(Math.max(0.0, Math.min(100.0, pct)) / 20.0);
        StringBuilder sb = new StringBuilder(5);
        for (int i = 0; i < 5; i++) {
            sb.append(i < filled ? '█' : '░');
        }
        return sb.toString();
    }

    public static String formatRate(double rate) {
        if (rate <= 0.0) {
            return "0×";
        }
        double rounded = Math.rint(rate);
        if (Math.abs(rate - rounded) < 1e-6) {
            return String.format(Locale.ROOT, "%d×", (long) rounded);
        }
        String s = String.format(Locale.ROOT, "%.3f", rate);
        int end = s.length();
        while (end > 0 && s.charAt(end - 1) == '0') end--;
        if (end > 0 && s.charAt(end - 1) == '.') end--;
        return s.substring(0, end) + "×";
    }

    public int getFlushInterval() {
        return flushInterval;
    }

    public void setFlushInterval(int interval) {
        this.flushInterval = Math.max(1, interval);
    }

    public int getFlushBudgetMs() {
        return flushBudgetMs;
    }

    public void setFlushBudgetMs(int budgetMs) {
        this.flushBudgetMs = Math.max(0, budgetMs);
    }

    public int getVisualSkipMask() {
        return visualSkipMask;
    }

    public String describeVisualModeFriendly() {
        return switch (describeVisualMode()) {
            case "all" -> "All";
            case "nodust" -> "No Dust";
            case "display" -> "Displays";
            case "map" -> "Maps Only";
            default -> describeVisualMode();
        };
    }

    public String describeVisualMode() {
        int m = visualSkipMask;
        if (m == NativeTickBridge.VISUAL_PRESET_ALL) {
            return "all";
        }
        if (m == NativeTickBridge.VISUAL_PRESET_NODUST) {
            return "nodust";
        }
        if (m == NativeTickBridge.VISUAL_PRESET_DISPLAY) {
            return "display";
        }
        if (m == NativeTickBridge.VISUAL_PRESET_MAP) {
            return "map";
        }
        List<String> parts = new ArrayList<>();
        if ((m & NativeTickBridge.VISUAL_SKIP_WIRE) != 0) parts.add("wire");
        if ((m & NativeTickBridge.VISUAL_SKIP_DIODES) != 0) parts.add("diodes");
        if ((m & NativeTickBridge.VISUAL_SKIP_TORCHES) != 0) parts.add("torches");
        if ((m & NativeTickBridge.VISUAL_SKIP_INTERNAL) != 0) parts.add("internal");
        if ((m & NativeTickBridge.VISUAL_MAP_ONLY) != 0) parts.add("maponly");
        return "skip:" + String.join("+", parts);
    }

    public void setVisualSkipMask(int mask) {
        this.visualSkipMask = mask;
        withNativeLock(() -> {
            if (handle != 0) {
                backend.nativeSetVisualSkipMask(handle, mask);
            }
        });
    }

    /** Force-flush every deferred visual block, comparator, and inventory delta immediately. */
    public int forceSync(ServerLevel level) {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                return 0;
            }
            flushPendingEditsLocked();
            drainIntoDirectBufferLocked(0L, false, true, true);
        } finally {
            nativeLock.unlock();
        }
        applyDirectBufferToLevel(level, true);
        drainDeferredRelights(level, Integer.MAX_VALUE);
        if (mapSyncer.hasOverlappingMaps()) {
            mapSyncer.forceSyncRegionMaps(level);
        }
        return lastBlockDeltas;
    }

    public boolean isPaused() {
        return paused;
    }

    public void setPaused(boolean paused) {
        this.paused = paused;
        if (!paused && !breakpointArmed && lastProbeFrozen) {
            this.lastProbeFrozen = false;
            syncBreakpointToOverlay();
        }
        resetTpsWindow();
        NucleationClientSync.markDirty();
    }

    public boolean isJitEnabled() {
        return jitEnabled;
    }

    public void setJitEnabled(boolean enabled) {
        this.jitEnabled = enabled;
        withNativeLock(() -> {
            if (handle != 0) {
                backend.nativeSetJitEnabled(handle, enabled);
            }
        });
    }

    public boolean isFastWire() {
        return fastWire;
    }

    public void setFastWire(boolean enabled) {
        this.fastWire = enabled;
        withNativeLock(() -> {
            if (handle != 0) {
                backend.nativeSetFastWire(handle, enabled);
            }
        });
    }

    public boolean isPulseStretch() {
        return pulseStretch;
    }

    public void setPulseStretch(boolean enabled) {
        this.pulseStretch = enabled;
        withNativeLock(() -> {
            if (handle != 0) {
                backend.nativeSetPulseStretch(handle, enabled);
            }
        });
    }

    /** Inject an item entity (e.g. handed off from an adjacent region) directly into native physics. */
    public void injectNativeItem(
            String itemId,
            int count,
            double wx, double wy, double wz,
            double vx, double vy, double vz,
            int pickupDelay,
            int age,
            boolean onGround
    ) {
        withNativeLock(() -> {
            if (handle != 0) {
                backend.nativeAddItem(
                        handle,
                        itemId,
                        count,
                        wx - originX,
                        wy - originY,
                        wz - originZ,
                        vx, vy, vz,
                        pickupDelay,
                        age,
                        onGround
                );
            }
        });
        lastEntitySyncTick = -1L;
    }

    /** Inject an airborne arrow directly from an adjacent region's exit handoff. */
    public void injectNativeArrow(
            double wx, double wy, double wz,
            double vx, double vy, double vz,
            boolean hasOwner, int u0, int u1, int u2, int u3,
            int pickup, double damage
    ) {
        withNativeLock(() -> {
            if (handle != 0) {
                backend.nativeAddArrow(
                        handle,
                        wx - originX,
                        wy - originY,
                        wz - originZ,
                        vx, vy, vz,
                        hasOwner, u0, u1, u2, u3,
                        false,
                        "",
                        0,
                        pickup,
                        damage,
                        true
                );
            }
        });
        lastEntitySyncTick = -1L;
    }

    /** Seamlessly adopt an incoming vanilla ItemEntity, AbstractMinecart, or airborne AbstractArrow crossing into this region. */
    public boolean adoptIncomingEntity(ServerLevel level, Entity ent) {
        if (closed || handle == 0 || ent == null || !ent.isAlive()) {
            return false;
        }
        Vec3 pos = ent.position();
        Vec3 v = ent.getDeltaMovement();
        double lx = pos.x - originX;
        double ly = pos.y - originY;
        double lz = pos.z - originZ;
        if (ent instanceof ItemEntity itemEnt) {
            ItemStack stack = itemEnt.getItem();
            if (stack.isEmpty()) {
                return false;
            }
            String itemId = BuiltInRegistries.ITEM.getKey(stack.getItem()).toString();
            withNativeLock(() -> {
                if (handle != 0) {
                    backend.nativeAddItem(
                            handle,
                            itemId,
                            stack.getCount(),
                            lx, ly, lz,
                            v.x, v.y, v.z,
                            0,
                            itemEnt.getAge(),
                            itemEnt.onGround()
                    );
                }
            });
            lastEntitySyncTick = -1L;
            itemEnt.discard();
            return true;
        }
        if (ent instanceof AbstractArrow arrow) {
            AbstractArrowAccessor acc = (AbstractArrowAccessor) arrow;
            if (acc.nucleation$isInGround()) {
                return false;
            }
            UUID ownerUuid = extractProjectileOwnerUuid(arrow);
            int[] u = ownerUuid != null ? uuidToInts(ownerUuid) : new int[4];
            int pickupOrd = arrow.pickup != null ? arrow.pickup.ordinal() : 0;
            double dmg = acc.nucleation$getBaseDamage();
            withNativeLock(() -> {
                if (handle != 0) {
                    backend.nativeAddArrow(
                            handle,
                            lx, ly, lz,
                            v.x, v.y, v.z,
                            ownerUuid != null, u[0], u[1], u[2], u[3],
                            false,
                            "",
                            0,
                            pickupOrd,
                            dmg,
                            true
                    );
                }
            });
            lastEntitySyncTick = -1L;
            arrow.discard();
            return true;
        }
        if (ent instanceof AbstractMinecart cart) {
            String kind = BuiltInRegistries.ENTITY_TYPE.getKey(cart.getType()).toString();
            List<Integer> scBuf = new ArrayList<>();
            List<String> cartItems = new ArrayList<>();
            if (cart instanceof AbstractMinecartContainer cont) {
                for (int s = 0; s < cont.getContainerSize(); s++) {
                    ItemStack st = cont.getItem(s);
                    if (!st.isEmpty()) {
                        scBuf.add(s);
                        scBuf.add(st.getCount());
                        cartItems.add(BuiltInRegistries.ITEM.getKey(st.getItem()).toString());
                    }
                }
            }
            List<String> passengerKinds = new ArrayList<>();
            for (Entity rider : cart.getPassengers()) {
                passengerKinds.add(BuiltInRegistries.ENTITY_TYPE.getKey(rider.getType()).toString());
            }
            final int fFuel = (cart instanceof MinecartFurnace fc) ? ((MinecartFurnaceAccessor) fc).nucleation$getFuel() : 0;
            final double fPushX = (cart instanceof MinecartFurnace fc) ? fc.push.x : 0.0;
            final double fPushZ = (cart instanceof MinecartFurnace fc) ? fc.push.z : 0.0;
            int[] scArr = new int[scBuf.size()];
            for (int k = 0; k < scBuf.size(); k++) {
                scArr[k] = scBuf.get(k);
            }
            double vx = Math.abs(v.x) < 1e-6 ? 0.0 : v.x;
            double vy = (cart.onGround() || Math.abs(v.y) < 0.08) ? 0.0 : v.y;
            double vz = Math.abs(v.z) < 1e-6 ? 0.0 : v.z;
            final int[] nidOut = new int[] { -1 };
            withNativeLock(() -> {
                if (handle != 0) {
                    nidOut[0] = backend.nativeAddMinecart(
                            handle,
                            kind,
                            lx, ly, lz,
                            vx, vy, vz,
                            cart.getYRot(),
                            cart.isNoGravity(),
                            cart.onGround(),
                            fFuel, fPushX, fPushZ,
                            scArr,
                            cartItems.toArray(String[]::new),
                            passengerKinds.toArray(String[]::new)
                    );
                }
            });
            if (nidOut[0] >= 0) {
                nativeEntityToUuid.put(nidOut[0], cart.getUUID());
                ownedEntityUuids.add(cart.getUUID());
                for (Entity rider : cart.getPassengers()) {
                    ownedEntityUuids.add(rider.getUUID());
                }
                hasOwnedEntities = true;
                lastEntitySyncTick = -1L;
                return true;
            }
        }
        return false;
    }

    public boolean isAutocompileEnabled() {
        return autocompile;
    }

    public void setAutocompile(boolean enabled) {
        this.autocompile = enabled;
        withNativeLock(() -> {
            if (handle != 0) {
                backend.nativeSetAutocompile(handle, enabled);
            }
        });
    }

    public boolean isKeepLoaded() {
        return keepLoaded;
    }

    public boolean isAutoFollow() {
        return autoFollow;
    }

    public void setAutoFollow(boolean enabled) {
        this.autoFollow = enabled;
    }

    public void setKeepLoaded(ServerLevel level, boolean keep) {
        if (this.keepLoaded == keep) {
            return;
        }
        this.keepLoaded = keep;
        if (level != null) {
            applyChunkForceLoad(level, keep);
        }
    }

    private void applyChunkForceLoad(ServerLevel level, boolean forced) {
        int minCx = box.minX() >> 4;
        int maxCx = box.maxX() >> 4;
        int minCz = box.minZ() >> 4;
        int maxCz = box.maxZ() >> 4;
        for (int cx = minCx; cx <= maxCx; cx++) {
            for (int cz = minCz; cz <= maxCz; cz++) {
                level.setChunkForced(cx, cz, forced);
            }
        }
    }

    public boolean hasCheckpoint() {
        return hasCheckpoint;
    }

    public long getCheckpointTick() {
        return checkpointTick;
    }

    public long saveCheckpoint() {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                return -1L;
            }
            flushPendingEditsLocked();
            long saved = backend.nativeSaveCheckpoint(handle);
            this.hasCheckpoint = saved >= 0;
            this.checkpointTick = saved;
            if (hasCheckpoint) {
                followCheckpoint.saved(simBounds());
            }
            shaderOverlay.triggerEditRipple();
            return saved;
        } finally {
            nativeLock.unlock();
        }
    }

    public long rewindCheckpoint(ServerLevel level) {
        yieldRequested.set(true);
        nativeLock.lock();
        long restored;
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                throw new IllegalStateException("Region is closed.");
            }
            if (!hasCheckpoint) {
                throw new IllegalStateException("There is no checkpoint to go back to.");
            }
            pendingInteriorEdits.clear();
            pendingHaloEdits.clear();
            deferredHaloFollowup.clear();
            activeWarp = false;
            queuedBgTicks = 0;
            clearWarpBossBar();
            if (followCheckpoint.hasMoved(simBounds())) {
                restored = rewindMovedRegionLocked(level);
            } else {
                restored = backend.nativeRestoreCheckpoint(handle);
            }
            overflowBlockDeltas = null;
            overflowCursor = 0;
            overflowCount = 0;
            refreshCachedHistoryInfoLocked();
            drainIntoDirectBufferLocked(0L, false, true, true);
        } finally {
            nativeLock.unlock();
        }
        applyDirectBufferToLevel(level, true);
        resyncHaloFromLevel(level);
        shaderOverlay.triggerEditRipple();
        return restored;
    }

    private FollowCheckpoint.Bounds simBounds() {
        return new FollowCheckpoint.Bounds(simMinX, simMinY, simMinZ, simMaxX, simMaxY, simMaxZ);
    }

    /** Restores a checkpoint that Auto-Follow has moved away from, without harming the world. */
    private long rewindMovedRegionLocked(ServerLevel level) {
        // Blocks still on their way to the world would otherwise land outside the region.
        pendingRemoteTicks.set(0L);
        pendingRemoteUses.clear();
        if (overflowCursor < overflowCount) {
            flushOverflowBlockDeltas(level, Long.MAX_VALUE);
        }
        forceSync(level);
        BoundingBox oldBox = this.box;
        FollowCheckpoint.Restored restored;
        NucleationRegionManager.beginFlush();
        try {
            restored = followCheckpoint.restore(backend, handle, simBounds(), new LevelHost(level));
        } catch (IllegalStateException e) {
            hasCheckpoint = false;
            checkpointTick = -1L;
            throw e;
        } finally {
            NucleationRegionManager.endFlush();
        }
        applyBoundsLocked(level, oldBox, restored.bounds());
        restartHistoryLocked();
        return restored.tick();
    }

    /**
     * Forgets recorded ticks, and keeps recording if it was on. Needed whenever the region has
     * moved: stepping back past the move would delete the terrain it has taken over since.
     */
    private void restartHistoryLocked() {
        if (!cachedHistoryRecording && cachedHistoryFrames <= 0L) {
            return;
        }
        backend.nativeClearHistory(handle);
        if (cachedHistoryRecording) {
            applyHistoryRecordingLocked(true, historyRequested);
        }
        refreshCachedHistoryInfoLocked();
    }

    private void applyHistoryRecordingLocked(boolean enabled, int capacity) {
        NucleationConfig cfg = NucleationConfig.get();
        historyRequested = capacity;
        historyCapacity = HistoryLimits.capacity(
                capacity, simulatedExtent.getXSpan(), simulatedExtent.getYSpan(), simulatedExtent.getZSpan(),
                cfg.historyMaxFrames, cfg.historyMaxMemoryMb);
        backend.nativeSetHistoryRecording(handle, enabled, historyCapacity);
    }

    /** The most ticks the current recording holds, after the limits in the config. */
    public int getHistoryCapacity() {
        return historyCapacity;
    }

    /** The world around this region, in its local coordinates. Never notifies the region. */
    private final class LevelHost implements FollowCheckpoint.Host<BlockState> {
        private final ServerLevel level;

        LevelHost(ServerLevel level) {
            this.level = level;
        }

        private BlockPos at(int x, int y, int z) {
            return new BlockPos(originX + x, originY + y, originZ + z);
        }

        @Override
        public BlockState get(int x, int y, int z) {
            return level.getBlockState(at(x, y, z));
        }

        @Override
        public void set(int x, int y, int z, BlockState state) {
            BlockPos pos = at(x, y, z);
            if (level.getBlockEntity(pos) instanceof Clearable container) {
                container.clearContent(); // Or its items would drop.
            }
            level.setBlock(pos, state, FLUSH_FLAGS);
        }

        @Override
        public BlockState air() {
            return Blocks.AIR.defaultBlockState();
        }

        @Override
        public boolean isReplaceable(BlockState state) {
            return state.isAir() || state.getBlock() instanceof LiquidBlock;
        }

        @Override
        public String describe(BlockState state) {
            return BlockStateParser.serialize(state);
        }

        @Override
        public void forEachBlock(FollowCheckpoint.Bounds b, FollowCheckpoint.Visitor<BlockState> visitor) {
            forEachHostBlock(level, b.minX(), b.minY(), b.minZ(), b.maxX(), b.maxY(), b.maxZ(), visitor);
        }
    }

    /** Returns the ticks that will be kept, which the limits in the config may reduce. */
    public int setHistoryRecording(boolean enabled, int capacity) {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                return 0;
            }
            flushPendingEditsLocked();
            applyHistoryRecordingLocked(enabled, capacity);
            refreshCachedHistoryInfoLocked();
            return historyCapacity;
        } finally {
            nativeLock.unlock();
        }
    }

    public void clearHistory() {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle != 0) {
                backend.nativeClearHistory(handle);
                refreshCachedHistoryInfoLocked();
            }
        } finally {
            nativeLock.unlock();
        }
    }

    private void refreshCachedHistoryInfoLocked() {
        if (handle == 0) {
            cachedHistoryRecording = false;
            cachedHistoryFrames = 0L;
            cachedHistoryCursor = -1L;
            return;
        }
        long[] info = backend.nativeGetHistoryInfo(handle);
        if (info != null && info.length >= 3) {
            cachedHistoryRecording = info[0] != 0L;
            cachedHistoryFrames = info[1];
            cachedHistoryCursor = info[2];
        }
    }

    public boolean isCachedHistoryRecording() {
        return cachedHistoryRecording;
    }

    public long getCachedHistoryFrames() {
        return cachedHistoryFrames;
    }

    public long getCachedHistoryCursor() {
        return cachedHistoryCursor;
    }

    /** Returns {@code [recording?1:0, frameCount, cursorIdx, firstSimTick, lastSimTick]}. */
    public long[] getHistoryInfo() {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                return new long[]{0L, 0L, -1L, -1L, -1L};
            }
            long[] info = backend.nativeGetHistoryInfo(handle);
            if (info == null || info.length < 5) {
                return new long[]{0L, 0L, -1L, -1L, -1L};
            }
            cachedHistoryRecording = info[0] != 0L;
            cachedHistoryFrames = info[1];
            cachedHistoryCursor = info[2];
            return info;
        } finally {
            nativeLock.unlock();
        }
    }

    public boolean isHistoryRecording() {
        return getHistoryInfo()[0] != 0L;
    }

    /**
     * Pause this region, scrub tick history to {@code target} (relative delta if {@code relative},
     * else 0-based frame index), and flush all reverted blocks/containers/entities immediately.
     *
     * @return restored simulation tick, or {@code -1} if unavailable or out of range
     */
    public long scrubHistory(ServerLevel level, long target, boolean relative) {
        long extraStepped = 0L;
        yieldRequested.set(true);
        nativeLock.lock();
        long restored;
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                return -1L;
            }
            pendingInteriorEdits.clear();
            pendingHaloEdits.clear();
            deferredHaloFollowup.clear();
            activeWarp = false;
            queuedBgTicks = 0;
            clearWarpBossBar();

            if (relative && target > 0L) {
                long[] info = backend.nativeGetHistoryInfo(handle);
                long frameCount = (info != null && info.length >= 3) ? info[1] : 0L;
                long cursor = (info != null && info.length >= 3) ? info[2] : -1L;
                if (frameCount <= 0L) {
                    // No recorded tape yet — advance simulation directly while staying paused!
                    this.paused = true;
                    resetTpsWindow();
                    flushPendingEditsLocked();
                    syncPlayersLocked(level);
                    drainIntoDirectBufferLocked(target, false, true, false);
                    extraStepped = Math.max(1L, directBuf.getLong(0));
                    refreshCachedHistoryInfoLocked();
                    restored = directBuf.getLong(48);
                } else {
                    long availFwd = Math.max(0L, (frameCount - 1L) - cursor);
                    if (availFwd > 0L) {
                        long scrubDelta = Math.min(target, availFwd);
                        restored = backend.nativeScrubHistory(handle, scrubDelta, true);
                        if (restored < 0L) {
                            return -1L;
                        }
                    } else {
                        restored = lastStats.totalTicks();
                    }
                    long extra = target - availFwd;
                    this.paused = true;
                    resetTpsWindow();
                    overflowBlockDeltas = null;
                    overflowCursor = 0;
                    overflowCount = 0;
                    if (extra > 0L) {
                        // Past end of recorded history: seamlessly step forward & keep recording!
                        syncPlayersLocked(level);
                        drainIntoDirectBufferLocked(extra, false, true, availFwd > 0L);
                        extraStepped = Math.max(1L, directBuf.getLong(0));
                        restored = directBuf.getLong(48);
                    } else {
                        drainIntoDirectBufferLocked(0L, false, true, true);
                    }
                    refreshCachedHistoryInfoLocked();
                }
            } else {
                restored = backend.nativeScrubHistory(handle, target, relative);
                if (restored < 0L) {
                    return -1L;
                }
                this.paused = true;
                resetTpsWindow();
                overflowBlockDeltas = null;
                overflowCursor = 0;
                overflowCount = 0;
                refreshCachedHistoryInfoLocked();
                drainIntoDirectBufferLocked(0L, false, true, true);
            }
        } finally {
            nativeLock.unlock();
        }
        applyDirectBufferToLevel(level, extraStepped == 0L);
        if (extraStepped > 0L) {
            NucleationClientSync.sendRegionBeat(level, this, (int) Math.min(Integer.MAX_VALUE, extraStepped), true);
        }
        refreshProbeOverlay(level);
        shaderOverlay.triggerEditRipple();
        return restored;
    }

    private static boolean haloBoxForBind(int ox, int oy, int oz, int sx, int sy, int sz, BlockPos pos) {
        int x = pos.getX(), y = pos.getY(), z = pos.getZ();
        return x >= ox - 2 && x <= ox + sx + 1
                && y >= oy - 2 && y <= oy + sy + 1
                && z >= oz - 2 && z <= oz + sz + 1;
    }

    /** Re-sync the 2-block outer vanilla halo into native state after a checkpoint rewind. */
    private void resyncHaloFromLevel(ServerLevel level) {
        if (handle == 0 || level == null) {
            return;
        }
        BlockPos.MutableBlockPos mp = new BlockPos.MutableBlockPos();
        BoundingBox b = this.box;
        int minX = b.minX() - 2, maxX = b.maxX() + 2;
        int minY = Math.max(level.getMinY(), b.minY() - 2);
        int maxY = Math.min(level.getMaxY(), b.maxY() + 2);
        int minZ = b.minZ() - 2, maxZ = b.maxZ() + 2;
        for (int wy = minY; wy <= maxY; wy++) {
            for (int wz = minZ; wz <= maxZ; wz++) {
                for (int wx = minX; wx <= maxX; wx++) {
                    if (wx >= b.minX() && wx <= b.maxX()
                            && wy >= b.minY() && wy <= b.maxY()
                            && wz >= b.minZ() && wz <= b.maxZ()) {
                        continue;
                    }
                    mp.set(wx, wy, wz);
                    BlockState st = level.getBlockState(mp);
                    pendingHaloEdits.put(mp.immutable(), st);
                    if (st.hasBlockEntity()) {
                        pendingContainerSyncs.putIfAbsent(mp.immutable(), Boolean.FALSE);
                    }
                }
            }
        }
    }

    public StepStats stepWhilePaused(ServerLevel level, long ticks) {
        this.paused = true;
        return stepAndFlushInline(level, ticks, false);
    }

    public void showOutline(int seconds) {
        this.outlineTicksRemaining = Math.max(this.outlineTicksRemaining, Math.max(1, seconds) * 20);
    }

    public boolean isOutlineActive() {
        return outlineTicksRemaining > 0;
    }

    public int getShaderStyle() {
        return shaderOverlay.getStyle();
    }

    public String getShaderStyleName() {
        return shaderOverlay.getStyleName();
    }

    public void setShaderStyle(ServerLevel level, int style) {
        shaderOverlay.setStyle(style, level);
        boolean track = shaderOverlay.isVoxelOverlayActive();
        withNativeLock(() -> {
            if (handle != 0) {
                backend.nativeSetActivityTracking(handle, track);
            }
        });
        if (track && level != null) {
            refreshActivityVoxels(level);
        }
    }

    private void refreshActivityVoxels(ServerLevel level) {
        if (backend.isRemote() || !shaderOverlay.isVoxelOverlayActive() || handle == 0) {
            return;
        }
        if (!shaderOverlay.hasPotentialVoxelViewers(level)) {
            return;
        }
        if (rate > 1 && (serverTickCounter & 1) == 1) {
            return;
        }
        int mode = shaderOverlay.getActivityMode();
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle != 0) {
                packedOut[0] = backend.nativeFetchActivityVoxels(
                        handle, mode, RegionShaderOverlay.MAX_ACTIVITY_VOXELS);
            }
        });
        shaderOverlay.updateActivityVoxels(level, packedOut[0]);
    }

    public boolean isShaderActivityEnabled() {
        return shaderOverlay.isActivityHighlightEnabled();
    }

    public void setShaderActivityEnabled(ServerLevel level, boolean enabled) {
        shaderOverlay.setActivityHighlightEnabled(enabled, level);
    }

    public boolean isWarpActive() {
        return activeWarp;
    }

    public long getWarpExecutedTicks() {
        return warpExecutedTicks;
    }

    public long getWarpRequestedTicks() {
        return warpRequestedTicks;
    }

    public long getWarpStartNs() {
        return warpStartNs;
    }

    public List<ProbeScopeOverlay.ProbeReading> getLiveProbeReadings(int max) {
        return probeOverlay.getLiveReadings(max);
    }

    // ---- 3D Surface & World-Space Pinned Glass HUDs ----

    public PinnedHudOverlay.SavedPin pinHudSurface(
            ServerLevel level, ServerPlayer player, Direction explicitFace, float scaleOverride
    ) {
        return pinHudSurface(level, player, explicitFace, scaleOverride, "cockpit");
    }

    public PinnedHudOverlay.SavedPin pinHudSurface(
            ServerLevel level, ServerPlayer player, Direction explicitFace, float scaleOverride, String preset
    ) {
        PinnedHudOverlay.SavedPin pin = pinnedHudOverlay.pinToSurface(level, player, explicitFace, scaleOverride, preset);
        pinnedHudOverlay.forceTick(level, this);
        return pin;
    }

    public PinnedHudOverlay.SavedPin pinHudWorld(
            ServerLevel level, ServerPlayer player, float scaleOverride
    ) {
        return pinHudWorld(level, player, scaleOverride, "cockpit");
    }

    public PinnedHudOverlay.SavedPin pinHudWorld(
            ServerLevel level, ServerPlayer player, float scaleOverride, String preset
    ) {
        PinnedHudOverlay.SavedPin pin = pinnedHudOverlay.pinInWorld(level, player, scaleOverride, preset);
        pinnedHudOverlay.forceTick(level, this);
        return pin;
    }

    public int setPinnedHudScale(ServerLevel level, float scale) {
        int n = pinnedHudOverlay.setScale(level, scale);
        if (n > 0 && level != null) {
            pinnedHudOverlay.forceTick(level, this);
        }
        return n;
    }

    public int setPinnedHudPreset(ServerLevel level, String preset) {
        int n = pinnedHudOverlay.setPreset(preset);
        if (n > 0 && level != null) {
            pinnedHudOverlay.forceTick(level, this);
        }
        return n;
    }

    public int setPinnedHudWidget(ServerLevel level, int widgetBit, Boolean explicit) {
        int n = pinnedHudOverlay.setWidget(widgetBit, explicit);
        if (n > 0 && level != null) {
            pinnedHudOverlay.forceTick(level, this);
        }
        return n;
    }

    public int getPinnedHudEffectiveMask() {
        return pinnedHudOverlay.getFirstEffectiveMask();
    }

    public int clearPinnedHuds(ServerLevel level) {
        return pinnedHudOverlay.clearAll(level);
    }

    public int getPinnedHudCount() {
        return pinnedHudOverlay.getPinCount();
    }

    public List<PinnedHudOverlay.SavedPin> exportPinnedHuds() {
        return pinnedHudOverlay.exportSavedPins();
    }

    public void restorePinnedHuds(ServerLevel level, List<PinnedHudOverlay.SavedPin> saved) {
        pinnedHudOverlay.restoreSavedPins(level, saved);
    }

    public StepStats getLastStats() {
        return lastStats;
    }

    public int getLastBlockDeltas() {
        return lastBlockDeltas;
    }

    public long getLastFlushNs() {
        return lastFlushNs;
    }

    public int getPendingOverflowBlocks() {
        return overflowCount - overflowCursor;
    }

    public long getVolume() {
        BoundingBox b = this.box;
        return (long) b.getXSpan() * b.getYSpan() * b.getZSpan();
    }

    public String getRefusal() {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            return handle != 0 ? backend.nativeGetRefusal(handle) : null;
        } finally {
            nativeLock.unlock();
        }
    }

    public void startAsyncWarp(long ticks, boolean stopOnQuiescent, UUID initiatorUuid, Consumer<String> onComplete) {
        ensureWorkerStarted();
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            flushPendingEditsLocked();
            if (recordingBlockEvents && handle != 0) {
                recordingBlockEvents = false;
                backend.nativeSetRecordBlockEvents(handle, false);
            }
            this.activeWarp = true;
            this.warpStopOnQuiescent = stopOnQuiescent;
            this.warpRequestedTicks = ticks;
            this.warpExecutedTicks = 0;
            this.warpStartNs = System.nanoTime();
            this.warpStopReason = 0;
            this.warpInitiatorUuid = initiatorUuid;
            this.warpCompletionCallback = onComplete;
            this.pendingWarpCompletionMessage = null;
            this.queuedBgTicks = 0;
            workerWake.signal();
            NucleationClientSync.markDirty();
        } finally {
            nativeLock.unlock();
        }
    }

    public boolean cancelWarp() {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (!activeWarp) {
                return false;
            }
            activeWarp = false;
            warpCompletionCallback = null;
            pendingWarpCompletionMessage = null;
            clearWarpBossBar();
            NucleationClientSync.markDirty();
            return true;
        } finally {
            nativeLock.unlock();
        }
    }

    private void clearWarpBossBar() {
        if (warpBossBar != null) {
            warpBossBar.removeAllPlayers();
            warpBossBar.setVisible(false);
            warpBossBar = null;
        }
        warpInitiatorUuid = null;
    }

    private void updateWarpBossBar(ServerLevel level) {
        if (!activeWarp) {
            clearWarpBossBar();
            return;
        }
        long req = Math.max(1L, warpRequestedTicks);
        long done = Math.min(req, warpExecutedTicks);
        float progress = Math.max(0.0f, Math.min(1.0f, (float) done / (float) req));
        long elapsedNs = Math.max(1L, System.nanoTime() - warpStartNs);
        double tps = done * 1e9 / elapsedNs;
        StepStats st = lastStats;
        BossEvent.BossBarColor color = switch (st.tier()) {
            case 3 -> BossEvent.BossBarColor.GREEN;
            case 2 -> BossEvent.BossBarColor.BLUE;
            case 1 -> BossEvent.BossBarColor.PURPLE;
            default -> BossEvent.BossBarColor.YELLOW;
        };
        Component title = Component.literal(String.format(
                Locale.ROOT,
                "⚡ %s  •  Warping %.0f%% (%,d / %,d ticks)  •  %s  •  %,.0f TPS",
                name, progress * 100.0f, done, req, st.modeName(), tps
        ));
        if (warpBossBar == null) {
            warpBossBar = new ServerBossEvent(
                    UUID.randomUUID(),
                    title,
                    color,
                    BossEvent.BossBarOverlay.PROGRESS
            );
        } else {
            warpBossBar.setName(title);
            warpBossBar.setColor(color);
        }
        warpBossBar.setProgress(progress);
        warpBossBar.setVisible(true);

        for (ServerPlayer player : level.players()) {
            boolean show = !NucleationHudManager.hasBossHud(player.getUUID())
                    && ((warpInitiatorUuid != null && warpInitiatorUuid.equals(player.getUUID()))
                            || box.inflatedBy(48).isInside(player.blockPosition())
                            || NucleationRegionManager.isHudEnabled(player.getUUID()));
            if (show) {
                warpBossBar.addPlayer(player);
            } else {
                warpBossBar.removePlayer(player);
            }
        }
    }

    private void tickOutlineParticles(ServerLevel level) {
        if (outlineTicksRemaining <= 0) {
            return;
        }
        outlineTicksRemaining--;
        if ((outlineTicksRemaining & 3) != 0) {
            return;
        }
        int rgb = switch (lastStats.tier()) {
            case 3 -> 0x33FF99; // TransitionGraph: emerald mint
            case 2 -> 0x22EEFF; // CraneliftJIT: electric cyan
            case 1 -> 0xBB55FF; // LiveCompiled: vivid violet
            default -> 0xFFAA22; // Dynamic: warm amber
        };
        DustParticleOptions dust = new DustParticleOptions(rgb, 1.35f);
        double x0 = box.minX();
        double y0 = box.minY();
        double z0 = box.minZ();
        double x1 = box.maxX() + 1.0;
        double y1 = box.maxY() + 1.0;
        double z1 = box.maxZ() + 1.0;
        double stepX = Math.max(0.75, (x1 - x0) / 40.0);
        double stepY = Math.max(0.75, (y1 - y0) / 40.0);
        double stepZ = Math.max(0.75, (z1 - z0) / 40.0);

        for (ServerPlayer p : level.players()) {
            if (!box.inflatedBy(128).isInside(p.blockPosition())) {
                continue;
            }
            for (double x = x0; x <= x1 + 0.01; x += stepX) {
                level.sendParticles(p, dust, true, false, x, y0, z0, 1, 0, 0, 0, 0);
                level.sendParticles(p, dust, true, false, x, y0, z1, 1, 0, 0, 0, 0);
                level.sendParticles(p, dust, true, false, x, y1, z0, 1, 0, 0, 0, 0);
                level.sendParticles(p, dust, true, false, x, y1, z1, 1, 0, 0, 0, 0);
            }
            for (double y = y0 + stepY; y < y1 - 0.01; y += stepY) {
                level.sendParticles(p, dust, true, false, x0, y, z0, 1, 0, 0, 0, 0);
                level.sendParticles(p, dust, true, false, x1, y, z0, 1, 0, 0, 0, 0);
                level.sendParticles(p, dust, true, false, x0, y, z1, 1, 0, 0, 0, 0);
                level.sendParticles(p, dust, true, false, x1, y, z1, 1, 0, 0, 0, 0);
            }
            for (double z = z0 + stepZ; z < z1 - 0.01; z += stepZ) {
                level.sendParticles(p, dust, true, false, x0, y0, z, 1, 0, 0, 0, 0);
                level.sendParticles(p, dust, true, false, x1, y0, z, 1, 0, 0, 0, 0);
                level.sendParticles(p, dust, true, false, x0, y1, z, 1, 0, 0, 0, 0);
                level.sendParticles(p, dust, true, false, x1, y1, z, 1, 0, 0, 0, 0);
            }
        }
    }

    public Component formatActionBarHud() {
        return NucleationHudManager.formatActionBar(this);
    }

    private void checkFlushBudgetHint(ServerLevel level) {
        if (flushHintShown
                || visualSkipMask != NativeTickBridge.VISUAL_PRESET_ALL
                || flushBudgetMs <= 0
                || rate <= 1) {
            consecutiveOverBudgetFlushes = 0;
            return;
        }
        if (lastFlushNs >= flushBudgetMs * 900_000L || overflowCursor < overflowCount) {
            consecutiveOverBudgetFlushes++;
            if (consecutiveOverBudgetFlushes >= 20) {
                flushHintShown = true;
                Component hint = Component.literal("[Nucleation] ")
                        .withStyle(ChatFormatting.GOLD)
                        .append(Component.literal("Visual block updates on '" + name
                                + "' are heavy — hide internal redstone animations for smoother FPS: ")
                                .withStyle(ChatFormatting.YELLOW))
                        .append(Component.literal("[Hide Redstone Dust]")
                                .withStyle(s -> s.withColor(ChatFormatting.AQUA)
                                        .withBold(true)
                                        .withClickEvent(new ClickEvent.RunCommand("/nuc visual nodust " + name))
                                        .withHoverEvent(new HoverEvent.ShowText(
                                                Component.literal("Hide dust color updates while keeping simulation 100% vanilla-exact")))))
                        .append(Component.literal(" "))
                        .append(Component.literal("[Displays Only]")
                                .withStyle(s -> s.withColor(ChatFormatting.LIGHT_PURPLE)
                                        .withBold(true)
                                        .withClickEvent(new ClickEvent.RunCommand("/nuc visual display " + name))
                                        .withHoverEvent(new HoverEvent.ShowText(
                                                Component.literal("Show only lamps, outputs, and map changes")))));
                for (ServerPlayer p : level.players()) {
                    if (box.inflatedBy(96).isInside(p.blockPosition())) {
                        p.sendSystemMessage(hint);
                    }
                }
            }
        } else {
            consecutiveOverBudgetFlushes = 0;
        }
    }

    private void sendNearbyActionBar(ServerLevel level, Component message) {
        BoundingBox notifyBox = box.inflatedBy(48);
        for (ServerPlayer p : level.players()) {
            if (notifyBox.isInside(p.blockPosition())) {
                p.sendOverlayMessage(message);
            }
        }
    }

    public void onServerTick(ServerLevel level) {
        if (closed || handle == 0) {
            return;
        }
        serverTickCounter++;
        mapSyncer.maybeRefreshMaps(level, serverTickCounter);
        if (mapSyncer.hasOverlappingMaps()) {
            mapSyncer.syncNewPlayers(level);
        }
        if (!activeWarp && !deferredRelightChunks.isEmpty()) {
            boolean visualMapOnly = (visualSkipMask & NativeTickBridge.VISUAL_MAP_ONLY) != 0;
            if (paused || (!visualMapOnly && rate <= 2.0)) {
                drainDeferredRelights(level, 8, false);
            } else if (visualMapOnly && (serverTickCounter % 10L) == 0L && !level.players().isEmpty()) {
                drainDeferredRelights(level, 8, true);
            }
        }
        tickOutlineParticles(level);
        shaderOverlay.tick(level, lastStats.tier(), activeWarp, paused, rate < 1.0 && rate > 0.0, isBreakpointHit(), lastBlockDeltas);
        pinnedHudOverlay.tick(level, this);
        refreshActivityVoxels(level);
        updateWarpBossBar(level);

        // Flush interior player/WorldEdit edits immediately on every server tick.
        // For slow (<20 TPS) running regions, keep halo bus updates latched until
        // the region actually steps a sim tick so brief 20 TPS vanilla pulses are never dropped!
        boolean flushHaloNow = paused || rate >= 1.0;
        int syncedInteriorEdits = 0;
        if (!pendingInteriorEdits.isEmpty()
                || !pendingSilentInteriorEdits.isEmpty()
                || (flushHaloNow && !pendingHaloEdits.isEmpty())) {
            yieldRequested.set(true);
            nativeLock.lock();
            try {
                yieldRequested.set(false);
                if (handle != 0) {
                    syncedInteriorEdits = flushPendingEditsLocked(flushHaloNow);
                }
            } finally {
                nativeLock.unlock();
            }
        }
        if (!pendingContainerSyncs.isEmpty()) {
            Map<BlockPos, Boolean> toSync = new LinkedHashMap<>(pendingContainerSyncs);
            pendingContainerSyncs.clear();
            for (Map.Entry<BlockPos, Boolean> entry : toSync.entrySet()) {
                syncContainerFromLevel(level, entry.getKey(), entry.getValue());
            }
        }
        if (syncedInteriorEdits > 0) {
            randomTickHasActiveSections = true;
            shaderOverlay.triggerEditRipple();
            awaitingAutocompileNotice = autocompile;
            String suffix = autocompile ? " (optimizing...)" : "";
            sendNearbyActionBar(
                    level,
                    Component.literal("⚡ ").withStyle(ChatFormatting.GOLD)
                            .append(Component.literal(name).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                            .append(Component.literal(String.format(
                                    Locale.ROOT, "  •  Synced %d edit%s%s",
                                    syncedInteriorEdits, syncedInteriorEdits == 1 ? "" : "s", suffix
                            )).withStyle(ChatFormatting.YELLOW))
            );
        }

        // Notify nearby builders once debounced auto-optimize promotes to Fast / Turbo.
        int curTier = lastStats.tier();
        if (awaitingAutocompileNotice && curTier > 0 && curTier != lastAnnouncedTier) {
            awaitingAutocompileNotice = false;
            ChatFormatting tierColor = switch (curTier) {
                case 3 -> ChatFormatting.GREEN;
                case 2 -> ChatFormatting.AQUA;
                default -> ChatFormatting.LIGHT_PURPLE;
            };
            sendNearbyActionBar(
                    level,
                    Component.literal("⚡ ").withStyle(tierColor)
                            .append(Component.literal(name).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                            .append(Component.literal("  •  Ready (").withStyle(ChatFormatting.GRAY))
                            .append(Component.literal(lastStats.modeName()).withStyle(tierColor, ChatFormatting.BOLD))
                            .append(Component.literal(")").withStyle(ChatFormatting.GRAY))
            );
        }
        lastAnnouncedTier = curTier;

        // Drain any overflow visual block deltas carried over from a previous huge warp.
        if (overflowCursor < overflowCount) {
            long budgetEnd = flushBudgetMs > 0
                    ? System.nanoTime() + flushBudgetMs * 1_000_000L
                    : Long.MAX_VALUE;
            flushOverflowBlockDeltas(level, budgetEnd);
            if (overflowCursor < overflowCount) {
                // Keep the background simulation worker fed while draining visual overflow
                // so extreme-TPS runs never stall or starve the worker!
                feedBackgroundWorkerNonBlocking();
                recordTpsSample();
                checkFlushBudgetHint(level);
                return;
            }
        }

        if (backend.isRemote()) {
            ensureWorkerStarted();
            if (!activeWarp && !paused && rate > 0.0) {
                rateAccumulator += rate;
                long due = (long) Math.floor(rateAccumulator + 1e-9);
                if (due > 0L) {
                    rateAccumulator = Math.max(0.0, rateAccumulator - due);
                    // Buffer up to 2.5 seconds of target rate so high WAN RTTs (e.g. 300ms over Tailscale)
                    // batch cleanly into 1 RPC per RTT and still hit 100% of target TPS.
                    long maxBacklog = Math.max(8L, Math.round(rate * 50.0));
                    pendingRemoteTicks.updateAndGet(cur -> Math.min(maxBacklog, cur + due));
                    if (nativeLock.tryLock()) {
                        try {
                            workerWake.signal();
                        } finally {
                            nativeLock.unlock();
                        }
                    }
                }
            }
            RemoteFrame frame = readyRemoteFrame.getAndSet(null);
            if (frame != null) {
                byte[] raw = frame.buffer();
                if (directBuf.capacity() < raw.length) {
                    directBuf = ByteBuffer.allocateDirect(Math.max(raw.length, directBuf.capacity() * 2))
                            .order(ByteOrder.LITTLE_ENDIAN);
                }
                directBuf.clear();
                directBuf.put(raw);
                directBuf.flip();
                applyDirectBufferToLevel(level, false, frame);
            }
            String completionMsg = null;
            Consumer<String> completionCb = null;
            if (pendingWarpCompletionMessage != null && nativeLock.tryLock()) {
                try {
                    if (pendingWarpCompletionMessage != null) {
                        completionMsg = pendingWarpCompletionMessage;
                        completionCb = warpCompletionCallback;
                        pendingWarpCompletionMessage = null;
                        warpCompletionCallback = null;
                        clearWarpBossBar();
                    }
                } finally {
                    nativeLock.unlock();
                }
            }
            recordTpsSample();
            checkFlushBudgetHint(level);
            if (completionMsg != null && completionCb != null) {
                completionCb.accept(completionMsg);
            }
            return;
        }

        boolean shouldFlush = (serverTickCounter % flushInterval == 0)
                || (pendingWarpCompletionMessage != null);

        boolean useAsync = activeWarp
                || pendingWarpCompletionMessage != null
                || (!paused && rate > INLINE_RATE_THRESHOLD);
        if (!useAsync) {
            lastQueuedBgTicks = 0L;
            if (paused || rate <= 0.0) {
                if (mapSyncer.hasDirtyColumns()) {
                    mapSyncer.flushDirtyPixels(level);
                }
                recordTpsSample();
                refreshProbeOverlay(level);
                return;
            }
            rateAccumulator += rate;
            long ticksDue = (long) Math.floor(rateAccumulator + 1e-9);
            if (ticksDue <= 0L) {
                if (mapSyncer.hasDirtyColumns()) {
                    mapSyncer.flushDirtyPixels(level);
                }
                recordTpsSample();
                refreshProbeOverlay(level);
                return;
            }
            rateAccumulator = Math.max(0.0, rateAccumulator - ticksDue);
            if (ticksDue > 1L && rate <= 2.0) {
                for (long t = 0L; t < ticksDue; t++) {
                    stepAndFlushInline(level, 1L, false);
                }
            } else {
                stepAndFlushInline(level, ticksDue, false);
            }
            recordTpsSample();
            checkFlushBudgetHint(level);
            refreshProbeOverlay(level);
            return;
        }

        ensureWorkerStarted();
        String completionMsg = null;
        Consumer<String> completionCb = null;
        boolean hasFrame = false;

        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                return;
            }
            syncPlayersLocked(level);

            if (!activeWarp && !paused && rate > 0.0) {
                long rateTicks = Math.max(1L, Math.round(rate));
                long maxBacklog = rateTicks * 2L;
                queuedBgTicks = Math.min(maxBacklog, queuedBgTicks + rateTicks);
            }
            lastQueuedBgTicks = queuedBgTicks;

            if (shouldFlush) {
                drainIntoDirectBufferLocked(0L, false, true, false);
                hasFrame = true;
            }

            if (pendingWarpCompletionMessage != null) {
                completionMsg = pendingWarpCompletionMessage;
                completionCb = warpCompletionCallback;
                pendingWarpCompletionMessage = null;
                warpCompletionCallback = null;
                clearWarpBossBar();
            }

            if (activeWarp || queuedBgTicks > 0) {
                workerWake.signal();
            }
        } finally {
            nativeLock.unlock();
        }

        if (hasFrame) {
            applyDirectBufferToLevel(level, false);
            checkFlushBudgetHint(level);
            maybeFollowMovingStructure(level);
        }
        recordTpsSample();
        if (cachedHistoryRecording && (serverTickCounter & 3L) == 0L && nativeLock.tryLock()) {
            try {
                refreshCachedHistoryInfoLocked();
            } finally {
                nativeLock.unlock();
            }
        }
        refreshProbeOverlay(level);
        if (completionMsg != null && completionCb != null) {
            completionCb.accept(completionMsg);
        }
    }

    // ---- Unlimited-channel multimeter probes & floating oscilloscope ----

    public int getProbeCount() {
        return activeProbeCount;
    }

    public boolean isScopeVisible() {
        return probeOverlay.isScopeVisible();
    }

    public String getProbeLabel(int channelId) {
        return probeOverlay.getLabel(channelId);
    }

    public int addProbe(ServerLevel level, BlockPos worldPos, String label) {
        if (!box.isInside(worldPos)) {
            throw new IllegalArgumentException("Position " + worldPos.toShortString()
                    + " is outside region '" + name + "'.");
        }
        int lx = worldPos.getX() - originX;
        int ly = worldPos.getY() - originY;
        int lz = worldPos.getZ() - originZ;
        final int[] chOut = new int[1];
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle == 0) {
                return;
            }
            flushPendingEditsLocked();
            chOut[0] = backend.nativeAddProbe(handle, lx, ly, lz);
            packedOut[0] = backend.nativeFetchProbes(handle);
        });
        int chId = chOut[0];
        if (chId > 0) {
            probeOverlay.setLabel(chId, label);
            if (packedOut[0] != null && packedOut[0].length > 0) {
                activeProbeCount = packedOut[0][0];
                if (level != null) {
                    probeOverlay.tick(level, packedOut[0], name);
                }
            }
        }
        return chId;
    }

    public boolean removeProbe(ServerLevel level, int channelId) {
        final boolean[] removed = new boolean[1];
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle == 0) {
                return;
            }
            removed[0] = backend.nativeRemoveProbe(handle, channelId);
            packedOut[0] = backend.nativeFetchProbes(handle);
        });
        if (removed[0]) {
            probeOverlay.removeLabel(channelId);
            if (breakpointChannel == channelId) {
                breakpointArmed = false;
                breakpointChannel = 0;
                lastProbeFrozen = false;
                syncBreakpointToOverlay();
            }
            activeProbeCount = (packedOut[0] != null && packedOut[0].length > 0) ? packedOut[0][0] : 0;
            if (level != null) {
                probeOverlay.tick(level, packedOut[0], name);
            }
        }
        return removed[0];
    }

    public boolean renameProbe(ServerLevel level, int channelId, String label) {
        if (!hasProbeChannel(channelId) || label == null || label.isBlank()) {
            return false;
        }
        probeOverlay.setLabel(channelId, label.trim());
        refreshProbeOverlay(level);
        return true;
    }

    public boolean hasProbeChannel(int channelId) {
        if (channelId <= 0) {
            return false;
        }
        int[] packed = fetchProbesPacked();
        int count = packed.length >= ProbeScopeOverlay.PACKED_HEADER_LEN ? packed[0] : 0;
        for (int i = 0; i < count; i++) {
            int base = ProbeScopeOverlay.PACKED_HEADER_LEN + i * ProbeScopeOverlay.PACKED_CHANNEL_STRIDE;
            if (base + ProbeScopeOverlay.PACKED_CHANNEL_STRIDE > packed.length) break;
            if (packed[base] == channelId) {
                return true;
            }
        }
        return false;
    }

    public int resolveProbeChannel(String token) {
        if (token == null || token.isBlank()) {
            return -1;
        }
        String t = token.trim();
        String digits = t.toLowerCase(Locale.ROOT).startsWith("ch") ? t.substring(2) : t;
        try {
            int parsed = Integer.parseInt(digits);
            if (hasProbeChannel(parsed)) {
                return parsed;
            }
        } catch (NumberFormatException ignored) {
        }
        int byLabel = probeOverlay.findChannelByLabel(t);
        return (byLabel > 0 && hasProbeChannel(byLabel)) ? byLabel : -1;
    }

    public void clearProbes(ServerLevel level) {
        withNativeLock(() -> {
            if (handle != 0) {
                backend.nativeClearProbes(handle);
            }
        });
        activeProbeCount = 0;
        breakpointArmed = false;
        breakpointChannel = 0;
        lastProbeFrozen = false;
        syncBreakpointToOverlay();
        probeOverlay.clearLabels();
        if (level != null) {
            probeOverlay.clearPinsOnly(level);
            if (probeOverlay.isScopeVisible()) {
                probeOverlay.tick(level, new int[]{0, 0, -1, 0, 0, 0}, name);
            }
        }
    }

    public void setProbeTrigger(ServerLevel level, int channelId, boolean singleShot) {
        setProbeTriggerEx(level, channelId, 0, 0, singleShot);
    }

    /** Trigger modes: 0=Rising, 1=Falling, 2=Gt (>thr), 3=Lt (<thr), 4=Eq (==thr). */
    public void setProbeTriggerEx(
            ServerLevel level, int channelId, int mode, int threshold, boolean singleShot) {
        if (channelId <= 0) {
            this.breakpointArmed = false;
            this.lastProbeFrozen = false;
            syncBreakpointToOverlay();
        }
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle == 0) {
                return;
            }
            backend.nativeSetProbeTriggerEx(handle, channelId, mode, threshold, singleShot);
            packedOut[0] = backend.nativeFetchProbes(handle);
        });
        if (level != null && packedOut[0] != null) {
            probeOverlay.tick(level, packedOut[0], name);
        }
    }

    public int findProbeChannelAt(BlockPos worldPos) {
        return probeOverlay.findChannelAt(worldPos);
    }

    public Vec3 getScopePos() {
        return probeOverlay.getScopePos();
    }

    public float getScopeYaw() {
        return probeOverlay.getScopeYaw();
    }

    public List<ProbeScopeOverlay.SavedProbe> exportSavedProbes() {
        return probeOverlay.exportSavedProbes();
    }

    public String exportProbesVcdString() {
        int[] packed = fetchProbesPacked();
        int count = packed.length >= ProbeScopeOverlay.PACKED_HEADER_LEN ? packed[0] : 0;
        String[] labels = new String[count];
        for (int i = 0; i < count; i++) {
            int chId = packed[ProbeScopeOverlay.PACKED_HEADER_LEN + i * ProbeScopeOverlay.PACKED_CHANNEL_STRIDE];
            labels[i] = probeOverlay.getLabel(chId);
        }
        final String[] vcdOut = new String[1];
        withNativeLock(() -> {
            if (handle != 0) {
                vcdOut[0] = backend.nativeExportProbesVcd(handle, name, labels);
            }
        });
        return vcdOut[0] != null ? vcdOut[0] : "";
    }

    public Path exportProbesVcd(Path outFile) throws IOException {
        String vcd = exportProbesVcdString();
        Files.createDirectories(outFile.getParent());
        Files.writeString(outFile, vcd, StandardCharsets.UTF_8);
        return outFile;
    }

    // ---- In-game multi-core mc-lab fuzzing & deterministic seed replay ----

    private volatile BlockPos lastFuzzInputWorldPos = null;
    private volatile JsonObject lastFuzzReportJson = null;
    private final AtomicBoolean fuzzRunning = new AtomicBoolean(false);

    public boolean isFuzzRunning() {
        return fuzzRunning.get();
    }

    public JsonObject getLastFuzzReportJson() {
        return lastFuzzReportJson;
    }

    public void startAsyncFuzz(
            ServerLevel level,
            String preset,
            int seeds,
            long seedStart,
            int oxSpan,
            int oySpan,
            int ozSpan,
            int[] spamDelays,
            BlockPos explicitInput,
            int uses,
            long dwell,
            long ticks,
            boolean stopFirst,
            UUID initiatorUuid,
            Consumer<JsonObject> onComplete
    ) {
        if (!fuzzRunning.compareAndSet(false, true)) {
            throw new IllegalStateException("A fuzz sweep is already running on '" + name + "'.");
        }
        final long[] snapHolder = new long[1];
        try {
            // Auto-save checkpoint so [Replay Failure] can rewind cleanly to the pre-fuzz state!
            saveCheckpoint();
            withNativeLock(() -> {
                if (handle != 0) {
                    flushPendingEditsLocked();
                    snapHolder[0] = backend.nativeExportFuzzSnapshot(handle);
                }
            });
        } catch (RuntimeException e) {
            fuzzRunning.set(false);
            throw e;
        }
        long snapHandle = snapHolder[0];
        if (snapHandle == 0) {
            fuzzRunning.set(false);
            throw new IllegalStateException("Region handle closed.");
        }

        ServerBossEvent bar = new ServerBossEvent(
                UUID.randomUUID(),
                Component.literal("⚡ Fuzzing " + name + " (" + preset + ") across all CPU cores..."),
                BossEvent.BossBarColor.BLUE,
                BossEvent.BossBarOverlay.PROGRESS
        );
        bar.setProgress(0.35f);
        if (initiatorUuid != null) {
            ServerPlayer p = level.getServer().getPlayerList().getPlayer(initiatorUuid);
            if (p != null) {
                bar.addPlayer(p);
            }
        }

        boolean hasInput = explicitInput != null && box.isInside(explicitInput);
        int inX = hasInput ? explicitInput.getX() - originX : 0;
        int inY = hasInput ? explicitInput.getY() - originY : 0;
        int inZ = hasInput ? explicitInput.getZ() - originZ : 0;
        int[] delays = spamDelays != null ? spamDelays : new int[0];

        Thread t = new Thread(() -> {
            String json = null;
            String failure = null;
            try {
                try {
                    json = backend.nativeRunFuzzSnapshot(
                            snapHandle, preset, seeds, seedStart, oxSpan, oySpan, ozSpan,
                            delays, hasInput, inX, inY, inZ, uses, dwell, ticks, stopFirst
                    );
                } finally {
                    backend.nativeFreeFuzzSnapshot(snapHandle);
                }
            } catch (RuntimeException e) {
                failure = String.valueOf(e.getMessage());
            } finally {
                fuzzRunning.set(false);
            }
            final String finalJson = json;
            final String finalFailure = failure;
            level.getServer().execute(() -> {
                bar.removeAllPlayers();
                if (finalFailure != null) {
                    reportBackgroundFailure(level, initiatorUuid, "Fuzz", finalFailure);
                    return;
                }
                try {
                    JsonObject obj = JsonParser.parseString(finalJson).getAsJsonObject();
                    if (!obj.has("preset")) {
                        obj.addProperty("preset", preset);
                    }
                    lastFuzzReportJson = obj;
                    if (obj.has("inputPos") && obj.get("inputPos").isJsonArray()) {
                        JsonArray arr = obj.getAsJsonArray("inputPos");
                        if (arr.size() == 3) {
                            lastFuzzInputWorldPos = new BlockPos(
                                    originX + arr.get(0).getAsInt(),
                                    originY + arr.get(1).getAsInt(),
                                    originZ + arr.get(2).getAsInt()
                            );
                        }
                    }
                    if (onComplete != null) {
                        onComplete.accept(obj);
                    }
                } catch (Exception e) {
                    NucleationTickMod.LOGGER.error("[nucleation-tick] Failed to parse fuzz report", e);
                }
            });
        }, "nucleation-fuzz-" + name);
        t.setDaemon(true);
        t.start();
    }

    private void reportBackgroundFailure(ServerLevel level, UUID initiatorUuid, String what, String reason) {
        NucleationTickMod.LOGGER.error("[nucleation-tick] {} run on '{}' failed: {}", what, name, reason);
        ServerPlayer player = initiatorUuid == null
                ? null : level.getServer().getPlayerList().getPlayer(initiatorUuid);
        if (player != null) {
            player.sendSystemMessage(Component.literal(
                    "[Nucleation] " + what + " run on '" + name + "' failed: " + reason)
                    .withStyle(ChatFormatting.RED));
        }
    }

    /**
     * Rewind to the saved checkpoint, load the exact failing RNG seed into the live
     * simulation, and optionally fire the fuzzed input block so the player can watch
     * and step through the rare failure live with the oscilloscope!
     */
    public BlockPos replayFuzzSeed(ServerLevel level, long seed, boolean triggerInput) {
        if (hasCheckpoint) {
            rewindCheckpoint(level);
        }
        withNativeLock(() -> {
            if (handle != 0) {
                backend.nativeSetRngSeed(handle, seed);
            }
        });
        BlockPos fired = null;
        if (triggerInput && lastFuzzInputWorldPos != null && box.isInside(lastFuzzInputWorldPos)) {
            onPlayerUseBlock(level, lastFuzzInputWorldPos, level.getBlockState(lastFuzzInputWorldPos));
            fired = lastFuzzInputWorldPos;
        }
        return fired;
    }

    // ---- In-game multi-core genetic circuit optimizer (/nuc evolve) ----

    public record EvolvedBlockChange(int x, int y, int z, String from, String to) {}

    private final AtomicBoolean evolveRunning = new AtomicBoolean(false);
    private volatile List<EvolvedBlockChange> lastEvolveChanges = List.of();
    private volatile JsonObject lastEvolveReportJson = null;

    public boolean isEvolveRunning() {
        return evolveRunning.get();
    }

    public int getPendingEvolveChangeCount() {
        return lastEvolveChanges.size();
    }

    public JsonObject getLastEvolveReportJson() {
        return lastEvolveReportJson;
    }

    public void startAsyncEvolve(
            ServerLevel level,
            String preset,
            int generations,
            int population,
            long seed,
            BlockPos explicitInput,
            UUID initiatorUuid,
            Consumer<JsonObject> onComplete
    ) {
        if (!evolveRunning.compareAndSet(false, true)) {
            throw new IllegalStateException("An evolution run is already active on '" + name + "'.");
        }
        final long[] snapHolder = new long[1];
        try {
            withNativeLock(() -> {
                if (handle != 0) {
                    flushPendingEditsLocked();
                    snapHolder[0] = backend.nativeExportEvolveSnapshot(handle);
                }
            });
        } catch (RuntimeException e) {
            evolveRunning.set(false);
            throw e;
        }
        long snapHandle = snapHolder[0];
        if (snapHandle == 0) {
            evolveRunning.set(false);
            throw new IllegalStateException("Region handle closed.");
        }

        ServerBossEvent bar = new ServerBossEvent(
                UUID.randomUUID(),
                Component.literal("🧬 Evolving " + name + " (" + preset + ", " + generations + "g × " + population + ")..."),
                BossEvent.BossBarColor.PURPLE,
                BossEvent.BossBarOverlay.PROGRESS
        );
        bar.setProgress(0.35f);
        if (initiatorUuid != null) {
            ServerPlayer p = level.getServer().getPlayerList().getPlayer(initiatorUuid);
            if (p != null) {
                bar.addPlayer(p);
            }
        }

        boolean hasInput = explicitInput != null && box.isInside(explicitInput);
        int inX = hasInput ? explicitInput.getX() - originX : 0;
        int inY = hasInput ? explicitInput.getY() - originY : 0;
        int inZ = hasInput ? explicitInput.getZ() - originZ : 0;

        Thread t = new Thread(() -> {
            String json = null;
            String failure = null;
            try {
                try {
                    json = backend.nativeRunEvolveSnapshot(
                            snapHandle, preset, generations, population, seed,
                            hasInput, inX, inY, inZ
                    );
                } finally {
                    backend.nativeFreeEvolveSnapshot(snapHandle);
                }
            } catch (RuntimeException e) {
                failure = String.valueOf(e.getMessage());
            } finally {
                evolveRunning.set(false);
            }
            final String finalJson = json;
            final String finalFailure = failure;
            level.getServer().execute(() -> {
                bar.removeAllPlayers();
                if (finalFailure != null) {
                    reportBackgroundFailure(level, initiatorUuid, "Evolution", finalFailure);
                    return;
                }
                try {
                    JsonObject obj = JsonParser.parseString(finalJson).getAsJsonObject();
                    if (!obj.has("preset")) {
                        obj.addProperty("preset", preset);
                    }
                    lastEvolveReportJson = obj;
                    List<EvolvedBlockChange> parsed = new ArrayList<>();
                    if (obj.has("changedBlocks") && obj.get("changedBlocks").isJsonArray()) {
                        JsonArray arr = obj.getAsJsonArray("changedBlocks");
                        for (int i = 0; i < arr.size(); i++) {
                            JsonObject c = arr.get(i).getAsJsonObject();
                            parsed.add(new EvolvedBlockChange(
                                    c.get("x").getAsInt(),
                                    c.get("y").getAsInt(),
                                    c.get("z").getAsInt(),
                                    c.has("from") ? c.get("from").getAsString() : "",
                                    c.get("to").getAsString()
                            ));
                        }
                    }
                    lastEvolveChanges = List.copyOf(parsed);
                    if (onComplete != null) {
                        onComplete.accept(obj);
                    }
                } catch (Exception e) {
                    NucleationTickMod.LOGGER.error("[nucleation-tick] Failed to parse evolve report", e);
                }
            });
        }, "nucleation-evolve-" + name);
        t.setDaemon(true);
        t.start();
    }

    /**
     * Save a checkpoint for clean {@code /nuc rewind}, then apply every winning
     * {@code /nuc evolve} block mutation live into the native region and flush
     * immediately to {@code ServerLevel}.
     */
    public int applyEvolveWinner(ServerLevel level) {
        List<EvolvedBlockChange> changes = lastEvolveChanges;
        if (changes == null || changes.isEmpty()) {
            return 0;
        }
        saveCheckpoint();
        int n = changes.size();
        int[] coords = new int[n * 3];
        String[] descriptors = new String[n];
        for (int i = 0; i < n; i++) {
            EvolvedBlockChange c = changes.get(i);
            coords[i * 3] = c.x();
            coords[i * 3 + 1] = c.y();
            coords[i * 3 + 2] = c.z();
            descriptors[i] = c.to();
        }
        int applied;
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                throw new IllegalStateException("Region is closed.");
            }
            flushPendingEditsLocked();
            applied = backend.nativeApplyBlocksBatch(handle, coords, descriptors);
            overflowBlockDeltas = null;
            overflowCursor = 0;
            overflowCount = 0;
            refreshCachedHistoryInfoLocked();
            drainIntoDirectBufferLocked(0L, false, true, true);
        } finally {
            nativeLock.unlock();
        }
        applyDirectBufferToLevel(level, true);
        resyncHaloFromLevel(level);
        shaderOverlay.triggerEditRipple();
        return applied;
    }

    public void rearmProbeTrigger(ServerLevel level) {
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle == 0) {
                return;
            }
            backend.nativeRearmProbeTrigger(handle);
            packedOut[0] = backend.nativeFetchProbes(handle);
        });
        if (level != null && packedOut[0] != null) {
            probeOverlay.tick(level, packedOut[0], name);
        }
    }

    public void placeScope(ServerLevel level, Vec3 pos, float playerYaw) {
        probeOverlay.placeScope(level, pos, playerYaw);
        refreshProbeOverlay(level);
    }

    public void hideScope(ServerLevel level) {
        probeOverlay.hideScope(level);
    }

    public int[] fetchProbesPacked() {
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle != 0) {
                packedOut[0] = backend.nativeFetchProbes(handle);
            }
        });
        return packedOut[0] != null ? packedOut[0] : new int[]{0, 0, -1, 0, 0, 0};
    }

    public boolean isBreakpointArmed() {
        return breakpointArmed;
    }

    public boolean isBreakpointHit() {
        return breakpointChannel > 0 && !breakpointArmed && lastProbeFrozen;
    }

    public int getBreakpointChannel() {
        return breakpointChannel;
    }

    public int getBreakpointMode() {
        return breakpointMode;
    }

    public int getBreakpointThreshold() {
        return breakpointThreshold;
    }

    public String getBreakpointSummary() {
        return ProbeScopeModel.formatBreakpointSummary(breakpointChannel, breakpointMode, breakpointThreshold);
    }

    private void syncBreakpointToOverlay() {
        probeOverlay.setBreakpointState(
                breakpointChannel, breakpointArmed, breakpointMode, breakpointThreshold,
                breakpointChannel > 0 && !breakpointArmed && lastProbeFrozen);
    }

    /**
     * Hardware debugger breakpoint: validates probe existence, auto-enables tick history recording
     * (1024 frames), and arms a single-shot trigger. Returns {@code null} if {@code channelId} is missing.
     */
    public String armBreakpoint(ServerLevel level, int channelId, int mode, int threshold) {
        if (!hasProbeChannel(channelId)) {
            return null;
        }
        if (!cachedHistoryRecording) {
            setHistoryRecording(true, 1024);
        }
        this.breakpointChannel = channelId;
        this.breakpointMode = mode;
        this.breakpointThreshold = threshold;
        this.lastProbeFrozen = false;
        this.breakpointArmed = true;
        syncBreakpointToOverlay();
        // Bit 0x80 enables immediate-halt hardware breakpoint mode in mc-tick-jni (stops stepping on exact hit tick)
        setProbeTriggerEx(level, channelId, (mode & 0x7F) | 0x80, threshold, true);
        return getBreakpointSummary();
    }

    public boolean rearmBreakpoint(ServerLevel level) {
        if (breakpointChannel <= 0 || !hasProbeChannel(breakpointChannel)) {
            return false;
        }
        this.lastProbeFrozen = false;
        this.breakpointArmed = true;
        syncBreakpointToOverlay();
        rearmProbeTrigger(level);
        if (paused) {
            setPaused(false);
        }
        return true;
    }

    public void clearBreakpoint(ServerLevel level) {
        this.breakpointArmed = false;
        this.breakpointChannel = 0;
        this.lastProbeFrozen = false;
        syncBreakpointToOverlay();
        setProbeTriggerEx(level, 0, 0, 0, false);
    }

    /**
     * Attach up to {@code maxBits} labeled probes along a horizontal bus starting at {@code startPos}
     * stepping along {@code stepDir}. Stops on air or outside the region bounds.
     */
    public List<Integer> addBusProbes(ServerLevel level, BlockPos startPos, Direction stepDir, String baseLabel, int maxBits) {
        int limit = Math.max(1, Math.min(16, maxBits));
        List<Integer> added = new ArrayList<>(limit);
        BlockPos cur = startPos;
        for (int i = 0; i < limit; i++) {
            if (!box.isInside(cur)) {
                break;
            }
            BlockState st = level.getBlockState(cur);
            if (st.isAir()) {
                // Allow 1-block gap (2-wide bus spacing) before stopping
                BlockPos skip = cur.relative(stepDir);
                if (i > 0 && box.isInside(skip) && !level.getBlockState(skip).isAir()) {
                    cur = skip;
                } else {
                    break;
                }
            }
            String lbl = baseLabel + "[" + i + "]";
            int ch = addProbe(level, cur, lbl);
            added.add(ch);
            cur = cur.relative(stepDir);
        }
        return added;
    }

    private void refreshProbeOverlay(ServerLevel level) {
        if ((activeProbeCount <= 0 && !probeOverlay.isScopeVisible()) || level == null || handle == 0) {
            return;
        }
        // Skip JNI fetch when zero players are nearby UNLESS a hardware breakpoint is actively armed!
        if (!breakpointArmed && !probeOverlay.hasPotentialViewers(level)) {
            return;
        }
        // At accelerated rates (>1x), update scope visuals at 10 Hz unless a breakpoint is armed.
        if (!breakpointArmed && rate > 1 && (serverTickCounter & 1) == 1) {
            return;
        }
        int[] packed = fetchProbesPacked();
        activeProbeCount = packed.length > 0 ? packed[0] : 0;
        if (breakpointArmed && packed.length >= ProbeScopeOverlay.PACKED_HEADER_LEN) {
            boolean frozen = (packed[3] & 4) != 0;
            if (frozen && !lastProbeFrozen) {
                lastProbeFrozen = true;
                breakpointArmed = false;
                syncBreakpointToOverlay();
                if (activeWarp) {
                    cancelWarp();
                }
                if (!paused) {
                    setPaused(true);
                }
                notifyBreakpointHit(level);
            }
        }
        probeOverlay.tick(level, packed, name);
    }

    private void notifyBreakpointHit(ServerLevel level) {
        long hitTick = lastStats.totalTicks();
        String chLabel = probeOverlay.getLabel(breakpointChannel);
        String cond = getBreakpointSummary();
        BoundingBox notifyBox = box.inflatedBy(96);
        MutableComponent chat = Component.literal("🎯 ").withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD)
                .append(Component.literal(name).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" · Breakpoint hit: ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal(cond).withStyle(ChatFormatting.YELLOW, ChatFormatting.BOLD))
                .append(Component.literal(" (" + chLabel + ") @ #" + hitTick + "  ").withStyle(ChatFormatting.GRAY))
                .append(NucleationUi.pill("◀ -1t", "/nuc back 1 " + name, "Scrub back 1 gametick", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(NucleationUi.pill("◀ -5t", "/nuc back 5 " + name, "Scrub back 5 gameticks", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(NucleationUi.pill("▶ +1t", "/nuc step 1 " + name, "Step forward 1 gametick", ChatFormatting.GREEN))
                .append(Component.literal(" "))
                .append(NucleationUi.pill("▶ Resume", "/nuc resume " + name, "Resume running", ChatFormatting.GREEN))
                .append(Component.literal(" "))
                .append(NucleationUi.pill("🎯 Re-arm", "/nuc break arm " + name, "Re-arm breakpoint & resume", ChatFormatting.GOLD))
                .append(Component.literal(" "))
                .append(NucleationUi.pill("📤 VCD", "/nuc scope export " + name, "Export captured waveform to VCD", ChatFormatting.LIGHT_PURPLE));
        for (ServerPlayer p : level.players()) {
            if (notifyBox.isInside(p.blockPosition())) {
                p.sendSystemMessage(chat);
                NucleationHudManager.showBreakpointToast(p, name, breakpointChannel, chLabel, hitTick);
            }
        }
    }

    public StepStats stepAndFlushInline(ServerLevel level, long ticks, boolean stopOnQuiescent) {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                return lastStats;
            }
            flushPendingEditsLocked();
            syncPlayersLocked(level);
            drainIntoDirectBufferLocked(ticks, stopOnQuiescent, true, false);
            if (lastStats.stopReason() == 5) {
                this.paused = true;
                this.queuedBgTicks = 0L;
            }
        } finally {
            nativeLock.unlock();
        }
        applyDirectBufferToLevel(level, false);
        maybeFollowMovingStructure(level);
        return lastStats;
    }

    /**
     * Auto-follow mode for flying machines & mobile contraptions:
     * checks active non-fluid block / moving-piston bounds against the region faces
     * and expands (or slides as a constant-size window when the trailing 16-block
     * slice is empty air) by 16-block chunk strides with near-zero amortized overhead.
     */
    private void maybeFollowMovingStructure(ServerLevel level) {
        if (!autoFollow || level == null || handle == 0) {
            return;
        }
        int[] act;
        nativeLock.lock();
        try {
            if (handle == 0) {
                return;
            }
            act = backend.nativeGetActivityBounds(handle);
        } finally {
            nativeLock.unlock();
        }
        if (act == null || act.length < 6) {
            return;
        }
        int aMinX = act[0], aMinY = act[1], aMinZ = act[2];
        int aMaxX = act[3], aMaxY = act[4], aMaxZ = act[5];

        int oldMinX = simMinX, oldMinY = simMinY, oldMinZ = simMinZ;
        int oldMaxX = simMaxX, oldMaxY = simMaxY, oldMaxZ = simMaxZ;
        int newMinX = oldMinX, newMinY = oldMinY, newMinZ = oldMinZ;
        int newMaxX = oldMaxX, newMaxY = oldMaxY, newMaxZ = oldMaxZ;

        int worldMinLy = level.getMinY() + 2 - originY;
        int worldMaxLy = level.getMaxY() - 2 - originY;

        if (aMinX <= oldMinX + FOLLOW_MARGIN) newMinX -= FOLLOW_STEP;
        if (aMaxX >= oldMaxX - FOLLOW_MARGIN) newMaxX += FOLLOW_STEP;
        if (aMinZ <= oldMinZ + FOLLOW_MARGIN) newMinZ -= FOLLOW_STEP;
        if (aMaxZ >= oldMaxZ - FOLLOW_MARGIN) newMaxZ += FOLLOW_STEP;
        if (aMinY <= oldMinY + FOLLOW_MARGIN) newMinY = Math.max(worldMinLy, newMinY - FOLLOW_STEP);
        if (aMaxY >= oldMaxY - FOLLOW_MARGIN) newMaxY = Math.min(worldMaxLy, newMaxY + FOLLOW_STEP);

        if (newMinX == oldMinX && newMaxX == oldMaxX
                && newMinY == oldMinY && newMaxY == oldMaxY
                && newMinZ == oldMinZ && newMaxZ == oldMaxZ) {
            return;
        }

        // Sliding window: if we expanded on one side and the opposite trailing
        // 16-block slice is empty of non-fluid blocks/entities, pull the tail forward!
        nativeLock.lock();
        try {
            if (handle == 0) {
                return;
            }
            if (newMinX < oldMinX && newMaxX == oldMaxX && (newMaxX - newMinX + 1) > initialSizeX + FOLLOW_STEP) {
                int tailLo = oldMaxX - FOLLOW_STEP + 1;
                if (tailLo > aMaxX + FOLLOW_MARGIN
                        && backend.nativeIsBoxEmpty(handle, tailLo, oldMinY, oldMinZ, oldMaxX, oldMaxY, oldMaxZ)) {
                    newMaxX = tailLo - 1;
                }
            }
            if (newMaxX > oldMaxX && newMinX == oldMinX && (newMaxX - newMinX + 1) > initialSizeX + FOLLOW_STEP) {
                int tailHi = oldMinX + FOLLOW_STEP - 1;
                if (tailHi < aMinX - FOLLOW_MARGIN
                        && backend.nativeIsBoxEmpty(handle, oldMinX, oldMinY, oldMinZ, tailHi, oldMaxY, oldMaxZ)) {
                    newMinX = tailHi + 1;
                }
            }
            if (newMinZ < oldMinZ && newMaxZ == oldMaxZ && (newMaxZ - newMinZ + 1) > initialSizeZ + FOLLOW_STEP) {
                int tailLo = oldMaxZ - FOLLOW_STEP + 1;
                if (tailLo > aMaxZ + FOLLOW_MARGIN
                        && backend.nativeIsBoxEmpty(handle, oldMinX, oldMinY, tailLo, oldMaxX, oldMaxY, oldMaxZ)) {
                    newMaxZ = tailLo - 1;
                }
            }
            if (newMaxZ > oldMaxZ && newMinZ == oldMinZ && (newMaxZ - newMinZ + 1) > initialSizeZ + FOLLOW_STEP) {
                int tailHi = oldMinZ + FOLLOW_STEP - 1;
                if (tailHi < aMinZ - FOLLOW_MARGIN
                        && backend.nativeIsBoxEmpty(handle, oldMinX, oldMinY, oldMinZ, oldMaxX, oldMaxY, tailHi)) {
                    newMinZ = tailHi + 1;
                }
            }

            // Safety cap: keep total region volume <= 24M cells.
            long newVol = (long) (newMaxX - newMinX + 1)
                    * (newMaxY - newMinY + 1)
                    * (newMaxZ - newMinZ + 1);
            if (newVol > 24_000_000L) {
                return;
            }

            // Ensure leading-edge chunks are loaded (and force-loaded if keepLoaded).
            BoundingBox oldBox = this.box;
            BoundingBox newBox = new BoundingBox(
                    originX + newMinX, originY + newMinY, originZ + newMinZ,
                    originX + newMaxX, originY + newMaxY, originZ + newMaxZ
            );
            for (int cx = (newBox.minX() - 2) >> 4; cx <= (newBox.maxX() + 2) >> 4; cx++) {
                for (int cz = (newBox.minZ() - 2) >> 4; cz <= (newBox.maxZ() + 2) >> 4; cz++) {
                    level.getChunk(cx, cz);
                }
            }

            if (!backend.nativeSetSimBounds(
                    handle, newMinX, newMinY, newMinZ, newMaxX, newMaxY, newMaxZ)) {
                return;
            }

            // Ingest any non-air host blocks in newly annexed strips using hasOnlyAir() fast skip.
            if (newMinX < oldMinX) {
                ingestHostStripLocked(level, newMinX, newMinY, newMinZ, oldMinX - 1, newMaxY, newMaxZ);
            }
            if (newMaxX > oldMaxX) {
                ingestHostStripLocked(level, oldMaxX + 1, newMinY, newMinZ, newMaxX, newMaxY, newMaxZ);
            }
            if (newMinZ < oldMinZ) {
                ingestHostStripLocked(level, Math.max(newMinX, oldMinX), newMinY, newMinZ, Math.min(newMaxX, oldMaxX), newMaxY, oldMinZ - 1);
            }
            if (newMaxZ > oldMaxZ) {
                ingestHostStripLocked(level, Math.max(newMinX, oldMinX), newMinY, oldMaxZ + 1, Math.min(newMaxX, oldMaxX), newMaxY, newMaxZ);
            }
            if (newMinY < oldMinY) {
                ingestHostStripLocked(level, Math.max(newMinX, oldMinX), newMinY, Math.max(newMinZ, oldMinZ), Math.min(newMaxX, oldMaxX), oldMinY - 1, Math.min(newMaxZ, oldMaxZ));
            }
            if (newMaxY > oldMaxY) {
                ingestHostStripLocked(level, Math.max(newMinX, oldMinX), oldMaxY + 1, Math.max(newMinZ, oldMinZ), Math.min(newMaxX, oldMaxX), newMaxY, Math.min(newMaxZ, oldMaxZ));
            }

            applyBoundsLocked(level, oldBox, new FollowCheckpoint.Bounds(
                    newMinX, newMinY, newMinZ, newMaxX, newMaxY, newMaxZ));
            restartHistoryLocked();
        } finally {
            nativeLock.unlock();
        }
    }

    /** Moves everything on this side to new bounds; the engine already has them. */
    private void applyBoundsLocked(ServerLevel level, BoundingBox oldBox, FollowCheckpoint.Bounds now) {
        this.simMinX = now.minX();
        this.simMinY = now.minY();
        this.simMinZ = now.minZ();
        this.simMaxX = now.maxX();
        this.simMaxY = now.maxY();
        this.simMaxZ = now.maxZ();
        BoundingBox newBox = new BoundingBox(
                originX + now.minX(), originY + now.minY(), originZ + now.minZ(),
                originX + now.maxX(), originY + now.maxY(), originZ + now.maxZ());
        this.box = newBox;
        this.haloBox = newBox.inflatedBy(2);
        this.simulatedExtent = new BoundingBox(
                Math.min(simulatedExtent.minX(), newBox.minX()),
                Math.min(simulatedExtent.minY(), newBox.minY()),
                Math.min(simulatedExtent.minZ(), newBox.minZ()),
                Math.max(simulatedExtent.maxX(), newBox.maxX()),
                Math.max(simulatedExtent.maxY(), newBox.maxY()),
                Math.max(simulatedExtent.maxZ(), newBox.maxZ()));
        this.shaderOverlay.updateBox(newBox, level);
        this.pinnedHudOverlay.updateBox(newBox, level);
        this.mapSyncer.updateBox(level, newBox);
        NucleationClientSync.markDirty();

        if (keepLoaded) {
            int newMinCx = (newBox.minX() - 2) >> 4;
            int newMaxCx = (newBox.maxX() + 2) >> 4;
            int newMinCz = (newBox.minZ() - 2) >> 4;
            int newMaxCz = (newBox.maxZ() + 2) >> 4;
            for (int cx = newMinCx; cx <= newMaxCx; cx++) {
                for (int cz = newMinCz; cz <= newMaxCz; cz++) {
                    level.setChunkForced(cx, cz, true);
                }
            }
            for (int cx = (oldBox.minX() - 2) >> 4; cx <= (oldBox.maxX() + 2) >> 4; cx++) {
                for (int cz = (oldBox.minZ() - 2) >> 4; cz <= (oldBox.maxZ() + 2) >> 4; cz++) {
                    if (cx < newMinCx || cx > newMaxCx || cz < newMinCz || cz > newMaxCz) {
                        level.setChunkForced(cx, cz, false);
                    }
                }
            }
        }
    }

    /** Fast chunk-section host block ingest for newly annexed auto-follow strips. */
    private void ingestHostStripLocked(
            ServerLevel level,
            int minLx, int minLy, int minLz,
            int maxLx, int maxLy, int maxLz
    ) {
        forEachHostBlock(level, minLx, minLy, minLz, maxLx, maxLy, maxLz, (lx, ly, lz, st) -> {
            if (!followCheckpoint.annexed(lx, ly, lz, st, st.getBlock() instanceof LiquidBlock) && hasCheckpoint) {
                hasCheckpoint = false;
                checkpointTick = -1L;
                NucleationTickMod.LOGGER.warn("[nucleation-tick] Region '{}' has moved across so much terrain "
                        + "that its checkpoint can no longer be restored.", name);
            }
            backend.nativeIngestHostBlockQuiet(handle, lx, ly, lz, BlockStateParser.serialize(st));
        });
    }

    /** Visits every block of a box in local coordinates that is not air, skipping empty sections. */
    private void forEachHostBlock(
            ServerLevel level,
            int minLx, int minLy, int minLz,
            int maxLx, int maxLy, int maxLz,
            FollowCheckpoint.Visitor<BlockState> visitor
    ) {
        if (minLx > maxLx || minLy > maxLy || minLz > maxLz) {
            return;
        }
        int minWx = originX + minLx, maxWx = originX + maxLx;
        int minWy = Math.max(level.getMinY(), originY + minLy);
        int maxWy = Math.min(level.getMaxY(), originY + maxLy);
        int minWz = originZ + minLz, maxWz = originZ + maxLz;
        if (minWy > maxWy) {
            return;
        }
        int minSecY = level.getMinSectionY();
        for (int cx = minWx >> 4; cx <= maxWx >> 4; cx++) {
            int cMinX = Math.max(minWx, cx << 4);
            int cMaxX = Math.min(maxWx, (cx << 4) + 15);
            for (int cz = minWz >> 4; cz <= maxWz >> 4; cz++) {
                int cMinZ = Math.max(minWz, cz << 4);
                int cMaxZ = Math.min(maxWz, (cz << 4) + 15);
                LevelChunk chunk = level.getChunk(cx, cz);
                LevelChunkSection[] sections = chunk.getSections();
                for (int sy = minWy >> 4; sy <= maxWy >> 4; sy++) {
                    int secIdx = sy - minSecY;
                    if (secIdx < 0 || secIdx >= sections.length) {
                        continue;
                    }
                    LevelChunkSection sec = sections[secIdx];
                    if (sec == null || sec.hasOnlyAir()) {
                        continue;
                    }
                    int sMinY = Math.max(minWy, sy << 4);
                    int sMaxY = Math.min(maxWy, (sy << 4) + 15);
                    for (int wy = sMinY; wy <= sMaxY; wy++) {
                        int secLy = wy & 15;
                        for (int wz = cMinZ; wz <= cMaxZ; wz++) {
                            int secLz = wz & 15;
                            for (int wx = cMinX; wx <= cMaxX; wx++) {
                                BlockState st = sec.getBlockState(wx & 15, secLy, secLz);
                                if (!st.isAir()) {
                                    visitor.visit(wx - originX, wy - originY, wz - originZ, st);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    public boolean onPlayerUseBlock(ServerLevel level, BlockPos worldPos, BlockState clickedState) {
        if (!box.isInside(worldPos)) {
            return false;
        }
        if (backend.isRemote()) {
            // Non-blocking 1-RTT pipelined remote interaction: play click feedback immediately
            // (0ms server stall) and pipeline OP_USE_BLOCK + OP_STEP_INTO_BUFFER on the worker thread.
            pendingRemoteUses.add(new int[]{
                    worldPos.getX() - originX,
                    worldPos.getY() - originY,
                    worldPos.getZ() - originZ
            });
            ensureWorkerStarted();
            if (nativeLock.tryLock()) {
                try {
                    workerWake.signal();
                } finally {
                    nativeLock.unlock();
                }
            }
            Block block = clickedState.getBlock();
            if (block instanceof LeverBlock) {
                float pitch = clickedState.hasProperty(LeverBlock.POWERED)
                        && clickedState.getValue(LeverBlock.POWERED) ? 0.5f : 0.6f;
                level.playSound(null, worldPos, SoundEvents.LEVER_CLICK, SoundSource.BLOCKS, 0.3f, pitch);
            } else if (block instanceof ButtonBlock) {
                level.playSound(null, worldPos, SoundEvents.STONE_BUTTON_CLICK_ON, SoundSource.BLOCKS, 0.3f, 0.6f);
            }
            return true;
        }
        if (!pendingContainerSyncs.isEmpty()) {
            Map<BlockPos, Boolean> toSync = new LinkedHashMap<>(pendingContainerSyncs);
            pendingContainerSyncs.clear();
            for (Map.Entry<BlockPos, Boolean> entry : toSync.entrySet()) {
                syncContainerFromLevel(level, entry.getKey(), entry.getValue());
            }
        }
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                return false;
            }
            flushPendingEditsLocked();
            backend.nativeUseBlock(
                    handle,
                    worldPos.getX() - originX,
                    worldPos.getY() - originY,
                    worldPos.getZ() - originZ
            );
            drainIntoDirectBufferLocked(0L, false, true, false);
        } finally {
            nativeLock.unlock();
        }

        applyDirectBufferToLevel(level, false);
        Block block = clickedState.getBlock();
        if (block instanceof LeverBlock) {
            float pitch = clickedState.hasProperty(LeverBlock.POWERED)
                    && clickedState.getValue(LeverBlock.POWERED) ? 0.5f : 0.6f;
            level.playSound(null, worldPos, SoundEvents.LEVER_CLICK, SoundSource.BLOCKS, 0.3f, pitch);
        } else if (block instanceof ButtonBlock) {
            level.playSound(null, worldPos, SoundEvents.STONE_BUTTON_CLICK_ON, SoundSource.BLOCKS, 0.3f, 0.6f);
        }
        return true;
    }

    private static boolean isRedstoneActiveState(BlockState s) {
        if (s.is(Blocks.REDSTONE_BLOCK)) {
            return true;
        }
        if (s.hasProperty(BlockStateProperties.POWER) && s.getValue(BlockStateProperties.POWER) > 0) {
            return true;
        }
        if (s.hasProperty(BlockStateProperties.POWERED) && s.getValue(BlockStateProperties.POWERED)) {
            return true;
        }
        return s.hasProperty(BlockStateProperties.LIT) && s.getValue(BlockStateProperties.LIT);
    }

    public void onExternalSetBlock(BlockPos worldPos, BlockState newState) {
        if (!haloBox.isInside(worldPos)) {
            return;
        }
        BlockPos imm = worldPos.immutable();
        if (mapSyncer.hasOverlappingMaps()) {
            mapSyncer.invalidateColumn(imm.getX(), imm.getZ());
        }
        if (box.isInside(imm)) {
            if (NucleationRegionManager.isRegionRandomTicking()) {
                pendingSilentInteriorEdits.put(imm, newState);
            } else {
                pendingInteriorEdits.put(imm, newState);
            }
            if (newState.hasBlockEntity()) {
                pendingContainerSyncs.putIfAbsent(imm, Boolean.FALSE);
            }
            if (!hasPlayerSensitiveBlocks && isPlayerSensitiveBlockDesc(BuiltInRegistries.BLOCK.getKey(newState.getBlock()).getPath())) {
                hasPlayerSensitiveBlocks = true;
            }
            return;
        }
        // Halo block update (vanilla-owned outside the region):
        // For slow (<20 TPS) regions, latch a rising redstone edge in pendingHaloEdits
        // until the next sim tick and defer the falling edge to the following sim tick.
        if (rate < 1.0 && !paused) {
            BlockState queued = pendingHaloEdits.get(imm);
            if (queued != null && isRedstoneActiveState(queued) && !isRedstoneActiveState(newState)) {
                deferredHaloFollowup.put(imm, newState);
                return;
            }
            deferredHaloFollowup.remove(imm);
        }
        pendingHaloEdits.put(imm, newState);
        if (newState.hasBlockEntity()) {
            pendingContainerSyncs.putIfAbsent(imm, Boolean.FALSE);
        }
    }

    public void onExternalContainerChanged(BlockPos worldPos) {
        if (!haloBox.isInside(worldPos)) {
            return;
        }
        boolean inside = box.isInside(worldPos);
        pendingContainerSyncs.put(worldPos.immutable(), inside ? Boolean.TRUE : Boolean.FALSE);
    }

    private int flushPendingEditsLocked() {
        return flushPendingEditsLocked(true);
    }

    private int flushPendingEditsLocked(boolean includeHalo) {
        if (handle == 0) {
            return 0;
        }
        int interiorCount = pendingInteriorEdits.size();
        int silentCount = pendingSilentInteriorEdits.size();
        int haloCount = includeHalo ? pendingHaloEdits.size() : 0;
        int total = interiorCount + silentCount + haloCount;
        if (total == 0) {
            return 0;
        }
        if (total == 1) {
            Map<BlockPos, BlockState> src = interiorCount == 1
                    ? pendingInteriorEdits
                    : (silentCount == 1 ? pendingSilentInteriorEdits : pendingHaloEdits);
            Map.Entry<BlockPos, BlockState> only = src.entrySet().iterator().next();
            BlockPos wp = only.getKey();
            String desc = BlockStateParser.serialize(only.getValue());
            src.clear();
            backend.nativeSetBlock(
                    handle,
                    wp.getX() - originX,
                    wp.getY() - originY,
                    wp.getZ() - originZ,
                    desc
            );
            if (includeHalo) {
                promoteDeferredHaloFollowup();
            }
            return interiorCount;
        }
        int[] coords = new int[total * 3];
        String[] descs = new String[total];
        int i = 0;
        for (Map.Entry<BlockPos, BlockState> entry : pendingInteriorEdits.entrySet()) {
            BlockPos wp = entry.getKey();
            coords[i * 3] = wp.getX() - originX;
            coords[i * 3 + 1] = wp.getY() - originY;
            coords[i * 3 + 2] = wp.getZ() - originZ;
            descs[i] = BlockStateParser.serialize(entry.getValue());
            i++;
        }
        pendingInteriorEdits.clear();
        for (Map.Entry<BlockPos, BlockState> entry : pendingSilentInteriorEdits.entrySet()) {
            BlockPos wp = entry.getKey();
            coords[i * 3] = wp.getX() - originX;
            coords[i * 3 + 1] = wp.getY() - originY;
            coords[i * 3 + 2] = wp.getZ() - originZ;
            descs[i] = BlockStateParser.serialize(entry.getValue());
            i++;
        }
        pendingSilentInteriorEdits.clear();
        if (includeHalo) {
            for (Map.Entry<BlockPos, BlockState> entry : pendingHaloEdits.entrySet()) {
                BlockPos wp = entry.getKey();
                coords[i * 3] = wp.getX() - originX;
                coords[i * 3 + 1] = wp.getY() - originY;
                coords[i * 3 + 2] = wp.getZ() - originZ;
                descs[i] = BlockStateParser.serialize(entry.getValue());
                i++;
            }
            pendingHaloEdits.clear();
        }
        backend.nativeSetBlocksBatch(handle, coords, descs);
        if (includeHalo) {
            promoteDeferredHaloFollowup();
        }
        return interiorCount;
    }

    private void promoteDeferredHaloFollowup() {
        if (!deferredHaloFollowup.isEmpty()) {
            pendingHaloEdits.putAll(deferredHaloFollowup);
            deferredHaloFollowup.clear();
        }
    }

    public void syncContainerFromLevel(ServerLevel level, BlockPos worldPos) {
        syncContainerFromLevel(level, worldPos, true);
    }

    public void syncContainerFromLevel(ServerLevel level, BlockPos worldPos, boolean notifyPlayer) {
        if (!haloBox.isInside(worldPos)) {
            return;
        }
        boolean inside = box.isInside(worldPos);
        BlockEntity be = level.getBlockEntity(worldPos);
        if (!(be instanceof Container container)) {
            return;
        }
        BlockState state = level.getBlockState(worldPos);
        String blockName = BuiltInRegistries.BLOCK.getKey(state.getBlock()).toString();
        int blockedMask = 0;
        if (be instanceof CrafterBlockEntity crafter) {
            for (int s = 0; s < 9; s++) {
                if (crafter.isSlotDisabled(s)) {
                    blockedMask |= (1 << s);
                }
            }
        }
        int size = container.getContainerSize();
        List<String> ids = new ArrayList<>();
        IntBuffer sc = new IntBuffer(size * 2);
        for (int slot = 0; slot < size; slot++) {
            ItemStack stack = container.getItem(slot);
            if (!stack.isEmpty()) {
                ids.add(encodeItemSpec(stack));
                sc.add2(slot, stack.getCount());
            }
        }
        final int finalMask = blockedMask;
        final int[] scArr = sc.toArray();
        final String[] idArr = ids.toArray(String[]::new);
        StringBuilder digestBuilder = new StringBuilder(64);
        digestBuilder.append(blockName).append('#').append(finalMask);
        for (int i = 0; i < idArr.length; i++) {
            digestBuilder.append('|').append(scArr[i * 2]).append(':').append(scArr[i * 2 + 1]).append(':').append(idArr[i]);
        }
        String digest = digestBuilder.toString();
        BlockPos imm = worldPos.immutable();
        if (digest.equals(lastSyncedContainerDigest.get(imm))) {
            return;
        }
        lastSyncedContainerDigest.put(imm, digest);
        withNativeLock(() -> {
            if (handle != 0) {
                flushPendingEditsLocked();
                backend.nativeSyncContainer(
                        handle,
                        worldPos.getX() - originX,
                        worldPos.getY() - originY,
                        worldPos.getZ() - originZ,
                        blockName,
                        finalMask,
                        scArr,
                        idArr
                );
            }
        });
        if (inside) {
            shaderOverlay.triggerEditRipple();
            if (notifyPlayer) {
                String shortName = (blockName.startsWith("minecraft:") ? blockName.substring(10) : blockName)
                        .replace('_', ' ');
                sendNearbyActionBar(
                        level,
                        Component.literal("⚡ ").withStyle(ChatFormatting.GREEN)
                                .append(Component.literal(name).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                                .append(Component.literal(String.format(
                                        Locale.ROOT, "  •  Synced %s (%d stack%s)",
                                        shortName, idArr.length, idArr.length == 1 ? "" : "s"
                                )).withStyle(ChatFormatting.GREEN))
                );
            }
        }
    }

    public void unbind(ServerLevel level) {
        closed = true;
        clearWarpBossBar();
        shaderOverlay.destroy(level);
        probeOverlay.destroy(level);
        pinnedHudOverlay.destroy(level);
        activeProbeCount = 0;
        if (keepLoaded && level != null) {
            applyChunkForceLoad(level, false);
            keepLoaded = false;
        }
        yieldRequested.set(true);
        nativeLock.lock();
        int[] pending = null;
        boolean hasFinalFrame = false;
        try {
            activeWarp = false;
            queuedBgTicks = 0;
            workerWake.signalAll();
            if (handle != 0 && level != null) {
                flushPendingEditsLocked();
                // Force full sync on unbind so any visually-skipped dust/diodes catch up 100%!
                drainIntoDirectBufferLocked(0L, false, true, true);
                hasFinalFrame = true;
                pending = backend.nativeExportPendingTicks(handle);
            }
        } catch (RuntimeException e) {
            // A lost remote worker must not keep the region from being released and recovered.
            NucleationTickMod.LOGGER.warn(
                    "[nucleation-tick] Unbinding '{}' without its final state: {}", name, e.getMessage());
        } finally {
            nativeLock.unlock();
        }

        if (workerThread != null) {
            try {
                workerThread.join(1000L);
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
            }
        }

        if (level != null) {
            if (overflowCursor < overflowCount) {
                flushOverflowBlockDeltas(level, Long.MAX_VALUE);
            }
            if (hasFinalFrame) {
                applyDirectBufferToLevel(level, true);
            }
            drainDeferredRelights(level, Integer.MAX_VALUE);
            mapSyncer.close(level);
            syncNativeEntitiesToLevel(level);
            // Hand back any live native item entities to vanilla ServerLevel before destroying native handle.
            final String[][] remainingItems = new String[1][];
            try {
                withNativeLock(() -> {
                    if (handle != 0) {
                        remainingItems[0] = backend.nativeExportAllItems(handle);
                    }
                });
            } catch (RuntimeException e) {
                NucleationTickMod.LOGGER.warn(
                        "[nucleation-tick] Could not hand back items from '{}': {}", name, e.getMessage());
            }
            if (hasFinalFrame && isSnbtManaged()) {
                try {
                    withNativeLock(() -> finalEntities = SavedEntities.takeFrom(
                            backend, handle, snbtDataVersion, originX, originY, originZ, simBounds()));
                } catch (RuntimeException e) {
                    NucleationTickMod.LOGGER.warn(
                            "[nucleation-tick] Could not save the entities of '{}': {}", name, e.getMessage());
                }
            }
            spawnHandedOffItems(level, remainingItems[0]);
            ownedEntityUuids.clear();
            nativeEntityToUuid.clear();
            mirroredMovingPistons.clear();
            if (pending != null) {
                for (int i = 0; i + 3 < pending.length; i += 4) {
                    BlockPos wp = new BlockPos(
                            originX + pending[i],
                            originY + pending[i + 1],
                            originZ + pending[i + 2]
                    );
                    int delay = Math.max(1, pending[i + 3]);
                    Block block = level.getBlockState(wp).getBlock();
                    level.scheduleTick(wp, block, delay);
                }
            }
        } else {
            mapSyncer.close();
        }

        nativeLock.lock();
        try {
            long h = handle;
            handle = 0;
            if (h != 0) {
                backend.nativeDestroy(h);
            }
        } catch (RuntimeException e) {
            // The worker frees a region itself once its connection is gone.
            NucleationTickMod.LOGGER.warn(
                    "[nucleation-tick] Could not release '{}' on its backend: {}", name, e.getMessage());
        } finally {
            nativeLock.unlock();
        }
    }

    private void ensureWorkerStarted() {
        if (workerThread != null || closed) {
            return;
        }
        workerThread = new Thread(this::workerLoop, "nucleation-worker-" + name);
        workerThread.setDaemon(true);
        workerThread.start();
    }

    private void workerLoop() {
        while (!closed) {
            long sliceTicks;
            boolean stopOnQuiescent;
            nativeLock.lock();
            try {
                while (!closed && (yieldRequested.get()
                        || (!activeWarp && queuedBgTicks <= 0 && pendingRemoteTicks.get() <= 0
                            && pendingRemoteUses.isEmpty()))) {
                    try {
                        if (yieldRequested.get()) {
                            workerWake.awaitNanos(50_000L);
                        } else if (backend.isRemote()) {
                            workerWake.awaitNanos(2_000_000L);
                        } else {
                            workerWake.await();
                        }
                    } catch (InterruptedException e) {
                        if (closed) {
                            return;
                        }
                    }
                }
                if (closed || handle == 0) {
                    return;
                }
                List<int[]> remoteUses = null;
                if (backend.isRemote()) {
                    long extra = pendingRemoteTicks.getAndSet(0L);
                    if (extra > 0L) {
                        queuedBgTicks += extra;
                    }
                    int[] u;
                    while ((u = pendingRemoteUses.poll()) != null) {
                        if (remoteUses == null) {
                            remoteUses = new ArrayList<>(2);
                        }
                        remoteUses.add(u);
                    }
                    if (!activeWarp && queuedBgTicks <= 0L && remoteUses == null) {
                        continue;
                    }
                }
                if (activeWarp) {
                    long remaining = warpRequestedTicks - warpExecutedTicks;
                    if (remaining <= 0) {
                        finishWarpLocked();
                        continue;
                    }
                    long maxWarpSlice = backend.isRemote() ? Math.max(workerSliceTicks, 65_536L) : workerSliceTicks;
                    sliceTicks = Math.min(remaining, maxWarpSlice);
                    stopOnQuiescent = warpStopOnQuiescent;
                } else {
                    sliceTicks = backend.isRemote()
                            ? Math.min(queuedBgTicks, Math.max(workerSliceTicks, 250_000L))
                            : Math.min(queuedBgTicks, workerSliceTicks);
                    if (remoteUses != null && !paused && sliceTicks == 0L && rate > 0.0) {
                        sliceTicks = Math.max(1L, Math.round(rate));
                    }
                    stopOnQuiescent = false;
                }

                long ran;
                int stopReason;
                int tier;
                long compiles;
                long jitBytes;
                long elapsedNs;
                long totalTicks;
                if (backend.isRemote()) {
                    if (workerRemoteBuf == null) {
                        workerRemoteBuf = ByteBuffer.allocateDirect(INITIAL_DIRECT_BUFFER_BYTES)
                                .order(ByteOrder.LITTLE_ENDIAN);
                    }
                    int req;
                    if (remoteUses != null && backend instanceof RemoteWorkerBackend rwb) {
                        req = rwb.nativeUseAndStepIntoBuffer(
                                handle, remoteUses, sliceTicks, stopOnQuiescent, true, false, workerRemoteBuf);
                    } else {
                        req = backend.nativeStepIntoBuffer(
                                handle, sliceTicks, stopOnQuiescent, true, false, workerRemoteBuf);
                    }
                    if (req > 0) {
                        workerRemoteBuf = ByteBuffer.allocateDirect(Math.max(req, workerRemoteBuf.capacity() * 2))
                                .order(ByteOrder.LITTLE_ENDIAN);
                        backend.nativeStepIntoBuffer(handle, 0L, false, true, false, workerRemoteBuf);
                    }
                    ran = workerRemoteBuf.getLong(0);
                    stopReason = (int) workerRemoteBuf.getLong(8);
                    tier = (int) workerRemoteBuf.getLong(16);
                    compiles = workerRemoteBuf.getLong(24);
                    jitBytes = workerRemoteBuf.getLong(32);
                    elapsedNs = workerRemoteBuf.getLong(40);
                    totalTicks = workerRemoteBuf.getLong(48);
                    int blockPalLen = (int) workerRemoteBuf.getLong(56);
                    int itemPalLen = (int) workerRemoteBuf.getLong(64);
                    int blkCnt = (int) workerRemoteBuf.getLong(72);
                    int cmpCnt = (int) workerRemoteBuf.getLong(80);
                    int invCnt = (int) workerRemoteBuf.getLong(88);
                    int used = NativeTickBridge.BUFFER_HEADER_BYTES + (blkCnt * 4 + cmpCnt * 4 + invCnt * 6) * 4;

                    // Pre-fetch any auxiliary data ON THE WORKER THREAD so the Minecraft server thread
                    // NEVER blocks on a synchronous TCP RPC while flushing remote frames.
                    if (remoteKnownBlockPalLen == 0) {
                        remoteKnownBlockPalLen = paletteDescriptors.size();
                    }
                    if (remoteKnownItemPalLen == 0) {
                        remoteKnownItemPalLen = itemPaletteCache.size();
                    }
                    int blockPalBase = remoteKnownBlockPalLen;
                    int itemPalBase = remoteKnownItemPalLen;
                    String[] addedBlockPal = null;
                    if (blockPalLen > remoteKnownBlockPalLen) {
                        addedBlockPal = backend.nativeFetchPaletteSince(handle, remoteKnownBlockPalLen);
                        if (addedBlockPal != null) {
                            remoteKnownBlockPalLen += addedBlockPal.length;
                        }
                    }
                    String[] addedItemPal = null;
                    if (itemPalLen > remoteKnownItemPalLen) {
                        addedItemPal = backend.nativeFetchItemPaletteSince(handle, remoteKnownItemPalLen);
                        if (addedItemPal != null) {
                            remoteKnownItemPalLen += addedItemPal.length;
                        }
                    }
                    boolean smoothRealtime = !activeWarp && (paused || rate <= 2.0);
                    int[] blockEvents = (recordingBlockEvents && smoothRealtime && blkCnt > 0)
                            ? backend.nativeDrainBlockEvents(handle) : null;
                    int[] movingBlocks = smoothRealtime
                            ? backend.nativeFetchMovingBlocks(handle) : null;
                    double[] entities = hasOwnedEntities
                            ? backend.nativeFetchEntities(handle) : null;
                    String[] exitedItems = null;
                    String[] exitedArrows = null;
                    String[] exitedCarts = null;
                    remoteStepCounter++;
                    if (hasOwnedEntities) {
                        exitedItems = backend.nativeDrainExitedItems(handle);
                        exitedArrows = backend.nativeDrainExitedArrows(handle);
                        exitedCarts = backend.nativeDrainExitedMinecarts(handle);
                    } else if (blkCnt > 0 && (remoteStepCounter & 7L) == 0L) {
                        exitedItems = backend.nativeDrainExitedItems(handle);
                        exitedArrows = backend.nativeDrainExitedArrows(handle);
                    }

                    if (blkCnt > 0 || cmpCnt > 0 || invCnt > 0
                            || addedBlockPal != null || addedItemPal != null
                            || blockEvents != null || movingBlocks != null || entities != null
                            || exitedItems != null || exitedArrows != null || exitedCarts != null
                            || readyRemoteFrame.get() == null) {
                        byte[] copy = new byte[used];
                        workerRemoteBuf.position(0);
                        workerRemoteBuf.get(copy, 0, used);
                        RemoteFrame next = new RemoteFrame(
                                copy, blockPalBase, addedBlockPal, itemPalBase, addedItemPal,
                                blockEvents, movingBlocks, entities,
                                exitedItems, exitedArrows, exitedCarts);
                        // Take the unconsumed frame out first so the server thread cannot apply it too.
                        RemoteFrame unconsumed = readyRemoteFrame.getAndSet(null);
                        readyRemoteFrame.set(unconsumed == null ? next : unconsumed.followedBy(next));
                    }
                    if (elapsedNs > 0 && ran > 0) {
                        long nsPerTick = Math.max(1L, elapsedNs / ran);
                        long target = 40_000_000L / nsPerTick; // 40ms of remote CPU work per RPC
                        workerSliceTicks = Math.max(64L, Math.min(500_000L, target));
                    }
                } else {
                    boolean wantRecord = !activeWarp && (paused || rate <= 2.0);
                    if (wantRecord != recordingBlockEvents) {
                        recordingBlockEvents = wantRecord;
                        backend.nativeSetRecordBlockEvents(handle, wantRecord);
                    }
                    long[] raw = backend.nativeStep(handle, sliceTicks, stopOnQuiescent);
                    ran = raw[0];
                    stopReason = (int) raw[1];
                    tier = (int) raw[2];
                    compiles = raw[3];
                    jitBytes = raw[4];
                    elapsedNs = raw[5];
                    totalTicks = raw[6];
                    if (elapsedNs > 0 && ran > 0) {
                        long nsPerTick = Math.max(1L, elapsedNs / ran);
                        long target = WORKER_SLICE_TARGET_NS / nsPerTick;
                        workerSliceTicks = Math.max(4L, Math.min(65_536L, target));
                    }
                }

                lastStats = new StepStats(ran, stopReason, tier, compiles, jitBytes, elapsedNs, totalTicks);

                if (activeWarp) {
                    warpExecutedTicks += ran;
                    warpStopReason = stopReason;
                    if (warpExecutedTicks >= warpRequestedTicks
                            || (warpStopOnQuiescent && stopReason == 1)
                            || stopReason == 3
                            || stopReason == 4
                            || stopReason == 5) {
                        finishWarpLocked();
                        if (stopReason == 5) {
                            paused = true;
                            queuedBgTicks = 0;
                        }
                    }
                } else {
                    queuedBgTicks = Math.max(0L, queuedBgTicks - ran);
                    if (stopReason == 3 || stopReason == 4 || stopReason == 5) {
                        paused = true;
                        queuedBgTicks = 0;
                    }
                }
            } catch (RuntimeException e) {
                if (backend.isRemote() && !closed) {
                    NucleationTickMod.LOGGER.warn(
                            "[nucleation-tick] Remote worker connection lost for region '{}' ({}); scheduling auto-recovery.",
                            name, e.getMessage());
                    activeWarp = false;
                    queuedBgTicks = 0;
                    pendingRemoteTicks.set(0L);
                    needsRemoteRecovery.set(true);
                    return;
                }
                NucleationTickMod.LOGGER.error(
                        "[nucleation-tick] Worker error on region '{}'; pausing.", name, e);
                paused = true;
                activeWarp = false;
                queuedBgTicks = 0;
            } finally {
                nativeLock.unlock();
            }
        }
    }

    private void finishWarpLocked() {
        long elapsedNs = System.nanoTime() - warpStartNs;
        double totalMs = elapsedNs / 1e6;
        double tps = elapsedNs > 0 ? (warpExecutedTicks * 1e9 / elapsedNs) : 0.0;
        StepStats st = lastStats;
        String stopName = switch (warpStopReason) {
            case 0 -> "Done";
            case 1 -> "Settled";
            case 2 -> "Time limit";
            case 3 -> "Loop guard";
            case 4 -> "Unsupported block";
            default -> "Done";
        };
        pendingWarpCompletionMessage = String.format(
                Locale.ROOT,
                "[Nucleation] Warp on '%s' finished: %,d ticks (%s • %s) in %.1f ms (%,.0f TPS).",
                name, warpExecutedTicks, stopName, st.modeName(), totalMs, tps
        );
        activeWarp = false;
        NucleationClientSync.markDirty();
    }

    private void withNativeLock(Runnable r) {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            r.run();
        } finally {
            nativeLock.unlock();
        }
    }

    private void syncPlayersLocked(ServerLevel level) {
        if (!hasOwnedEntities && !hasPlayerSensitiveBlocks) {
            return;
        }
        List<ServerPlayer> players = level.players();
        if (players.isEmpty()) {
            lastSyncedPlayerPose.clear();
            return;
        }
        if (lastSyncedPlayerPose.size() > players.size() + 8) {
            lastSyncedPlayerPose.clear();
        }
        BoundingBox nearbyBox = hasOwnedEntities ? null : box.inflatedBy(48);
        for (int i = 0, n = players.size(); i < n; i++) {
            ServerPlayer player = players.get(i);
            if (nearbyBox != null && !nearbyBox.isInside(player.blockPosition())) {
                continue;
            }
            UUID uuid = player.getUUID();
            Vec3 p = player.position();
            double lx = p.x - originX;
            double ly = p.y - originY;
            double lz = p.z - originZ;
            float yaw = player.getYRot();
            float pitch = player.getXRot();
            double[] prev = lastSyncedPlayerPose.get(uuid);
            if (prev != null
                    && prev[0] == lx && prev[1] == ly && prev[2] == lz
                    && prev[3] == yaw && prev[4] == pitch) {
                continue;
            }
            if (prev == null) {
                prev = new double[5];
                lastSyncedPlayerPose.put(uuid, prev);
            }
            prev[0] = lx;
            prev[1] = ly;
            prev[2] = lz;
            prev[3] = yaw;
            prev[4] = pitch;
            long msb = uuid.getMostSignificantBits();
            long lsb = uuid.getLeastSignificantBits();
            backend.nativeSetPlayer(
                    handle,
                    (int) (msb >>> 32),
                    (int) msb,
                    (int) (lsb >>> 32),
                    (int) lsb,
                    lx, ly, lz,
                    yaw, pitch
            );
        }
    }

    /** Caller must hold {@link #nativeLock}. */
    private void drainIntoDirectBufferLocked(
            long ticks,
            boolean stopOnQuiescent,
            boolean drainDeltas,
            boolean forceFullSync
    ) {
        boolean wantRecord = !activeWarp && (paused || rate <= 2.0);
        if (wantRecord != recordingBlockEvents) {
            recordingBlockEvents = wantRecord;
            backend.nativeSetRecordBlockEvents(handle, wantRecord);
        }
        int needed = backend.nativeStepIntoBuffer(
                handle, ticks, stopOnQuiescent, drainDeltas, forceFullSync, directBuf);
        if (needed > 0) {
            int newCap = Math.max(directBuf.capacity() * 2, needed + 4096);
            directBuf = ByteBuffer.allocateDirect(newCap).order(ByteOrder.nativeOrder());
            int retry = backend.nativeStepIntoBuffer(
                    handle, 0L, false, drainDeltas, forceFullSync, directBuf);
            if (retry != 0) {
                throw new IllegalStateException("DirectByteBuffer retry failed: needed=" + retry);
            }
        }
        if (drainDeltas) {
            this.prefetchedExitedItems = backend.nativeDrainExitedItems(handle);
            this.prefetchedExitedArrows = backend.nativeDrainExitedArrows(handle);
            this.prefetchedExitedCarts = !nativeEntityToUuid.isEmpty()
                    ? backend.nativeDrainExitedMinecarts(handle) : null;
            this.hasPrefetchedExited = true;
            absorbReadyRemoteFrame();
        }
    }

    /**
     * Puts the worker thread's unconsumed deltas in front of the ones just drained. Applying that
     * frame afterwards would write older blocks over newer ones.
     */
    private void absorbReadyRemoteFrame() {
        RemoteFrame ready = readyRemoteFrame.getAndSet(null);
        if (ready == null) {
            return;
        }
        long words = directBuf.getLong(72) * 4 + directBuf.getLong(80) * 4 + directBuf.getLong(88) * 6;
        byte[] drained = new byte[Math.toIntExact(NativeTickBridge.BUFFER_HEADER_BYTES + words * 4)];
        directBuf.get(0, drained);
        long ticksRun = directBuf.getLong(0);
        byte[] merged = StepFrames.merge(ready.buffer(), drained);
        if (directBuf.capacity() < merged.length) {
            directBuf = ByteBuffer.allocateDirect(Math.max(merged.length, directBuf.capacity() * 2))
                    .order(ByteOrder.LITTLE_ENDIAN);
        }
        directBuf.clear();
        directBuf.put(0, merged);
        directBuf.putLong(0, ticksRun);
        prefetchedExitedItems = StepFrames.concat(ready.exitedItems(), prefetchedExitedItems);
        prefetchedExitedArrows = StepFrames.concat(ready.exitedArrows(), prefetchedExitedArrows);
        prefetchedExitedCarts = StepFrames.concat(ready.exitedCarts(), prefetchedExitedCarts);
    }

    private void syncPalettes(ServerLevel level, int expectedBlockPalLen, int expectedItemPalLen) {
        if (expectedBlockPalLen > paletteDescriptors.size()) {
            String[] added = backend.nativeFetchPaletteSince(handle, paletteDescriptors.size());
            if (added != null && added.length > 0) {
                for (String desc : added) {
                    paletteDescriptors.add(desc);
                    // O(1) hit for states already seen during bind; companion states parse lazily on first delta!
                    paletteCache.add(knownBlockStates.get(desc));
                }
            }
        }
        if (expectedItemPalLen > itemPaletteCache.size()) {
            String[] addedItems = backend.nativeFetchItemPaletteSince(handle, itemPaletteCache.size());
            if (addedItems != null && addedItems.length > 0) {
                for (String itemSpec : addedItems) {
                    itemPaletteCache.add(decodeItemTemplate(itemSpec));
                }
            }
        }
    }

    private BlockState resolveBlockState(ServerLevel level, int sid) {
        BlockState cached = paletteCache.get(sid);
        if (cached != null) {
            return cached;
        }
        String desc = paletteDescriptors.get(sid);
        BlockState parsed;
        try {
            parsed = BlockStateParser.parseForBlock(level.holderLookup(Registries.BLOCK), desc, false).blockState();
        } catch (CommandSyntaxException e) {
            NucleationTickMod.LOGGER.warn(
                    "[nucleation-tick] Could not parse state descriptor '{}': {}",
                    desc, e.getMessage());
            parsed = Blocks.AIR.defaultBlockState();
        }
        paletteCache.set(sid, parsed);
        knownBlockStates.put(desc, parsed);
        return parsed;
    }

    /**
     * Non-blocking background worker feeder used when visual block-delta overflow
     * spans multiple ticks so background simulation TPS never starves.
     */
    private void feedBackgroundWorkerNonBlocking() {
        if (backend.isRemote()) {
            ensureWorkerStarted();
            if (!activeWarp && !paused && rate > 0.0) {
                rateAccumulator += rate;
                long due = (long) Math.floor(rateAccumulator + 1e-9);
                if (due > 0L) {
                    rateAccumulator = Math.max(0.0, rateAccumulator - due);
                    long maxBacklog = Math.max(8L, Math.round(rate * 50.0));
                    pendingRemoteTicks.updateAndGet(cur -> Math.min(maxBacklog, cur + due));
                    if (nativeLock.tryLock()) {
                        try {
                            workerWake.signal();
                        } finally {
                            nativeLock.unlock();
                        }
                    }
                }
            }
            return;
        }
        if (activeWarp || (!paused && rate > INLINE_RATE_THRESHOLD)) {
            ensureWorkerStarted();
            if (nativeLock.tryLock()) {
                try {
                    if (!activeWarp && !paused && rate > 0.0) {
                        long rateTicks = Math.max(1L, Math.round(rate));
                        long maxBacklog = Math.max(rateTicks * 2L, 64L);
                        queuedBgTicks = Math.min(maxBacklog, queuedBgTicks + rateTicks);
                    }
                    lastQueuedBgTicks = queuedBgTicks;
                    if (activeWarp || queuedBgTicks > 0) {
                        workerWake.signal();
                    }
                } finally {
                    nativeLock.unlock();
                }
            }
        }
    }

    private static boolean anyPlayerTrackingChunk(
            List<ServerPlayer> players,
            ChunkMap chunkMap,
            int cx,
            int cz
    ) {
        for (int p = 0, n = players.size(); p < n; p++) {
            if (chunkMap.isChunkTracked(players.get(p), cx, cz)) {
                return true;
            }
        }
        return false;
    }

    private static boolean anyPlayerViewingChunk(
            List<ServerPlayer> players,
            int cx,
            int cz
    ) {
        for (int p = 0, n = players.size(); p < n; p++) {
            if (players.get(p).getChunkTrackingView().contains(cx, cz)) {
                return true;
            }
        }
        return false;
    }

    private FlushChunkEntry resolveFlushChunkEntry(
            ServerLevel level,
            ServerChunkCache chunkSource,
            List<ServerPlayer> players,
            boolean hasAnyPlayers,
            int cx,
            int cz
    ) {
        long packed = ChunkPos.pack(cx, cz);
        FlushChunkEntry entry = flushChunkCache.get(packed);
        if (entry != null) {
            return entry;
        }
        LevelChunk ch = chunkSource.getChunkNow(cx, cz);
        if (ch == null) {
            ch = level.getChunk(cx, cz);
        }
        if (flushChunkPoolUsed < flushChunkPool.size()) {
            entry = flushChunkPool.get(flushChunkPoolUsed++);
        } else {
            entry = new FlushChunkEntry();
            flushChunkPool.add(entry);
            flushChunkPoolUsed++;
        }
        boolean tracked = hasAnyPlayers && anyPlayerTrackingChunk(players, chunkSource.chunkMap, cx, cz);
        boolean viewed = tracked || (hasAnyPlayers && anyPlayerViewingChunk(players, cx, cz));
        entry.init(ch, tracked, viewed);
        flushChunkCache.put(packed, entry);
        return entry;
    }

    private LevelChunk resolveFlushChunk(
            ServerLevel level,
            ServerChunkCache chunkSource,
            int cx,
            int cz
    ) {
        long packed = ChunkPos.pack(cx, cz);
        FlushChunkEntry cached = flushChunkCache.get(packed);
        if (cached != null) {
            return cached.chunk;
        }
        LevelChunk ch = chunkSource.getChunkNow(cx, cz);
        return ch != null ? ch : level.getChunk(cx, cz);
    }

    private void clearFlushChunkCache() {
        for (int i = 0; i < flushChunkPoolUsed; i++) {
            flushChunkPool.get(i).clear();
        }
        flushChunkPoolUsed = 0;
        flushChunkCache.clear();
    }

    /**
     * Asynchronously re-primes skylight sources and queues chunk relight on MC's
     * background light thread for chunks that took the high-rate / remote-map
     * skylight-skip fast path.
     */
    private void drainDeferredRelights(ServerLevel level, int maxChunks) {
        drainDeferredRelights(level, maxChunks, false);
    }

    private void drainDeferredRelights(ServerLevel level, int maxChunks, boolean onlyPlayerViewed) {
        if (deferredRelightChunks.isEmpty() || level == null) {
            return;
        }
        ServerChunkCache chunkSource = level.getChunkSource();
        var lightEngine = chunkSource.getLightEngine();
        List<ServerPlayer> players = onlyPlayerViewed ? level.players() : null;
        if (onlyPlayerViewed && players.isEmpty()) {
            return;
        }
        LongIterator it = deferredRelightChunks.iterator();
        int done = 0;
        while (it.hasNext() && done < maxChunks) {
            long packed = it.nextLong();
            int cx = ChunkPos.getX(packed);
            int cz = ChunkPos.getZ(packed);
            if (onlyPlayerViewed && !anyPlayerViewingChunk(players, cx, cz)) {
                continue;
            }
            it.remove();
            LevelChunk ch = chunkSource.getChunkNow(cx, cz);
            if (ch != null) {
                ch.getSkyLightSources().fillFrom(ch);
                lightEngine.lightChunk(ch, false);
                done++;
            }
        }
    }

    /**
     * Fast direct chunk-section state write with three tiers:
     * <ol>
     *   <li>Property-only redstone changes (wire/repeater/observer/etc.): bypasses
     *       heightmaps, LightEngine, POI, and BE checks completely.</li>
     *   <li>Safe non-BE, non-fluid, non-POI swaps with identical light properties
     *       (or zero light emission during high-rate / warp / remote-map
     *       {@code fastLightSkip}, and light-emitting blocks on remote unviewed
     *       {@code VISUAL_MAP_ONLY} chunks): writes directly to
     *       {@link LevelChunkSection}, updates the 4 cached {@link Heightmap}
     *       references directly (zero {@code EnumMap.get} per block), maintains
     *       section emptiness status, and avoids synchronous skylight walks while
     *       recording the chunk for async relight on settle or player approach.</li>
     *   <li>Fallback to {@link LevelChunk#setBlockState} for BEs, fluids, POIs,
     *       and player-visible light-emitting blocks (lamps, torches, copper bulbs).</li>
     * </ol>
     */
    private static void safeMarkUnsaved(LevelChunk chunk, FlushChunkEntry entry) {
        if (entry != null && entry.markedUnsaved) {
            return;
        }
        try {
            chunk.markUnsaved();
            if (entry != null) {
                entry.markedUnsaved = true;
            }
        } catch (RuntimeException e) {
            NucleationTickMod.LOGGER.warn(
                    "[nucleation-tick] Ignored ChunkMap.setChunkUnsaved error for chunk {}: {}",
                    chunk.getPos(), e.toString());
        }
    }

    private BlockState applyBlockStateFast(
            ServerChunkCache chunkSource,
            LevelChunk chunk,
            FlushChunkEntry chunkEntry,
            Heightmap hmMotionBlocking,
            Heightmap hmMotionBlockingNoLeaves,
            Heightmap hmOceanFloor,
            Heightmap hmWorldSurface,
            BlockPos wp,
            BlockState newState,
            boolean fastLightSkip,
            boolean remoteMapOnlyChunk
    ) {
        int wy = wp.getY();
        int secIdx = chunk.getSectionIndex(wy);
        LevelChunkSection[] sections = chunk.getSections();
        if (secIdx >= 0 && secIdx < sections.length) {
            LevelChunkSection section = sections[secIdx];
            if (section != null) {
                boolean wasOnlyAir = section.hasOnlyAir();
                if (wasOnlyAir && newState.isAir()) {
                    return null;
                }
                int lx = wp.getX() & 15;
                int ly = wy & 15;
                int lz = wp.getZ() & 15;
                BlockState cur = section.getBlockState(lx, ly, lz);
                if (cur == newState) {
                    return cur;
                }
                if (!wasOnlyAir && cur.getBlock() == newState.getBlock()) {
                    Block b = cur.getBlock();
                    if (isFastSectionFlushBlock(b)) {
                        section.setBlockState(lx, ly, lz, newState, false);
                        safeMarkUnsaved(chunk, chunkEntry);
                        return cur;
                    }
                    if (fastLightSkip && isFastLightToggleBlock(b)) {
                        section.setBlockState(lx, ly, lz, newState, false);
                        deferredRelightChunks.add(chunk.getPos().pack());
                        safeMarkUnsaved(chunk, chunkEntry);
                        return cur;
                    }
                }
                if (!cur.hasBlockEntity()
                        && !newState.hasBlockEntity()
                        && cur.getFluidState().isEmpty()
                        && newState.getFluidState().isEmpty()
                        && !PoiTypes.hasPoi(cur)
                        && !PoiTypes.hasPoi(newState)) {
                    boolean sameLight = !LightEngine.hasDifferentLightProperties(cur, newState);
                    boolean zeroEmission = cur.getLightEmission() == 0 && newState.getLightEmission() == 0;
                    boolean skipLightNow = fastLightSkip && zeroEmission;
                    if (sameLight || skipLightNow || remoteMapOnlyChunk) {
                        section.setBlockState(lx, ly, lz, newState, false);
                        hmMotionBlocking.update(lx, wy, lz, newState);
                        hmMotionBlockingNoLeaves.update(lx, wy, lz, newState);
                        hmOceanFloor.update(lx, wy, lz, newState);
                        hmWorldSurface.update(lx, wy, lz, newState);
                        boolean nowOnlyAir = section.hasOnlyAir();
                        if (wasOnlyAir != nowOnlyAir) {
                            int secY = SectionPos.blockToSectionCoord(wy);
                            chunkSource.getLightEngine().updateSectionStatus(
                                    SectionPos.of(chunk.getPos().x(), secY, chunk.getPos().z()), nowOnlyAir);
                            chunkSource.onSectionEmptinessChanged(
                                    chunk.getPos().x(), secY, chunk.getPos().z(), nowOnlyAir);
                        }
                        if (!sameLight) {
                            if (remoteMapOnlyChunk && !zeroEmission) {
                                // Remote light-emitting display block (e.g. Redstone Lamp / Copper Bulb):
                                // enqueue async block-light check without main-thread skyLightSources walk.
                                chunkSource.getLightEngine().checkBlock(wp);
                            }
                            deferredRelightChunks.add(chunk.getPos().pack());
                        }
                        safeMarkUnsaved(chunk, chunkEntry);
                        return cur;
                    }
                }
                if (!wasOnlyAir && cur.getBlock() != newState.getBlock() && cur.hasBlockEntity()) {
                    BlockEntity oldBe = chunk.getBlockEntity(wp);
                    if (oldBe instanceof Clearable clearable) {
                        clearable.clearContent();
                    }
                }
            }
        }
        return chunk.setBlockState(wp, newState, FLUSH_FLAGS);
    }

    private static boolean isFastSectionFlushBlock(Block b) {
        return b == Blocks.REDSTONE_WIRE
                || b instanceof RepeaterBlock
                || b instanceof ComparatorBlock
                || b instanceof ObserverBlock
                || b instanceof TargetBlock
                || b instanceof LeverBlock
                || b instanceof ButtonBlock
                || b instanceof NoteBlock
                || b instanceof PoweredRailBlock
                || b instanceof DetectorRailBlock;
    }

    private static boolean isFastLightToggleBlock(Block b) {
        return b instanceof RedstoneTorchBlock
                || b instanceof RedstoneLampBlock
                || b instanceof CopperBulbBlock;
    }

    private static String encodeItemSpec(ItemStack stack) {
        String baseId = BuiltInRegistries.ITEM.getKey(stack.getItem()).toString();
        ItemContainerContents container = stack.get(DataComponents.CONTAINER);
        if (container == null || container.size() == 0) {
            return baseId;
        }
        List<ItemStack> nested = new ArrayList<>(container.size());
        container.itemCopies().forEach(nested::add);
        boolean anyNonEmpty = false;
        for (ItemStack s : nested) {
            if (!s.isEmpty()) {
                anyNonEmpty = true;
                break;
            }
        }
        if (!anyNonEmpty) {
            return baseId;
        }
        StringBuilder sb = new StringBuilder(baseId.length() + 1 + nested.size() * 24);
        sb.append(baseId).append('|');
        boolean first = true;
        for (int s = 0; s < nested.size(); s++) {
            ItemStack inner = nested.get(s);
            if (inner.isEmpty()) {
                continue;
            }
            if (!first) {
                sb.append(',');
            }
            first = false;
            sb.append(s)
                    .append(':')
                    .append(inner.getCount())
                    .append(':')
                    .append(BuiltInRegistries.ITEM.getKey(inner.getItem()));
        }
        return sb.toString();
    }

    private static ItemStack decodeItemTemplate(String spec) {
        int sep = spec.indexOf('|');
        if (sep < 0) {
            Item item = BuiltInRegistries.ITEM.getValue(Identifier.parse(spec));
            return new ItemStack(item, 1);
        }
        String baseId = spec.substring(0, sep);
        Item item = BuiltInRegistries.ITEM.getValue(Identifier.parse(baseId));
        ItemStack template = new ItemStack(item, 1);
        String rest = spec.substring(sep + 1);
        if (!rest.isEmpty()) {
            List<ItemStack> nested = new ArrayList<>();
            for (String entry : rest.split(",")) {
                int c1 = entry.indexOf(':');
                int c2 = c1 >= 0 ? entry.indexOf(':', c1 + 1) : -1;
                if (c1 <= 0 || c2 <= c1 + 1) {
                    continue;
                }
                int slot = Integer.parseInt(entry.substring(0, c1));
                int count = Integer.parseInt(entry.substring(c1 + 1, c2));
                String innerId = entry.substring(c2 + 1);
                if (slot < 0 || slot >= 27 || count <= 0 || innerId.isEmpty()) {
                    continue;
                }
                while (nested.size() <= slot) {
                    nested.add(ItemStack.EMPTY);
                }
                Item innerItem = BuiltInRegistries.ITEM.getValue(Identifier.parse(innerId));
                nested.set(slot, new ItemStack(innerItem, count));
            }
            if (!nested.isEmpty()) {
                template.set(DataComponents.CONTAINER, ItemContainerContents.fromItems(nested));
            }
        }
        return template;
    }

    private void applyDirectBufferToLevel(ServerLevel level, boolean ignoreBudget) {
        applyDirectBufferToLevel(level, ignoreBudget, null);
    }

    private void applyDirectBufferToLevel(ServerLevel level, boolean ignoreBudget, RemoteFrame remoteFrame) {
        long t0 = System.nanoTime();
        ByteBuffer buf = this.directBuf;

        // Apply any prefetched remote palette additions off-lock before reading deltas
        if (remoteFrame != null) {
            if (remoteFrame.addedBlockPalette() != null) {
                // A direct step on this thread may have fetched some of these already.
                String[] added = remoteFrame.addedBlockPalette();
                for (int i = 0; i < added.length; i++) {
                    if (remoteFrame.blockPaletteBase() + i == paletteDescriptors.size()) {
                        paletteDescriptors.add(added[i]);
                        paletteCache.add(knownBlockStates.get(added[i]));
                    }
                }
            }
            if (remoteFrame.addedItemPalette() != null) {
                String[] added = remoteFrame.addedItemPalette();
                for (int i = 0; i < added.length; i++) {
                    if (remoteFrame.itemPaletteBase() + i == itemPaletteCache.size()) {
                        itemPaletteCache.add(decodeItemTemplate(added[i]));
                    }
                }
            }
        }

        long ticksRun = buf.getLong(0);
        int stopReason = (int) buf.getLong(8);
        int tier = (int) buf.getLong(16);
        long compiledCompiles = buf.getLong(24);
        long jitCodeBytes = buf.getLong(32);
        long elapsedNs = buf.getLong(40);
        long totalTicks = buf.getLong(48);
        int blockPalLen = (int) buf.getLong(56);
        int itemPalLen = (int) buf.getLong(64);
        int blockDeltaCount = (int) buf.getLong(72);
        int compDeltaCount = (int) buf.getLong(80);
        int invDeltaCount = (int) buf.getLong(88);

        if (ticksRun > 0 || lastStats.totalTicks() == 0
                || (ignoreBudget && totalTicks != lastStats.totalTicks())) {
            lastStats = new StepStats(
                    ticksRun, stopReason, tier, compiledCompiles, jitCodeBytes, elapsedNs, totalTicks);
        }
        lastBlockDeltas = blockDeltaCount;
        long randomTickDelta = randomTickScheduler.consumeSimTickDelta(totalTicks, ignoreBudget);
        boolean warpBurst = activeWarp || pendingWarpCompletionMessage != null;
        // Async fast regions (rate > INLINE_RATE_THRESHOLD) step ticks in workerLoop
        // and drain here with ticksRun == 0, so also detect progress via totalTicks!
        boolean entitiesNeedSync = ticksRun > 0 || ignoreBudget || totalTicks != lastEntitySyncTick;

        if (blockDeltaCount == 0 && compDeltaCount == 0 && invDeltaCount == 0) {
            if (entitiesNeedSync) {
                if (remoteFrame != null) {
                    applyExitedEntities(level, remoteFrame.exitedItems(), remoteFrame.exitedArrows(), remoteFrame.exitedCarts());
                    if (!nativeEntityToUuid.isEmpty() && remoteFrame.entities() != null) {
                        applyNativeEntitiesToLevel(level, remoteFrame.entities());
                    }
                    if (remoteFrame.movingBlocks() != null) {
                        applyMovingPistonsToLevel(level, (int) ticksRun, remoteFrame.movingBlocks());
                    }
                } else {
                    drainAndHandOffExitedEntities(level);
                    if (!nativeEntityToUuid.isEmpty()) {
                        syncNativeEntitiesToLevel(level);
                    }
                    syncMovingPistonsToLevel(level, (int) ticksRun);
                }
                if (ticksRun > 0 && !paused && rate <= 2.0) {
                    G4mespeedBridge.onRegionSimTickAdvanced(level, this, (int) ticksRun);
                }
                lastEntitySyncTick = totalTicks;
            }
            if (randomTickDelta > 0L) {
                runRegionRandomTicks(level, randomTickDelta, warpBurst);
            }
            lastFlushNs = System.nanoTime() - t0;
            return;
        }

        if (blockPalLen > paletteCache.size() || itemPalLen > itemPaletteCache.size()) {
            withNativeLock(() -> {
                if (handle != 0) {
                    syncPalettes(level, blockPalLen, itemPalLen);
                }
            });
        }

        // Smooth slow-mo / normal-speed piston animations:
        // Vanilla & G4mespeed clients create PistonMovingBlockEntity via
        // ClientboundBlockEventPacket (MovingPistonBlock.newBlockEntity() returns null,
        // so ClientboundBlockEntityDataPacket alone is dropped by the client unless
        // G4mespeed's paranoidMode is enabled). Emit executed piston block events
        // BEFORE overwriting pre-move blocks so client PistonBaseBlock.triggerEvent
        // sees the exact pre-move blocks and smoothly glides 0.0 -> 0.5 -> 1.0!
        boolean smoothRealtimeSync = !activeWarp && (paused || rate <= 2.0);
        if (recordingBlockEvents) {
            int[] events;
            if (remoteFrame != null) {
                events = remoteFrame.blockEvents();
            } else {
                final int[][] evHolder = new int[1][];
                withNativeLock(() -> {
                    if (handle != 0) {
                        evHolder[0] = backend.nativeDrainBlockEvents(handle);
                    }
                });
                events = evHolder[0];
            }
            if (!ignoreBudget && smoothRealtimeSync && events != null && events.length >= 6) {
                ServerChunkCache evChunkSource = level.getChunkSource();
                for (int i = 0; i + 5 < events.length; i += 6) {
                    int wx = originX + events[i];
                    int wy = originY + events[i + 1];
                    int wz = originZ + events[i + 2];
                    int stateId = events[i + 3];
                    int eventId = events[i + 4];
                    int param = events[i + 5];
                    if (stateId < 0 || stateId >= paletteCache.size()) {
                        continue;
                    }
                    Block block = resolveBlockState(level, stateId).getBlock();
                    if (!(block instanceof PistonBaseBlock)) {
                        continue;
                    }
                    BlockPos evPos = new BlockPos(wx, wy, wz);
                    ClientboundBlockEventPacket evPkt =
                            new ClientboundBlockEventPacket(evPos, block, eventId, param);
                    for (ServerPlayer sp : evChunkSource.chunkMap.getPlayers(new ChunkPos(wx >> 4, wz >> 4), false)) {
                        sp.connection.send(evPkt);
                    }
                }
            }
        }

        // Older blocks still waiting for flush budget must land before newer ones.
        if (overflowCursor < overflowCount) {
            flushOverflowBlockDeltas(level, Long.MAX_VALUE);
        }

        long budgetDeadline = (!ignoreBudget && flushBudgetMs > 0 && blockDeltaCount > 256)
                ? (t0 + flushBudgetMs * 1_000_000L)
                : Long.MAX_VALUE;

        int off = NativeTickBridge.BUFFER_HEADER_BYTES;
        ServerChunkCache chunkSource = level.getChunkSource();
        BlockPos.MutableBlockPos wp = new BlockPos.MutableBlockPos();
        Set<LevelChunk> touchedChunks = smoothRealtimeSync ? new HashSet<>(8) : null;
        boolean fastLightSkip = !ignoreBudget && (activeWarp || rate > 2.0);
        boolean visualMapOnly = (visualSkipMask & NativeTickBridge.VISUAL_MAP_ONLY) != 0;
        List<ServerPlayer> levelPlayers = level.players();
        boolean hasAnyPlayers = !levelPlayers.isEmpty();

        FlushChunkEntry cachedEntry = null;
        LevelChunk cachedChunk = null;
        int cachedCx = Integer.MIN_VALUE;
        int cachedCz = Integer.MIN_VALUE;

        NucleationRegionManager.beginFlush();
        try {
            // 1. Apply net block deltas (checking budget every 256 blocks when > 256 deltas).
            int appliedBlocks = 0;
            boolean trackActivity = shaderOverlay.isActivityHighlightEnabled();
            int actMinX = Integer.MAX_VALUE, actMinY = Integer.MAX_VALUE, actMinZ = Integer.MAX_VALUE;
            int actMaxX = Integer.MIN_VALUE, actMaxY = Integer.MIN_VALUE, actMaxZ = Integer.MIN_VALUE;
            boolean hasMaps = mapSyncer.hasOverlappingMaps();
            for (int i = 0; i < blockDeltaCount; i++) {
                if (budgetDeadline != Long.MAX_VALUE && (i & 63) == 63 && System.nanoTime() >= budgetDeadline) {
                    int remaining = blockDeltaCount - i;
                    int[] stash = new int[remaining * 4];
                    int stashOff = off;
                    for (int k = 0; k < stash.length; k++) {
                        stash[k] = buf.getInt(stashOff);
                        stashOff += 4;
                    }
                    this.overflowBlockDeltas = stash;
                    this.overflowCursor = 0;
                    this.overflowCount = remaining;
                    off += remaining * 16;
                    break;
                }

                int lx = buf.getInt(off);
                int ly = buf.getInt(off + 4);
                int lz = buf.getInt(off + 8);
                int sid = buf.getInt(off + 12);
                off += 16;
                appliedBlocks++;

                if (sid < 0 || sid >= paletteCache.size()) {
                    continue;
                }
                int wx = originX + lx;
                int wy = originY + ly;
                int wz = originZ + lz;
                wp.set(wx, wy, wz);

                int cx = wx >> 4;
                int cz = wz >> 4;
                if (cx != cachedCx || cz != cachedCz) {
                    cachedEntry = resolveFlushChunkEntry(level, chunkSource, levelPlayers, hasAnyPlayers, cx, cz);
                    cachedChunk = cachedEntry.chunk;
                    cachedCx = cx;
                    cachedCz = cz;
                }

                BlockState newState = resolveBlockState(level, sid);
                boolean remoteMapOnlyChunk = !ignoreBudget && visualMapOnly && !cachedEntry.viewedByPlayer;
                BlockState oldState = applyBlockStateFast(
                        chunkSource, cachedChunk, cachedEntry,
                        cachedEntry.hmMotionBlocking, cachedEntry.hmMotionBlockingNoLeaves,
                        cachedEntry.hmOceanFloor, cachedEntry.hmWorldSurface,
                        wp, newState, fastLightSkip || remoteMapOnlyChunk, remoteMapOnlyChunk
                );
                if (oldState != null && oldState != newState) {
                    // Only queue client section-block broadcast packets when at least one player
                    // is tracking this chunk; players flying over remote displays still see live
                    // block updates while control-room players 150-400+ blocks away pay zero overhead.
                    if (cachedEntry.trackedByPlayer) {
                        if (!cachedEntry.holderRegistered) {
                            chunkSource.blockChanged(wp);
                            cachedEntry.holder = chunkSource.chunkMap.getUpdatingChunkIfPresent(cachedChunk.getPos().pack());
                            cachedEntry.holderRegistered = true;
                        } else if (cachedEntry.holder != null) {
                            cachedEntry.holder.blockChanged(wp);
                        } else {
                            chunkSource.blockChanged(wp);
                        }
                        if (touchedChunks != null) {
                            touchedChunks.add(cachedChunk);
                        }
                    }
                    if (hasMaps) {
                        mapSyncer.onBlockChanged(level, cachedChunk, wx, wy, wz, oldState, newState);
                    }
                    if (trackActivity) {
                        if (wx < actMinX) actMinX = wx;
                        if (wy < actMinY) actMinY = wy;
                        if (wz < actMinZ) actMinZ = wz;
                        if (wx > actMaxX) actMaxX = wx;
                        if (wy > actMaxY) actMaxY = wy;
                        if (wz > actMaxZ) actMaxZ = wz;
                    }

                    if (lx == simMinX || lx == simMaxX
                            || ly == simMinY || ly == simMaxY
                            || lz == simMinZ || lz == simMaxZ) {
                        deferredBoundaryPositions.add(wp.immutable());
                        deferredBoundaryStates.add(newState);
                    }
                }
            }
            lastBlockDeltas = appliedBlocks;
            if (trackActivity && actMinX <= actMaxX) {
                shaderOverlay.recordActiveBounds(actMinX, actMinY, actMinZ, actMaxX, actMaxY, actMaxZ);
            }

            // 2. Apply net comparator outputSignal deltas (chunk-cached BE lookup!).
            for (int i = 0; i < compDeltaCount; i++) {
                int lx = buf.getInt(off);
                int ly = buf.getInt(off + 4);
                int lz = buf.getInt(off + 8);
                int wx = originX + lx;
                int wy = originY + ly;
                int wz = originZ + lz;
                int sig = buf.getInt(off + 12);
                off += 16;

                wp.set(wx, wy, wz);
                int cx = wx >> 4;
                int cz = wz >> 4;
                if (cx != cachedCx || cz != cachedCz) {
                    cachedChunk = resolveFlushChunk(level, chunkSource, cx, cz);
                    cachedCx = cx;
                    cachedCz = cz;
                }
                BlockEntity be = cachedChunk.getBlockEntity(wp);
                if (be instanceof ComparatorBlockEntity comp) {
                    comp.setOutputSignal(sig);
                    safeMarkUnsaved(cachedChunk, null);
                }
                if (lx == simMinX || lx == simMaxX || ly == simMinY || ly == simMaxY || lz == simMinZ || lz == simMaxZ) {
                    deferredComparatorPositions.add(wp.immutable());
                }
            }

            // 3. Apply net inventory slot deltas (chunk-cached BE lookup, zero String parsing!).
            for (int i = 0; i < invDeltaCount; i++) {
                int lx = buf.getInt(off);
                int ly = buf.getInt(off + 4);
                int lz = buf.getInt(off + 8);
                int wx = originX + lx;
                int wy = originY + ly;
                int wz = originZ + lz;
                int slot = buf.getInt(off + 12);
                int count = buf.getInt(off + 16);
                int itemIdx = buf.getInt(off + 20);
                off += 24;

                wp.set(wx, wy, wz);
                int cx = wx >> 4;
                int cz = wz >> 4;
                if (cx != cachedCx || cz != cachedCz) {
                    cachedChunk = resolveFlushChunk(level, chunkSource, cx, cz);
                    cachedCx = cx;
                    cachedCz = cz;
                }
                BlockEntity be = cachedChunk.getBlockEntity(wp);
                if (be instanceof Container container && slot >= 0 && slot < container.getContainerSize()) {
                    if (count <= 0 || itemIdx < 0 || itemIdx >= itemPaletteCache.size()) {
                        container.setItem(slot, ItemStack.EMPTY);
                    } else {
                        container.setItem(slot, itemPaletteCache.get(itemIdx).copyWithCount(count));
                    }
                    be.setChanged();
                    lastSyncedContainerDigest.remove(wp.immutable());
                    if (!box.isInside(wp)) {
                        deferredHaloContainerPositions.add(wp.immutable());
                        deferredComparatorPositions.add(wp.immutable());
                    } else if (lx == simMinX || lx == simMaxX || ly == simMinY || ly == simMaxY || lz == simMinZ || lz == simMaxZ) {
                        deferredComparatorPositions.add(wp.immutable());
                    }
                }
            }
        } finally {
            clearFlushChunkCache();
            NucleationRegionManager.endFlush();
        }
        // Fire outgoing boundary notifications AFTER endFlush() so isFlushing() == false
        // and any cascading vanilla redstone bus updates propagate cleanly into other regions!
        dispatchDeferredBoundaryUpdates(level);
        // Because NucleationRegionManager.onServerTick runs in END_SERVER_TICK (after
        // ServerLevel.tick's broadcast pass), immediately flush touched ChunkHolders in
        // slow-mo / normal / paused mode so landed piston blocks & redstone changes
        // arrive in the exact same packet batch as ClientboundBlockEventPacket & GSServerSyncPacket!
        if (touchedChunks != null && !touchedChunks.isEmpty()) {
            for (LevelChunk ch : touchedChunks) {
                ChunkHolder holder = chunkSource.chunkMap.getUpdatingChunkIfPresent(ch.getPos().pack());
                if (holder != null) {
                    holder.broadcastChanges(ch);
                }
            }
        }
        // Only flush map display once the complete frame has landed (prevents tearing
        // when a huge warp frame temporarily overflows into overflowBlockDeltas).
        if (mapSyncer.hasOverlappingMaps() && overflowCursor >= overflowCount) {
            mapSyncer.flushDirtyPixels(level);
        }
        if (entitiesNeedSync) {
            if (remoteFrame != null) {
                applyExitedEntities(level, remoteFrame.exitedItems(), remoteFrame.exitedArrows(), remoteFrame.exitedCarts());
                if (!nativeEntityToUuid.isEmpty() && remoteFrame.entities() != null) {
                    applyNativeEntitiesToLevel(level, remoteFrame.entities());
                }
                if (remoteFrame.movingBlocks() != null) {
                    applyMovingPistonsToLevel(level, (int) ticksRun, remoteFrame.movingBlocks());
                }
            } else {
                drainAndHandOffExitedEntities(level);
                if (!nativeEntityToUuid.isEmpty()) {
                    syncNativeEntitiesToLevel(level);
                }
                syncMovingPistonsToLevel(level, (int) ticksRun);
            }
            if (ticksRun > 0 && !paused && rate <= 2.0) {
                G4mespeedBridge.onRegionSimTickAdvanced(level, this, (int) ticksRun);
            }
            lastEntitySyncTick = totalTicks;
        }
        if (randomTickDelta > 0L) {
            runRegionRandomTicks(level, randomTickDelta, warpBurst);
        }
        lastFlushNs = System.nanoTime() - t0;
    }

    /**
     * Runs region-scaled vanilla block/fluid random ticks and precipitation
     * proportional to the exact simulation ticks advanced ({@code deltaSimTicks}).
     *
     * <p>Skips chunk sections where {@code LevelChunkSection.isRandomlyTicking()}
     * is false in O(1), so pure redstone regions incur zero overhead. Any block
     * changes produced by random ticks (crops, saplings, sugar cane, bamboo,
     * cactus, grass, leaves, redstone ore, copper oxidation, ice melting, fire)
     * are silently synced into {@code mc-tick} so observers/pistons react at the
     * region's TPS without triggering player edit notices.
     */
    private void runRegionRandomTicks(ServerLevel level, long deltaSimTicks, boolean warpBurst) {
        if (deltaSimTicks <= 0L || closed || handle == 0) {
            return;
        }
        Integer speedObj = level.getGameRules().get(GameRules.RANDOM_TICK_SPEED);
        int randomTickSpeed = speedObj != null ? speedObj : 0;
        if (randomTickSpeed <= 0) {
            return;
        }

        int minX = box.minX(), minY = box.minY(), minZ = box.minZ();
        int maxX = box.maxX(), maxY = box.maxY(), maxZ = box.maxZ();
        ServerChunkCache chunkSource = level.getChunkSource();
        RandomSource rng = level.getRandom();

        // 1. Collect overlapping loaded sections that actually contain randomly ticking blocks/fluids.
        //    When a region has zero randomly ticking sections (e.g. pure redstone CPUs/displays),
        //    avoid re-scanning 4,000+ chunk sections on every single tick by checking every 40 ticks.
        int activeCount = 0;
        long totalActiveVol = 0L;
        int cap = 16;
        LevelChunkSection[] secs = null;
        int[] baseX = null, baseY = null, baseZ = null;
        int[] x0 = null, y0 = null, z0 = null;
        int[] dx = null, dy = null, dz = null;
        long[] prefixVol = null;

        boolean doSectionScan = randomTickHasActiveSections
                || warpBurst
                || (serverTickCounter - lastRandomTickEmptyScanTick >= 200L);
        if (doSectionScan) {
            secs = new LevelChunkSection[cap];
            baseX = new int[cap];
            baseY = new int[cap];
            baseZ = new int[cap];
            x0 = new int[cap];
            y0 = new int[cap];
            z0 = new int[cap];
            dx = new int[cap];
            dy = new int[cap];
            dz = new int[cap];
            prefixVol = new long[cap];

            int minCx = minX >> 4, maxCx = maxX >> 4;
            int minCz = minZ >> 4, maxCz = maxZ >> 4;
            for (int cx = minCx; cx <= maxCx; cx++) {
                int chunkMinX = cx << 4;
                int sx0 = Math.max(0, minX - chunkMinX);
                int sx1 = Math.min(15, maxX - chunkMinX);
                int sdx = sx1 - sx0 + 1;
                for (int cz = minCz; cz <= maxCz; cz++) {
                    LevelChunk chunk = chunkSource.getChunkNow(cx, cz);
                    if (chunk == null) {
                        continue;
                    }
                    int chunkMinZ = cz << 4;
                    int sz0 = Math.max(0, minZ - chunkMinZ);
                    int sz1 = Math.min(15, maxZ - chunkMinZ);
                    int sdz = sz1 - sz0 + 1;
                    LevelChunkSection[] chunkSections = chunk.getSections();
                    int minSecIdx = Math.max(0, chunk.getSectionIndex(minY));
                    int maxSecIdx = Math.min(chunkSections.length - 1, chunk.getSectionIndex(maxY));
                    for (int si = minSecIdx; si <= maxSecIdx; si++) {
                        LevelChunkSection sec = chunkSections[si];
                        if (sec == null || !sec.isRandomlyTicking()) {
                            continue;
                        }
                        int secMinY = SectionPos.sectionToBlockCoord(chunk.getSectionYFromSectionIndex(si));
                        int sy0 = Math.max(0, minY - secMinY);
                        int sy1 = Math.min(15, maxY - secMinY);
                        int sdy = sy1 - sy0 + 1;
                        if (sdy <= 0) {
                            continue;
                        }
                        if (activeCount == cap) {
                            cap *= 2;
                            secs = java.util.Arrays.copyOf(secs, cap);
                            baseX = java.util.Arrays.copyOf(baseX, cap);
                            baseY = java.util.Arrays.copyOf(baseY, cap);
                            baseZ = java.util.Arrays.copyOf(baseZ, cap);
                            x0 = java.util.Arrays.copyOf(x0, cap);
                            y0 = java.util.Arrays.copyOf(y0, cap);
                            z0 = java.util.Arrays.copyOf(z0, cap);
                            dx = java.util.Arrays.copyOf(dx, cap);
                            dy = java.util.Arrays.copyOf(dy, cap);
                            dz = java.util.Arrays.copyOf(dz, cap);
                            prefixVol = java.util.Arrays.copyOf(prefixVol, cap);
                        }
                        secs[activeCount] = sec;
                        baseX[activeCount] = chunkMinX;
                        baseY[activeCount] = secMinY;
                        baseZ[activeCount] = chunkMinZ;
                        x0[activeCount] = sx0;
                        y0[activeCount] = sy0;
                        z0[activeCount] = sz0;
                        dx[activeCount] = sdx;
                        dy[activeCount] = sdy;
                        dz[activeCount] = sdz;
                        totalActiveVol += (long) sdx * sdy * sdz;
                        prefixVol[activeCount] = totalActiveVol;
                        activeCount++;
                    }
                }
            }
            randomTickHasActiveSections = activeCount > 0;
            if (activeCount == 0) {
                lastRandomTickEmptyScanTick = serverTickCounter;
            }
        }

        int plannedPicks = randomTickScheduler.planBlockPicks(deltaSimTicks, randomTickSpeed, totalActiveVol, warpBurst);
        long areaXZ = (long) (maxX - minX + 1) * (maxZ - minZ + 1);
        int precipTicks = randomTickScheduler.consumePrecipTicks(deltaSimTicks, randomTickSpeed, areaXZ);
        if (plannedPicks <= 0 && precipTicks <= 0) {
            return;
        }

        long maxNanos = warpBurst ? RandomTickScheduler.MAX_NANOS_ON_WARP : RandomTickScheduler.MAX_NANOS_PER_TICK;
        long deadline = System.nanoTime() + maxNanos;
        int executedPicks = 0;

        NucleationRegionManager.beginRegionRandomTick();
        try {
            if (plannedPicks > 0 && activeCount > 0) {
                for (int i = 0; i < plannedPicks; i++) {
                    if ((i & 63) == 63 && System.nanoTime() >= deadline) {
                        break;
                    }
                    int idx = activeCount == 1
                            ? 0
                            : RandomTickScheduler.pickWeightedIndex(prefixVol, activeCount, nextLongBounded(rng, totalActiveVol));
                    int lx = x0[idx] + rng.nextInt(dx[idx]);
                    int ly = y0[idx] + rng.nextInt(dy[idx]);
                    int lz = z0[idx] + rng.nextInt(dz[idx]);
                    BlockState state = secs[idx].getBlockState(lx, ly, lz);
                    if (state.isRandomlyTicking()) {
                        BlockPos bp = new BlockPos(baseX[idx] + lx, baseY[idx] + ly, baseZ[idx] + lz);
                        state.randomTick(level, bp, rng);
                    }
                    FluidState fluid = state.getFluidState();
                    if (fluid.isRandomlyTicking()) {
                        BlockPos bp = new BlockPos(baseX[idx] + lx, baseY[idx] + ly, baseZ[idx] + lz);
                        fluid.randomTick(level, bp, rng);
                    }
                    executedPicks++;
                }
            }
            if (precipTicks > 0) {
                int spanX = maxX - minX + 1;
                int spanZ = maxZ - minZ + 1;
                for (int i = 0; i < precipTicks; i++) {
                    int rx = minX + rng.nextInt(spanX);
                    int rz = minZ + rng.nextInt(spanZ);
                    if (chunkSource.getChunkNow(rx >> 4, rz >> 4) == null) {
                        continue;
                    }
                    BlockPos probe = new BlockPos(rx, 0, rz);
                    BlockPos top = level.getHeightmapPos(Heightmap.Types.MOTION_BLOCKING, probe);
                    if (box.isInside(top) || box.isInside(top.below())) {
                        level.tickPrecipitation(probe);
                    }
                }
            }
        } finally {
            NucleationRegionManager.endRegionRandomTick();
        }
        randomTickScheduler.consumeExecutedBlockPicks(executedPicks);

        // Immediately sync any blocks mutated by random ticks into mc-tick so observers/pistons react cleanly.
        if (!pendingSilentInteriorEdits.isEmpty()) {
            yieldRequested.set(true);
            nativeLock.lock();
            try {
                yieldRequested.set(false);
                if (handle != 0) {
                    flushPendingEditsLocked(false);
                }
            } finally {
                nativeLock.unlock();
            }
            if (mapSyncer.hasOverlappingMaps() && mapSyncer.hasDirtyColumns()) {
                mapSyncer.flushDirtyPixels(level);
            }
        }
    }

    private static long nextLongBounded(RandomSource rng, long bound) {
        if (bound <= Integer.MAX_VALUE) {
            return rng.nextInt((int) bound);
        }
        return Math.floorMod(rng.nextLong(), bound);
    }

    /**
     * Mirrors active {@code mc-tick} {@code PendingMove} entries as real vanilla
     * {@link PistonMovingBlockEntity} instances when running at normal speed,
     * slow-motion ({@code rate <= 2x}), or paused/stepping so both vanilla and
     * G4mespeed clients render smooth piston animations and capture/playback.
     * Completely skipped during high-speed warps ({@code rate > 2x}) for zero
     * performance overhead.
     */
    private void syncMovingPistonsToLevel(ServerLevel level, int ticksRun) {
        if (handle == 0 || activeWarp || (!paused && rate > 2.0)) {
            if (!mirroredMovingPistons.isEmpty()) {
                mirroredMovingPistons.clear();
            }
            return;
        }
        final int[][] holder = new int[1][];
        withNativeLock(() -> {
            if (handle != 0) {
                holder[0] = backend.nativeFetchMovingBlocks(handle);
            }
        });
        applyMovingPistonsToLevel(level, ticksRun, holder[0]);
    }

    private void applyMovingPistonsToLevel(ServerLevel level, int ticksRun, int[] packed) {
        if (handle == 0 || activeWarp || (!paused && rate > 2.0)) {
            if (!mirroredMovingPistons.isEmpty()) {
                mirroredMovingPistons.clear();
            }
            return;
        }
        if (packed == null || packed.length < 8) {
            if (!mirroredMovingPistons.isEmpty()) {
                mirroredMovingPistons.clear();
            }
            return;
        }
        Set<BlockPos> activeNow = new HashSet<>(packed.length / 8 * 2);
        ServerChunkCache chunkSource = level.getChunkSource();
        // When unpaused, the client's DeltaTracker is already locked to this
        // region's exact TPS via ClientboundTickingStatePacket + GSServerSyncPacket,
        // so we only send the initial BlockUpdate + BlockEntityData packet once
        // per move and let the client glide 0.0 -> 0.5 -> 1.0 smoothly without stutter.
        // When paused (single-stepping), sync explicit progress changes too.
        boolean syncProgressUpdates = paused && ticksRun > 0;

        for (int i = 0; i + 7 < packed.length; i += 8) {
            int wx = originX + packed[i];
            int wy = originY + packed[i + 1];
            int wz = originZ + packed[i + 2];
            int movedStateId = packed[i + 3];
            int facing3d = packed[i + 4];
            boolean extending = packed[i + 5] != 0;
            boolean sourcePiston = packed[i + 6] != 0;
            int progressMilli = packed[i + 7];

            if (movedStateId < 0 || movedStateId >= paletteCache.size()) {
                continue;
            }
            BlockPos wp = new BlockPos(wx, wy, wz);
            LevelChunk chunk = chunkSource.getChunkNow(wx >> 4, wz >> 4);
            if (chunk == null) {
                continue;
            }
            BlockState curState = chunk.getBlockState(wp);
            if (!curState.is(Blocks.MOVING_PISTON)) {
                continue;
            }
            activeNow.add(wp);
            long sig = (((long) movedStateId) << 16)
                    | (((long) (facing3d & 7)) << 12)
                    | (extending ? (1L << 11) : 0L)
                    | (sourcePiston ? (1L << 10) : 0L)
                    | (syncProgressUpdates ? (progressMilli & 0x3FFL) : 0L);
            Long prevSig = mirroredMovingPistons.get(wp);
            if (prevSig != null && prevSig == sig) {
                continue;
            }

            BlockState movedState = resolveBlockState(level, movedStateId);
            Direction dir = Direction.from3DDataValue(facing3d);
            float progress = Math.max(0.0f, Math.min(1.0f, progressMilli / 1000.0f));

            BlockEntity existing = chunk.getBlockEntity(wp);
            PistonMovingBlockEntity pmbe = null;
            boolean isNew = true;
            if (existing instanceof PistonMovingBlockEntity cur
                    && cur.getMovedState() == movedState
                    && cur.getDirection() == dir
                    && cur.isExtending() == extending
                    && cur.isSourcePiston() == sourcePiston) {
                pmbe = cur;
                isNew = false;
            } else {
                BlockEntity created = MovingPistonBlock.newMovingBlockEntity(
                        wp, curState, movedState, dir, extending, sourcePiston);
                if (created instanceof PistonMovingBlockEntity createdPmbe) {
                    pmbe = createdPmbe;
                }
            }
            if (pmbe == null) {
                continue;
            }
            ((PistonMovingBlockEntityAccessor) pmbe).nucleation$setProgress(progress);
            ((PistonMovingBlockEntityAccessor) pmbe).nucleation$setProgressO(progress);
            if (isNew) {
                chunk.setBlockEntity(pmbe);
            }
            mirroredMovingPistons.put(wp, sig);
        }

        if (!mirroredMovingPistons.isEmpty()) {
            mirroredMovingPistons.keySet().retainAll(activeNow);
        }
    }

    private void spawnHandedOffArrows(ServerLevel level, String[] specs) {
        if (specs == null || specs.length == 0 || level == null) {
            return;
        }
        for (String spec : specs) {
            if (spec == null || spec.isEmpty()) {
                continue;
            }
            String[] p = spec.split("\\|", -1);
            if (p.length < 14) {
                continue;
            }
            try {
                double wx = originX + Double.parseDouble(p[1]);
                double wy = originY + Double.parseDouble(p[2]);
                double wz = originZ + Double.parseDouble(p[3]);
                double vx = Double.parseDouble(p[4]);
                double vy = Double.parseDouble(p[5]);
                double vz = Double.parseDouble(p[6]);
                int pickup = Integer.parseInt(p[7]);
                double damage = Double.parseDouble(p[8]);
                boolean hasOwner = Integer.parseInt(p[9]) != 0;
                int u0 = Integer.parseInt(p[10]);
                int u1 = Integer.parseInt(p[11]);
                int u2 = Integer.parseInt(p[12]);
                int u3 = Integer.parseInt(p[13]);
                NucleationRegionManager.handOffExitedArrow(
                        level, wx, wy, wz, vx, vy, vz, pickup, damage,
                        hasOwner, u0, u1, u2, u3, this);
            } catch (RuntimeException ignored) {
            }
        }
    }

    private void spawnHandedOffItems(ServerLevel level, String[] specs) {
        if (specs == null || specs.length == 0 || level == null) {
            return;
        }
        for (String spec : specs) {
            if (spec == null || spec.isEmpty()) {
                continue;
            }
            String[] p = spec.split("\\|");
            if (p.length < 10) {
                continue;
            }
            try {
                String itemId = p[0];
                int count = Integer.parseInt(p[1]);
                double wx = originX + Double.parseDouble(p[2]);
                double wy = originY + Double.parseDouble(p[3]);
                double wz = originZ + Double.parseDouble(p[4]);
                double vx = Double.parseDouble(p[5]);
                double vy = Double.parseDouble(p[6]);
                double vz = Double.parseDouble(p[7]);
                int age = Integer.parseInt(p[8]);
                int pickupDelay = Integer.parseInt(p[9]);
                NucleationRegionManager.handOffExitedItem(
                        level, itemId, count, wx, wy, wz, vx, vy, vz, age, pickupDelay, this);
            } catch (RuntimeException ignored) {
            }
        }
    }

    private void drainAndHandOffExitedEntities(ServerLevel level) {
        if (closed || handle == 0 || level == null) {
            return;
        }
        if (hasPrefetchedExited) {
            String[] items = this.prefetchedExitedItems;
            String[] arrows = this.prefetchedExitedArrows;
            String[] carts = this.prefetchedExitedCarts;
            this.prefetchedExitedItems = null;
            this.prefetchedExitedArrows = null;
            this.prefetchedExitedCarts = null;
            this.hasPrefetchedExited = false;
            applyExitedEntities(level, items, arrows, carts);
            return;
        }
        final String[][] exitedItems = new String[1][];
        final String[][] exitedArrows = new String[1][];
        final String[][] exitedCarts = new String[1][];
        withNativeLock(() -> {
            if (handle != 0) {
                exitedItems[0] = backend.nativeDrainExitedItems(handle);
                exitedArrows[0] = backend.nativeDrainExitedArrows(handle);
                if (!nativeEntityToUuid.isEmpty()) {
                    exitedCarts[0] = backend.nativeDrainExitedMinecarts(handle);
                }
            }
        });
        applyExitedEntities(level, exitedItems[0], exitedArrows[0], exitedCarts[0]);
    }

    private void applyExitedEntities(ServerLevel level, String[] exitedItems, String[] exitedArrows, String[] carts) {
        if (level == null) {
            return;
        }
        spawnHandedOffItems(level, exitedItems);
        spawnHandedOffArrows(level, exitedArrows);
        if (carts == null || carts.length == 0) {
            return;
        }
        for (String spec : carts) {
            if (spec == null || spec.isEmpty()) {
                continue;
            }
            String[] p = spec.split("\\|", -1);
            if (p.length < 9) {
                continue;
            }
            try {
                int nid = Integer.parseInt(p[0]);
                double wx = originX + Double.parseDouble(p[1]);
                double wy = originY + Double.parseDouble(p[2]);
                double wz = originZ + Double.parseDouble(p[3]);
                double vx = Double.parseDouble(p[4]);
                double vy = Double.parseDouble(p[5]);
                double vz = Double.parseDouble(p[6]);
                float yaw = Float.parseFloat(p[7]);
                String invSpec = p[8];
                UUID uuid = nativeEntityToUuid.remove(nid);
                if (uuid == null) {
                    continue;
                }
                ownedEntityUuids.remove(uuid);
                Entity ent = level.getEntity(uuid);
                if (ent != null && ent.isAlive()) {
                    for (Entity rider : ent.getPassengers()) {
                        ownedEntityUuids.remove(rider.getUUID());
                    }
                    if (Double.isFinite(wx) && Double.isFinite(wy) && Double.isFinite(wz)) {
                        // Ensure floating-point rounding on an exact face never leaves the
                        // released cart inside this region's integer block box.
                        BlockPos bp = BlockPos.containing(wx, wy, wz);
                        if (box.isInside(bp)) {
                            if (vx > 1e-6 && bp.getX() == box.maxX()) {
                                wx = (box.maxX() + 1) + 1e-3;
                            } else if (vx < -1e-6 && bp.getX() == box.minX()) {
                                wx = box.minX() - 1e-3;
                            }
                            if (vz > 1e-6 && bp.getZ() == box.maxZ()) {
                                wz = (box.maxZ() + 1) + 1e-3;
                            } else if (vz < -1e-6 && bp.getZ() == box.minZ()) {
                                wz = box.minZ() - 1e-3;
                            }
                            if (vy > 1e-6 && bp.getY() == box.maxY()) {
                                wy = (box.maxY() + 1) + 1e-3;
                            } else if (vy < -1e-6 && bp.getY() == box.minY()) {
                                wy = box.minY() - 1e-3;
                            }
                        }
                        ent.setPos(wx, wy, wz);
                        ent.setOldPosAndRot();
                    }
                    ent.setNoGravity(false);
                    if (Double.isFinite(vx) && Double.isFinite(vy) && Double.isFinite(vz)) {
                        ent.setDeltaMovement(vx, vy, vz);
                    }
                    if (Float.isFinite(yaw)) {
                        ent.setYRot(yaw);
                    }
                    ent.needsSync = true;
                    if (ent instanceof AbstractMinecartContainer cont && !invSpec.isEmpty()) {
                        cont.clearContent();
                        for (String entry : invSpec.split(",")) {
                            String[] sc = entry.split(":", 3);
                            if (sc.length == 3) {
                                int slot = Integer.parseInt(sc[0]);
                                int cnt = Integer.parseInt(sc[1]);
                                Item item = BuiltInRegistries.ITEM.getOptional(Identifier.parse(sc[2])).orElse(null);
                                if (item != null && slot >= 0 && slot < cont.getContainerSize()) {
                                    cont.setItem(slot, new ItemStack(item, Math.min(64, cnt)));
                                }
                            }
                        }
                    }
                    // If the cart crossed straight into another Nucleation region, hand it
                    // off immediately; otherwise record exit grace against this region.
                    RegionEngine dest = NucleationRegionManager.findContaining(level, ent.blockPosition());
                    if (dest != null && dest != this && !dest.isSnbtManaged()) {
                        dest.adoptIncomingEntity(level, ent);
                    } else {
                        NucleationRegionManager.recordExitGrace(ent.getUUID(), this);
                    }
                }
            } catch (RuntimeException ignored) {
            }
        }
        hasOwnedEntities = !ownedEntityUuids.isEmpty();
    }

    private void syncNativeEntitiesToLevel(ServerLevel level) {
        if (nativeEntityToUuid.isEmpty() || handle == 0) {
            return;
        }
        final double[][] holder = new double[1][];
        withNativeLock(() -> {
            if (handle != 0) {
                holder[0] = backend.nativeFetchEntities(handle);
            }
        });
        applyNativeEntitiesToLevel(level, holder[0]);
    }

    private void applyNativeEntitiesToLevel(ServerLevel level, double[] packed) {
        if (nativeEntityToUuid.isEmpty() || handle == 0 || packed == null || packed.length < 7) {
            return;
        }
        for (int i = 0; i + 6 < packed.length; i += 7) {
            int nid = (int) packed[i];
            UUID uuid = nativeEntityToUuid.get(nid);
            if (uuid == null) {
                continue;
            }
            Entity ent = level.getEntity(uuid);
            if (ent == null || !ent.isAlive()) {
                continue;
            }
            double wx = originX + packed[i + 1];
            double wy = originY + packed[i + 2];
            double wz = originZ + packed[i + 3];
            double vx = packed[i + 4];
            double vy = packed[i + 5];
            double vz = packed[i + 6];
            if (!Double.isFinite(wx) || !Double.isFinite(wy) || !Double.isFinite(wz)) {
                continue;
            }
            Vec3 cur = ent.position();
            if (Math.abs(cur.x - wx) > 1e-5 || Math.abs(cur.y - wy) > 1e-5 || Math.abs(cur.z - wz) > 1e-5) {
                ent.setPos(wx, wy, wz);
                ent.needsSync = true;
                for (Entity rider : ent.getPassengers()) {
                    ent.positionRider(rider);
                }
            }
            if (Double.isFinite(vx) && Double.isFinite(vy) && Double.isFinite(vz)) {
                ent.setDeltaMovement(vx, vy, vz);
            }
        }
    }

    private void flushOverflowBlockDeltas(ServerLevel level, long budgetDeadline) {
        long t0 = System.nanoTime();
        int[] stash = this.overflowBlockDeltas;
        if (stash == null) {
            overflowCursor = 0;
            overflowCount = 0;
            return;
        }
        ServerChunkCache chunkSource = level.getChunkSource();
        BlockPos.MutableBlockPos wp = new BlockPos.MutableBlockPos();
        boolean smoothRealtimeSync = !activeWarp && (paused || rate <= 2.0);
        boolean ignoreBudget = (budgetDeadline == Long.MAX_VALUE);
        boolean fastLightSkip = !ignoreBudget && (activeWarp || rate > 2.0);
        boolean visualMapOnly = (visualSkipMask & NativeTickBridge.VISUAL_MAP_ONLY) != 0;
        List<ServerPlayer> levelPlayers = level.players();
        boolean hasAnyPlayers = !levelPlayers.isEmpty();
        Set<LevelChunk> touchedChunks = smoothRealtimeSync ? new HashSet<>(8) : null;
        boolean hasMaps = mapSyncer.hasOverlappingMaps();
        FlushChunkEntry cachedEntry = null;
        LevelChunk cachedChunk = null;
        int cachedCx = Integer.MIN_VALUE;
        int cachedCz = Integer.MIN_VALUE;
        int applied = 0;

        NucleationRegionManager.beginFlush();
        try {
            while (overflowCursor < overflowCount) {
                if (budgetDeadline != Long.MAX_VALUE && (applied & 63) == 63
                        && System.nanoTime() >= budgetDeadline) {
                    break;
                }
                int base = overflowCursor * 4;
                int lx = stash[base];
                int ly = stash[base + 1];
                int lz = stash[base + 2];
                int sid = stash[base + 3];
                overflowCursor++;
                applied++;

                if (sid < 0 || sid >= paletteCache.size()) {
                    continue;
                }
                int wx = originX + lx;
                int wy = originY + ly;
                int wz = originZ + lz;
                wp.set(wx, wy, wz);
                int cx = wx >> 4;
                int cz = wz >> 4;
                if (cx != cachedCx || cz != cachedCz) {
                    cachedEntry = resolveFlushChunkEntry(level, chunkSource, levelPlayers, hasAnyPlayers, cx, cz);
                    cachedChunk = cachedEntry.chunk;
                    cachedCx = cx;
                    cachedCz = cz;
                }
                BlockState newState = resolveBlockState(level, sid);
                boolean remoteMapOnlyChunk = !ignoreBudget && visualMapOnly && !cachedEntry.viewedByPlayer;
                BlockState oldState = applyBlockStateFast(
                        chunkSource, cachedChunk, cachedEntry,
                        cachedEntry.hmMotionBlocking, cachedEntry.hmMotionBlockingNoLeaves,
                        cachedEntry.hmOceanFloor, cachedEntry.hmWorldSurface,
                        wp, newState, fastLightSkip || remoteMapOnlyChunk, remoteMapOnlyChunk
                );
                if (oldState != null && oldState != newState) {
                    if (cachedEntry.trackedByPlayer) {
                        if (!cachedEntry.holderRegistered) {
                            chunkSource.blockChanged(wp);
                            cachedEntry.holder = chunkSource.chunkMap.getUpdatingChunkIfPresent(cachedChunk.getPos().pack());
                            cachedEntry.holderRegistered = true;
                        } else if (cachedEntry.holder != null) {
                            cachedEntry.holder.blockChanged(wp);
                        } else {
                            chunkSource.blockChanged(wp);
                        }
                        if (touchedChunks != null) {
                            touchedChunks.add(cachedChunk);
                        }
                    }
                    if (hasMaps) {
                        mapSyncer.onBlockChanged(level, cachedChunk, wx, wy, wz, oldState, newState);
                    }
                    if (lx == simMinX || lx == simMaxX
                            || ly == simMinY || ly == simMaxY
                            || lz == simMinZ || lz == simMaxZ) {
                        deferredBoundaryPositions.add(wp.immutable());
                        deferredBoundaryStates.add(newState);
                    }
                }
            }
            if (overflowCursor >= overflowCount) {
                overflowBlockDeltas = null;
                overflowCursor = 0;
                overflowCount = 0;
            }
        } finally {
            clearFlushChunkCache();
            NucleationRegionManager.endFlush();
        }
        dispatchDeferredBoundaryUpdates(level);
        if (touchedChunks != null && !touchedChunks.isEmpty()) {
            for (LevelChunk ch : touchedChunks) {
                ChunkHolder holder = chunkSource.chunkMap.getUpdatingChunkIfPresent(ch.getPos().pack());
                if (holder != null) {
                    holder.broadcastChanges(ch);
                }
            }
        }
        if (mapSyncer.hasOverlappingMaps() && overflowCursor >= overflowCount) {
            mapSyncer.flushDirtyPixels(level);
        }
        lastBlockDeltas = applied;
        lastFlushNs = System.nanoTime() - t0;
    }

    /**
     * Deliver deferred outgoing boundary updates (PP shape + NC neighbor +
     * strong-powered conductor + comparator output + adjacent-region halo
     * forwarding) AFTER {@link NucleationRegionManager#endFlush()} so vanilla
     * redstone bus cascades are visible to {@code LevelSetBlockMixin}.
     */
    private void dispatchDeferredBoundaryUpdates(ServerLevel level) {
        int bCount = deferredBoundaryPositions.size();
        int cCount = deferredComparatorPositions.size();
        int hCount = deferredHaloContainerPositions.size();
        if (bCount == 0 && cCount == 0 && hCount == 0) {
            return;
        }
        BlockPos[] bPos = bCount > 0 ? deferredBoundaryPositions.toArray(new BlockPos[0]) : null;
        BlockState[] bStates = bCount > 0 ? deferredBoundaryStates.toArray(new BlockState[0]) : null;
        BlockPos[] cPos = cCount > 0 ? deferredComparatorPositions.toArray(new BlockPos[0]) : null;
        BlockPos[] hPos = hCount > 0 ? deferredHaloContainerPositions.toArray(new BlockPos[0]) : null;
        deferredBoundaryPositions.clear();
        deferredBoundaryStates.clear();
        deferredComparatorPositions.clear();
        deferredHaloContainerPositions.clear();

        BlockPos.MutableBlockPos outsidePos = new BlockPos.MutableBlockPos();
        if (bPos != null) {
            for (int i = 0; i < bPos.length; i++) {
                BlockPos wp = bPos[i];
                BlockState newState = bStates[i];
                NucleationRegionManager.onRegionBoundaryChanged(level, wp, newState, this);
                for (Direction dir : ALL_DIRECTIONS) {
                    outsidePos.setWithOffset(wp, dir);
                    if (!box.isInside(outsidePos)) {
                        BlockPos outImm = outsidePos.immutable();
                        // 1. PP shape update: wakes vanilla observers & reconnects dust/fences.
                        level.neighborShapeChanged(
                                dir.getOpposite(), outImm, wp, newState, Block.UPDATE_ALL, 512);
                        // 2. NC neighbor update: wakes vanilla dust, repeaters, comparators, pistons, lamps.
                        level.neighborChanged(outImm, newState.getBlock(), null);
                        // 3. Strong-powered opaque block just outside: wake blocks on its far side too.
                        BlockState outState = level.getBlockState(outImm);
                        if (outState.isRedstoneConductor(level, outImm)) {
                            level.updateNeighborsAt(outImm, outState.getBlock());
                        }
                    }
                }
            }
        }
        if (cPos != null) {
            for (int i = 0; i < cPos.length; i++) {
                BlockPos cp = cPos[i];
                BlockState cState = level.getBlockState(cp);
                level.updateNeighbourForOutputSignal(cp, cState.getBlock());
                // A boundary comparator changing analog strength (e.g. 15 -> 7) keeps
                // powered=true, so also notify its front neighbor to update vanilla dust/repeaters!
                if (cState.getBlock() instanceof ComparatorBlock) {
                    Direction outDir = cState.getValue(ComparatorBlock.FACING).getOpposite();
                    BlockPos frontPos = cp.relative(outDir);
                    if (!box.isInside(frontPos)) {
                        level.neighborChanged(frontPos, cState.getBlock(), null);
                        BlockState frontState = level.getBlockState(frontPos);
                        if (frontState.isRedstoneConductor(level, frontPos)) {
                            level.updateNeighborsAt(frontPos, frontState.getBlock());
                        }
                    }
                }
            }
        }
        if (hPos != null) {
            for (int i = 0; i < hPos.length; i++) {
                NucleationRegionManager.onRegionContainerChanged(level, hPos[i], this);
            }
        }
    }

    private static UUID extractProjectileOwnerUuid(Projectile proj) {
        Entity owner = proj.getOwner();
        if (owner != null) {
            return owner.getUUID();
        }
        EntityReference<Entity> ref = ((ProjectileAccessor) proj).nucleation$getOwnerRef();
        return ref != null ? ref.getUUID() : null;
    }

    private static int[] uuidToInts(UUID uuid) {
        long msb = uuid.getMostSignificantBits();
        long lsb = uuid.getLeastSignificantBits();
        return new int[]{
                (int) (msb >>> 32),
                (int) msb,
                (int) (lsb >>> 32),
                (int) lsb
        };
    }

    private static final class IntBuffer {
        private int[] data;
        private int size;

        IntBuffer(int initialCapacity) {
            this.data = new int[initialCapacity];
        }

        private void ensure(int extra) {
            if (size + extra > data.length) {
                int next = Math.max(data.length * 2, size + extra);
                int[] copy = new int[next];
                System.arraycopy(data, 0, copy, 0, size);
                data = copy;
            }
        }

        void add2(int a, int b) {
            ensure(2);
            data[size++] = a;
            data[size++] = b;
        }

        void add3(int a, int b, int c) {
            ensure(3);
            data[size++] = a;
            data[size++] = b;
            data[size++] = c;
        }

        void add4(int a, int b, int c, int d) {
            ensure(4);
            data[size++] = a;
            data[size++] = b;
            data[size++] = c;
            data[size++] = d;
        }

        void add5(int a, int b, int c, int d, int e) {
            ensure(5);
            data[size++] = a;
            data[size++] = b;
            data[size++] = c;
            data[size++] = d;
            data[size++] = e;
        }

        void add6(int a, int b, int c, int d, int e, int f) {
            ensure(6);
            data[size++] = a;
            data[size++] = b;
            data[size++] = c;
            data[size++] = d;
            data[size++] = e;
            data[size++] = f;
        }

        int[] toArray() {
            int[] out = new int[size];
            System.arraycopy(data, 0, out, 0, size);
            return out;
        }
    }
}
