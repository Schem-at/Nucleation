package io.schemat.nucleation.tick;

import com.mojang.math.Transformation;
import net.minecraft.ChatFormatting;
import net.minecraft.core.BlockPos;
import net.minecraft.core.component.DataComponents;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.DoubleTag;
import net.minecraft.nbt.ListTag;
import net.minecraft.network.chat.ClickEvent;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.HoverEvent;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.protocol.game.ClientboundAddEntityPacket;
import net.minecraft.network.protocol.game.ClientboundEntityPositionSyncPacket;
import net.minecraft.network.protocol.game.ClientboundRemoveEntitiesPacket;
import net.minecraft.network.protocol.game.ClientboundSetEntityDataPacket;
import net.minecraft.network.protocol.game.ClientboundSetPassengersPacket;
import net.minecraft.network.syncher.SynchedEntityData;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerChunkCache;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;
import net.minecraft.util.Brightness;
import net.minecraft.util.ProblemReporter;
import net.minecraft.world.Clearable;
import net.minecraft.world.entity.Display;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntitySpawnReason;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.item.ItemDisplayContext;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.CustomModelData;
import net.minecraft.world.level.ClipContext;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.level.storage.TagValueInput;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.HitResult;
import net.minecraft.world.phys.Vec3;
import org.joml.Quaternionf;
import org.joml.Vector3f;

import java.nio.file.Path;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Deque;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.UUID;

/**
 * Interactive 3D packet-only placement ghost (shader containment box + sampled
 * {@link Display.BlockDisplay} hologram + overhead billboard label) AND lossless
 * per-player {@code /nuc undo} terrain snapshot manager for {@code /nuc load} /
 * {@code /nuc paste}.
 */
public final class PlacementGhostManager {
    private static final Identifier FIELD_MODEL_ID =
            Identifier.fromNamespaceAndPath("nucleation", "region_field");
    /** Must be exact (15, 13) -> UV2 (240, 208) so item.vsh/item.fsh activates the transparent wireframe shader! */
    private static final Brightness SHADER_BRIGHTNESS = new Brightness(15, 13);
    private static final Brightness HOLOGRAM_BRIGHTNESS = new Brightness(15, 15);
    private static final Quaternionf IDENTITY_ROT = new Quaternionf();
    private static final Vector3f HOLOGRAM_BLOCK_SCALE = new Vector3f(0.985f, 0.985f, 0.985f);
    private static final float HOLOGRAM_BLOCK_INSET = 0.0075f;
    private static final int MAX_PREVIEW_BLOCKS = 1024;
    private static final int MAX_UNDO_HISTORY = 10;

    private static final int SILENT_PLACE_FLAGS =
            Block.UPDATE_CLIENTS
                    | Block.UPDATE_KNOWN_SHAPE
                    | Block.UPDATE_SUPPRESS_DROPS
                    | Block.UPDATE_SKIP_ON_PLACE;

    private static final Map<UUID, ActiveGhost> ACTIVE_GHOSTS = new HashMap<>();
    private static final Map<UUID, Deque<PasteUndoEntry>> UNDO_STACKS = new HashMap<>();

    private PlacementGhostManager() {}

    private static final class ActiveGhost {
        final UUID playerUuid;
        final ResourceKey<Level> dimension;
        final SchematicLoader.LoadedSchematic baseSchematic;
        final String regionName;
        int rotationSteps = 0; // 0, 1, 2, 3 (90° CW each)
        SchematicLoader.LoadedSchematic rotatedSchematic;
        List<SchematicLoader.PreviewBlock> previewBlocks;
        BlockPos origin;
        boolean locked = false;
        boolean skipAir = false;
        boolean bindRegion = true;

        // Packet-only display entities (visible only to placing player, zero chunk NBT)
        Display.ItemDisplay boxEntity;
        Display.TextDisplay labelEntity;
        final List<Display.BlockDisplay> blockEntities = new ArrayList<>();
        int actionBarCooldown = 0;

        ActiveGhost(
                UUID playerUuid,
                ResourceKey<Level> dimension,
                SchematicLoader.LoadedSchematic baseSchematic,
                String regionName,
                BlockPos initialOrigin
        ) {
            this.playerUuid = playerUuid;
            this.dimension = dimension;
            this.baseSchematic = baseSchematic;
            this.regionName = regionName;
            this.rotatedSchematic = baseSchematic;
            this.previewBlocks = baseSchematic.samplePreviewBlocks(MAX_PREVIEW_BLOCKS);
            this.origin = initialOrigin;
        }
    }

    private record SavedBlockEntity(int wx, int wy, int wz, CompoundTag nbt) {}

    private record PasteUndoEntry(
            ResourceKey<Level> dimension,
            String regionName,
            boolean boundRegion,
            long actionSeq,
            BoundingBox box,
            BlockState[] previousStates,
            List<SavedBlockEntity> previousBlockEntities,
            List<UUID> spawnedEntityUuids
    ) {}

    // -------------------------------------------------------------------------
    // Public Ghost API
    // -------------------------------------------------------------------------

    public static boolean hasActiveGhost(UUID playerUuid) {
        return playerUuid != null && ACTIVE_GHOSTS.containsKey(playerUuid);
    }

    public static boolean hasActiveBusGhost(UUID playerUuid) {
        if (playerUuid == null) {
            return false;
        }
        ActiveGhost g = ACTIVE_GHOSTS.get(playerUuid);
        return g != null && AutoBusUndoDecision.isAutoBusLabel(g.regionName);
    }

