package io.schemat.nucleation.tick;

import com.mojang.math.Transformation;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import net.minecraft.core.component.DataComponents;
import net.minecraft.network.protocol.game.ClientboundAddEntityPacket;
import net.minecraft.network.protocol.game.ClientboundRemoveEntitiesPacket;
import net.minecraft.network.protocol.game.ClientboundSetEntityDataPacket;
import net.minecraft.network.syncher.SynchedEntityData;
import net.minecraft.resources.Identifier;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.util.Brightness;
import net.minecraft.world.entity.Display;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.item.ItemDisplayContext;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.CustomModelData;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.phys.Vec3;
import org.joml.Quaternionf;
import org.joml.Vector3f;

/**
 * Packet-only {@link Display.ItemDisplay} containment-field shader overlay (plus
 * optional live ticking-activity sub-box) for one bound Nucleation region.
 *
 * <p>Zero chunk NBT pollution, zero steady-state per-tick allocations, and only
 * spawns for players whose vanilla client has loaded the Nucleation shader pack.
 */
final class RegionShaderOverlay {
    private static final Identifier MODEL_ID = Identifier.fromNamespaceAndPath("nucleation", "region_field");
    private static final Brightness SHADER_BRIGHTNESS = new Brightness(15, 13);
    private static final Quaternionf IDENTITY_ROT = new Quaternionf();
    private static final Vector3f VOXEL_SCALE = new Vector3f(1.055f, 1.055f, 1.055f);
    private static final Transformation HIDDEN_VOXEL_TRANSFORM = new Transformation(
            new Vector3f(0.0f, 0.0f, 0.0f),
            IDENTITY_ROT,
            new Vector3f(0.0f, 0.0f, 0.0f),
            IDENTITY_ROT
    );
    static final int MAX_ACTIVITY_VOXELS = 64;

    private BoundingBox box;
    private BoundingBox viewBox;
    private float centerX;
    private float centerY;
    private float centerZ;
    private final Set<UUID> viewers = new HashSet<>();
    private final Set<UUID> scratchShouldSee = new HashSet<>();

    private Display.ItemDisplay entity;
    private int style = NucleationPackServer.STYLE_FRAME;
    private int lastEncodedColor = -1;
    private int editRippleTicks = 0;
    private int tickCounter = 0;

    // Optional live ticking-activity sub-box inside the region.
    private boolean activityHighlightEnabled = false;
    private Display.ItemDisplay activityEntity;
    private final Set<UUID> activityViewers = new HashSet<>();
    private int activityLingerTicks = 0;
    private int actMinX, actMinY, actMinZ, actMaxX, actMaxY, actMaxZ;
    private int lastActEncodedColor = -1;
    private boolean activityBoundsDirty = false;

    // Pooled, capped 3D glowing voxel markers for STYLE_WAVEFRONT and STYLE_HEATMAP.
    private final Display.ItemDisplay[] voxelPool = new Display.ItemDisplay[MAX_ACTIVITY_VOXELS];
    private final int[] voxelLastX = new int[MAX_ACTIVITY_VOXELS];
    private final int[] voxelLastY = new int[MAX_ACTIVITY_VOXELS];
    private final int[] voxelLastZ = new int[MAX_ACTIVITY_VOXELS];
    private final int[] voxelLastColor = new int[MAX_ACTIVITY_VOXELS];
    private final boolean[] voxelVisible = new boolean[MAX_ACTIVITY_VOXELS];
    private int voxelPoolSize = 0;
    private final Set<UUID> voxelViewers = new HashSet<>();
    private int voxelViewerProbeTick = 0;
    private boolean cachedHasVoxelViewers = false;

    RegionShaderOverlay(BoundingBox box) {
        this.box = box;
        this.viewBox = box.inflatedBy(160);
        this.centerX = box.minX() + box.getXSpan() * 0.5f;
        this.centerY = box.minY() + box.getYSpan() * 0.5f;
        this.centerZ = box.minZ() + box.getZSpan() * 0.5f;
    }

