package io.schemat.nucleation.tick;

import com.mojang.math.Transformation;
import net.minecraft.core.Direction;
import net.minecraft.network.chat.Component;
import net.minecraft.network.protocol.game.ClientboundAddEntityPacket;
import net.minecraft.network.protocol.game.ClientboundEntityPositionSyncPacket;
import net.minecraft.network.protocol.game.ClientboundRemoveEntitiesPacket;
import net.minecraft.network.protocol.game.ClientboundSetEntityDataPacket;
import net.minecraft.network.syncher.SynchedEntityData;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.util.Brightness;
import net.minecraft.world.entity.Display;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.phys.Vec3;
import org.joml.Quaternionf;
import org.joml.Vector3f;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.Iterator;
import java.util.List;
import java.util.Set;
import java.util.UUID;

/**
 * Packet-only 3D world-space &amp; region-surface pinned {@link HudKit} glass HUD panels.
 *
 * <p>Each pinned panel renders zero chunk NBT and zero persistent entities:
 * <ul>
 *   <li><b>Pack viewers</b> see three micro-layered {@link Display.TextDisplay} entities
 *       (obsidian-glass backdrop @ z=0, neon rim @ z=+4mm, foreground widgets @ z=+8mm in
 *       local display space) with transparent background ({@code 0x00000000}) — giving
 *       100% zero Z-fighting and subtle holographic parallax depth at any angle!</li>
 *   <li><b>Non-pack viewers</b> see a clean single {@link Display.TextDisplay} fallback
 *       with a dark translucent panel background.</li>
 *   <li><b>Surface pins</b> snap flush onto any face of the region's bounding box (North,
 *       South, East, West, Up) and automatically ride along when {@code autoFollow} shifts
 *       a flying machine!</li>
 * </ul>
 */
public final class PinnedHudOverlay {
    private static final Brightness FULL_BRIGHT = new Brightness(15, 15);
    private static final Quaternionf IDENTITY_ROT = new Quaternionf();
    private static final double VIEW_DISTANCE_SQ = 112.0 * 112.0;
    private static final float SURFACE_OFFSET = 0.65f;
    private static final float TOP_SURFACE_OFFSET = 0.85f;
    private static final float MIN_SIDE_HEIGHT_ABOVE_MAX_Y = 0.35f;
    private static final float LAYER_RIM_Z = 0.005f;
    private static final float LAYER_FG_Z = 0.010f;
    private static final int PLAIN_BG_COLOR = 0xB80A101B;

    /** Serializable pin descriptor saved in {@code nucleation-regions.json}. */
    public static final class SavedPin {
        public String mode = "surface";   // "surface" or "world"
        public String face = "north";     // north, south, east, west, up
        public float relU = 0.5f;
        public float relV = 0.5f;
        public double worldX;
        public double worldY;
        public double worldZ;
        public float yaw = 0.0f;
        public float scale = 1.6f;
        /** Composable HUD preset: compact, cockpit, debug, probes, timing. */
        public String preset = "cockpit";
        /** Optional explicit HudProfile widget bitmask (-1 = follow preset). */
        public int widgetMask = -1;

        public SavedPin() {}

        public int effectiveWidgetMask() {
            return HudProfile.resolveEffectiveMask(preset, widgetMask);
        }
    }

    private static final class ActivePin {
        final SavedPin spec;
        // Pack viewers (3-layer 4mm parallax glass)
        Display.TextDisplay bgEntity;
        Display.TextDisplay rimEntity;
        Display.TextDisplay fgEntity;
        // Non-pack fallback
        Display.TextDisplay plainEntity;

        final Set<UUID> packViewers = new HashSet<>();
        final Set<UUID> plainViewers = new HashSet<>();

        Component lastBg;
        Component lastRim;
        Component lastFg;
        Component lastPlain;
        double lastX = Double.NaN, lastY = Double.NaN, lastZ = Double.NaN;
        float lastYaw = Float.NaN, lastPitch = Float.NaN, lastScale = Float.NaN;

