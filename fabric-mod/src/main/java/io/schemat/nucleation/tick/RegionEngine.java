package io.schemat.nucleation.tick;

import com.mojang.brigadier.exceptions.CommandSyntaxException;
import io.schemat.nucleation.tick.mixin.AbstractArrowAccessor;
import io.schemat.nucleation.tick.mixin.ProjectileAccessor;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import net.minecraft.SharedConstants;
import net.minecraft.commands.arguments.blocks.BlockStateParser;
import net.minecraft.core.BlockPos;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.Container;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityReference;
import net.minecraft.world.entity.item.ItemEntity;
import net.minecraft.world.entity.monster.breeze.Breeze;
import net.minecraft.world.entity.projectile.arrow.AbstractArrow;
import net.minecraft.world.entity.projectile.hurtingprojectile.windcharge.AbstractWindCharge;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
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

    /** Send client updates without triggering vanilla neighbor cascades. */
    private static final int FLUSH_FLAGS = Block.UPDATE_CLIENTS | Block.UPDATE_KNOWN_SHAPE;

    private final String name;
    private final ResourceKey<Level> dimension;
    private final BoundingBox box;
    private final int originX;
    private final int originY;
    private final int originZ;
    private final int sizeX;
    private final int sizeY;
    private final int sizeZ;

    private long handle;
    private final List<BlockState> paletteCache = new ArrayList<>();

    private long rate = 1;
    private boolean paused = false;
    private boolean jitEnabled = true;
    private boolean fastWire = false;
    private StepStats lastStats = new StepStats(0, 0, 0, 0, 0, 0, 0);
    private int lastBlockDeltas = 0;

    private RegionEngine(String name, ServerLevel level, BoundingBox box, long handle) {
        this.name = name;
        this.dimension = level.dimension();
        this.box = box;
        this.originX = box.minX();
        this.originY = box.minY();
        this.originZ = box.minZ();
        this.sizeX = box.getXSpan();
        this.sizeY = box.getYSpan();
        this.sizeZ = box.getZSpan();
        this.handle = handle;
        syncPalette(level);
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
        if (vol <= 0 || vol > 8_000_000L) {
            throw new IllegalArgumentException(
                    "Region volume " + vol + " must be between 1 and 8,000,000 blocks.");
        }

        // 1. Snapshot blocks, block entities, comparators, and containers.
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
        for (int ly = 0; ly < sy; ly++) {
            int wy = oy + ly;
            for (int lz = 0; lz < sz; lz++) {
                int wz = oz + lz;
                for (int lx = 0; lx < sx; lx++) {
                    int wx = ox + lx;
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

    public long getRate() {
        return rate;
    }

    public void setRate(long rate) {
        this.rate = Math.max(0L, rate);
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
        if (handle != 0) {
            NativeTickBridge.nativeSetJitEnabled(handle, enabled);
        }
    }

    public boolean isFastWire() {
        return fastWire;
    }

    public void setFastWire(boolean enabled) {
        this.fastWire = enabled;
        if (handle != 0) {
            NativeTickBridge.nativeSetFastWire(handle, enabled);
        }
    }

    public StepStats getLastStats() {
        return lastStats;
    }

    public int getLastBlockDeltas() {
        return lastBlockDeltas;
    }

    public long getVolume() {
        return (long) sizeX * sizeY * sizeZ;
    }

    public String getRefusal() {
        return handle != 0 ? NativeTickBridge.nativeGetRefusal(handle) : null;
    }

    public StepStats stepAndFlush(ServerLevel level, long ticks, boolean stopOnQuiescent) {
        if (handle == 0 || ticks <= 0) {
            return lastStats;
        }
        syncPlayers(level);
        long[] raw = NativeTickBridge.nativeStep(handle, ticks, stopOnQuiescent);
        lastStats = new StepStats(
                raw[0],
                (int) raw[1],
                (int) raw[2],
                raw[3],
                raw[4],
                raw[5],
                raw[6]
        );
        flushDeltas(level);
        return lastStats;
    }

    public boolean onPlayerUseBlock(ServerLevel level, BlockPos worldPos) {
        if (handle == 0 || !box.isInside(worldPos)) {
            return false;
        }
        NativeTickBridge.nativeUseBlock(
                handle,
                worldPos.getX() - originX,
                worldPos.getY() - originY,
                worldPos.getZ() - originZ
        );
        flushDeltas(level);
        return true;
    }

    public void onExternalSetBlock(BlockPos worldPos, BlockState newState) {
        if (handle == 0 || !box.isInside(worldPos)) {
            return;
        }
        String desc = BlockStateParser.serialize(newState);
        NativeTickBridge.nativeSetBlock(
                handle,
                worldPos.getX() - originX,
                worldPos.getY() - originY,
                worldPos.getZ() - originZ,
                desc
        );
    }

    public void unbind(ServerLevel level) {
        if (handle == 0) {
            return;
        }
        try {
            if (level != null) {
                flushDeltas(level);
                // Hand any remaining pending ticks back to vanilla so active clocks keep running.
                int[] pending = NativeTickBridge.nativeExportPendingTicks(handle);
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
        } finally {
            long h = handle;
            handle = 0;
            NativeTickBridge.nativeDestroy(h);
        }
    }

    private void syncPlayers(ServerLevel level) {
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

    private void syncPalette(ServerLevel level) {
        String[] added = NativeTickBridge.nativeFetchPaletteSince(handle, paletteCache.size());
        if (added == null || added.length == 0) {
            return;
        }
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

    private void flushDeltas(ServerLevel level) {
        syncPalette(level);
        int[] blockDeltas = NativeTickBridge.nativeDrainBlockDeltas(handle);
        int[] compDeltas = NativeTickBridge.nativeDrainComparatorDeltas(handle);
        String[] invDeltas = NativeTickBridge.nativeDrainInventoryDeltas(handle);
        lastBlockDeltas = blockDeltas.length / 4;

        if (blockDeltas.length == 0 && compDeltas.length == 0 && invDeltas.length == 0) {
            return;
        }

        NucleationRegionManager.beginFlush();
        try {
            BlockPos.MutableBlockPos wp = new BlockPos.MutableBlockPos();
            for (int i = 0; i + 3 < blockDeltas.length; i += 4) {
                int sid = blockDeltas[i + 3];
                if (sid < 0 || sid >= paletteCache.size()) {
                    continue;
                }
                wp.set(originX + blockDeltas[i], originY + blockDeltas[i + 1], originZ + blockDeltas[i + 2]);
                level.setBlock(wp, paletteCache.get(sid), FLUSH_FLAGS);
            }

            for (int i = 0; i + 3 < compDeltas.length; i += 4) {
                wp.set(originX + compDeltas[i], originY + compDeltas[i + 1], originZ + compDeltas[i + 2]);
                BlockEntity be = level.getBlockEntity(wp);
                if (be instanceof ComparatorBlockEntity comp) {
                    comp.setOutputSignal(compDeltas[i + 3]);
                    comp.setChanged();
                }
            }

            for (String line : invDeltas) {
                String[] parts = line.split(",", 6);
                if (parts.length < 6) {
                    continue;
                }
                wp.set(
                        originX + Integer.parseInt(parts[0]),
                        originY + Integer.parseInt(parts[1]),
                        originZ + Integer.parseInt(parts[2])
                );
                int slot = Integer.parseInt(parts[3]);
                int count = Integer.parseInt(parts[4]);
                String itemId = parts[5];
                BlockEntity be = level.getBlockEntity(wp);
                if (be instanceof Container container && slot >= 0 && slot < container.getContainerSize()) {
                    if (count <= 0 || itemId.isEmpty()) {
                        container.setItem(slot, ItemStack.EMPTY);
                    } else {
                        Item item = BuiltInRegistries.ITEM.getValue(Identifier.parse(itemId));
                        container.setItem(slot, new ItemStack(item, count));
                    }
                    be.setChanged();
                }
            }
        } finally {
            NucleationRegionManager.endFlush();
        }
    }

    private static UUID extractProjectileOwnerUuid(net.minecraft.world.entity.projectile.Projectile proj) {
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