    /** Update overlay bounds when an auto-following region slides or expands. */
    public void updateBox(BoundingBox newBox, ServerLevel level) {
        if (newBox == null || newBox.equals(this.box)) {
            return;
        }
        if (level != null) {
            destroyMainBox(level);
        }
        this.box = newBox;
        this.viewBox = newBox.inflatedBy(160);
        this.centerX = newBox.minX() + newBox.getXSpan() * 0.5f;
        this.centerY = newBox.minY() + newBox.getYSpan() * 0.5f;
        this.centerZ = newBox.minZ() + newBox.getZSpan() * 0.5f;
        this.lastEncodedColor = -1;
    }

    public int getStyle() {
        return style;
    }

    public boolean isVoxelOverlayActive() {
        return style == NucleationPackServer.STYLE_WAVEFRONT
                || style == NucleationPackServer.STYLE_HEATMAP;
    }

    public int getActivityMode() {
        return style == NucleationPackServer.STYLE_HEATMAP
                ? NucleationPackServer.VOXEL_MODE_HEATMAP
                : NucleationPackServer.VOXEL_MODE_WAVEFRONT;
    }

    public String getStyleName() {
        return switch (style) {
            case NucleationPackServer.STYLE_FIELD -> "field";
            case NucleationPackServer.STYLE_FRAME -> "frame";
            case NucleationPackServer.STYLE_GRID -> "grid";
            case NucleationPackServer.STYLE_CORNERS -> "corners";
            case NucleationPackServer.STYLE_WAVEFRONT -> "wavefront";
            case NucleationPackServer.STYLE_HEATMAP -> "heatmap";
            case NucleationPackServer.STYLE_OPTICS -> "optics";
            case NucleationPackServer.STYLE_PLASMA -> "plasma";
            case NucleationPackServer.STYLE_CRYSTAL -> "crystal";
            case NucleationPackServer.STYLE_SINGULARITY -> "singularity";
            default -> "off";
        };
    }

    public boolean isActivityHighlightEnabled() {
        return activityHighlightEnabled;
    }

    public void setActivityHighlightEnabled(boolean enabled, ServerLevel level) {
        if (this.activityHighlightEnabled == enabled) {
            return;
        }
        this.activityHighlightEnabled = enabled;
        if (!enabled && level != null) {
            destroyActivityBox(level);
        }
    }

    public void setStyle(int newStyle, ServerLevel level) {
        if (this.style == newStyle) {
            return;
        }
        if (level != null && NucleationShaderSource.isDemoStyle(newStyle) != NucleationShaderSource.isDemoStyle(this.style)) {
            destroyMainBox(level); // demo boxes are inset, so the transform changes
        }
        this.style = newStyle;
        this.lastEncodedColor = -1;
        if (newStyle == NucleationPackServer.STYLE_OFF && level != null) {
            destroyMainBox(level);
        }
        if (!isVoxelOverlayActive() && level != null) {
            destroyVoxelPool(level);
        }
    }

    /** Trigger a gentle ~0.3s accent shimmer when the player edits blocks or containers. */
    public void triggerEditRipple() {
        this.editRippleTicks = 6;
    }

    /** Record the world-space bounding box of blocks that actually changed this tick. */
    public void recordActiveBounds(int minX, int minY, int minZ, int maxX, int maxY, int maxZ) {
        if (!activityHighlightEnabled) {
            return;
        }
        if (activityLingerTicks <= 0
                || minX != actMinX || minY != actMinY || minZ != actMinZ
                || maxX != actMaxX || maxY != actMaxY || maxZ != actMaxZ) {
            actMinX = minX;
            actMinY = minY;
            actMinZ = minZ;
            actMaxX = maxX;
            actMaxY = maxY;
            actMaxZ = maxZ;
            activityBoundsDirty = true;
        }
        activityLingerTicks = 24;
    }