    public static long topBusUndoSeq(UUID playerUuid) {
        if (playerUuid == null) {
            return -1L;
        }
        Deque<PasteUndoEntry> stack = UNDO_STACKS.get(playerUuid);
        if (stack == null || stack.isEmpty()) {
            return -1L;
        }
        PasteUndoEntry top = stack.peek();
        return (top != null && AutoBusUndoDecision.isAutoBusLabel(top.regionName()))
                ? top.actionSeq()
                : -1L;
    }

    public static int undoDepth(UUID playerUuid) {
        if (playerUuid == null) {
            return 0;
        }
        Deque<PasteUndoEntry> stack = UNDO_STACKS.get(playerUuid);
        return stack == null ? 0 : stack.size();
    }

    public static void startGhost(
            ServerPlayer player,
            SchematicLoader.LoadedSchematic schematic,
            String regionName
    ) {
        ServerLevel level = player.level();
        cancelGhost(player, false);

        BlockPos initialOrigin = computeTargetOrigin(player, schematic);
        ActiveGhost ghost = new ActiveGhost(
                player.getUUID(), level.dimension(), schematic, regionName, initialOrigin);
        ACTIVE_GHOSTS.put(player.getUUID(), ghost);
        spawnGhostEntities(player, level, ghost);

        player.level().playSound(null, player.blockPosition(),
                SoundEvents.AMETHYST_BLOCK_CHIME, SoundSource.PLAYERS, 0.5f, 1.3f);
        sendControlBar(player, ghost);
    }

    /**
     * Starts a 3D ghost preview locked/pinned directly at {@code fixedOrigin} so in-place
     * transforms (Auto-Stack, Normalize, Recolor, Diff, Auto-Bus) line up pixel-for-pixel
     * over the player's selection or circuit.
     */
    public static void startGhostAt(
            ServerPlayer player,
            SchematicLoader.LoadedSchematic schematic,
            String regionName,
            BlockPos fixedOrigin
    ) {
        startGhostAt(player, schematic, regionName, fixedOrigin, false, true);
    }

    public static void startGhostAt(
            ServerPlayer player,
            SchematicLoader.LoadedSchematic schematic,
            String regionName,
            BlockPos fixedOrigin,
            boolean skipAir,
            boolean bindRegion
    ) {
        ServerLevel level = player.level();
        cancelGhost(player, false);

        ActiveGhost ghost = new ActiveGhost(
                player.getUUID(), level.dimension(), schematic, regionName, fixedOrigin);
        ghost.locked = true;
        ghost.skipAir = skipAir;
        ghost.bindRegion = bindRegion;
        ACTIVE_GHOSTS.put(player.getUUID(), ghost);
        spawnGhostEntities(player, level, ghost);

        player.level().playSound(null, player.blockPosition(),
                SoundEvents.AMETHYST_BLOCK_CHIME, SoundSource.PLAYERS, 0.5f, 1.3f);
        sendControlBar(player, ghost);
    }

    public static boolean rotateGhost(ServerPlayer player, int deltaSteps) {
        ActiveGhost ghost = ACTIVE_GHOSTS.get(player.getUUID());
        if (ghost == null) {
            return false;
        }
        destroyGhostEntities(player, ghost);
        ghost.rotationSteps = Math.floorMod(ghost.rotationSteps + deltaSteps, 4);
        ghost.rotatedSchematic = ghost.baseSchematic.rotated(ghost.rotationSteps);
        ghost.previewBlocks = ghost.rotatedSchematic.samplePreviewBlocks(MAX_PREVIEW_BLOCKS);
        if (!ghost.locked) {
            ghost.origin = computeTargetOrigin(player, ghost.rotatedSchematic);
        }
        spawnGhostEntities(player, player.level(), ghost);
        player.level().playSound(null, player.blockPosition(),
                SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.4f, 1.2f);
        sendGhostActionBar(player, ghost);
        return true;
    }

    public static boolean toggleLock(ServerPlayer player) {
        ActiveGhost ghost = ACTIVE_GHOSTS.get(player.getUUID());
        if (ghost == null) {
            return false;
        }
        ghost.locked = !ghost.locked;
        updateGhostBoxStyle(player, ghost);
        updateGhostLabel(player, ghost);
        player.level().playSound(null, player.blockPosition(),
                SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.4f, ghost.locked ? 0.8f : 1.3f);
        sendGhostActionBar(player, ghost);
        return true;
    }

    public static boolean nudgeGhost(ServerPlayer player, int dx, int dy, int dz) {
        ActiveGhost ghost = ACTIVE_GHOSTS.get(player.getUUID());
        if (ghost == null) {
            return false;
        }
        ghost.locked = true;
        ghost.origin = ghost.origin.offset(dx, dy, dz);
        moveGhostEntities(player, ghost);
        updateGhostBoxStyle(player, ghost);
        updateGhostLabel(player, ghost);
        sendGhostActionBar(player, ghost);
        return true;
    }

