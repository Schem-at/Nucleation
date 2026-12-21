package io.schemat.nucleation.tick;

import java.util.HashSet;
import java.util.Iterator;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import org.bukkit.Bukkit;
import org.bukkit.Color;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.World;
import org.bukkit.entity.Display;
import org.bukkit.entity.ItemDisplay;
import org.bukkit.entity.Player;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.meta.ItemMeta;
import org.bukkit.inventory.meta.components.CustomModelDataComponent;
import org.bukkit.util.Transformation;
import org.joml.Quaternionf;
import org.joml.Vector3f;

/**
 * Pure-Spigot non-persistent ({@code setPersistent(false)}, {@code setVisibleByDefault(false)})
 * {@link ItemDisplay} containment-field shader overlay + opt-in live ticking-activity box.
 * Zero NMS, zero ProtocolLib, zero chunk NBT saved to disk.
 */
final class SpigotShaderOverlay {
    private static final NamespacedKey MODEL_ID = new NamespacedKey("nucleation", "region_field");
    private static final Display.Brightness SHADER_BRIGHTNESS = new Display.Brightness(15, 13);

    private final NucleationSpigotPlugin plugin;
    private final IntBox box;
    private final IntBox viewBox;
    private final Set<UUID> viewers = new HashSet<>();
    private final Set<UUID> scratchShouldSee = new HashSet<>();

    private ItemDisplay entity;
    private int style = SpigotPackServer.STYLE_FRAME;
    private int lastEncodedColor = -1;
    private int editRippleTicks = 0;
    private int tickCounter = 0;

    private boolean activityHighlightEnabled = false;
    private ItemDisplay activityEntity;
    private final Set<UUID> activityViewers = new HashSet<>();
    private int activityLingerTicks = 0;
    private int actMinX, actMinY, actMinZ, actMaxX, actMaxY, actMaxZ;
    private int lastActEncodedColor = -1;
    private boolean activityBoundsDirty = false;

    SpigotShaderOverlay(NucleationSpigotPlugin plugin, IntBox box) {
        this.plugin = plugin;
        this.box = box;
        this.viewBox = box.inflatedBy(160);
    }

    public int getStyle() {
        return style;
    }

    public String getStyleName() {
        return switch (style) {
            case SpigotPackServer.STYLE_FIELD -> "field";
            case SpigotPackServer.STYLE_FRAME -> "frame";
            case SpigotPackServer.STYLE_GRID -> "grid";
            case SpigotPackServer.STYLE_CORNERS -> "corners";
            default -> "off";
        };
    }

    public boolean isActivityHighlightEnabled() {
        return activityHighlightEnabled;
    }

    public void setActivityHighlightEnabled(boolean enabled) {
        if (this.activityHighlightEnabled == enabled) {
            return;
        }
        this.activityHighlightEnabled = enabled;
        if (!enabled) {
            destroyActivityBox();
        }
    }

    public void setStyle(int newStyle) {
        if (this.style == newStyle) {
            return;
        }
        this.style = newStyle;
        this.lastEncodedColor = -1;
        if (newStyle == SpigotPackServer.STYLE_OFF) {
            destroyMainBox();
        }
    }

    public void triggerEditRipple() {
        this.editRippleTicks = 6;
    }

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

    public void tick(World world, int tier, boolean warping, boolean paused) {
        tickCounter++;
        int ripple = editRippleTicks;
        if (editRippleTicks > 0) {
            editRippleTicks--;
        }
        if (world == null || !SpigotPackServer.isReady()) {
            if (entity != null || activityEntity != null) {
                destroy();
            }
            return;
        }

        int intensity = ripple > 0 ? Math.min(10, ripple + 4) : 0;
        int stateCode = paused
                ? SpigotPackServer.STATE_PAUSED
                : (warping ? SpigotPackServer.STATE_WARPING : tier);

        boolean scanViewers = (tickCounter & 3) == 1 || viewers.isEmpty();

        if (style == SpigotPackServer.STYLE_OFF) {
            if (entity != null) {
                destroyMainBox();
            }
        } else {
            int encoded = SpigotPackServer.encodeColor(style, stateCode, intensity);
            ensureMainEntity(world);
            if (entity != null) {
                if (encoded != lastEncodedColor) {
                    lastEncodedColor = encoded;
                    entity.setItemStack(buildShaderItem(encoded));
                }
                if (scanViewers) {
                    syncViewers(world, entity, viewers);
                }
            }
        }

        if (!activityHighlightEnabled || activityLingerTicks <= 0) {
            if (activityEntity != null) {
                destroyActivityBox();
            }
        } else {
            activityLingerTicks--;
            int actIntensity = Math.min(15, Math.max(2, (activityLingerTicks * 15) / 24));
            int actEncoded = SpigotPackServer.encodeColor(
                    SpigotPackServer.STYLE_ACTIVITY,
                    SpigotPackServer.STATE_WARPING,
                    actIntensity
            );
            if (activityEntity == null || !activityEntity.isValid() || activityBoundsDirty) {
                destroyActivityBox();
                activityBoundsDirty = false;
                activityEntity = createBoxEntity(
                        world,
                        actMinX, actMinY, actMinZ,
                        (actMaxX - actMinX) + 1,
                        (actMaxY - actMinY) + 1,
                        (actMaxZ - actMinZ) + 1,
                        0.08f
                );
                activityEntity.setItemStack(buildShaderItem(actEncoded));
                lastActEncodedColor = actEncoded;
                syncViewers(world, activityEntity, activityViewers);
            } else {
                if (actEncoded != lastActEncodedColor) {
                    lastActEncodedColor = actEncoded;
                    activityEntity.setItemStack(buildShaderItem(actEncoded));
                }
                if (scanViewers) {
                    syncViewers(world, activityEntity, activityViewers);
                }
            }
        }
    }