    public void tick(ServerLevel level, int tier, boolean warping, boolean paused, boolean slowMo, boolean breakpointHit, int lastBlockDeltas) {
        tickCounter++;
        int ripple = editRippleTicks;
        if (editRippleTicks > 0) {
            editRippleTicks--;
        }

        if (!NucleationPackServer.isReady()) {
            if (!viewers.isEmpty() || !activityViewers.isEmpty() || voxelPoolSize > 0) {
                destroy(level);
            }
            return;
        }

        // Gentle edit-ack shimmer only — keep the main frame calm while circuits/pistons tick.
        int intensity = ripple > 0 ? Math.min(10, ripple + 4) : 0;

        int stateCode;
        if (breakpointHit) {
            stateCode = NucleationPackServer.STATE_BREAKPOINT_HIT;
        } else if (paused) {
            stateCode = NucleationPackServer.STATE_PAUSED;
        } else if (warping) {
            stateCode = NucleationPackServer.STATE_WARPING;
        } else if (slowMo) {
            stateCode = NucleationPackServer.STATE_SLOWMO;
        } else {
            stateCode = tier;
        }

        boolean scanViewers = (tickCounter & 3) == 1 || viewers.isEmpty();

        // 1. Main containment field box.
        if (style == NucleationPackServer.STYLE_OFF) {
            if (!viewers.isEmpty()) {
                destroyMainBox(level);
            }
        } else {
            int encoded = NucleationPackServer.encodeColor(style, stateCode, intensity);
            ensureMainEntity(level);
            boolean metaChanged = false;
            if (encoded != lastEncodedColor) {
                lastEncodedColor = encoded;
                entity.setItemStack(buildBoxShaderItem(style, stateCode, intensity,
                        box.getXSpan(), box.getYSpan(), box.getZSpan()));
                metaChanged = true;
            }
            if (scanViewers || metaChanged) {
                syncEntityToViewers(level, entity, viewers, metaChanged);
            }
        }

        // 2. Optional live ticking-activity highlight box inside the region.
        if (!activityHighlightEnabled || activityLingerTicks <= 0) {
            if (!activityViewers.isEmpty()) {
                destroyActivityBox(level);
            }
        } else {
            activityLingerTicks--;
            int actIntensity = Math.min(15, Math.max(2, (activityLingerTicks * 15) / 24));
            int actEncoded = NucleationPackServer.encodeColor(
                    NucleationPackServer.STYLE_ACTIVITY,
                    NucleationPackServer.STATE_WARPING,
                    actIntensity
            );
            int actSx = (actMaxX - actMinX) + 1;
            int actSy = (actMaxY - actMinY) + 1;
            int actSz = (actMaxZ - actMinZ) + 1;
            boolean respawn = activityEntity == null || activityBoundsDirty;
            if (respawn) {
                if (!activityViewers.isEmpty()) {
                    destroyActivityBox(level);
                }
                activityBoundsDirty = false;
                activityEntity = createBoxEntity(
                        level,
                        actMinX, actMinY, actMinZ,
                        actSx, actSy, actSz,
                        0.03f
                );
                activityEntity.setItemStack(buildBoxShaderItem(
                        NucleationPackServer.STYLE_ACTIVITY,
                        NucleationPackServer.STATE_WARPING,
                        actIntensity, actSx, actSy, actSz));
                lastActEncodedColor = actEncoded;
                syncEntityToViewers(level, activityEntity, activityViewers, false);
            } else {
                boolean metaChanged = actEncoded != lastActEncodedColor;
                if (metaChanged) {
                    lastActEncodedColor = actEncoded;
                    activityEntity.setItemStack(buildBoxShaderItem(
                            NucleationPackServer.STYLE_ACTIVITY,
                            NucleationPackServer.STATE_WARPING,
                            actIntensity, actSx, actSy, actSz));
                }
                if (scanViewers || metaChanged) {
                    syncEntityToViewers(level, activityEntity, activityViewers, metaChanged);
                }
            }
        }
    }

