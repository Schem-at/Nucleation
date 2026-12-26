package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.Iterator;
import java.util.List;
import java.util.Locale;
import org.bukkit.Color;
import org.bukkit.Location;
import org.bukkit.World;
import org.bukkit.entity.Display;
import org.bukkit.entity.Player;
import org.bukkit.entity.TextDisplay;
import org.bukkit.util.Transformation;
import org.bukkit.util.Vector;
import org.joml.AxisAngle4f;
import org.joml.Vector3f;

/**
 * Composable 3D surface-pinned &amp; world-space HUD panels for Paper / Spigot using
 * non-persistent {@link TextDisplay} entities ({@code setPersistent(false)}).
 * Shares the exact same {@link HudProfile} widget model as the Fabric edition.
 */
public final class SpigotPinnedHudOverlay {
    private static final double SURFACE_OFFSET = 0.14;
    private static final Color GLASS_BG = Color.fromARGB(0xCC, 0x0A, 0x10, 0x1B);

    public static final class SavedPin {
        public String mode = "surface"; // "surface" or "world"
        public String face = "north";   // north, south, east, west, up
        public float relU = 0.5f;
        public float relV = 0.55f;
        public double worldX;
        public double worldY;
        public double worldZ;
        public float yaw = 0.0f;
        public float scale = 1.6f;
        public String preset = "cockpit";
        public int widgetMask = -1;

        public SavedPin() {}

        public int effectiveWidgetMask() {
            return HudProfile.resolveEffectiveMask(preset, widgetMask);
        }
    }

    private static final class ActivePin {
        final SavedPin spec;
        TextDisplay entity;
        String lastText;
        float lastScale = Float.NaN;

        ActivePin(SavedPin spec) {
            this.spec = spec;
        }
    }

    private final IntBox box;
    private final List<ActivePin> pins = new ArrayList<>();
    private long tickCounter = 0L;

    public SpigotPinnedHudOverlay(IntBox box) {
        this.box = box;
    }

    public int getPinCount() {
        return pins.size();
    }

    public SavedPin pinToSurface(World world, Player player, String explicitFace, float scaleOverride, String preset) {
        Location eye = player.getEyeLocation();
        double minX = box.minX(), minY = box.minY(), minZ = box.minZ();
        double maxX = box.maxX() + 1.0, maxY = box.maxY() + 1.0, maxZ = box.maxZ() + 1.0;

        String face = normalizeFace(explicitFace);
        if (face == null) {
            double cx = (minX + maxX) * 0.5, cy = (minY + maxY) * 0.5, cz = (minZ + maxZ) * 0.5;
            double dx = (eye.getX() - cx) / Math.max(1.0, (maxX - minX) * 0.5);
            double dy = (eye.getY() - cy) / Math.max(1.0, (maxY - minY) * 0.5);
            double dz = (eye.getZ() - cz) / Math.max(1.0, (maxZ - minZ) * 0.5);
            if (dy > 1.1 && dy >= Math.abs(dx) && dy >= Math.abs(dz)) face = "up";
            else if (Math.abs(dx) >= Math.abs(dz)) face = dx >= 0 ? "east" : "west";
            else face = dz >= 0 ? "south" : "north";
        }

        SavedPin spec = new SavedPin();
        spec.mode = "surface";
        spec.face = face;
        spec.relU = 0.5f;
        spec.relV = 0.55f;
        spec.yaw = snapCardinalYaw(eye.getYaw());
        spec.scale = scaleOverride > 0.0f ? clampScale(scaleOverride) : defaultScaleForBox(box);
        spec.preset = HudProfile.normalizePreset(preset);
        spec.widgetMask = -1;

        removeSurfacePinsOnFace(face);
        pins.add(new ActivePin(spec));
        return spec;
    }

    public SavedPin pinInWorld(World world, Player player, float scaleOverride, String preset) {
        Location eye = player.getEyeLocation();
        Vector dir = eye.getDirection().normalize().multiply(3.2);
        Location target = eye.clone().add(dir);

        SavedPin spec = new SavedPin();
        spec.mode = "world";
        spec.worldX = target.getX();
        spec.worldY = target.getY();
        spec.worldZ = target.getZ();
        spec.yaw = eye.getYaw() + 180.0f;
        spec.scale = scaleOverride > 0.0f ? clampScale(scaleOverride) : 1.5f;
        spec.preset = HudProfile.normalizePreset(preset);
        spec.widgetMask = -1;

        Iterator<ActivePin> it = pins.iterator();
        while (it.hasNext()) {
            ActivePin p = it.next();
            if ("world".equals(p.spec.mode)) {
                removeEntity(p);
                it.remove();
            }
        }
        pins.add(new ActivePin(spec));
        return spec;
    }

    public int setScale(float newScale) {
        float c = clampScale(newScale);
        for (ActivePin p : pins) {
            p.spec.scale = c;
            p.lastScale = Float.NaN;
        }
        return pins.size();
    }

    public int setPreset(String preset) {
        String norm = HudProfile.normalizePreset(preset);
        for (ActivePin p : pins) {
            p.spec.preset = norm;
            p.spec.widgetMask = -1;
            p.lastText = null;
        }
        return pins.size();
    }

    public int setWidget(int widgetBit, Boolean explicit) {
        for (ActivePin p : pins) {
            int cur = p.spec.effectiveWidgetMask();
            boolean nextVal = explicit != null ? explicit : !HudProfile.has(cur, widgetBit);
            int nextMask = HudProfile.setWidget(cur, widgetBit, nextVal);
            p.spec.widgetMask = nextMask;
            p.spec.preset = HudProfile.presetLabelForMask(nextMask);
            p.lastText = null;
        }
        return pins.size();
    }

