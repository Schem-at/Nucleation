package io.schemat.nucleation.tick;

import com.mojang.brigadier.exceptions.CommandSyntaxException;
import io.schemat.nucleation.tick.mixin.AbstractArrowAccessor;
import io.schemat.nucleation.tick.mixin.ProjectileAccessor;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.locks.Condition;
import java.util.concurrent.locks.ReentrantLock;
import java.util.function.Consumer;
import net.minecraft.SharedConstants;
import net.minecraft.commands.arguments.blocks.BlockStateParser;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.level.ServerChunkCache;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;
import net.minecraft.world.Container;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityReference;
import net.minecraft.world.entity.item.ItemEntity;
import net.minecraft.world.entity.monster.breeze.Breeze;
import net.minecraft.world.entity.projectile.Projectile;
import net.minecraft.world.entity.projectile.arrow.AbstractArrow;
import net.minecraft.world.entity.projectile.hurtingprojectile.windcharge.AbstractWindCharge;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.ButtonBlock;
import net.minecraft.world.level.block.LeverBlock;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.entity.ComparatorBlockEntity;
import net.minecraft.world.level.block.entity.CrafterBlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.ticks.LevelChunkTicks;
import net.minecraft.world.ticks.ScheduledTick;
import net.minecraft.world.ticks.TickContainerAccess;

