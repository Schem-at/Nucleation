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
    private static final Brightness GHOST_BRIGHTNESS = new Brightness(15, 15);
    private static final Quaternionf IDENTITY_ROT = new Quaternionf();
    private static final Vector3f HOLOGRAM_BLOCK_SCALE = new Vector3f(0.96f, 0.96f, 0.96f);
    private static final Vector3f HOLOGRAM_BLOCK_OFFSET = new Vector3f(0.02f, 0.02f, 0.02f);
    private static final int MAX_PREVIEW_BLOCKS = 192;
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

    public static boolean cancelGhost(ServerPlayer player, boolean notify) {
        ActiveGhost ghost = ACTIVE_GHOSTS.remove(player.getUUID());
        if (ghost == null) {
            return false;
        }
        destroyGhostEntities(player, ghost);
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
                ghost.rotationSteps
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

        // 1. Capture pre-paste terrain snapshot for instant /nuc undo.
        PasteUndoEntry undoSnapshot = captureTerrainSnapshot(level, regionName, box);

        // 2. Unbind any existing region with the same name cleanly.
        if (NucleationRegionManager.get(regionName) != null) {
            NucleationRegionManager.unbind(regionName, level.getServer());
        }

        // 3. Place blocks losslessly with zero neighbor updates + bind!
        RegionEngine engine;
        List<UUID> spawnedUuids = new ArrayList<>();
        if (q == 0 && baseSchematic.isSnbt() && baseSchematic.sourcePath() != null) {
            // Unrotated SNBT uses native lossless SNBT loader (preserves exact entity physics too!).
            engine = NucleationRegionManager.loadFromSnbt(regionName, level, origin, baseSchematic.sourcePath());
            engine.saveCheckpoint();
        } else {
            placeSchematicSilently(level, rotated, origin, spawnedUuids);
            engine = NucleationRegionManager.bind(regionName, level, box);
            engine.saveCheckpoint();
            NucleationRegionManager.saveRegions(level.getServer());
        }

        if (initiator != null) {
            PasteUndoEntry finalEntry = new PasteUndoEntry(
                    undoSnapshot.dimension(),
                    regionName,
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

        // 1. Unbind the pasted region if still bound.
        RegionEngine active = NucleationRegionManager.get(entry.regionName());
        if (active != null && active.getDimension().equals(entry.dimension())) {
            NucleationRegionManager.unbind(entry.regionName(), level.getServer());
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
        player.sendSystemMessage(Component.literal(String.format(
                Locale.ROOT,
                "↩ Undid paste of '%s' (unbound region & restored %,d block%s).",
                entry.regionName(), restoredCount, restoredCount == 1 ? "" : "s"
        )).withStyle(ChatFormatting.GREEN));
        return 1;
    }

    private static PasteUndoEntry captureTerrainSnapshot(
            ServerLevel level,
            String regionName,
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
        return new PasteUndoEntry(level.dimension(), regionName, box, prev, prevBes, List.of());
    }

    private static void placeSchematicSilently(
            ServerLevel level,
            SchematicLoader.LoadedSchematic schem,
            BlockPos origin,
            List<UUID> spawnedEntityUuids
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
                        int wx = ox + x;
                        wp.set(wx, wy, wz);
                        BlockState want = schem.stateAt(x, y, z);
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
        double airDist = Math.max(5.0, Math.min(22.0, maxDim * 0.55 + 4.0));

        Vec3 end = eye.add(look.scale(24.0));
        BlockHitResult hit = player.level().clip(new ClipContext(
                eye, end, ClipContext.Block.OUTLINE, ClipContext.Fluid.NONE, player));
        int cx, baseY, cz;
        if (hit.getType() == HitResult.Type.BLOCK) {
            BlockPos hp = hit.getBlockPos();
            cx = hp.getX();
            baseY = hp.getY() + 1;
            cz = hp.getZ();
        } else {
            Vec3 p = eye.add(look.scale(airDist));
            cx = (int) Math.floor(p.x);
            baseY = (int) Math.floor(p.y - schem.sizeY() * 0.25);
            cz = (int) Math.floor(p.z);
        }
        return new BlockPos(cx - schem.sizeX() / 2, baseY, cz - schem.sizeZ() / 2);
    }

    private static void spawnGhostEntities(ServerPlayer player, ServerLevel level, ActiveGhost ghost) {
        SchematicLoader.LoadedSchematic schem = ghost.rotatedSchematic;
        BlockPos o = ghost.origin;

        // 1. Shader containment box (reuses nucleation:region_field shader!).
        Display.ItemDisplay box = new Display.ItemDisplay(EntityTypes.ITEM_DISPLAY, level);
        box.setPos(o.getX() + schem.sizeX() * 0.5, o.getY() + schem.sizeY() * 0.5, o.getZ() + schem.sizeZ() * 0.5);
        box.setItemTransform(ItemDisplayContext.NONE);
        box.setBrightnessOverride(GHOST_BRIGHTNESS);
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
        box.setItemStack(buildGhostBoxStack(ghost.locked));
        ghost.boxEntity = box;
        sendSpawn(player, box);

        // 2. Overhead billboard label.
        Display.TextDisplay label = new Display.TextDisplay(EntityTypes.TEXT_DISPLAY, level);
        label.setPos(o.getX() + schem.sizeX() * 0.5, o.getY() + schem.sizeY() + 1.0, o.getZ() + schem.sizeZ() * 0.5);
        label.setBillboardConstraints(Display.BillboardConstraints.CENTER);
        label.setBrightnessOverride(GHOST_BRIGHTNESS);
        label.setPosRotInterpolationDuration(2);
        label.setLineWidth(260);
        label.setBackgroundColor(0xB0101820);
        label.setViewRange(10.0f);
        label.setText(formatGhostLabel(ghost));
        ghost.labelEntity = label;
        sendSpawn(player, label);

        // 3. Sampled 3D BlockDisplay hologram silhouette.
        ghost.blockEntities.clear();
        Transformation blockTransform = new Transformation(
                HOLOGRAM_BLOCK_OFFSET, IDENTITY_ROT, HOLOGRAM_BLOCK_SCALE, IDENTITY_ROT);
        for (SchematicLoader.PreviewBlock pb : ghost.previewBlocks) {
            Display.BlockDisplay bd = new Display.BlockDisplay(EntityTypes.BLOCK_DISPLAY, level);
            bd.setPos(o.getX() + pb.x(), o.getY() + pb.y(), o.getZ() + pb.z());
            bd.setBlockState(pb.state());
            bd.setTransformation(blockTransform);
            bd.setBrightnessOverride(GHOST_BRIGHTNESS);
            bd.setPosRotInterpolationDuration(2);
            bd.setViewRange(6.0f);
            bd.setShadowRadius(0.0f);
            bd.setShadowStrength(0.0f);
            ghost.blockEntities.add(bd);
            sendSpawn(player, bd);
        }
    }

    private static void moveGhostEntities(ServerPlayer player, ActiveGhost ghost) {
        SchematicLoader.LoadedSchematic schem = ghost.rotatedSchematic;
        BlockPos o = ghost.origin;

        if (ghost.boxEntity != null) {
            ghost.boxEntity.setPos(
                    o.getX() + schem.sizeX() * 0.5,
                    o.getY() + schem.sizeY() * 0.5,
                    o.getZ() + schem.sizeZ() * 0.5
            );
            player.connection.send(ClientboundEntityPositionSyncPacket.of(ghost.boxEntity));
        }
        if (ghost.labelEntity != null) {
            ghost.labelEntity.setPos(
                    o.getX() + schem.sizeX() * 0.5,
                    o.getY() + schem.sizeY() + 1.0,
                    o.getZ() + schem.sizeZ() * 0.5
            );
            player.connection.send(ClientboundEntityPositionSyncPacket.of(ghost.labelEntity));
        }
        int n = Math.min(ghost.blockEntities.size(), ghost.previewBlocks.size());
        for (int i = 0; i < n; i++) {
            Display.BlockDisplay bd = ghost.blockEntities.get(i);
            SchematicLoader.PreviewBlock pb = ghost.previewBlocks.get(i);
            bd.setPos(o.getX() + pb.x(), o.getY() + pb.y(), o.getZ() + pb.z());
            player.connection.send(ClientboundEntityPositionSyncPacket.of(bd));
        }
    }

    private static void updateGhostBoxStyle(ServerPlayer player, ActiveGhost ghost) {
        if (ghost.boxEntity == null) {
            return;
        }
        ghost.boxEntity.setItemStack(buildGhostBoxStack(ghost.locked));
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
        player.connection.send(new ClientboundRemoveEntitiesPacket(ids));
    }

    private static ItemStack buildGhostBoxStack(boolean locked) {
        ItemStack stack = new ItemStack(Items.PAPER);
        stack.set(DataComponents.ITEM_MODEL, FIELD_MODEL_ID);
        int encoded = locked
                ? NucleationPackServer.encodeColor(
                        NucleationPackServer.STYLE_FRAME, NucleationPackServer.STATE_DYNAMIC, 14)
                : NucleationPackServer.encodeColor(
                        NucleationPackServer.STYLE_GRID, NucleationPackServer.STATE_CRANELIFT_JIT, 12);
        stack.set(DataComponents.CUSTOM_MODEL_DATA,
                new CustomModelData(List.of(), List.of(), List.of(), List.of(encoded)));
        return stack;
    }

    private static Component formatGhostLabel(ActiveGhost ghost) {
        SchematicLoader.LoadedSchematic s = ghost.rotatedSchematic;
        int deg = ghost.rotationSteps * 90;
        return Component.literal("⚡ " + ghost.regionName)
                .withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                .append(Component.literal(String.format(
                        Locale.ROOT, " (%dx%dx%d • %d°)\n", s.sizeX(), s.sizeY(), s.sizeZ(), deg))
                        .withStyle(ChatFormatting.WHITE))
                .append(Component.literal(ghost.locked ? "📌 Locked" : "👁 Following aim")
                        .withStyle(ghost.locked ? ChatFormatting.GOLD : ChatFormatting.GREEN))
                .append(Component.literal("  •  " + ghost.origin.toShortString())
                        .withStyle(ChatFormatting.GRAY));
    }

    private static void sendGhostActionBar(ServerPlayer player, ActiveGhost ghost) {
        SchematicLoader.LoadedSchematic s = ghost.rotatedSchematic;
        player.sendOverlayMessage(Component.literal("⚡ Preview ")
                .withStyle(ChatFormatting.AQUA)
                .append(Component.literal(ghost.regionName).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(String.format(
                        Locale.ROOT, " (%dx%dx%d, %d°, %s)  •  ",
                        s.sizeX(), s.sizeY(), s.sizeZ(), ghost.rotationSteps * 90,
                        ghost.locked ? "Locked" : "Aiming"
                )).withStyle(ChatFormatting.GRAY))
                .append(Component.literal("/nuc confirm").withStyle(ChatFormatting.GREEN))
                .append(Component.literal(" | ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal("/nuc rotate").withStyle(ChatFormatting.YELLOW))
                .append(Component.literal(" | ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal("/nuc cancel").withStyle(ChatFormatting.RED)));
    }

    private static void sendControlBar(ServerPlayer player, ActiveGhost ghost) {
        SchematicLoader.LoadedSchematic s = ghost.rotatedSchematic;
        MutableComponent line = Component.literal("⚡ Placement ghost for ")
                .withStyle(ChatFormatting.GOLD)
                .append(Component.literal(ghost.baseSchematic.displayName()).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(String.format(
                        Locale.ROOT, " (%dx%dx%d, %,d blocks)\n",
                        s.sizeX(), s.sizeY(), s.sizeZ(), s.nonAirCount())).withStyle(ChatFormatting.GRAY))
                .append(button("[✔ Paste Here]", "/nuc confirm", ChatFormatting.GREEN,
                        "Losslessly paste & bind here (zero neighbor updates; /nuc undo restores terrain)"))
                .append(Component.literal(" "))
                .append(button("[↻ Rotate 90°]", "/nuc rotate", ChatFormatting.YELLOW, "Rotate ghost 90° clockwise"))
                .append(Component.literal(" "))
                .append(button("[📌 Lock/Unlock]", "/nuc lock", ChatFormatting.AQUA, "Lock position to fly around and inspect"))
                .append(Component.literal(" "))
                .append(button("[▲ Y+1]", "/nuc nudge 0 1 0", ChatFormatting.WHITE, "Move up 1 block"))
                .append(Component.literal(" "))
                .append(button("[▼ Y-1]", "/nuc nudge 0 -1 0", ChatFormatting.WHITE, "Move down 1 block"))
                .append(Component.literal(" "))
                .append(button("[✕ Cancel]", "/nuc cancel", ChatFormatting.RED, "Dismiss placement preview"));
        player.sendSystemMessage(line);
    }

    private static Component button(String label, String cmd, ChatFormatting color, String hover) {
        return Component.literal(label).withStyle(s -> s
                .withColor(color)
                .withBold(true)
                .withClickEvent(new ClickEvent.RunCommand(cmd))
                .withHoverEvent(new HoverEvent.ShowText(Component.literal(hover))));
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