    public static List<String> getActiveGhostOverlappingRegions(ServerPlayer player) {
        ActiveGhost ghost = ACTIVE_GHOSTS.get(player.getUUID());
        if (ghost == null) {
            return List.of();
        }
        SchematicLoader.LoadedSchematic s = ghost.rotatedSchematic;
        BoundingBox box = new BoundingBox(
                ghost.origin.getX(), ghost.origin.getY(), ghost.origin.getZ(),
                ghost.origin.getX() + s.sizeX() - 1,
                ghost.origin.getY() + s.sizeY() - 1,
                ghost.origin.getZ() + s.sizeZ() - 1
        );
        List<String> names = new ArrayList<>();
        for (RegionEngine r : NucleationRegionManager.all()) {
            if (r.getDimension().equals(ghost.dimension) && r.getBox().intersects(box)) {
                names.add(r.getName());
            }
        }
        return names;
    }

    public static int getActiveGhostNonAirCount(UUID playerUuid) {
        ActiveGhost ghost = playerUuid != null ? ACTIVE_GHOSTS.get(playerUuid) : null;
        return ghost != null ? ghost.rotatedSchematic.nonAirCount() : 0;
    }

    public static boolean cancelGhost(ServerPlayer player, boolean notify) {
        ActiveGhost ghost = ACTIVE_GHOSTS.remove(player.getUUID());
        if (ghost == null) {
            return false;
        }
        destroyGhostEntities(player, ghost);
        if (AutoBusUndoDecision.isAutoBusLabel(ghost.regionName)) {
            AutoBusWandManager.clearFailedPins(player);
        }
        if (notify) {
            player.sendOverlayMessage(Component.literal("✕ Placement preview cancelled.")
                    .withStyle(ChatFormatting.YELLOW));
        }
        return true;
    }

    public static RegionEngine confirmGhost(ServerPlayer player) throws Exception {
        ActiveGhost ghost = ACTIVE_GHOSTS.remove(player.getUUID());
        if (ghost == null) {
            return null;
        }
        destroyGhostEntities(player, ghost);
        return pasteAndBind(
                player.level(),
                player,
                ghost.baseSchematic,
                ghost.regionName,
                ghost.origin,
                ghost.rotationSteps,
                ghost.skipAir,
                ghost.bindRegion
        );
    }

    public static void onPlayerDisconnect(UUID uuid) {
        ACTIVE_GHOSTS.remove(uuid);
        UNDO_STACKS.remove(uuid);
    }