        ActivePin(SavedPin spec) {
            this.spec = spec;
        }
    }

    private BoundingBox box;
    private final List<ActivePin> pins = new ArrayList<>();
    private final Set<UUID> scratchShouldPack = new HashSet<>();
    private final Set<UUID> scratchShouldPlain = new HashSet<>();
    private long tickCounter = 0L;

    public PinnedHudOverlay(BoundingBox box) {
        this.box = box;
    }

    public int getPinCount() {
        return pins.size();
    }

    public boolean hasPins() {
        return !pins.isEmpty();
    }

    /** Pin onto a face of the simulation box (auto-detecting the face + hit point if {@code explicitFace == null}). */
    public SavedPin pinToSurface(ServerLevel level, ServerPlayer player, Direction explicitFace, float scaleOverride) {
        return pinToSurface(level, player, explicitFace, scaleOverride, "cockpit");
    }

    public SavedPin pinToSurface(
            ServerLevel level, ServerPlayer player, Direction explicitFace, float scaleOverride, String preset
    ) {
        Vec3 eye = player.getEyePosition();
        Vec3 look = player.getLookAngle();
        double minX = box.minX();
        double minY = box.minY();
        double minZ = box.minZ();
        double maxX = box.maxX() + 1.0;
        double maxY = box.maxY() + 1.0;
        double maxZ = box.maxZ() + 1.0;

        Direction chosenFace = explicitFace;
        Vec3 hitPoint = null;

        if (chosenFace == null) {
            // Try intersecting player's look ray with the region bounding box (works both outside and inside!)
            RayBoxHit hit = intersectRayBox(eye, look, minX, minY, minZ, maxX, maxY, maxZ);
            if (hit != null && hit.face != Direction.DOWN) {
                chosenFace = hit.face;
                hitPoint = hit.point;
            } else {
                // Pick the face facing the player based on offset from box center
                double cx = (minX + maxX) * 0.5;
                double cy = (minY + maxY) * 0.5;
                double cz = (minZ + maxZ) * 0.5;
                double dx = (eye.x - cx) / Math.max(1.0, (maxX - minX) * 0.5);
                double dy = (eye.y - cy) / Math.max(1.0, (maxY - minY) * 0.5);
                double dz = (eye.z - cz) / Math.max(1.0, (maxZ - minZ) * 0.5);
                if (dy > 1.1 && dy >= Math.abs(dx) && dy >= Math.abs(dz)) {
                    chosenFace = Direction.UP;
                } else if (Math.abs(dx) >= Math.abs(dz)) {
                    chosenFace = dx >= 0 ? Direction.EAST : Direction.WEST;
                } else {
                    chosenFace = dz >= 0 ? Direction.SOUTH : Direction.NORTH;
                }
            }
        }
        if (chosenFace == Direction.DOWN) {
            chosenFace = Direction.NORTH;
        }

        // Compute normalized (relU, relV) on the chosen face:
        // use exact ray hit when aiming at the box; center cleanly otherwise (avoids ugly corner clamping).
        float relU = 0.5f;
        float relV = chosenFace == Direction.UP ? 0.5f : 0.55f;
        if (hitPoint != null) {
            double sx = Math.max(1.0, maxX - minX);
            double sy = Math.max(1.0, maxY - minY);
            double sz = Math.max(1.0, maxZ - minZ);
            switch (chosenFace) {
                case NORTH, SOUTH -> {
                    relU = clampFrac((hitPoint.x - minX) / sx);
                    relV = clampFrac((hitPoint.y - minY) / sy);
                }
                case EAST, WEST -> {
                    relU = clampFrac((hitPoint.z - minZ) / sz);
                    relV = clampFrac((hitPoint.y - minY) / sy);
                }
                case UP -> {
                    relU = clampFrac((hitPoint.x - minX) / sx);
                    relV = clampFrac((hitPoint.z - minZ) / sz);
                }
                default -> {}
            }
        }

        float scale = scaleOverride > 0.0f ? clampScale(scaleOverride) : defaultScaleForBox(box);
        SavedPin spec = new SavedPin();
        spec.mode = "surface";
        spec.face = chosenFace.getName();
        spec.relU = relU;
        spec.relV = relV;
        // For UP face (pitch -90), displayYaw = playerYaw + 180 keeps text upright from player's viewing angle
        spec.yaw = snapCardinalYaw(player.getYRot() + 180.0f);
        spec.scale = scale;
        spec.preset = HudProfile.normalizePreset(preset);
        spec.widgetMask = -1;

        // Replace any existing surface pin on the exact same face so re-running repositions cleanly
        removeSurfacePinsOnFace(level, spec.face);
        pins.add(new ActivePin(spec));
        return spec;
    }

