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
    private static final Quaternionf IDENTITY_ROT = new Quaternionf();
    private static final Vector3f VOXEL_SCALE = new Vector3f(1.055f, 1.055f, 1.055f);
    private static final Transformation HIDDEN_VOXEL_TRANSFORM = new Transformation(
            new Vector3f(0.0f, 0.0f, 0.0f),
            IDENTITY_ROT,
            new Vector3f(0.0f, 0.0f, 0.0f),
            IDENTITY_ROT
    );
    static final int MAX_ACTIVITY_VOXELS = 64;

    private final NucleationSpigotPlugin plugin;
    private final IntBox box;
    private final IntBox viewBox;
    private final float centerX;
    private final float centerY;
    private final float centerZ;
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

    // Pooled, capped 3D glowing voxel markers for STYLE_WAVEFRONT and STYLE_HEATMAP.
    private final ItemDisplay[] voxelPool = new ItemDisplay[MAX_ACTIVITY_VOXELS];
    private final int[] voxelLastX = new int[MAX_ACTIVITY_VOXELS];
    private final int[] voxelLastY = new int[MAX_ACTIVITY_VOXELS];
    private final int[] voxelLastZ = new int[MAX_ACTIVITY_VOXELS];
    private final int[] voxelLastColor = new int[MAX_ACTIVITY_VOXELS];
    private final boolean[] voxelVisible = new boolean[MAX_ACTIVITY_VOXELS];
    private int voxelPoolSize = 0;
    private final Set<UUID> voxelViewers = new HashSet<>();
    private int voxelViewerProbeTick = 0;
    private boolean cachedHasVoxelViewers = false;

    SpigotShaderOverlay(NucleationSpigotPlugin plugin, IntBox box) {
        this.plugin = plugin;
        this.box = box;
        this.viewBox = box.inflatedBy(160);
        this.centerX = box.minX() + box.spanX() * 0.5f;
        this.centerY = box.minY() + box.spanY() * 0.5f;
        this.centerZ = box.minZ() + box.spanZ() * 0.5f;
    }

    public int getStyle() {
        return style;
    }

    public boolean isVoxelOverlayActive() {
        return style == SpigotPackServer.STYLE_WAVEFRONT
                || style == SpigotPackServer.STYLE_HEATMAP;
    }

    public int getActivityMode() {
        return style == SpigotPackServer.STYLE_HEATMAP
                ? SpigotPackServer.VOXEL_MODE_HEATMAP
                : SpigotPackServer.VOXEL_MODE_WAVEFRONT;
    }

    public String getStyleName() {
        return switch (style) {
            case SpigotPackServer.STYLE_FIELD -> "field";
            case SpigotPackServer.STYLE_FRAME -> "frame";
            case SpigotPackServer.STYLE_GRID -> "grid";
            case SpigotPackServer.STYLE_CORNERS -> "corners";
            case SpigotPackServer.STYLE_WAVEFRONT -> "wavefront";
            case SpigotPackServer.STYLE_HEATMAP -> "heatmap";
            case SpigotPackServer.STYLE_OPTICS -> "optics";
            case SpigotPackServer.STYLE_PLASMA -> "plasma";
            case SpigotPackServer.STYLE_CRYSTAL -> "crystal";
            case SpigotPackServer.STYLE_SINGULARITY -> "singularity";
            case SpigotPackServer.STYLE_MANDELBULB -> "mandelbulb";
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
        if (!isVoxelOverlayActive()) {
            destroyVoxelPool();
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

    public void tick(World world, int tier, boolean warping, boolean paused, boolean slowMo, boolean breakpointHit) {
        tickCounter++;
        int ripple = editRippleTicks;
        if (editRippleTicks > 0) {
            editRippleTicks--;
        }
        if (world == null || !SpigotPackServer.isReady()) {
            if (entity != null || activityEntity != null || voxelPoolSize > 0) {
                destroy();
            }
            return;
        }

        int intensity = ripple > 0 ? Math.min(10, ripple + 4) : 0;
        int stateCode;
        if (breakpointHit) {
            stateCode = SpigotPackServer.STATE_BREAKPOINT_HIT;
        } else if (paused) {
            stateCode = SpigotPackServer.STATE_PAUSED;
        } else if (warping) {
            stateCode = SpigotPackServer.STATE_WARPING;
        } else if (slowMo) {
            stateCode = SpigotPackServer.STATE_SLOWMO;
        } else {
            stateCode = tier;
        }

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
                    entity.setItemStack(buildBoxShaderItem(style, stateCode, intensity,
                            box.spanX(), box.spanY(), box.spanZ()));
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

    public boolean hasPotentialVoxelViewers(World world) {
        if (!isVoxelOverlayActive() || world == null || !SpigotPackServer.isReady()) {
            return false;
        }
        if (!voxelViewers.isEmpty()) {
            return true;
        }
        voxelViewerProbeTick++;
        if ((voxelViewerProbeTick & 7) != 1) {
            return cachedHasVoxelViewers;
        }
        for (Player p : world.getPlayers()) {
            if (SpigotPackServer.hasPackLoaded(p.getUniqueId()) && viewBox.contains(p.getLocation())) {
                cachedHasVoxelViewers = true;
                return true;
            }
        }
        cachedHasVoxelViewers = false;
        return false;
    }

    public void updateActivityVoxels(World world, int[] packedVoxels) {
        if (!isVoxelOverlayActive() || world == null || !SpigotPackServer.isReady()) {
            if (voxelPoolSize > 0 || !voxelViewers.isEmpty()) {
                destroyVoxelPool();
            }
            return;
        }

        boolean scanViewers = (tickCounter & 3) == 1 || voxelViewers.isEmpty();
        if (scanViewers) {
            scratchShouldSee.clear();
            for (Player p : world.getPlayers()) {
                if (SpigotPackServer.hasPackLoaded(p.getUniqueId()) && viewBox.contains(p.getLocation())) {
                    scratchShouldSee.add(p.getUniqueId());
                }
            }
            Iterator<UUID> it = voxelViewers.iterator();
            while (it.hasNext()) {
                UUID id = it.next();
                if (!scratchShouldSee.contains(id)) {
                    it.remove();
                    Player p = Bukkit.getPlayer(id);
                    if (p != null) {
                        for (int i = 0; i < voxelPoolSize; i++) {
                            if (voxelPool[i] != null && voxelPool[i].isValid()) {
                                p.hideEntity(plugin, voxelPool[i]);
                            }
                        }
                    }
                }
            }
            for (UUID id : scratchShouldSee) {
                if (voxelViewers.add(id)) {
                    Player p = Bukkit.getPlayer(id);
                    if (p != null) {
                        for (int i = 0; i < voxelPoolSize; i++) {
                            if (voxelPool[i] != null && voxelPool[i].isValid()) {
                                p.showEntity(plugin, voxelPool[i]);
                            }
                        }
                    }
                }
            }
        }

        if (voxelViewers.isEmpty()) {
            return;
        }

        int mode = getActivityMode();
        int count = packedVoxels != null ? Math.min(MAX_ACTIVITY_VOXELS, packedVoxels.length / 4) : 0;

        for (int i = 0; i < count; i++) {
            int lx = packedVoxels[i * 4];
            int ly = packedVoxels[i * 4 + 1];
            int lz = packedVoxels[i * 4 + 2];
            int intensity = packedVoxels[i * 4 + 3];
            int encoded = SpigotPackServer.encodeActivityVoxel(mode, intensity);

            if (i >= voxelPoolSize || voxelPool[i] == null || !voxelPool[i].isValid()) {
                voxelPool[i] = createVoxelEntity(world);
                if (i >= voxelPoolSize) {
                    voxelPoolSize = i + 1;
                }
                voxelVisible[i] = false;
                voxelLastColor[i] = -1;
                for (UUID id : voxelViewers) {
                    Player p = Bukkit.getPlayer(id);
                    if (p != null) {
                        p.showEntity(plugin, voxelPool[i]);
                    }
                }
            }
            ItemDisplay d = voxelPool[i];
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
            }
            if (!voxelVisible[i] || encoded != voxelLastColor[i]) {
                voxelLastColor[i] = encoded;
                d.setItemStack(buildShaderItem(encoded));
            }
            voxelVisible[i] = true;
        }

        for (int i = count; i < voxelPoolSize; i++) {
            if (voxelVisible[i]) {
                voxelVisible[i] = false;
                voxelLastColor[i] = -1;
                ItemDisplay d = voxelPool[i];
                if (d != null && d.isValid()) {
                    d.setItemStack(new ItemStack(Material.AIR));
                    d.setTransformation(HIDDEN_VOXEL_TRANSFORM);
                }
            }
        }
    }

    private ItemDisplay createVoxelEntity(World world) {
        Location loc = new Location(world, centerX, centerY, centerZ);
        return world.spawn(loc, ItemDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setItemDisplayTransform(ItemDisplay.ItemDisplayTransform.NONE);
            d.setBrightness(SHADER_BRIGHTNESS);
            d.setTransformation(HIDDEN_VOXEL_TRANSFORM);
            d.setViewRange(8.0f);
            d.setDisplayWidth(0.0f);
            d.setDisplayHeight(0.0f);
            d.setShadowRadius(0.0f);
            d.setShadowStrength(0.0f);
        });
    }

    private void destroyVoxelPool() {
        for (int i = 0; i < voxelPoolSize; i++) {
            if (voxelPool[i] != null && voxelPool[i].isValid()) {
                voxelPool[i].remove();
            }
            voxelPool[i] = null;
            voxelVisible[i] = false;
            voxelLastColor[i] = -1;
        }
        voxelPoolSize = 0;
        voxelViewers.clear();
        cachedHasVoxelViewers = false;
    }

    public void destroy() {
        destroyMainBox();
        destroyActivityBox();
        destroyVoxelPool();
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
                0.016f
        );
    }

    private ItemDisplay createBoxEntity(
            World world,
            int minX, int minY, int minZ,
            int spanX, int spanY, int spanZ,
            float inflate
    ) {
        Location loc = new Location(world, minX + spanX * 0.5, minY + spanY * 0.5 + 0.003, minZ + spanZ * 0.5);
        return world.spawn(loc, ItemDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setItemDisplayTransform(ItemDisplay.ItemDisplayTransform.NONE);
            d.setBrightness(SHADER_BRIGHTNESS);
            d.setTransformation(new Transformation(
                    new Vector3f(0.0f, 0.0f, 0.0f),
                    new Quaternionf(),
                    new Vector3f(spanX + inflate, spanY + (inflate < 0.0f ? -0.010f : 0.002f), spanZ + inflate),
                    new Quaternionf()
            ));
            d.setViewRange(8.0f);
            d.setDisplayWidth(0.0f);
            d.setDisplayHeight(0.0f);
            d.setShadowRadius(0.0f);
            d.setShadowStrength(0.0f);
        });
    }

    static ItemStack buildBoxShaderItem(int style, int state, int boost, int spanX, int spanY, int spanZ) {
        if (!SpigotCompat.SHADER_ITEMS) {
            return new ItemStack(Material.AIR);
        }
        ItemStack stack = new ItemStack(Material.PAPER);
        ItemMeta meta = stack.getItemMeta();
        if (meta != null) {
            meta.setItemModel(MODEL_ID);
            CustomModelDataComponent cmd = meta.getCustomModelDataComponent();
            List<Integer> raw = NucleationShaderSource.encodeBoxColors(style, state, boost, spanX, spanY, spanZ);
            java.util.List<Color> colors = new java.util.ArrayList<>(raw.size());
            for (int rgb : raw) {
                colors.add(Color.fromRGB(rgb & 0xFFFFFF));
            }
            cmd.setColors(colors);
            meta.setCustomModelDataComponent(cmd);
            stack.setItemMeta(meta);
        }
        return stack;
    }

    static ItemStack buildShaderItem(int encodedColor) {
        if (!SpigotCompat.SHADER_ITEMS) {
            return new ItemStack(Material.AIR);
        }
        ItemStack stack = new ItemStack(Material.PAPER);
        ItemMeta meta = stack.getItemMeta();
        if (meta != null) {
            meta.setItemModel(MODEL_ID);
            CustomModelDataComponent cmd = meta.getCustomModelDataComponent();
            Color c = Color.fromRGB(encodedColor & 0xFFFFFF);
            cmd.setColors(List.of(c, c, c));
            meta.setCustomModelDataComponent(cmd);
            stack.setItemMeta(meta);
        }
        return stack;
    }
}