/**
 * One bound 3D world region simulated natively by Rust {@code mc-tick}
 * ({@code live-wire-plans}) + {@code mc-tick-jit} (Cranelift native JIT).
 *
 * <p>Boundary performance &amp; fidelity architecture:
 * <ul>
 *   <li><b>Zero-copy DirectByteBuffer JNI:</b> A single {@code nativeStepIntoBuffer}
 *       call replaces 6 per-tick JNI crossings and eliminates all per-tick array/String
 *       allocations.</li>
 *   <li><b>Async background stepping:</b> Rates above {@link #INLINE_RATE_THRESHOLD} or
 *       {@code /nucleation warp} run on a dedicated native worker thread in ~2 ms slices
 *       so the server main thread stays locked at 20 TPS while players interact with levers
 *       and see smooth 20 FPS block + map updates.</li>
 *   <li><b>Chunk-cached visual + map flush:</b> Directly updates {@code LevelChunk}
 *       (preserving heightmaps for {@code MapItem.update}, lighting, and block entities)
 *       and notifies {@code ServerChunkCache.blockChanged} for section-batched client packets.</li>
 *   <li><b>1-block spatial boundary halo:</b> Mirrors vanilla edits on the 1-block outer
 *       shell into native and notifies outside neighbors when border blocks change so
 *       signals cross cleanly in both directions.</li>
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
        public String tierName() {
            return switch (tier) {
                case 2 -> "CraneliftJIT";
                case 1 -> "LiveCompiled";
                default -> "Dynamic";
            };
        }

        public String stopReasonName() {
            return switch (stopReason) {
                case 0 -> "Completed";
                case 1 -> "Quiescent";
                case 2 -> "BudgetExhausted";
                case 3 -> "EventChainLimit";
                case 4 -> "Unsupported";
                default -> "Unknown(" + stopReason + ")";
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

    /** Rates at or below this run inline on the server tick for zero-latency response. */
    private static final long INLINE_RATE_THRESHOLD = 8L;
    /** Target wall-clock slice per background worker step before yielding (~2 ms). */
    private static final long WORKER_SLICE_TARGET_NS = 2_000_000L;
    /** Initial reusable DirectByteBuffer size (256 KB = >16,000 block deltas). */
    private static final int INITIAL_DIRECT_BUFFER_BYTES = 256 * 1024;
    private static final Direction[] ALL_DIRECTIONS = Direction.values();

    private final String name;
    private final ResourceKey<Level> dimension;
    private final BoundingBox box;
    private final BoundingBox haloBox;
    private final int originX;
    private final int originY;
    private final int originZ;
    private final int sizeX;
    private final int sizeY;
    private final int sizeZ;

    private final ReentrantLock nativeLock = new ReentrantLock();
    private final Condition workerWake = nativeLock.newCondition();
    private final AtomicBoolean yieldRequested = new AtomicBoolean(false);
    private volatile boolean closed = false;
    private Thread workerThread;

    private long handle;
    private ByteBuffer directBuf = ByteBuffer.allocateDirect(INITIAL_DIRECT_BUFFER_BYTES)
            .order(ByteOrder.nativeOrder());
    private final List<BlockState> paletteCache = new ArrayList<>();
    private final List<Item> itemPaletteCache = new ArrayList<>();

    private volatile long rate = 1;
    private volatile boolean paused = false;
    private volatile boolean jitEnabled = true;
    private volatile boolean fastWire = false;
    private volatile int flushInterval = 1;
    private long serverTickCounter = 0;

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
    private volatile StepStats lastStats = new StepStats(0, 0, 0, 0, 0, 0, 0);
    private volatile int lastBlockDeltas = 0;
    private volatile long lastFlushNs = 0;

    private RegionEngine(String name, ServerLevel level, BoundingBox box, long handle) {
        this.name = name;
        this.dimension = level.dimension();
        this.box = box;
        this.haloBox = box.inflatedBy(1);
        this.originX = box.minX();
        this.originY = box.minY();
        this.originZ = box.minZ();
        this.sizeX = box.getXSpan();
        this.sizeY = box.getYSpan();
        this.sizeZ = box.getZSpan();
        this.handle = handle;
        syncPalettes(level, Integer.MAX_VALUE, Integer.MAX_VALUE);
    }

    public static RegionEngine bind(String name, ServerLevel level, BoundingBox box) {
        NativeTickBridge.ensureLoaded();

        int ox = box.minX();
        int oy = box.minY();
        int oz = box.minZ();
        int sx = box.getXSpan();
        int sy = box.getYSpan();
        int sz = box.getZSpan();
        long vol = (long) sx * sy * sz;
        if (vol <= 0 || vol > 32_000_000L) {
            throw new IllegalArgumentException(
                    "Region volume " + vol + " must be between 1 and 32,000,000 blocks.");
        }

        // 1. Snapshot interior blocks + 1-block outer boundary halo so border blocks
        //    see exact solid walls, power sources, and levers outside the region.
        Map<BlockState, Integer> stateToPalette = new HashMap<>();
        List<String> palette = new ArrayList<>();
        stateToPalette.put(Blocks.AIR.defaultBlockState(), 0);
        palette.add("minecraft:air");

        IntBuffer blocks = new IntBuffer(1024);
        IntBuffer blockEntities = new IntBuffer(256);
        IntBuffer comparators = new IntBuffer(256);
        IntBuffer containerHeaders = new IntBuffer(256);
        Map<String, Integer> containerNameIds = new HashMap<>();
        List<String> containerNames = new ArrayList<>();
        IntBuffer containerSlots = new IntBuffer(512);
        Map<String, Integer> itemNameIds = new HashMap<>();
        List<String> itemNames = new ArrayList<>();

        BlockPos.MutableBlockPos cursor = new BlockPos.MutableBlockPos();
        for (int ly = -1; ly <= sy; ly++) {
            int wy = oy + ly;
            boolean yInside = ly >= 0 && ly < sy;
            for (int lz = -1; lz <= sz; lz++) {
                int wz = oz + lz;
                boolean zInside = lz >= 0 && lz < sz;
                for (int lx = -1; lx <= sx; lx++) {
                    int wx = ox + lx;
                    boolean interior = yInside && zInside && lx >= 0 && lx < sx;
                    cursor.set(wx, wy, wz);
                    BlockState state = level.getBlockState(cursor);
                    if (!state.isAir()) {
                        int pidx = stateToPalette.computeIfAbsent(state, s -> {
                            int id = palette.size();
                            palette.add(BlockStateParser.serialize(s));
                            return id;
                        });
                        blocks.add4(lx, ly, lz, pidx);
                    }

                    if (!interior) {
                        continue;
                    }

                    BlockEntity be = level.getBlockEntity(cursor);
                    if (be != null) {
                        blockEntities.add3(lx, ly, lz);
                        if (be instanceof ComparatorBlockEntity comp) {
                            int sig = comp.getOutputSignal();
                            if (sig != 0) {
                                comparators.add4(lx, ly, lz, sig);
                            }
                        }
                        if (be instanceof Container container) {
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
                                    String itemId = BuiltInRegistries.ITEM.getKey(stack.getItem()).toString();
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
                }
            }
        }

        // 2. Snapshot live pending scheduled block ticks inside the region.
        IntBuffer pendingTicks = new IntBuffer(256);
        long gameTime = level.getGameTime();
        int minCx = ox >> 4;
        int maxCx = (ox + sx - 1) >> 4;
        int minCz = oz >> 4;
        int maxCz = (oz + sz - 1) >> 4;
        for (int cx = minCx; cx <= maxCx; cx++) {
            for (int cz = minCz; cz <= maxCz; cz++) {
                if (!level.hasChunk(cx, cz)) {
                    continue;
                }
                LevelChunk chunk = level.getChunk(cx, cz);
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
        int[] originSizeDv = new int[]{ox, oy, oz, sx, sy, sz, dataVersion};
        long handle = NativeTickBridge.nativeCreate(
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

        // 3. Snapshot supported entities inside the region (Breeze, Arrows, WindCharges, Items).
        AABB aabb = new AABB(ox, oy, oz, ox + sx, oy + sy, oz + sz);
        for (Entity ent : level.getEntities((Entity) null, aabb, e -> !(e instanceof ServerPlayer))) {
            Vec3 p = ent.position();
            Vec3 v = ent.getDeltaMovement();
            double lx = p.x - ox;
            double ly = p.y - oy;
            double lz = p.z - oz;
            if (ent instanceof AbstractArrow arrow) {
                AbstractArrowAccessor acc = (AbstractArrowAccessor) arrow;
                UUID ownerUuid = extractProjectileOwnerUuid(arrow);
                int[] u = ownerUuid != null ? uuidToInts(ownerUuid) : new int[4];
                BlockState lastState = acc.nucleation$getLastState();
                String inBlock = lastState != null ? BlockStateParser.serialize(lastState) : "";
                NativeTickBridge.nativeAddArrow(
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
                NativeTickBridge.nativeAddWindCharge(
                        handle,
                        kind,
                        lx, ly, lz,
                        v.x, v.y, v.z,
                        wc.accelerationPower,
                        ownerUuid != null, u[0], u[1], u[2], u[3]
                );
            } else if (ent instanceof Breeze) {
                NativeTickBridge.nativeAddBody(
                        handle,
                        "minecraft:breeze",
                        lx, ly, lz,
                        v.x, v.y, v.z,
                        false
                );
            } else if (ent instanceof ItemEntity itemEnt) {
                ItemStack stack = itemEnt.getItem();
                if (!stack.isEmpty()) {
                    String itemId = BuiltInRegistries.ITEM.getKey(stack.getItem()).toString();
                    NativeTickBridge.nativeAddItem(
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
        }

        // Clear vanilla scheduled ticks inside the bound region now that native owns them.
        level.getBlockTicks().clearArea(box);
        return new RegionEngine(name, level, box, handle);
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

    public boolean containsWithHalo(BlockPos pos) {
        return haloBox.isInside(pos);
    }

    public long getRate() {
        return rate;
    }

    public void setRate(long rate) {
        this.rate = Math.max(0L, rate);
        if (this.rate > INLINE_RATE_THRESHOLD) {
            ensureWorkerStarted();
        }
    }

    public int getFlushInterval() {
        return flushInterval;
    }

    public void setFlushInterval(int interval) {
        this.flushInterval = Math.max(1, interval);
    }

    public boolean isPaused() {
        return paused;
    }

    public void setPaused(boolean paused) {
        this.paused = paused;
    }

    public boolean isJitEnabled() {
        return jitEnabled;
    }

    public void setJitEnabled(boolean enabled) {
        this.jitEnabled = enabled;
        withNativeLock(() -> {
            if (handle != 0) {
                NativeTickBridge.nativeSetJitEnabled(handle, enabled);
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
                NativeTickBridge.nativeSetFastWire(handle, enabled);
            }
        });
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

    public StepStats getLastStats() {
        return lastStats;
    }

    public int getLastBlockDeltas() {
        return lastBlockDeltas;
    }

    public long getLastFlushNs() {
        return lastFlushNs;
    }

    public long getVolume() {
        return (long) sizeX * sizeY * sizeZ;
    }

    public String getRefusal() {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            return handle != 0 ? NativeTickBridge.nativeGetRefusal(handle) : null;
        } finally {
            nativeLock.unlock();
        }
    }

    /**
     * Start a non-blocking background warp so the Minecraft server stays at 20 TPS
     * while players watch live block and map updates stream in.
     */
    public void startAsyncWarp(long ticks, boolean stopOnQuiescent, Consumer<String> onComplete) {
        ensureWorkerStarted();
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            this.activeWarp = true;
            this.warpStopOnQuiescent = stopOnQuiescent;
            this.warpRequestedTicks = ticks;
            this.warpExecutedTicks = 0;
            this.warpStartNs = System.nanoTime();
            this.warpStopReason = 0;
            this.warpCompletionCallback = onComplete;
            this.pendingWarpCompletionMessage = null;
            this.queuedBgTicks = 0;
            workerWake.signal();
        } finally {
            nativeLock.unlock();
        }
    }

    /** Cancel any active background warp cleanly. */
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
            return true;
        } finally {
            nativeLock.unlock();
        }
    }

    /**
     * Called once per server tick from {@code END_SERVER_TICK}.
     *
     * <p>Low rates ({@code <= 8 t/gt}) step inline in one zero-copy JNI call.
     * High rates and warps run asynchronously on the background worker thread while
     * this method drains coalesced net deltas at {@code 20 / flushInterval} Hz.
     */
    public void onServerTick(ServerLevel level) {
        if (closed || handle == 0) {
            return;
        }
        serverTickCounter++;
        boolean shouldFlush = (serverTickCounter % flushInterval == 0)
                || (pendingWarpCompletionMessage != null);

        boolean useAsync = activeWarp
                || pendingWarpCompletionMessage != null
                || (!paused && rate > INLINE_RATE_THRESHOLD);
        if (!useAsync) {
            if (paused || rate <= 0) {
                return;
            }
            stepAndFlushInline(level, rate, false);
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

            if (!activeWarp && !paused && rate > 0) {
                // Cap backlog to 2 server ticks of work so worker never drifts unboundedly.
                long maxBacklog = rate * 2L;
                queuedBgTicks = Math.min(maxBacklog, queuedBgTicks + rate);
            }

            if (shouldFlush) {
                drainIntoDirectBufferLocked(0L, false, true);
                hasFrame = true;
            }

            if (pendingWarpCompletionMessage != null) {
                completionMsg = pendingWarpCompletionMessage;
                completionCb = warpCompletionCallback;
                pendingWarpCompletionMessage = null;
                warpCompletionCallback = null;
            }

            if (activeWarp || queuedBgTicks > 0) {
                workerWake.signal();
            }
        } finally {
            nativeLock.unlock();
        }

        // Apply net deltas to ServerLevel OUTSIDE nativeLock so the background
        // worker resumes stepping in parallel on another CPU core!
        if (hasFrame) {
            applyDirectBufferToLevel(level);
        }
        if (completionMsg != null && completionCb != null) {
            completionCb.accept(completionMsg);
        }
    }

    /** Synchronous inline step + flush (used for low rates and immediate lever clicks). */
    public StepStats stepAndFlushInline(ServerLevel level, long ticks, boolean stopOnQuiescent) {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                return lastStats;
            }
            syncPlayersLocked(level);
            drainIntoDirectBufferLocked(ticks, stopOnQuiescent, true);
        } finally {
            nativeLock.unlock();
        }
        applyDirectBufferToLevel(level);
        return lastStats;
    }

    /**
     * Immediate player lever / button / note block click inside the bound region.
     * Flushes the flipped visual state immediately and plays the vanilla click sound.
     */
    public boolean onPlayerUseBlock(ServerLevel level, BlockPos worldPos, BlockState clickedState) {
        if (!box.isInside(worldPos)) {
            return false;
        }
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) {
                return false;
            }
            NativeTickBridge.nativeUseBlock(
                    handle,
                    worldPos.getX() - originX,
                    worldPos.getY() - originY,
                    worldPos.getZ() - originZ
            );
            // Immediately capture the lever/button flip into directBuf so the player
            // sees it toggle on this exact tick with zero perceived latency!
            drainIntoDirectBufferLocked(0L, false, true);
        } finally {
            nativeLock.unlock();
        }

        applyDirectBufferToLevel(level);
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

    /** Forward an external block edit inside the region OR on its 1-block boundary halo. */
    public void onExternalSetBlock(BlockPos worldPos, BlockState newState) {
        if (!haloBox.isInside(worldPos)) {
            return;
        }
        String desc = BlockStateParser.serialize(newState);
        withNativeLock(() -> {
            if (handle != 0) {
                NativeTickBridge.nativeSetBlock(
                        handle,
                        worldPos.getX() - originX,
                        worldPos.getY() - originY,
                        worldPos.getZ() - originZ,
                        desc
                );
            }
        });
    }

    /** Sync a player-modified container inside the bound region into native state. */
    public void syncContainerFromLevel(ServerLevel level, BlockPos worldPos) {
        if (!box.isInside(worldPos)) {
            return;
        }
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
                ids.add(BuiltInRegistries.ITEM.getKey(stack.getItem()).toString());
                sc.add2(slot, stack.getCount());
            }
        }
        final int finalMask = blockedMask;
        final int[] scArr = sc.toArray();
        final String[] idArr = ids.toArray(String[]::new);
        withNativeLock(() -> {
            if (handle != 0) {
                NativeTickBridge.nativeSyncContainer(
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
    }

    public void unbind(ServerLevel level) {
        closed = true;
        yieldRequested.set(true);
        nativeLock.lock();
        int[] pending = null;
        boolean hasFinalFrame = false;
        try {
            activeWarp = false;
            queuedBgTicks = 0;
            workerWake.signalAll();
            if (handle != 0) {
                if (level != null) {
                    drainIntoDirectBufferLocked(0L, false, true);
                    hasFinalFrame = true;
                    pending = NativeTickBridge.nativeExportPendingTicks(handle);
                }
            }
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

        if (hasFinalFrame && level != null) {
            applyDirectBufferToLevel(level);
        }
        if (pending != null && level != null) {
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

        nativeLock.lock();
        try {
            long h = handle;
            handle = 0;
            if (h != 0) {
                NativeTickBridge.nativeDestroy(h);
            }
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
                while (!closed && (yieldRequested.get() || (!activeWarp && queuedBgTicks <= 0))) {
                    try {
                        if (yieldRequested.get()) {
                            // Briefly release lock so main thread acquires immediately.
                            workerWake.awaitNanos(50_000L);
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
                if (activeWarp) {
                    long remaining = warpRequestedTicks - warpExecutedTicks;
                    if (remaining <= 0) {
                        finishWarpLocked();
                        continue;
                    }
                    sliceTicks = Math.min(remaining, workerSliceTicks);
                    stopOnQuiescent = warpStopOnQuiescent;
                } else {
                    sliceTicks = Math.min(queuedBgTicks, workerSliceTicks);
                    stopOnQuiescent = false;
                }

                long[] raw = NativeTickBridge.nativeStep(handle, sliceTicks, stopOnQuiescent);
                long ran = raw[0];
                int stopReason = (int) raw[1];
                long elapsedNs = raw[5];

                // Adapt slice size to keep each lock hold around ~2 ms so main thread
                // never waits more than ~2 ms for a lever click or 20 Hz visual flush!
                if (elapsedNs > 0 && ran > 0) {
                    long nsPerTick = Math.max(1L, elapsedNs / ran);
                    long target = WORKER_SLICE_TARGET_NS / nsPerTick;
                    workerSliceTicks = Math.max(4L, Math.min(4096L, target));
                }

                lastStats = new StepStats(ran, stopReason, (int) raw[2], raw[3], raw[4], elapsedNs, raw[6]);

                if (activeWarp) {
                    warpExecutedTicks += ran;
                    warpStopReason = stopReason;
                    if (warpExecutedTicks >= warpRequestedTicks
                            || (warpStopOnQuiescent && stopReason == 1)
                            || stopReason == 3
                            || stopReason == 4) {
                        finishWarpLocked();
                    }
                } else {
                    queuedBgTicks = Math.max(0L, queuedBgTicks - ran);
                    if (stopReason == 3 || stopReason == 4) {
                        paused = true;
                        queuedBgTicks = 0;
                    }
                }
            } catch (RuntimeException e) {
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
            case 0 -> "Completed";
            case 1 -> "Quiescent";
            case 2 -> "BudgetExhausted";
            case 3 -> "EventChainLimit";
            case 4 -> "Unsupported";
            default -> "Done";
        };
        pendingWarpCompletionMessage = String.format(
                Locale.ROOT,
                "[Nucleation] Warp '%s' finished: %,d ticks (%s, tier=%s) in %.1f ms (%,.0f TPS).",
                name, warpExecutedTicks, stopName, st.tierName(), totalMs, tps
        );
        activeWarp = false;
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
        for (ServerPlayer player : level.players()) {
            int[] u = uuidToInts(player.getUUID());
            Vec3 p = player.position();
            NativeTickBridge.nativeSetPlayer(
                    handle,
                    u[0], u[1], u[2], u[3],
                    p.x - originX,
                    p.y - originY,
                    p.z - originZ,
                    player.getYRot(),
                    player.getXRot()
            );
        }
    }

    /** Caller must hold {@link #nativeLock}. */
    private void drainIntoDirectBufferLocked(long ticks, boolean stopOnQuiescent, boolean drainDeltas) {
        int needed = NativeTickBridge.nativeStepIntoBuffer(
                handle, ticks, stopOnQuiescent, drainDeltas, directBuf);
        if (needed > 0) {
            int newCap = Math.max(directBuf.capacity() * 2, needed + 4096);
            directBuf = ByteBuffer.allocateDirect(newCap).order(ByteOrder.nativeOrder());
            int retry = NativeTickBridge.nativeStepIntoBuffer(
                    handle, 0L, false, drainDeltas, directBuf);
            if (retry != 0) {
                throw new IllegalStateException("DirectByteBuffer retry failed: needed=" + retry);
            }
        }
    }

    private void syncPalettes(ServerLevel level, int expectedBlockPalLen, int expectedItemPalLen) {
        if (expectedBlockPalLen > paletteCache.size()) {
            String[] added = NativeTickBridge.nativeFetchPaletteSince(handle, paletteCache.size());
            if (added != null && added.length > 0) {
                HolderLookup<Block> lookup = level.holderLookup(Registries.BLOCK);
                for (String desc : added) {
                    try {
                        BlockState state = BlockStateParser.parseForBlock(lookup, desc, false).blockState();
                        paletteCache.add(state);
                    } catch (CommandSyntaxException e) {
                        NucleationTickMod.LOGGER.warn(
                                "[nucleation-tick] Could not parse state descriptor '{}': {}",
                                desc, e.getMessage());
                        paletteCache.add(Blocks.AIR.defaultBlockState());
                    }
                }
            }
        }
        if (expectedItemPalLen > itemPaletteCache.size()) {
            String[] addedItems = NativeTickBridge.nativeFetchItemPaletteSince(handle, itemPaletteCache.size());
            if (addedItems != null && addedItems.length > 0) {
                for (String itemId : addedItems) {
                    Item item = BuiltInRegistries.ITEM.getValue(Identifier.parse(itemId));
                    itemPaletteCache.add(item);
                }
            }
        }
    }

    /**
     * Reads the binary frame written into {@link #directBuf} and applies net
     * block, comparator, and inventory deltas directly to {@link ServerLevel}
     * chunks (preserving heightmaps for Minecraft maps, lighting, and batched
     * client section packets).
     */
    private void applyDirectBufferToLevel(ServerLevel level) {
        long t0 = System.nanoTime();
        ByteBuffer buf = this.directBuf;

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

        if (ticksRun > 0 || lastStats.totalTicks() == 0) {
            lastStats = new StepStats(
                    ticksRun, stopReason, tier, compiledCompiles, jitCodeBytes, elapsedNs, totalTicks);
        }
        lastBlockDeltas = blockDeltaCount;

        if (blockDeltaCount == 0 && compDeltaCount == 0 && invDeltaCount == 0) {
            lastFlushNs = System.nanoTime() - t0;
            return;
        }

        // Only cross JNI for palette strings when native actually interned a new state/item.
        if (blockPalLen > paletteCache.size() || itemPalLen > itemPaletteCache.size()) {
            withNativeLock(() -> {
                if (handle != 0) {
                    syncPalettes(level, blockPalLen, itemPalLen);
                }
            });
        }

        int off = NativeTickBridge.BUFFER_HEADER_BYTES;
        ServerChunkCache chunkSource = level.getChunkSource();
        BlockPos.MutableBlockPos wp = new BlockPos.MutableBlockPos();
        BlockPos.MutableBlockPos outsidePos = new BlockPos.MutableBlockPos();

        LevelChunk cachedChunk = null;
        int cachedCx = Integer.MIN_VALUE;
        int cachedCz = Integer.MIN_VALUE;

        NucleationRegionManager.beginFlush();
        try {
            // 1. Apply net block deltas using chunk-cached direct LevelChunk.setBlockState
            //    (updates section blocks + WORLD_SURFACE heightmap for maps + lighting)
            //    plus chunkSource.blockChanged(wp) for section-batched player packets.
            for (int i = 0; i < blockDeltaCount; i++) {
                int lx = buf.getInt(off);
                int ly = buf.getInt(off + 4);
                int lz = buf.getInt(off + 8);
                int sid = buf.getInt(off + 12);
                off += 16;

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
                    cachedChunk = level.getChunk(cx, cz);
                    cachedCx = cx;
                    cachedCz = cz;
                }

                BlockState newState = paletteCache.get(sid);
                BlockState oldState = cachedChunk.setBlockState(wp, newState, FLUSH_FLAGS);
                if (oldState != null && oldState != newState) {
                    chunkSource.blockChanged(wp);

                    // Outgoing spatial boundary crossing: if this changed block lies on
                    // any of the 6 outer faces of the bound region, notify adjacent vanilla
                    // neighbors OUTSIDE the region so signals cross cleanly out!
                    if (lx == 0 || lx == sizeX - 1
                            || ly == 0 || ly == sizeY - 1
                            || lz == 0 || lz == sizeZ - 1) {
                        for (Direction dir : ALL_DIRECTIONS) {
                            outsidePos.setWithOffset(wp, dir);
                            if (!box.isInside(outsidePos)) {
                                level.neighborChanged(outsidePos, newState.getBlock(), null);
                            }
                        }
                    }
                }
            }

            // 2. Apply net comparator outputSignal deltas.
            for (int i = 0; i < compDeltaCount; i++) {
                int wx = originX + buf.getInt(off);
                int wy = originY + buf.getInt(off + 4);
                int wz = originZ + buf.getInt(off + 8);
                int sig = buf.getInt(off + 12);
                off += 16;

                wp.set(wx, wy, wz);
                BlockEntity be = level.getBlockEntity(wp);
                if (be instanceof ComparatorBlockEntity comp) {
                    comp.setOutputSignal(sig);
                    comp.setChanged();
                }
            }

            // 3. Apply net inventory slot deltas (zero String parsing!).
            for (int i = 0; i < invDeltaCount; i++) {
                int wx = originX + buf.getInt(off);
                int wy = originY + buf.getInt(off + 4);
                int wz = originZ + buf.getInt(off + 8);
                int slot = buf.getInt(off + 12);
                int count = buf.getInt(off + 16);
                int itemIdx = buf.getInt(off + 20);
                off += 24;

                wp.set(wx, wy, wz);
                BlockEntity be = level.getBlockEntity(wp);
                if (be instanceof Container container && slot >= 0 && slot < container.getContainerSize()) {
                    if (count <= 0 || itemIdx < 0 || itemIdx >= itemPaletteCache.size()) {
                        container.setItem(slot, ItemStack.EMPTY);
                    } else {
                        container.setItem(slot, new ItemStack(itemPaletteCache.get(itemIdx), count));
                    }
                    be.setChanged();
                }
            }
        } finally {
            NucleationRegionManager.endFlush();
        }
        lastFlushNs = System.nanoTime() - t0;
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

    /** Growable primitive int buffer to avoid boxed Integer allocations on snapshot. */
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