    /** Pin a floating 3D glass HUD right in front of the player in free world space. */
    public SavedPin pinInWorld(ServerLevel level, ServerPlayer player, float scaleOverride) {
        return pinInWorld(level, player, scaleOverride, "cockpit");
    }

    public SavedPin pinInWorld(ServerLevel level, ServerPlayer player, float scaleOverride, String preset) {
        Vec3 pos = player.getEyePosition().add(player.getLookAngle().scale(3.2));
        SavedPin spec = new SavedPin();
        spec.mode = "world";
        spec.worldX = pos.x;
        spec.worldY = pos.y;
        spec.worldZ = pos.z;
        spec.yaw = player.getYRot();
        spec.scale = scaleOverride > 0.0f ? clampScale(scaleOverride) : 1.5f;
        spec.preset = HudProfile.normalizePreset(preset);
        spec.widgetMask = -1;

        // Replace existing world pin if any, or allow multiple surface + 1 world pin
        Iterator<ActivePin> it = pins.iterator();
        while (it.hasNext()) {
            ActivePin p = it.next();
            if ("world".equals(p.spec.mode)) {
                destroyPin(level, p);
                it.remove();
            }
        }
        pins.add(new ActivePin(spec));
        return spec;
    }

    public int setScale(ServerLevel level, float newScale) {
        float clamped = clampScale(newScale);
        for (ActivePin pin : pins) {
            pin.spec.scale = clamped;
            pin.lastScale = Float.NaN; // force transform refresh on next tick
        }
        return pins.size();
    }

    public int setPreset(String preset) {
        String norm = HudProfile.normalizePreset(preset);
        for (ActivePin pin : pins) {
            pin.spec.preset = norm;
            pin.spec.widgetMask = -1;
        }
        return pins.size();
    }

    public int setWidget(int widgetBit, Boolean explicit) {
        for (ActivePin pin : pins) {
            int cur = pin.spec.effectiveWidgetMask();
            boolean nextVal = explicit != null ? explicit : !HudProfile.has(cur, widgetBit);
            int nextMask = HudProfile.setWidget(cur, widgetBit, nextVal);
            pin.spec.widgetMask = nextMask;
            pin.spec.preset = HudProfile.presetLabelForMask(nextMask);
        }
        return pins.size();
    }

    public int getFirstEffectiveMask() {
        return pins.isEmpty() ? HudProfile.PRESET_COCKPIT : pins.get(0).spec.effectiveWidgetMask();
    }

    /** Next preset in the clean 1-click cycle: compact -> cockpit -> perf (timing) -> probes -> debug -> compact. */
    public static String nextPreset(String current) {
        return switch (HudProfile.normalizePreset(current)) {
            case "compact" -> "cockpit";
            case "cockpit" -> "timing";
            case "timing" -> "probes";
            case "probes" -> "debug";
            default -> "compact";
        };
    }

    /** Human-friendly display label for a pinned HUD preset (uses 'perf' for timing). */
    public static String displayPresetName(String preset) {
        String norm = HudProfile.normalizePreset(preset);
        return "timing".equals(norm) ? "perf" : norm;
    }