    public int getFirstEffectiveMask() {
        return pins.isEmpty() ? HudProfile.PRESET_COCKPIT : pins.get(0).spec.effectiveWidgetMask();
    }

    public int clearAll() {
        int n = pins.size();
        for (ActivePin p : pins) removeEntity(p);
        pins.clear();
        return n;
    }

    public List<SavedPin> exportSavedPins() {
        if (pins.isEmpty()) return List.of();
        List<SavedPin> out = new ArrayList<>(pins.size());
        for (ActivePin p : pins) out.add(p.spec);
        return out;
    }

    public void restoreSavedPins(List<SavedPin> saved) {
        clearAll();
        if (saved == null) return;
        for (SavedPin sp : saved) {
            if (sp == null) continue;
            sp.scale = clampScale(sp.scale <= 0.0f ? 1.6f : sp.scale);
            pins.add(new ActivePin(sp));
        }
    }

    public void tick(World world, SpigotRegionEngine region) {
        if (pins.isEmpty() || world == null) return;
        tickCounter++;
        if ((tickCounter & 3L) != 0L) return;
        forceTick(world, region);
    }

    public void forceTick(World world, SpigotRegionEngine region) {
        if (pins.isEmpty() || world == null) return;
        for (ActivePin pin : pins) {
            Location loc = computeLocation(world, pin.spec);
            if (!loc.getChunk().isLoaded()) continue;
            if (pin.entity == null || !pin.entity.isValid()) {
                pin.entity = world.spawn(loc, TextDisplay.class, d -> {
                    d.setPersistent(false);
                    d.setBillboard("world".equals(pin.spec.mode)
                            ? Display.Billboard.VERTICAL
                            : Display.Billboard.FIXED);
                    d.setBrightness(new Display.Brightness(15, 15));
                    d.setBackgroundColor(GLASS_BG);
                    d.setShadowed(true);
                    d.setLineWidth(360);
                    d.setViewRange(6.0f);
                });
                pin.lastScale = Float.NaN;
                pin.lastText = null;
            }
            if (Math.abs(pin.spec.scale - pin.lastScale) > 1e-4f) {
                float s = pin.spec.scale;
                pin.entity.setTransformation(new Transformation(
                        new Vector3f(0.0f, 0.0f, 0.0f),
                        new AxisAngle4f(),
                        new Vector3f(s, s, s),
                        new AxisAngle4f()
                ));
                pin.lastScale = s;
            }
            String text = SpigotHudManager.formatPinned3dText(region, pin.spec.effectiveWidgetMask(), tickCounter);
            if (!text.equals(pin.lastText)) {
                pin.entity.setText(text);
                pin.lastText = text;
            }
        }
    }

    private void removeSurfacePinsOnFace(String face) {
        Iterator<ActivePin> it = pins.iterator();
        while (it.hasNext()) {
            ActivePin p = it.next();
            if ("surface".equals(p.spec.mode) && face.equalsIgnoreCase(p.spec.face)) {
                removeEntity(p);
                it.remove();
            }
        }
    }

    private static void removeEntity(ActivePin pin) {
        if (pin.entity != null) {
            if (pin.entity.isValid()) pin.entity.remove();
            pin.entity = null;
        }
    }

    private Location computeLocation(World world, SavedPin s) {
        if ("world".equals(s.mode)) {
            return new Location(world, s.worldX, s.worldY, s.worldZ, s.yaw, 0.0f);
        }
        double minX = box.minX(), minY = box.minY(), minZ = box.minZ();
        double maxX = box.maxX() + 1.0, maxY = box.maxY() + 1.0, maxZ = box.maxZ() + 1.0;
        double sx = Math.max(1.0, maxX - minX);
        double sy = Math.max(1.0, maxY - minY);
        double sz = Math.max(1.0, maxZ - minZ);
        return switch (s.face == null ? "north" : s.face.toLowerCase(Locale.ROOT)) {
            case "south" -> new Location(world, minX + sx * s.relU, minY + sy * s.relV, maxZ + SURFACE_OFFSET, 0.0f, 0.0f);
            case "east"  -> new Location(world, maxX + SURFACE_OFFSET, minY + sy * s.relV, minZ + sz * s.relU, -90.0f, 0.0f);
            case "west"  -> new Location(world, minX - SURFACE_OFFSET, minY + sy * s.relV, minZ + sz * s.relU, 90.0f, 0.0f);
            case "up"    -> new Location(world, minX + sx * s.relU, maxY + SURFACE_OFFSET, minZ + sz * s.relV, s.yaw, -90.0f);
            default      -> new Location(world, minX + sx * s.relU, minY + sy * s.relV, minZ - SURFACE_OFFSET, 180.0f, 0.0f);
        };
    }

    private static String normalizeFace(String raw) {
        if (raw == null || raw.isBlank()) return null;
        return switch (raw.toLowerCase(Locale.ROOT).trim()) {
            case "north", "n" -> "north";
            case "south", "s" -> "south";
            case "east", "e"  -> "east";
            case "west", "w"  -> "west";
            case "up", "top"  -> "up";
            default -> null;
        };
    }

    private static float snapCardinalYaw(float yaw) {
        return Math.round(yaw / 90.0f) * 90.0f;
    }

    private static float clampScale(float s) {
        return Float.isNaN(s) ? 1.0f : Math.max(0.5f, Math.min(4.0f, s));
    }

    private static float defaultScaleForBox(IntBox b) {
        int maxSpan = Math.max(b.spanX(), Math.max(b.spanY(), b.spanZ()));
        if (maxSpan >= 48) return 2.4f;
        if (maxSpan >= 20) return 1.8f;
        return 1.3f;
    }
}