    private void syncViewers(World world, ItemDisplay display, Set<UUID> current) {
        scratchShouldSee.clear();
        for (Player p : world.getPlayers()) {
            if (SpigotPackServer.hasPackLoaded(p.getUniqueId()) && viewBox.contains(p.getLocation())) {
                scratchShouldSee.add(p.getUniqueId());
            }
        }
        Iterator<UUID> it = current.iterator();
        while (it.hasNext()) {
            UUID id = it.next();
            if (!scratchShouldSee.contains(id)) {
                it.remove();
                Player p = Bukkit.getPlayer(id);
                if (p != null) {
                    p.hideEntity(plugin, display);
                }
            }
        }
        for (UUID id : scratchShouldSee) {
            if (current.add(id)) {
                Player p = Bukkit.getPlayer(id);
                if (p != null) {
                    p.showEntity(plugin, display);
                }
            }
        }
    }

    public void destroy() {
        destroyMainBox();
        destroyActivityBox();
    }

    private void destroyMainBox() {
        if (entity != null && entity.isValid()) {
            entity.remove();
        }
        entity = null;
        viewers.clear();
        lastEncodedColor = -1;
    }

    private void destroyActivityBox() {
        if (activityEntity != null && activityEntity.isValid()) {
            activityEntity.remove();
        }
        activityEntity = null;
        activityViewers.clear();
        lastActEncodedColor = -1;
        activityLingerTicks = 0;
    }

    private void ensureMainEntity(World world) {
        if (entity != null && entity.isValid()) {
            return;
        }
        viewers.clear();
        lastEncodedColor = -1;
        entity = createBoxEntity(
                world,
                box.minX(), box.minY(), box.minZ(),
                box.spanX(), box.spanY(), box.spanZ(),
                0.04f
        );
    }

    private ItemDisplay createBoxEntity(
            World world,
            int minX, int minY, int minZ,
            int spanX, int spanY, int spanZ,
            float inflate
    ) {
        Location loc = new Location(world, minX + spanX * 0.5, minY + spanY * 0.5, minZ + spanZ * 0.5);
        return world.spawn(loc, ItemDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setItemDisplayTransform(ItemDisplay.ItemDisplayTransform.NONE);
            d.setBrightness(SHADER_BRIGHTNESS);
            d.setTransformation(new Transformation(
                    new Vector3f(0.0f, 0.0f, 0.0f),
                    new Quaternionf(),
                    new Vector3f(spanX + inflate, spanY + inflate, spanZ + inflate),
                    new Quaternionf()
            ));
            d.setViewRange(8.0f);
            d.setDisplayWidth(0.0f);
            d.setDisplayHeight(0.0f);
            d.setShadowRadius(0.0f);
            d.setShadowStrength(0.0f);
        });
    }

    static ItemStack buildShaderItem(int encodedColor) {
        ItemStack stack = new ItemStack(Material.PAPER);
        ItemMeta meta = stack.getItemMeta();
        if (meta != null) {
            meta.setItemModel(MODEL_ID);
            CustomModelDataComponent cmd = meta.getCustomModelDataComponent();
            cmd.setColors(List.of(Color.fromRGB(encodedColor & 0xFFFFFF)));
            meta.setCustomModelDataComponent(cmd);
            stack.setItemMeta(meta);
        }
        return stack;
    }
}