    public int clearAll(ServerLevel level) {
        int count = pins.size();
        for (ActivePin pin : pins) {
            destroyPin(level, pin);
        }
        pins.clear();
        return count;
    }

    public void updateBox(BoundingBox newBox, ServerLevel level) {
        this.box = newBox;
        // Surface pins recompute world positions on next tick automatically!
    }

    public List<SavedPin> exportSavedPins() {
        if (pins.isEmpty()) {
            return List.of();
        }
        List<SavedPin> out = new ArrayList<>(pins.size());
        for (ActivePin p : pins) {
            out.add(p.spec);
        }
        return out;
    }

    public void restoreSavedPins(ServerLevel level, List<SavedPin> saved) {
        clearAll(level);
        if (saved == null || saved.isEmpty()) {
            return;
        }
        for (SavedPin sp : saved) {
            if (sp == null) {
                continue;
            }
            sp.scale = clampScale(sp.scale <= 0.0f ? 1.6f : sp.scale);
            pins.add(new ActivePin(sp));
        }
    }

    public void destroy(ServerLevel level) {
        clearAll(level);
    }

    public void forceTick(ServerLevel level, RegionEngine region) {
        tickInternal(level, region);
    }

    public void tick(ServerLevel level, RegionEngine region) {
        if (pins.isEmpty() || level == null) {
            return;
        }
        tickCounter++;
        if ((tickCounter & 3L) != 0L) {
            return;
        }
        tickInternal(level, region);
    }