    private void syncEntityToViewers(
            ServerLevel level,
            Display.ItemDisplay display,
            Set<UUID> currentViewers,
            boolean metaChanged
    ) {
        scratchShouldSee.clear();
        List<ServerPlayer> players = level.players();
        for (int i = 0, n = players.size(); i < n; i++) {
            ServerPlayer player = players.get(i);
            if (NucleationPackServer.hasPackLoaded(player.getUUID())
                    && viewBox.isInside(player.blockPosition())) {
                scratchShouldSee.add(player.getUUID());
            }
        }

        if (!currentViewers.isEmpty()) {
            var it = currentViewers.iterator();
            while (it.hasNext()) {
                UUID id = it.next();
                if (!scratchShouldSee.contains(id)) {
                    it.remove();
                    ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                    if (p != null) {
                        p.connection.send(new ClientboundRemoveEntitiesPacket(display.getId()));
                    }
                }
            }
        }

        if (scratchShouldSee.isEmpty()) {
            return;
        }

        List<SynchedEntityData.DataValue<?>> dirtyData = metaChanged ? display.getEntityData().packDirty() : null;
        List<SynchedEntityData.DataValue<?>> allData = null;

        for (int i = 0, n = players.size(); i < n; i++) {
            ServerPlayer player = players.get(i);
            UUID id = player.getUUID();
            if (!scratchShouldSee.contains(id)) {
                continue;
            }
            if (currentViewers.add(id)) {
                if (allData == null) {
                    allData = display.getEntityData().getNonDefaultValues();
                }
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
                if (allData != null && !allData.isEmpty()) {
                    player.connection.send(new ClientboundSetEntityDataPacket(display.getId(), allData));
                }
            } else if (dirtyData != null && !dirtyData.isEmpty()) {
                player.connection.send(new ClientboundSetEntityDataPacket(display.getId(), dirtyData));
            }
        }
    }

    public boolean hasPotentialVoxelViewers(ServerLevel level) {
        if (!isVoxelOverlayActive() || !NucleationPackServer.isReady()) {
            return false;
        }
        if (!voxelViewers.isEmpty()) {
            return true;
        }
        voxelViewerProbeTick++;
        if ((voxelViewerProbeTick & 7) != 1) {
            return cachedHasVoxelViewers;
        }
        List<ServerPlayer> players = level.players();
        for (int i = 0, n = players.size(); i < n; i++) {
            ServerPlayer p = players.get(i);
            if (NucleationPackServer.hasPackLoaded(p.getUUID())
                    && viewBox.isInside(p.blockPosition())) {
                cachedHasVoxelViewers = true;
                return true;
            }
        }
        cachedHasVoxelViewers = false;
        return false;
    }