    public static void onServerTick(MinecraftServer server) {
        if (ACTIVE_GHOSTS.isEmpty()) {
            return;
        }
        List<UUID> stale = null;
        for (Map.Entry<UUID, ActiveGhost> entry : ACTIVE_GHOSTS.entrySet()) {
            UUID uuid = entry.getKey();
            ActiveGhost ghost = entry.getValue();
            ServerPlayer player = server.getPlayerList().getPlayer(uuid);
            if (player == null || !player.level().dimension().equals(ghost.dimension)) {
                if (stale == null) {
                    stale = new ArrayList<>();
                }
                stale.add(uuid);
                continue;
            }
            if (!ghost.locked) {
                BlockPos target = computeTargetOrigin(player, ghost.rotatedSchematic);
                if (!target.equals(ghost.origin)) {
                    ghost.origin = target;
                    moveGhostEntities(player, ghost);
                    updateGhostLabel(player, ghost);
                }
            }
            if (++ghost.actionBarCooldown >= 10) {
                ghost.actionBarCooldown = 0;
                sendGhostActionBar(player, ghost);
            }
        }
        if (stale != null) {
            for (UUID id : stale) {
                ActiveGhost g = ACTIVE_GHOSTS.remove(id);
                ServerPlayer p = server.getPlayerList().getPlayer(id);
                if (p != null && g != null) {
                    destroyGhostEntities(p, g);
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Lossless Paste + Bind + Undo Snapshot
    // -------------------------------------------------------------------------

    public static RegionEngine pasteAndBind(
            ServerLevel level,
            ServerPlayer initiator,
            SchematicLoader.LoadedSchematic baseSchematic,
            String regionName,
            BlockPos origin,
            int rotationSteps
    ) throws Exception {
        return pasteAndBind(level, initiator, baseSchematic, regionName, origin, rotationSteps, false, true);
    }

    public static RegionEngine pasteAndBind(
            ServerLevel level,
            ServerPlayer initiator,
            SchematicLoader.LoadedSchematic baseSchematic,
            String regionName,
            BlockPos origin,
            int rotationSteps,
            boolean skipAir,
            boolean bindRegion
    ) throws Exception {
        int q = Math.floorMod(rotationSteps, 4);
        SchematicLoader.LoadedSchematic rotated = q == 0 ? baseSchematic : baseSchematic.rotated(q);

        BoundingBox box = new BoundingBox(
                origin.getX(),
                origin.getY(),
                origin.getZ(),
                origin.getX() + rotated.sizeX() - 1,
                origin.getY() + rotated.sizeY() - 1,
                origin.getZ() + rotated.sizeZ() - 1
        );

        if (bindRegion) {
            NucleationRegionManager.checkCanBind(regionName, level.dimension(), box);
        }

        // 1. Capture pre-paste terrain snapshot for instant /nuc undo (skip for console or >8M mega-builds).
        long volume = (long) box.getXSpan() * (long) box.getYSpan() * (long) box.getZSpan();
        String undoLabel = (regionName != null && !regionName.isBlank()) ? regionName : null;
        PasteUndoEntry undoSnapshot = (initiator != null && volume <= 8_000_000L)
                ? captureTerrainSnapshot(level, undoLabel, bindRegion, box)
                : null;

        // 2. Unbind any existing region with the same name cleanly when binding.
        if (bindRegion && NucleationRegionManager.get(regionName) != null) {
            NucleationRegionManager.unbind(regionName, level.getServer());
        }

        // 3. Place blocks losslessly with zero neighbor updates (+ bind when requested)!
        RegionEngine engine = null;
        List<UUID> spawnedUuids = new ArrayList<>();
        if (bindRegion && !skipAir && q == 0 && baseSchematic.isSnbt() && baseSchematic.sourcePath() != null) {
            // Unrotated SNBT uses native lossless SNBT loader (preserves exact entity physics too!).
            engine = NucleationRegionManager.loadFromSnbt(regionName, level, origin, baseSchematic.sourcePath());
            engine.saveCheckpoint();
        } else {
            placeSchematicSilently(level, rotated, origin, spawnedUuids, skipAir);
            if (bindRegion) {
                engine = NucleationRegionManager.bind(regionName, level, box);
                engine.saveCheckpoint();
                NucleationRegionManager.saveRegions(level.getServer());
            }
        }

        if (initiator != null) {
            if (undoSnapshot != null) {
                PasteUndoEntry finalEntry = new PasteUndoEntry(
                        undoSnapshot.dimension(),
                        undoLabel,
                        bindRegion,
                        AutoBusUndoDecision.nextActionSeq(),
                        undoSnapshot.box(),
                        undoSnapshot.previousStates(),
                        undoSnapshot.previousBlockEntities(),
                        spawnedUuids
                );
                Deque<PasteUndoEntry> stack = UNDO_STACKS.computeIfAbsent(
                        initiator.getUUID(), k -> new ArrayDeque<>());
                stack.push(finalEntry);
                while (stack.size() > MAX_UNDO_HISTORY) {
                    stack.removeLast();
                }
            }
            level.playSound(null, initiator.blockPosition(),
                    SoundEvents.EXPERIENCE_ORB_PICKUP, SoundSource.PLAYERS, 0.5f, 1.15f);
        }

        return engine;
    }

    /**
     * Undoes the player's most recent {@code /nuc load} / {@code /nuc paste}:
     * unbinds the pasted region, removes spawned entities, and silently restores
     * every original block and block entity with zero neighbor updates.
     */
    public static int undoLastPaste(ServerPlayer player) {
        Deque<PasteUndoEntry> stack = UNDO_STACKS.get(player.getUUID());
        if (stack == null || stack.isEmpty()) {
            player.sendSystemMessage(Component.literal("[Nucleation] Nothing to undo.")
                    .withStyle(ChatFormatting.YELLOW));
            return 0;
        }
        PasteUndoEntry entry = stack.pop();
        ServerLevel level = player.level().getServer().getLevel(entry.dimension());
        if (level == null) {
            player.sendSystemMessage(Component.literal("[Nucleation] Target dimension unavailable.")
                    .withStyle(ChatFormatting.RED));
            return 0;
        }

        // 1. Unbind the pasted region if it was bound by this paste.
        if (entry.boundRegion() && entry.regionName() != null) {
            RegionEngine active = NucleationRegionManager.get(entry.regionName());
            if (active != null && active.getDimension().equals(entry.dimension())) {
                NucleationRegionManager.unbind(entry.regionName(), level.getServer());
            }
        }

        // 2. Discard any entities spawned by the paste.
        for (UUID entUuid : entry.spawnedEntityUuids()) {
            Entity ent = level.getEntity(entUuid);
            if (ent != null) {
                ent.discard();
            }
        }

        // 3. Silently restore every original block & block entity.
        BoundingBox box = entry.box();
        int sx = box.getXSpan();
        int sy = box.getYSpan();
        int sz = box.getZSpan();
        BlockState[] prev = entry.previousStates();
        ServerChunkCache chunkSource = level.getChunkSource();
        BlockPos.MutableBlockPos wp = new BlockPos.MutableBlockPos();
        int restored = 0;

        NucleationRegionManager.beginFlush();
        try {
            for (int y = 0; y < sy; y++) {
                int wy = box.minY() + y;
                for (int z = 0; z < sz; z++) {
                    int wz = box.minZ() + z;
                    for (int x = 0; x < sx; x++) {
                        int wx = box.minX() + x;
                        wp.set(wx, wy, wz);
                        BlockState want = prev[(y * sz + z) * sx + x];
                        LevelChunk chunk = level.getChunk(wx >> 4, wz >> 4);
                        BlockState cur = chunk.getBlockState(wp);
                        if (cur != want) {
                            if (cur.hasBlockEntity()) {
                                BlockEntity oldBe = chunk.getBlockEntity(wp);
                                if (oldBe instanceof Clearable clearable) {
                                    clearable.clearContent();
                                }
                            }
                            chunk.setBlockState(wp, want, SILENT_PLACE_FLAGS);
                            chunkSource.blockChanged(wp);
                            restored++;
                        }
                    }
                }
            }
            for (SavedBlockEntity saved : entry.previousBlockEntities()) {
                BlockPos pos = new BlockPos(saved.wx(), saved.wy(), saved.wz());
                BlockEntity be = level.getBlockEntity(pos);
                if (be != null) {
                    be.loadWithComponents(TagValueInput.create(
                            ProblemReporter.DISCARDING, level.registryAccess(), saved.nbt()));
                    be.setChanged();
                }
            }
        } finally {
            NucleationRegionManager.endFlush();
        }

        level.playSound(null, player.blockPosition(),
                SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.5f, 0.85f);
        final int restoredCount = restored;
        String msg;
        if (entry.boundRegion() && entry.regionName() != null) {
            msg = String.format(Locale.ROOT,
                    "↩ Undid paste of '%s' (unbound region & restored %,d non-air/changed block%s).",
                    entry.regionName(), restoredCount, restoredCount == 1 ? "" : "s");
        } else if (entry.regionName() != null) {
            msg = String.format(Locale.ROOT,
                    "↩ Undid paste of '%s' (restored %,d changed block%s).",
                    entry.regionName(), restoredCount, restoredCount == 1 ? "" : "s");
        } else {
            msg = String.format(Locale.ROOT,
                    "↩ Undid overlay paste (restored %,d non-air/changed block%s).",
                    restoredCount, restoredCount == 1 ? "" : "s");
        }
        player.sendSystemMessage(Component.literal(msg).withStyle(ChatFormatting.GREEN));
        return 1;
    }

    private static PasteUndoEntry captureTerrainSnapshot(
            ServerLevel level,
            String regionName,
            boolean boundRegion,
            BoundingBox box
    ) {
        int sx = box.getXSpan();
        int sy = box.getYSpan();
        int sz = box.getZSpan();
        BlockState[] prev = new BlockState[sx * sy * sz];
        List<SavedBlockEntity> prevBes = new ArrayList<>();
        BlockPos.MutableBlockPos wp = new BlockPos.MutableBlockPos();

        for (int y = 0; y < sy; y++) {
            int wy = box.minY() + y;
            for (int z = 0; z < sz; z++) {
                int wz = box.minZ() + z;
                for (int x = 0; x < sx; x++) {
                    int wx = box.minX() + x;
                    wp.set(wx, wy, wz);
                    LevelChunk chunk = level.getChunk(wx >> 4, wz >> 4);
                    BlockState st = chunk.getBlockState(wp);
                    prev[(y * sz + z) * sx + x] = st;
                    if (st.hasBlockEntity()) {
                        BlockEntity be = chunk.getBlockEntity(wp);
                        if (be != null) {
                            prevBes.add(new SavedBlockEntity(
                                    wx, wy, wz, be.saveWithFullMetadata(level.registryAccess())));
                        }
                    }
                }
            }
        }
        return new PasteUndoEntry(level.dimension(), regionName, boundRegion, 0L, box, prev, prevBes, List.of());
    }

    /**
     * Pure-grid bounding-box snapshot/restore index math shared with unit tests
     * to verify exact lossless floor &amp; wire restoration (including {@code paintFloor}).
     */
    static <T> T[] captureBoxValues(
            BoundingBox box,
            java.util.function.IntFunction<T[]> arrayFactory,
            java.util.function.Function<BlockPos, T> reader
    ) {
        int sx = box.getXSpan();
        int sy = box.getYSpan();
        int sz = box.getZSpan();
        T[] prev = arrayFactory.apply(sx * sy * sz);
        for (int y = 0; y < sy; y++) {
            int wy = box.minY() + y;
            for (int z = 0; z < sz; z++) {
                int wz = box.minZ() + z;
                for (int x = 0; x < sx; x++) {
                    int wx = box.minX() + x;
                    prev[(y * sz + z) * sx + x] = reader.apply(new BlockPos(wx, wy, wz));
                }
            }
        }
        return prev;
    }

    static <T> int restoreBoxValues(
            BoundingBox box,
            T[] prev,
            java.util.function.Function<BlockPos, T> reader,
            java.util.function.BiConsumer<BlockPos, T> writer
    ) {
        int sx = box.getXSpan();
        int sy = box.getYSpan();
        int sz = box.getZSpan();
        int restored = 0;
        for (int y = 0; y < sy; y++) {
            int wy = box.minY() + y;
            for (int z = 0; z < sz; z++) {
                int wz = box.minZ() + z;
                for (int x = 0; x < sx; x++) {
                    int wx = box.minX() + x;
                    BlockPos wp = new BlockPos(wx, wy, wz);
                    T want = prev[(y * sz + z) * sx + x];
                    T cur = reader.apply(wp);
                    if (!java.util.Objects.equals(cur, want)) {
                        writer.accept(wp, want);
                        restored++;
                    }
                }
            }
        }
        return restored;
    }

    /** Package-private test hook for verifying undo stack / ghost lifecycle without booting a world. */
    static void pushUndoEntryForTest(UUID playerUuid, String label, boolean boundRegion, long seq) {
        Deque<PasteUndoEntry> stack = UNDO_STACKS.computeIfAbsent(playerUuid, k -> new ArrayDeque<>());
        stack.push(new PasteUndoEntry(
                Level.OVERWORLD, label, boundRegion, seq,
                new BoundingBox(0, 0, 0, 0, 0, 0),
                new BlockState[1], List.of(), List.of()));
        while (stack.size() > MAX_UNDO_HISTORY) {
            stack.removeLast();
        }
    }

    static void popUndoEntryForTest(UUID playerUuid) {
        Deque<PasteUndoEntry> stack = UNDO_STACKS.get(playerUuid);
        if (stack != null && !stack.isEmpty()) {
            stack.pop();
        }
    }

    static void resetAllForTest() {
        ACTIVE_GHOSTS.clear();
        UNDO_STACKS.clear();
    }

    private static void placeSchematicSilently(
            ServerLevel level,
            SchematicLoader.LoadedSchematic schem,
            BlockPos origin,
            List<UUID> spawnedEntityUuids,
            boolean skipAir
    ) {
        int ox = origin.getX();
        int oy = origin.getY();
        int oz = origin.getZ();
        int sx = schem.sizeX();
        int sy = schem.sizeY();
        int sz = schem.sizeZ();
        ServerChunkCache chunkSource = level.getChunkSource();
        BlockPos.MutableBlockPos wp = new BlockPos.MutableBlockPos();

        NucleationRegionManager.beginFlush();
        try {
            for (int y = 0; y < sy; y++) {
                int wy = oy + y;
                for (int z = 0; z < sz; z++) {
                    int wz = oz + z;
                    for (int x = 0; x < sx; x++) {
                        BlockState want = schem.stateAt(x, y, z);
                        if (skipAir && want.isAir()) {
                            continue;
                        }
                        int wx = ox + x;
                        wp.set(wx, wy, wz);
                        LevelChunk chunk = level.getChunk(wx >> 4, wz >> 4);
                        BlockState cur = chunk.getBlockState(wp);
                        if (cur != want) {
                            if (cur.hasBlockEntity()) {
                                BlockEntity oldBe = chunk.getBlockEntity(wp);
                                if (oldBe instanceof Clearable clearable) {
                                    clearable.clearContent();
                                }
                            }
                            chunk.setBlockState(wp, want, SILENT_PLACE_FLAGS);
                            chunkSource.blockChanged(wp);
                        }
                    }
                }
            }

            for (SchematicLoader.BlockEntitySpec beSpec : schem.blockEntities()) {
                BlockPos pos = new BlockPos(ox + beSpec.x(), oy + beSpec.y(), oz + beSpec.z());
                BlockEntity be = level.getBlockEntity(pos);
                if (be != null) {
                    CompoundTag nbt = beSpec.nbt().copy();
                    nbt.putInt("x", pos.getX());
                    nbt.putInt("y", pos.getY());
                    nbt.putInt("z", pos.getZ());
                    be.loadWithComponents(TagValueInput.create(
                            ProblemReporter.DISCARDING, level.registryAccess(), nbt));
                    be.setChanged();
                }
            }

            for (SchematicLoader.EntitySpec entSpec : schem.entities()) {
                CompoundTag nbt = entSpec.nbt().copy();
                nbt.remove("UUID");
                double wx = ox + entSpec.x();
                double wy = oy + entSpec.y();
                double wz = oz + entSpec.z();
                ListTag posTag = new ListTag();
                posTag.add(DoubleTag.valueOf(wx));
                posTag.add(DoubleTag.valueOf(wy));
                posTag.add(DoubleTag.valueOf(wz));
                nbt.put("Pos", posTag);
                try {
                    Entity loaded = EntityType.loadEntityRecursive(
                            TagValueInput.create(ProblemReporter.DISCARDING, level.registryAccess(), nbt),
                            level,
                            EntitySpawnReason.STRUCTURE,
                            e -> {
                                e.setPos(wx, wy, wz);
                                return e;
                            }
                    );
                    if (loaded != null) {
                        level.addFreshEntityWithPassengers(loaded);
                        spawnedEntityUuids.add(loaded.getUUID());
                        for (Entity pass : loaded.getIndirectPassengers()) {
                            spawnedEntityUuids.add(pass.getUUID());
                        }
                    }
                } catch (RuntimeException ignored) {
                }
            }
        } finally {
            NucleationRegionManager.endFlush();
        }
    }

    // -------------------------------------------------------------------------
    // Packet-only 3D Hologram + Shader Ghost Rendering
    // -------------------------------------------------------------------------

    private static BlockPos computeTargetOrigin(ServerPlayer player, SchematicLoader.LoadedSchematic schem) {
        Vec3 eye = player.getEyePosition();
        Vec3 look = player.getLookAngle();
        int maxDim = Math.max(schem.sizeX(), Math.max(schem.sizeY(), schem.sizeZ()));
        double minDist = Math.max(6.0, Math.min(20.0, maxDim / 2.0 + 4.0));

        Vec3 end = eye.add(look.scale(Math.max(24.0, minDist + 4.0)));
        BlockHitResult hit = player.level().clip(new ClipContext(
                eye, end, ClipContext.Block.OUTLINE, ClipContext.Fluid.NONE, player));
        int cx, baseY, cz;
        if (hit.getType() == HitResult.Type.BLOCK && hit.getLocation().distanceTo(eye) >= minDist) {
            BlockPos hp = hit.getBlockPos();
            cx = hp.getX();
            baseY = hp.getY() + 1;
            cz = hp.getZ();
        } else {
            Vec3 p = eye.add(look.scale(minDist));
            cx = (int) Math.floor(p.x);
            baseY = (int) Math.floor(p.y - schem.sizeY() * 0.25);
            cz = (int) Math.floor(p.z);
        }
        return new BlockPos(cx - schem.sizeX() / 2, baseY, cz - schem.sizeZ() / 2);
    }

    private static void spawnGhostEntities(ServerPlayer player, ServerLevel level, ActiveGhost ghost) {
        SchematicLoader.LoadedSchematic schem = ghost.rotatedSchematic;
        BlockPos o = ghost.origin;
        float halfX = schem.sizeX() * 0.5f;
        float halfY = schem.sizeY() * 0.5f;
        float halfZ = schem.sizeZ() * 0.5f;
        double anchorX = o.getX() + halfX;
        double anchorY = o.getY() + halfY;
        double anchorZ = o.getZ() + halfZ;
        boolean hasShaderPack = NucleationPackServer.hasPackLoaded(player.getUUID());

        // 1. Anchor + transparent GLSL wireframe box (uses exact Brightness(15, 13) so shader activates!).
        Display.ItemDisplay box = new Display.ItemDisplay(EntityTypes.ITEM_DISPLAY, level);
        box.setPos(anchorX, anchorY, anchorZ);
        box.setItemTransform(ItemDisplayContext.NONE);
        box.setBrightnessOverride(SHADER_BRIGHTNESS);
        box.setPosRotInterpolationDuration(2);
        box.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                IDENTITY_ROT,
                new Vector3f(schem.sizeX() + 0.08f, schem.sizeY() + 0.08f, schem.sizeZ() + 0.08f),
                IDENTITY_ROT
        ));
        box.setViewRange(10.0f);
        box.setWidth(0.0f);
        box.setHeight(0.0f);
        box.setShadowRadius(0.0f);
        box.setShadowStrength(0.0f);
        box.setItemStack(hasShaderPack ? buildGhostBoxStack(ghost.locked) : ItemStack.EMPTY);
        ghost.boxEntity = box;
        sendSpawn(player, box);

        // 2. Overhead billboard label (mounted as passenger so 1 anchor packet moves everything in lockstep!).
        Display.TextDisplay label = new Display.TextDisplay(EntityTypes.TEXT_DISPLAY, level);
        label.setPos(anchorX, anchorY, anchorZ);
        label.setBillboardConstraints(Display.BillboardConstraints.CENTER);
        label.setBrightnessOverride(HOLOGRAM_BRIGHTNESS);
        label.setTransformation(new Transformation(
                new Vector3f(0.0f, halfY + 0.9f, 0.0f),
                IDENTITY_ROT,
                new Vector3f(1.0f, 1.0f, 1.0f),
                IDENTITY_ROT
        ));
        label.setLineWidth(260);
        label.setBackgroundColor(0xB0101820);
        label.setViewRange(10.0f);
        label.setWidth(0.0f);
        label.setHeight(0.0f);
        label.setText(formatGhostLabel(ghost));
        label.startRiding(box, true, false);
        ghost.labelEntity = label;
        sendSpawn(player, label);

        // 3. Full 3D BlockDisplay hologram (up to 1,024 surface blocks, mounted as passengers of `box`!).
        ghost.blockEntities.clear();
        for (SchematicLoader.PreviewBlock pb : ghost.previewBlocks) {
            Display.BlockDisplay bd = new Display.BlockDisplay(EntityTypes.BLOCK_DISPLAY, level);
            bd.setPos(anchorX, anchorY, anchorZ);
            bd.setBlockState(pb.state());
            bd.setTransformation(new Transformation(
                    new Vector3f(
                            pb.x() - halfX + HOLOGRAM_BLOCK_INSET,
                            pb.y() - halfY + HOLOGRAM_BLOCK_INSET,
                            pb.z() - halfZ + HOLOGRAM_BLOCK_INSET
                    ),
                    IDENTITY_ROT,
                    HOLOGRAM_BLOCK_SCALE,
                    IDENTITY_ROT
            ));
            bd.setBrightnessOverride(HOLOGRAM_BRIGHTNESS);
            bd.setViewRange(8.0f);
            bd.setWidth(0.0f);
            bd.setHeight(0.0f);
            bd.setShadowRadius(0.0f);
            bd.setShadowStrength(0.0f);
            bd.startRiding(box, true, false);
            ghost.blockEntities.add(bd);
            sendSpawn(player, bd);
        }

        // Mount label + all hologram blocks onto `box` in ONE packet so moving the ghost costs 1 packet/tick!
        player.connection.send(new ClientboundSetPassengersPacket(box));
    }

    private static void moveGhostEntities(ServerPlayer player, ActiveGhost ghost) {
        if (ghost.boxEntity == null) {
            return;
        }
        SchematicLoader.LoadedSchematic schem = ghost.rotatedSchematic;
        BlockPos o = ghost.origin;
        ghost.boxEntity.setPos(
                o.getX() + schem.sizeX() * 0.5,
                o.getY() + schem.sizeY() * 0.5,
                o.getZ() + schem.sizeZ() * 0.5
        );
        // Single atomic teleport moves the wireframe box, label, and all <=1,024 hologram blocks together!
        player.connection.send(ClientboundEntityPositionSyncPacket.of(ghost.boxEntity));
    }

    private static void updateGhostBoxStyle(ServerPlayer player, ActiveGhost ghost) {
        if (ghost.boxEntity == null) {
            return;
        }
        boolean hasShaderPack = NucleationPackServer.hasPackLoaded(player.getUUID());
        ghost.boxEntity.setItemStack(hasShaderPack ? buildGhostBoxStack(ghost.locked) : ItemStack.EMPTY);
        sendDirtyData(player, ghost.boxEntity);
    }

    private static void updateGhostLabel(ServerPlayer player, ActiveGhost ghost) {
        if (ghost.labelEntity == null) {
            return;
        }
        ghost.labelEntity.setText(formatGhostLabel(ghost));
        sendDirtyData(player, ghost.labelEntity);
    }

    private static void destroyGhostEntities(ServerPlayer player, ActiveGhost ghost) {
        int count = ghost.blockEntities.size()
                + (ghost.boxEntity != null ? 1 : 0)
                + (ghost.labelEntity != null ? 1 : 0);
        if (count == 0) {
            return;
        }
        int[] ids = new int[count];
        int idx = 0;
        if (ghost.boxEntity != null) {
            ids[idx++] = ghost.boxEntity.getId();
            ghost.boxEntity = null;
        }
        if (ghost.labelEntity != null) {
            ids[idx++] = ghost.labelEntity.getId();
            ghost.labelEntity = null;
        }
        for (Display.BlockDisplay bd : ghost.blockEntities) {
            ids[idx++] = bd.getId();
        }
        ghost.blockEntities.clear();
        if (player != null && player.connection != null) {
            player.connection.send(new ClientboundRemoveEntitiesPacket(ids));
        }
    }

    private static ItemStack buildGhostBoxStack(boolean locked) {
        ItemStack stack = new ItemStack(Items.PAPER);
        stack.set(DataComponents.ITEM_MODEL, FIELD_MODEL_ID);
        // STYLE_FRAME renders clean, completely transparent interior with crisp glowing edges
        // so the full 3D BlockDisplay hologram inside is 100% visible!
        int encoded = locked
                ? NucleationPackServer.encodeColor(
                        NucleationPackServer.STYLE_FRAME, NucleationPackServer.STATE_DYNAMIC, 14)
                : NucleationPackServer.encodeColor(
                        NucleationPackServer.STYLE_FRAME, NucleationPackServer.STATE_CRANELIFT_JIT, 13);
        stack.set(DataComponents.CUSTOM_MODEL_DATA,
                new CustomModelData(List.of(), List.of(), List.of(),
                        NucleationShaderSource.uniformBoxColors(encoded)));
        return stack;
    }

    private static Component formatGhostLabel(ActiveGhost ghost) {
        SchematicLoader.LoadedSchematic s = ghost.rotatedSchematic;
        String facing = switch (ghost.rotationSteps) {
            case 1 -> "90° E";
            case 2 -> "180° S";
            case 3 -> "270° W";
            default -> "0° N";
        };
        return Component.literal("⚡ " + ghost.regionName)
                .withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                .append(Component.literal(String.format(
                        Locale.ROOT, " (%dx%dx%d · %s)\n", s.sizeX(), s.sizeY(), s.sizeZ(), facing))
                        .withStyle(ChatFormatting.WHITE))
                .append(Component.literal(ghost.locked ? "📌 Locked" : "👁 Aiming")
                        .withStyle(ghost.locked ? ChatFormatting.GOLD : ChatFormatting.GREEN))
                .append(Component.literal(" · " + ghost.origin.toShortString())
                        .withStyle(ChatFormatting.GRAY));
    }

    private static void sendGhostActionBar(ServerPlayer player, ActiveGhost ghost) {
        SchematicLoader.LoadedSchematic s = ghost.rotatedSchematic;
        player.sendOverlayMessage(NucleationHudManager.formatPlacementHud(
                player,
                ghost.regionName,
                s.sizeX(), s.sizeY(), s.sizeZ(),
                ghost.rotationSteps,
                ghost.locked
        ));
    }

    private static void sendControlBar(ServerPlayer player, ActiveGhost ghost) {
        SchematicLoader.LoadedSchematic s = ghost.rotatedSchematic;
        MutableComponent line1 = NucleationUi.brand()
                .append(Component.literal(ghost.regionName).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(String.format(
                        Locale.ROOT, " · %dx%dx%d (%,d non-air blocks)",
                        s.sizeX(), s.sizeY(), s.sizeZ(), s.nonAirCount())).withStyle(ChatFormatting.GRAY));
        MutableComponent line2 = Component.literal("  ")
                .append(NucleationUi.primaryPill("✔ Paste", "/nuc confirm",
                        "Losslessly paste & bind here (zero neighbor updates; /nuc undo restores terrain)", ChatFormatting.GREEN))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("↻ 90°", "/nuc rotate", "Rotate ghost 90° clockwise", ChatFormatting.YELLOW))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("📌 Lock", "/nuc lock", "Lock/unlock ghost to fly around & inspect", ChatFormatting.AQUA))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("▲ Y+1", "/nuc nudge 0 1 0", "Move up 1 block", ChatFormatting.WHITE))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("▼ Y-1", "/nuc nudge 0 -1 0", "Move down 1 block", ChatFormatting.WHITE))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("✕ Cancel", "/nuc cancel", "Dismiss placement preview", ChatFormatting.RED));
        player.sendSystemMessage(line1);
        player.sendSystemMessage(line2);
    }

    private static void sendSpawn(ServerPlayer player, Display display) {
        player.connection.send(new ClientboundAddEntityPacket(
                display.getId(),
                display.getUUID(),
                display.getX(),
                display.getY(),
                display.getZ(),
                0.0f,
                0.0f,
                display.getType(),
                0,
                Vec3.ZERO,
                0.0
        ));
        List<SynchedEntityData.DataValue<?>> all = display.getEntityData().getNonDefaultValues();
        if (all != null && !all.isEmpty()) {
            player.connection.send(new ClientboundSetEntityDataPacket(display.getId(), all));
        }
    }

    private static void sendDirtyData(ServerPlayer player, Display display) {
        List<SynchedEntityData.DataValue<?>> dirty = display.getEntityData().packDirty();
        if (dirty != null && !dirty.isEmpty()) {
            player.connection.send(new ClientboundSetEntityDataPacket(display.getId(), dirty));
        }
    }
}