    private void tickInternal(ServerLevel level, RegionEngine region) {
        if (pins.isEmpty() || level == null) {
            return;
        }
        List<ServerPlayer> players = level.players();
        if (players.isEmpty()) {
            for (ActivePin pin : pins) {
                pin.packViewers.clear();
                pin.plainViewers.clear();
            }
            return;
        }

        // Cache built layered 3D HUDs by effective widget mask so pins sharing a layout build once!
        java.util.Map<Integer, HudKit.Layered3d> cacheByMask = new java.util.HashMap<>(2);

        for (ActivePin pin : pins) {
            int mask = pin.spec.effectiveWidgetMask();
            HudKit.Layered3d layered = cacheByMask.computeIfAbsent(
                    mask, m -> NucleationHudManager.buildPinned3dHud(region, tickCounter, m));
            Pose pose = computePose(pin.spec);
            ensureEntities(level, pin, pose);

            // Partition nearby players into pack viewers vs plain fallback viewers
            scratchShouldPack.clear();
            scratchShouldPlain.clear();
            for (int i = 0, n = players.size(); i < n; i++) {
                ServerPlayer p = players.get(i);
                if (p.distanceToSqr(pose.x, pose.y, pose.z) <= VIEW_DISTANCE_SQ) {
                    if (NucleationPackServer.hasPackLoaded(p.getUUID())) {
                        scratchShouldPack.add(p.getUUID());
                    } else {
                        scratchShouldPlain.add(p.getUUID());
                    }
                }
            }

            // Update geometry if box shifted (autoFollow) or scale changed
            boolean moved = Math.abs(pose.x - pin.lastX) > 1e-4
                    || Math.abs(pose.y - pin.lastY) > 1e-4
                    || Math.abs(pose.z - pin.lastZ) > 1e-4
                    || Math.abs(pose.yaw - pin.lastYaw) > 1e-3
                    || Math.abs(pose.pitch - pin.lastPitch) > 1e-3;
            boolean rescaled = Math.abs(pin.spec.scale - pin.lastScale) > 1e-4;

            if (moved) {
                applyPosRot(pin.bgEntity, pose);
                applyPosRot(pin.rimEntity, pose);
                applyPosRot(pin.fgEntity, pose);
                applyPosRot(pin.plainEntity, pose);
                pin.lastX = pose.x;
                pin.lastY = pose.y;
                pin.lastZ = pose.z;
                pin.lastYaw = pose.yaw;
                pin.lastPitch = pose.pitch;
            }
            if (rescaled) {
                float s = pin.spec.scale;
                applyScaleAndLayerZ(pin.bgEntity, s, 0.0f);
                applyScaleAndLayerZ(pin.rimEntity, s, LAYER_RIM_Z * s);
                applyScaleAndLayerZ(pin.fgEntity, s, LAYER_FG_Z * s);
                applyScaleAndLayerZ(pin.plainEntity, s, 0.0f);
                pin.lastScale = s;
            }

            // Diff-update text layers (bg & rim rarely change -> nearly zero packet overhead!)
            boolean bgDirty = !layered.bg().equals(pin.lastBg);
            boolean rimDirty = !layered.rim().equals(pin.lastRim);
            boolean fgDirty = !layered.fg().equals(pin.lastFg);
            boolean plainDirty = !layered.plain().equals(pin.lastPlain);

            if (bgDirty) {
                pin.bgEntity.setText(layered.bg());
                pin.lastBg = layered.bg();
            }
            if (rimDirty) {
                pin.rimEntity.setText(layered.rim());
                pin.lastRim = layered.rim();
            }
            if (fgDirty) {
                pin.fgEntity.setText(layered.fg());
                pin.lastFg = layered.fg();
            }
            if (plainDirty) {
                pin.plainEntity.setText(layered.plain());
                pin.lastPlain = layered.plain();
            }

            // Pack dirty entity data ONCE per layer so all existing viewers receive identical diffs
            List<SynchedEntityData.DataValue<?>> bgPatch = (bgDirty || rescaled)
                    ? pin.bgEntity.getEntityData().packDirty() : null;
            List<SynchedEntityData.DataValue<?>> rimPatch = (rimDirty || rescaled)
                    ? pin.rimEntity.getEntityData().packDirty() : null;
            List<SynchedEntityData.DataValue<?>> fgPatch = (fgDirty || rescaled)
                    ? pin.fgEntity.getEntityData().packDirty() : null;
            List<SynchedEntityData.DataValue<?>> plainPatch = (plainDirty || rescaled)
                    ? pin.plainEntity.getEntityData().packDirty() : null;

            // Despawn departed pack viewers
            Iterator<UUID> pit = pin.packViewers.iterator();
            while (pit.hasNext()) {
                UUID id = pit.next();
                if (!scratchShouldPack.contains(id)) {
                    ServerPlayer sp = level.getServer().getPlayerList().getPlayer(id);
                    if (sp != null) {
                        sp.connection.send(new ClientboundRemoveEntitiesPacket(
                                pin.bgEntity.getId(), pin.rimEntity.getId(), pin.fgEntity.getId()));
                    }
                    pit.remove();
                }
            }
            // Despawn departed plain viewers
            Iterator<UUID> plit = pin.plainViewers.iterator();
            while (plit.hasNext()) {
                UUID id = plit.next();
                if (!scratchShouldPlain.contains(id)) {
                    ServerPlayer sp = level.getServer().getPlayerList().getPlayer(id);
                    if (sp != null) {
                        sp.connection.send(new ClientboundRemoveEntitiesPacket(pin.plainEntity.getId()));
                    }
                    plit.remove();
                }
            }

            // Spawn new viewers or push diffs to existing viewers
            for (int i = 0, n = players.size(); i < n; i++) {
                ServerPlayer sp = players.get(i);
                UUID id = sp.getUUID();
                if (scratchShouldPack.contains(id)) {
                    if (pin.packViewers.add(id)) {
                        sendSpawn(sp, pin.bgEntity);
                        sendSpawn(sp, pin.rimEntity);
                        sendSpawn(sp, pin.fgEntity);
                    } else {
                        if (moved) {
                            sp.connection.send(ClientboundEntityPositionSyncPacket.of(pin.bgEntity));
                            sp.connection.send(ClientboundEntityPositionSyncPacket.of(pin.rimEntity));
                            sp.connection.send(ClientboundEntityPositionSyncPacket.of(pin.fgEntity));
                        }
                        if (bgPatch != null && !bgPatch.isEmpty()) {
                            sp.connection.send(new ClientboundSetEntityDataPacket(pin.bgEntity.getId(), bgPatch));
                        }
                        if (rimPatch != null && !rimPatch.isEmpty()) {
                            sp.connection.send(new ClientboundSetEntityDataPacket(pin.rimEntity.getId(), rimPatch));
                        }
                        if (fgPatch != null && !fgPatch.isEmpty()) {
                            sp.connection.send(new ClientboundSetEntityDataPacket(pin.fgEntity.getId(), fgPatch));
                        }
                    }
                } else if (scratchShouldPlain.contains(id)) {
                    if (pin.plainViewers.add(id)) {
                        sendSpawn(sp, pin.plainEntity);
                    } else {
                        if (moved) {
                            sp.connection.send(ClientboundEntityPositionSyncPacket.of(pin.plainEntity));
                        }
                        if (plainPatch != null && !plainPatch.isEmpty()) {
                            sp.connection.send(new ClientboundSetEntityDataPacket(pin.plainEntity.getId(), plainPatch));
                        }
                    }
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Geometry & Packet Helpers
    // -------------------------------------------------------------------------

    private record Pose(double x, double y, double z, float yaw, float pitch, boolean verticalBillboard) {}

    private Pose computePose(SavedPin spec) {
        if ("world".equals(spec.mode)) {
            return new Pose(spec.worldX, spec.worldY, spec.worldZ, 0.0f, 0.0f, true);
        }
        Direction dir = parseFace(spec.face);
        double minX = box.minX();
        double minY = box.minY();
        double minZ = box.minZ();
        double maxX = box.maxX() + 1.0;
        double maxY = box.maxY() + 1.0;
        double maxZ = box.maxZ() + 1.0;
        double sx = maxX - minX;
        double sy = maxY - minY;
        double sz = maxZ - minZ;

        double safeSideY = Math.max(minY + sy * spec.relV, maxY + MIN_SIDE_HEIGHT_ABOVE_MAX_Y);
        return switch (dir) {
            case SOUTH -> new Pose(minX + sx * spec.relU, safeSideY, maxZ + SURFACE_OFFSET, 0.0f, 0.0f, false);
            case NORTH -> new Pose(minX + sx * spec.relU, safeSideY, minZ - SURFACE_OFFSET, 180.0f, 0.0f, false);
            case WEST -> new Pose(minX - SURFACE_OFFSET, safeSideY, minZ + sz * spec.relU, 90.0f, 0.0f, false);
            case EAST -> new Pose(maxX + SURFACE_OFFSET, safeSideY, minZ + sz * spec.relU, -90.0f, 0.0f, false);
            case UP -> new Pose(minX + sx * spec.relU, maxY + TOP_SURFACE_OFFSET, minZ + sz * spec.relV, spec.yaw, -90.0f, false);
            default -> new Pose(minX + sx * 0.5, safeSideY, minZ - SURFACE_OFFSET, 180.0f, 0.0f, false);
        };
    }

    private void ensureEntities(ServerLevel level, ActivePin pin, Pose pose) {
        if (pin.bgEntity != null) {
            return;
        }
        float s = pin.spec.scale;
        pin.bgEntity = createTextDisplay(level, pose, s, 0.0f, 0x00000000);
        pin.rimEntity = createTextDisplay(level, pose, s, LAYER_RIM_Z * s, 0x00000000);
        pin.fgEntity = createTextDisplay(level, pose, s, LAYER_FG_Z * s, 0x00000000);
        pin.plainEntity = createTextDisplay(level, pose, s, 0.0f, PLAIN_BG_COLOR);
        pin.lastX = pose.x;
        pin.lastY = pose.y;
        pin.lastZ = pose.z;
        pin.lastYaw = pose.yaw;
        pin.lastPitch = pose.pitch;
        pin.lastScale = s;
    }

    private static Display.TextDisplay createTextDisplay(
            ServerLevel level, Pose pose, float scale, float localZ, int bgColor
    ) {
        Display.TextDisplay td = new Display.TextDisplay(EntityTypes.TEXT_DISPLAY, level);
        applyPosRot(td, pose);
        td.setBillboardConstraints(pose.verticalBillboard
                ? Display.BillboardConstraints.VERTICAL
                : Display.BillboardConstraints.FIXED);
        td.setBrightnessOverride(FULL_BRIGHT);
        td.setLineWidth(420);
        td.setBackgroundColor(bgColor);
        if (bgColor != 0x00000000) {
            td.setFlags(Display.TextDisplay.FLAG_SHADOW);
        }
        td.setViewRange(8.0f);
        td.setWidth(0.0f);
        td.setHeight(0.0f);
        td.setShadowRadius(0.0f);
        td.setShadowStrength(0.0f);
        td.setPosRotInterpolationDuration(2);
        applyScaleAndLayerZ(td, scale, localZ);
        return td;
    }

    private static void applyPosRot(Display.TextDisplay td, Pose pose) {
        td.setPos(pose.x, pose.y, pose.z);
        td.setYRot(pose.yaw);
        td.setXRot(pose.pitch);
    }

    private static void applyScaleAndLayerZ(Display.TextDisplay td, float scale, float localZ) {
        td.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, localZ),
                IDENTITY_ROT,
                new Vector3f(scale, scale, scale),
                IDENTITY_ROT
        ));
    }

    private void removeSurfacePinsOnFace(ServerLevel level, String face) {
        Iterator<ActivePin> it = pins.iterator();
        while (it.hasNext()) {
            ActivePin p = it.next();
            if ("surface".equals(p.spec.mode) && face.equalsIgnoreCase(p.spec.face)) {
                destroyPin(level, p);
                it.remove();
            }
        }
    }

    private void destroyPin(ServerLevel level, ActivePin pin) {
        if (level != null && pin.bgEntity != null) {
            int[] packIds = {pin.bgEntity.getId(), pin.rimEntity.getId(), pin.fgEntity.getId()};
            for (UUID id : pin.packViewers) {
                ServerPlayer sp = level.getServer().getPlayerList().getPlayer(id);
                if (sp != null) {
                    sp.connection.send(new ClientboundRemoveEntitiesPacket(packIds));
                }
            }
            for (UUID id : pin.plainViewers) {
                ServerPlayer sp = level.getServer().getPlayerList().getPlayer(id);
                if (sp != null) {
                    sp.connection.send(new ClientboundRemoveEntitiesPacket(pin.plainEntity.getId()));
                }
            }
        }
        pin.packViewers.clear();
        pin.plainViewers.clear();
        pin.bgEntity = null;
        pin.rimEntity = null;
        pin.fgEntity = null;
        pin.plainEntity = null;
        pin.lastBg = null;
        pin.lastRim = null;
        pin.lastFg = null;
        pin.lastPlain = null;
    }

    private static void sendSpawn(ServerPlayer player, Display.TextDisplay td) {
        player.connection.send(new ClientboundAddEntityPacket(
                td.getId(),
                td.getUUID(),
                td.getX(),
                td.getY(),
                td.getZ(),
                td.getXRot(),
                td.getYRot(),
                td.getType(),
                0,
                Vec3.ZERO,
                0.0
        ));
        List<SynchedEntityData.DataValue<?>> all = td.getEntityData().getNonDefaultValues();
        if (all != null && !all.isEmpty()) {
            player.connection.send(new ClientboundSetEntityDataPacket(td.getId(), all));
        }
    }

    private record RayBoxHit(Direction face, Vec3 point) {}

    /** Slab ray-AABB intersection returning the entry face (when outside) or exit face (when inside), within 64 blocks. */
    private static RayBoxHit intersectRayBox(
            Vec3 origin, Vec3 dir,
            double minX, double minY, double minZ,
            double maxX, double maxY, double maxZ
    ) {
        double tMin = 0.0;
        double tMax = 64.0;
        Direction hitFace = null;
        Direction exitFace = null;

        // X slab
        if (Math.abs(dir.x) < 1e-8) {
            if (origin.x < minX || origin.x > maxX) return null;
        } else {
            double inv = 1.0 / dir.x;
            double t1 = (minX - origin.x) * inv;
            double t2 = (maxX - origin.x) * inv;
            Direction f1 = Direction.WEST;
            Direction f2 = Direction.EAST;
            if (t1 > t2) {
                double tmp = t1; t1 = t2; t2 = tmp;
                f1 = Direction.EAST;
                f2 = Direction.WEST;
            }
            if (t1 > tMin) {
                tMin = t1;
                hitFace = f1;
            }
            if (t2 < tMax) {
                tMax = t2;
                exitFace = f2;
            }
            if (tMin > tMax) return null;
        }

        // Y slab
        if (Math.abs(dir.y) < 1e-8) {
            if (origin.y < minY || origin.y > maxY) return null;
        } else {
            double inv = 1.0 / dir.y;
            double t1 = (minY - origin.y) * inv;
            double t2 = (maxY - origin.y) * inv;
            Direction f1 = Direction.DOWN;
            Direction f2 = Direction.UP;
            if (t1 > t2) {
                double tmp = t1; t1 = t2; t2 = tmp;
                f1 = Direction.UP;
                f2 = Direction.DOWN;
            }
            if (t1 > tMin) {
                tMin = t1;
                hitFace = f1;
            }
            if (t2 < tMax) {
                tMax = t2;
                exitFace = f2;
            }
            if (tMin > tMax) return null;
        }

        // Z slab
        if (Math.abs(dir.z) < 1e-8) {
            if (origin.z < minZ || origin.z > maxZ) return null;
        } else {
            double inv = 1.0 / dir.z;
            double t1 = (minZ - origin.z) * inv;
            double t2 = (maxZ - origin.z) * inv;
            Direction f1 = Direction.NORTH;
            Direction f2 = Direction.SOUTH;
            if (t1 > t2) {
                double tmp = t1; t1 = t2; t2 = tmp;
                f1 = Direction.SOUTH;
                f2 = Direction.NORTH;
            }
            if (t1 > tMin) {
                tMin = t1;
                hitFace = f1;
            }
            if (t2 < tMax) {
                tMax = t2;
                exitFace = f2;
            }
            if (tMin > tMax) return null;
        }

        if (hitFace != null) {
            return new RayBoxHit(hitFace, origin.add(dir.scale(tMin)));
        }
        // Origin is inside the box: anchor onto the face the player is looking toward
        if (exitFace != null && tMax > 0.0 && tMax < 64.0) {
            return new RayBoxHit(exitFace, origin.add(dir.scale(tMax)));
        }
        return null;
    }

    public static Direction parseFace(String name) {
        if (name == null) {
            return Direction.NORTH;
        }
        return switch (name.toLowerCase()) {
            case "south", "+z" -> Direction.SOUTH;
            case "east", "+x" -> Direction.EAST;
            case "west", "-x" -> Direction.WEST;
            case "up", "top", "+y" -> Direction.UP;
            default -> Direction.NORTH;
        };
    }

    private static float clampFrac(double v) {
        return (float) Math.max(0.12, Math.min(0.88, v));
    }

    private static float clampScale(float s) {
        return Math.max(0.5f, Math.min(4.0f, s));
    }

    private static float defaultScaleForBox(BoundingBox b) {
        int maxSpan = Math.max(b.getXSpan(), Math.max(b.getYSpan(), b.getZSpan()));
        if (maxSpan >= 40) return 2.2f;
        if (maxSpan >= 20) return 1.8f;
        return 1.4f;
    }

    private static float snapCardinalYaw(float playerYaw) {
        int q = Math.floorMod(Math.round(playerYaw / 90.0f), 4);
        return switch (q) {
            case 1 -> 90.0f;
            case 2 -> 180.0f;
            case 3 -> -90.0f;
            default -> 0.0f;
        };
    }
}