    /**
     * Synchronize pooled packet-only 3D glowing voxel markers for
     * {@link NucleationPackServer#STYLE_WAVEFRONT} / {@link NucleationPackServer#STYLE_HEATMAP}.
     */
    public void updateActivityVoxels(ServerLevel level, int[] packedVoxels) {
        if (!isVoxelOverlayActive() || !NucleationPackServer.isReady()) {
            if (voxelPoolSize > 0 || !voxelViewers.isEmpty()) {
                destroyVoxelPool(level);
            }
            return;
        }

        List<ServerPlayer> players = level.players();
        boolean scanViewers = (tickCounter & 3) == 1 || voxelViewers.isEmpty();
        java.util.List<ServerPlayer> newlyJoined = null;

        if (scanViewers) {
            scratchShouldSee.clear();
            for (int i = 0, n = players.size(); i < n; i++) {
                ServerPlayer p = players.get(i);
                if (NucleationPackServer.hasPackLoaded(p.getUUID())
                        && viewBox.isInside(p.blockPosition())) {
                    scratchShouldSee.add(p.getUUID());
                }
            }
            if (!voxelViewers.isEmpty()) {
                int[] poolIds = null;
                var it = voxelViewers.iterator();
                while (it.hasNext()) {
                    UUID id = it.next();
                    if (!scratchShouldSee.contains(id)) {
                        it.remove();
                        if (voxelPoolSize > 0) {
                            ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                            if (p != null) {
                                if (poolIds == null) {
                                    poolIds = activeVoxelEntityIds();
                                }
                                p.connection.send(new ClientboundRemoveEntitiesPacket(poolIds));
                            }
                        }
                    }
                }
            }
            for (int i = 0, n = players.size(); i < n; i++) {
                ServerPlayer p = players.get(i);
                if (scratchShouldSee.contains(p.getUUID()) && voxelViewers.add(p.getUUID())) {
                    if (newlyJoined == null) {
                        newlyJoined = new java.util.ArrayList<>();
                    }
                    newlyJoined.add(p);
                }
            }
        }

        if (voxelViewers.isEmpty()) {
            return;
        }

        int mode = getActivityMode();
        int count = packedVoxels != null ? Math.min(MAX_ACTIVITY_VOXELS, packedVoxels.length / 4) : 0;
        int prevPoolSize = voxelPoolSize;

        for (int i = 0; i < count; i++) {
            int lx = packedVoxels[i * 4];
            int ly = packedVoxels[i * 4 + 1];
            int lz = packedVoxels[i * 4 + 2];
            int intensity = packedVoxels[i * 4 + 3];
            int encoded = NucleationPackServer.encodeActivityVoxel(mode, intensity);

            boolean newlyCreated = false;
            if (i >= voxelPoolSize) {
                voxelPool[i] = createVoxelEntity(level);
                voxelPoolSize = i + 1;
                voxelVisible[i] = false;
                voxelLastColor[i] = -1;
                newlyCreated = true;
            }
            Display.ItemDisplay d = voxelPool[i];
            boolean changed = false;
            if (!voxelVisible[i] || lx != voxelLastX[i] || ly != voxelLastY[i] || lz != voxelLastZ[i]) {
                voxelLastX[i] = lx;
                voxelLastY[i] = ly;
                voxelLastZ[i] = lz;
                d.setTransformation(new Transformation(
                        new Vector3f(
                                box.minX() + lx + 0.5f - centerX,
                                box.minY() + ly + 0.5f - centerY,
                                box.minZ() + lz + 0.5f - centerZ
                        ),
                        IDENTITY_ROT,
                        VOXEL_SCALE,
                        IDENTITY_ROT
                ));
                changed = true;
            }
            if (!voxelVisible[i] || encoded != voxelLastColor[i]) {
                voxelLastColor[i] = encoded;
                d.setItemStack(buildShaderItem(encoded));
                changed = true;
            }
            voxelVisible[i] = true;

            if (!newlyCreated && changed) {
                broadcastVoxelDirty(level, d, newlyJoined);
            }
        }

        for (int i = count; i < voxelPoolSize; i++) {
            if (voxelVisible[i]) {
                voxelVisible[i] = false;
                voxelLastColor[i] = -1;
                Display.ItemDisplay d = voxelPool[i];
                d.setItemStack(ItemStack.EMPTY);
                d.setTransformation(HIDDEN_VOXEL_TRANSFORM);
                broadcastVoxelDirty(level, d, newlyJoined);
            }
        }

        // Send spawn packets for newly allocated pool slots to existing viewers.
        if (voxelPoolSize > prevPoolSize) {
            for (int i = prevPoolSize; i < voxelPoolSize; i++) {
                sendVoxelSpawnToExisting(level, voxelPool[i], newlyJoined);
            }
        }

        // Send full pool state to any newly-joined viewers.
        if (newlyJoined != null) {
            for (int i = 0; i < voxelPoolSize; i++) {
                Display.ItemDisplay d = voxelPool[i];
                ClientboundAddEntityPacket addPkt = buildAddPacket(d);
                List<SynchedEntityData.DataValue<?>> allData = d.getEntityData().getNonDefaultValues();
                ClientboundSetEntityDataPacket dataPkt = (allData != null && !allData.isEmpty())
                        ? new ClientboundSetEntityDataPacket(d.getId(), allData)
                        : null;
                for (ServerPlayer p : newlyJoined) {
                    p.connection.send(addPkt);
                    if (dataPkt != null) {
                        p.connection.send(dataPkt);
                    }
                }
            }
        }
    }

    private void broadcastVoxelDirty(
            ServerLevel level,
            Display.ItemDisplay d,
            java.util.List<ServerPlayer> excludeNewlyJoined
    ) {
        List<SynchedEntityData.DataValue<?>> dirty = d.getEntityData().packDirty();
        if (dirty == null || dirty.isEmpty()) {
            return;
        }
        ClientboundSetEntityDataPacket pkt = new ClientboundSetEntityDataPacket(d.getId(), dirty);
        for (UUID id : voxelViewers) {
            ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
            if (p != null && (excludeNewlyJoined == null || !excludeNewlyJoined.contains(p))) {
                p.connection.send(pkt);
            }
        }
    }

    private void sendVoxelSpawnToExisting(
            ServerLevel level,
            Display.ItemDisplay d,
            java.util.List<ServerPlayer> excludeNewlyJoined
    ) {
        ClientboundAddEntityPacket addPkt = buildAddPacket(d);
        List<SynchedEntityData.DataValue<?>> allData = d.getEntityData().getNonDefaultValues();
        ClientboundSetEntityDataPacket dataPkt = (allData != null && !allData.isEmpty())
                ? new ClientboundSetEntityDataPacket(d.getId(), allData)
                : null;
        for (UUID id : voxelViewers) {
            ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
            if (p != null && (excludeNewlyJoined == null || !excludeNewlyJoined.contains(p))) {
                p.connection.send(addPkt);
                if (dataPkt != null) {
                    p.connection.send(dataPkt);
                }
            }
        }
    }

    private static ClientboundAddEntityPacket buildAddPacket(Display.ItemDisplay d) {
        return new ClientboundAddEntityPacket(
                d.getId(),
                d.getUUID(),
                d.getX(),
                d.getY(),
                d.getZ(),
                0.0f,
                0.0f,
                d.getType(),
                0,
                Vec3.ZERO,
                0.0
        );
    }

    private int[] activeVoxelEntityIds() {
        int[] ids = new int[voxelPoolSize];
        for (int i = 0; i < voxelPoolSize; i++) {
            ids[i] = voxelPool[i].getId();
        }
        return ids;
    }

    private Display.ItemDisplay createVoxelEntity(ServerLevel level) {
        Display.ItemDisplay d = new Display.ItemDisplay(EntityTypes.ITEM_DISPLAY, level);
        d.setPos(centerX, centerY, centerZ);
        d.setItemTransform(ItemDisplayContext.NONE);
        d.setBrightnessOverride(SHADER_BRIGHTNESS);
        d.setTransformation(HIDDEN_VOXEL_TRANSFORM);
        d.setViewRange(8.0f);
        d.setWidth(0.0f);
        d.setHeight(0.0f);
        d.setShadowRadius(0.0f);
        d.setShadowStrength(0.0f);
        return d;
    }

    private void destroyVoxelPool(ServerLevel level) {
        if (voxelPoolSize > 0 && level != null && !voxelViewers.isEmpty()) {
            ClientboundRemoveEntitiesPacket pkt = new ClientboundRemoveEntitiesPacket(activeVoxelEntityIds());
            for (UUID id : voxelViewers) {
                ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                if (p != null) {
                    p.connection.send(pkt);
                }
            }
        }
        for (int i = 0; i < voxelPoolSize; i++) {
            voxelPool[i] = null;
            voxelVisible[i] = false;
            voxelLastColor[i] = -1;
        }
        voxelPoolSize = 0;
        voxelViewers.clear();
        cachedHasVoxelViewers = false;
    }

    public void destroy(ServerLevel level) {
        destroyMainBox(level);
        destroyActivityBox(level);
        destroyVoxelPool(level);
    }

    private void destroyMainBox(ServerLevel level) {
        if (entity != null && level != null && !viewers.isEmpty()) {
            ClientboundRemoveEntitiesPacket pkt = new ClientboundRemoveEntitiesPacket(entity.getId());
            for (UUID id : viewers) {
                ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                if (p != null) {
                    p.connection.send(pkt);
                }
            }
        }
        viewers.clear();
        entity = null;
        lastEncodedColor = -1;
    }

    private void destroyActivityBox(ServerLevel level) {
        if (activityEntity != null && level != null && !activityViewers.isEmpty()) {
            ClientboundRemoveEntitiesPacket pkt = new ClientboundRemoveEntitiesPacket(activityEntity.getId());
            for (UUID id : activityViewers) {
                ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                if (p != null) {
                    p.connection.send(pkt);
                }
            }
        }
        activityViewers.clear();
        activityEntity = null;
        lastActEncodedColor = -1;
        activityLingerTicks = 0;
    }

    private void ensureMainEntity(ServerLevel level) {
        if (entity != null) {
            return;
        }
        this.entity = createBoxEntity(
                level,
                box.minX(), box.minY(), box.minZ(),
                box.getXSpan(), box.getYSpan(), box.getZSpan(),
                // Demos draw on the far walls: keep those just inside the region so neighbouring blocks cannot hide them
                NucleationShaderSource.isDemoStyle(style) ? -0.016f : 0.016f
        );
    }

    private static Display.ItemDisplay createBoxEntity(
            ServerLevel level,
            int minX, int minY, int minZ,
            int spanX, int spanY, int spanZ,
            float inflate
    ) {
        Display.ItemDisplay d = new Display.ItemDisplay(EntityTypes.ITEM_DISPLAY, level);
        // Lift Y by +0.003 (bottom at minY + 0.002): cleanly above floor blocks & well below redstone dust (+0.0156)!
        d.setPos(minX + spanX * 0.5, minY + spanY * 0.5 + 0.003, minZ + spanZ * 0.5);
        d.setItemTransform(ItemDisplayContext.NONE);
        d.setBrightnessOverride(SHADER_BRIGHTNESS);
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                new Quaternionf(),
                new Vector3f(spanX + inflate, spanY + (inflate < 0.0f ? -0.010f : 0.002f), spanZ + inflate),
                new Quaternionf()
        ));
        d.setViewRange(8.0f);
        d.setWidth(0.0f);
        d.setHeight(0.0f);
        d.setShadowRadius(0.0f);
        d.setShadowStrength(0.0f);
        return d;
    }

    private static ItemStack buildBoxShaderItem(int style, int state, int boost, int spanX, int spanY, int spanZ) {
        ItemStack stack = new ItemStack(Items.PAPER);
        stack.set(DataComponents.ITEM_MODEL, MODEL_ID);
        stack.set(DataComponents.CUSTOM_MODEL_DATA, new CustomModelData(
                List.of(),
                List.of(),
                List.of(),
                NucleationShaderSource.encodeBoxColors(style, state, boost, spanX, spanY, spanZ)
        ));
        return stack;
    }

    private static ItemStack buildShaderItem(int encodedColor) {
        ItemStack stack = new ItemStack(Items.PAPER);
        stack.set(DataComponents.ITEM_MODEL, MODEL_ID);
        stack.set(DataComponents.CUSTOM_MODEL_DATA, new CustomModelData(
                List.of(),
                List.of(),
                List.of(),
                NucleationShaderSource.uniformBoxColors(encodedColor)
        ));
        return stack;
    }
}
