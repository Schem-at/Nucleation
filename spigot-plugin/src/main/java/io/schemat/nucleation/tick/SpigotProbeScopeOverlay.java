package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import net.md_5.bungee.api.ChatColor;
import org.bukkit.Bukkit;
import org.bukkit.Color;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.World;
import org.bukkit.entity.Display;
import org.bukkit.entity.ItemDisplay;
import org.bukkit.entity.Player;
import org.bukkit.entity.TextDisplay;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.meta.ItemMeta;
import org.bukkit.inventory.meta.components.CustomModelDataComponent;
import org.bukkit.util.Transformation;
import org.joml.Quaternionf;
import org.joml.Vector3f;

/**
 * Pure-Spigot non-persistent unlimited-channel multimeter &amp; 64-tick oscilloscope overlay.
 * Zero NMS, zero chunk NBT saved ({@code setPersistent(false)} + per-viewer visibility).
 */
final class SpigotProbeScopeOverlay {
    private static final NamespacedKey PIN_MODEL_ID = new NamespacedKey("nucleation", "region_field");
    private static final NamespacedKey SCOPE_MODEL_ID = new NamespacedKey("nucleation", "scope_lane");
    private static final Display.Brightness SHADER_BRIGHTNESS = new Display.Brightness(15, 13);
    private static final Display.Brightness FULL_BRIGHT = new Display.Brightness(15, 15);

    static final int PACKED_HEADER_LEN = 6;
    static final int PACKED_CHANNEL_META = 11;
    static final int PACKED_CHANNEL_STRIDE = PACKED_CHANNEL_META + SpigotPackServer.SCOPE_COLUMNS;

    private static final float LANE_WIDTH = 3.20f;
    private static final float LANE_HEIGHT = 0.44f;
    private static final float LANE_STEP = 0.50f;
    private static final double VIEW_DISTANCE_SQ = 112.0 * 112.0;

    static final int[] CHANNEL_RGB = {
            0x26EBFF, // 0 Cyan
            0xFF4DD1, // 1 Magenta
            0x52FF73, // 2 Lime
            0xFFB829, // 3 Amber
            0xFF6157, // 4 Coral
            0x6BADFF, // 5 Sky
            0xC26BFF, // 6 Violet
            0x3DFFC7, // 7 Mint
            0xFFEB52, // 8 Gold
            0xFF7AA8, // 9 Rose
            0x29C7C2, // 10 Teal
            0x8A8FFF, // 11 Indigo
            0xFF9E6B, // 12 Peach
            0xC2FF47, // 13 Chartreuse
            0xDBADFF, // 14 Lavender
            0xF2F7FF, // 15 White
    };

    static ChatColor channelChatColor(int channelId) {
        int rgb = CHANNEL_RGB[Math.floorMod(channelId - 1, CHANNEL_RGB.length)];
        return ChatColor.of(new java.awt.Color(rgb));
    }

    private static final class PinVisual {
        final int channelId;
        final int wx, wy, wz;
        final ItemDisplay pinBox;
        final TextDisplay badge;
        int lastPinColor = -1;
        int lastBadgeCur = Integer.MIN_VALUE;
        String lastBadgeLabel = null;

        PinVisual(int channelId, int wx, int wy, int wz, ItemDisplay pinBox, TextDisplay badge) {
            this.channelId = channelId;
            this.wx = wx;
            this.wy = wy;
            this.wz = wz;
            this.pinBox = pinBox;
            this.badge = badge;
        }
    }

    private static final class LaneVisual {
        final ItemDisplay ribbon;
        final TextDisplay readout;
        final int[] lastColors = new int[SpigotPackServer.SCOPE_COLUMNS];
        boolean colorsInitialized = false;
        int lastCur = Integer.MIN_VALUE, lastMin, lastMax, lastEdges, lastPeriod, lastPulse, lastDuty;
        String lastReadoutLabel = null;

        LaneVisual(ItemDisplay ribbon, TextDisplay readout) {
            this.ribbon = ribbon;
            this.readout = readout;
        }
    }

    private final NucleationSpigotPlugin plugin;
    private final IntBox regionBox;
    private final Map<Integer, String> labels = new LinkedHashMap<>();
    private final Map<Integer, PinVisual> pins = new LinkedHashMap<>();

    private boolean scopeVisible = false;
    private double scopeX, scopeY, scopeZ;
    private float scopeYaw = 0.0f;
    private TextDisplay scopeHeader = null;
    private String lastHeaderKey = null;
    private final Map<Integer, LaneVisual> lanes = new LinkedHashMap<>();
    private int lastLaneCount = -1;

    private final Set<UUID> shaderViewers = new HashSet<>();
    private final Set<UUID> textViewers = new HashSet<>();
    private final Set<UUID> scratchTextShouldSee = new HashSet<>();
    private final Set<UUID> scratchShaderShouldSee = new HashSet<>();
    private final Set<Integer> scratchActiveIds = new HashSet<>();
    private int tickCounter = 0;
    private int viewerProbeTick = 0;
    private boolean cachedHasNearbyPlayers = true;

    public boolean hasPotentialViewers(World world) {
        if (!textViewers.isEmpty() || !shaderViewers.isEmpty()) return true;
        viewerProbeTick++;
        if ((viewerProbeTick & 7) != 1) return cachedHasNearbyPlayers;
        List<Player> players = world.getPlayers();
        if (players.isEmpty()) {
            cachedHasNearbyPlayers = false;
            return false;
        }
        double rcx = regionBox.minX() + regionBox.spanX() * 0.5;
        double rcy = regionBox.minY() + regionBox.spanY() * 0.5;
        double rcz = regionBox.minZ() + regionBox.spanZ() * 0.5;
        for (int i = 0, n = players.size(); i < n; i++) {
            Location pl = players.get(i).getLocation();
            double dx = pl.getX() - rcx, dy = pl.getY() - rcy, dz = pl.getZ() - rcz;
            if ((dx * dx + dy * dy + dz * dz) <= VIEW_DISTANCE_SQ || regionBox.inflatedBy(64).contains(pl)) {
                cachedHasNearbyPlayers = true;
                return true;
            }
            if (scopeVisible) {
                double sx = pl.getX() - scopeX, sy = pl.getY() - scopeY, sz = pl.getZ() - scopeZ;
                if ((sx * sx + sy * sy + sz * sz) <= VIEW_DISTANCE_SQ) {
                    cachedHasNearbyPlayers = true;
                    return true;
                }
            }
        }
        cachedHasNearbyPlayers = false;
        return false;
    }

    SpigotProbeScopeOverlay(NucleationSpigotPlugin plugin, IntBox regionBox) {
        this.plugin = plugin;
        this.regionBox = regionBox;
    }

    public void setLabel(int channelId, String label) {
        if (label != null && !label.isBlank()) {
            labels.put(channelId, label);
        }
    }

    public String getLabel(int channelId) {
        return labels.getOrDefault(channelId, "CH" + channelId);
    }

    public void removeLabel(int channelId) {
        labels.remove(channelId);
    }

    public void clearLabels() {
        labels.clear();
    }

    public boolean isScopeVisible() {
        return scopeVisible;
    }

    public double getScopeX() { return scopeX; }
    public double getScopeY() { return scopeY; }
    public double getScopeZ() { return scopeZ; }
    public float getScopeYaw() { return scopeYaw; }

    public int findChannelAt(int wx, int wy, int wz) {
        for (PinVisual pin : pins.values()) {
            if (pin.wx == wx && pin.wy == wy && pin.wz == wz) {
                return pin.channelId;
            }
        }
        return -1;
    }

    public record SavedProbe(int x, int y, int z, String label) {}

    public List<SavedProbe> exportSavedProbes() {
        List<SavedProbe> out = new ArrayList<>(pins.size());
        for (PinVisual pin : pins.values()) {
            out.add(new SavedProbe(pin.wx, pin.wy, pin.wz, labels.getOrDefault(pin.channelId, "")));
        }
        return out;
    }

    public void placeScope(double x, double y, double z, float yaw) {
        destroyScopeEntities();
        this.scopeX = x;
        this.scopeY = y;
        this.scopeZ = z;
        this.scopeYaw = yaw;
        this.scopeVisible = true;
        this.lastHeaderKey = null;
        this.lastLaneCount = -1;
    }

    public void hideScope() {
        this.scopeVisible = false;
        destroyScopeEntities();
    }

    public void destroy() {
        destroyScopeEntities();
        destroyAllPins();
        shaderViewers.clear();
        textViewers.clear();
    }

    public void tick(World world, int[] packed, String regionName) {
        tickCounter++;
        int count = (world != null && packed != null && packed.length >= PACKED_HEADER_LEN) ? packed[0] : 0;
        if (count <= 0) {
            if (!pins.isEmpty() || !lanes.isEmpty() || scopeHeader != null) {
                destroy();
            }
            return;
        }

        int triggerChannel = packed[1];
        int triggerCol = packed[2];
        int trigFlags = packed[3];
        boolean armed = (trigFlags & 1) != 0;
        boolean single = (trigFlags & 2) != 0;
        boolean frozen = (trigFlags & 4) != 0;

        scratchActiveIds.clear();
        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) {
                break;
            }
            scratchActiveIds.add(packed[base]);
        }

        Iterator<Map.Entry<Integer, PinVisual>> pinIt = pins.entrySet().iterator();
        while (pinIt.hasNext()) {
            Map.Entry<Integer, PinVisual> e = pinIt.next();
            if (!scratchActiveIds.contains(e.getKey())) {
                safeRemove(e.getValue().pinBox);
                safeRemove(e.getValue().badge);
                pinIt.remove();
            }
        }
        Iterator<Map.Entry<Integer, LaneVisual>> laneIt = lanes.entrySet().iterator();
        while (laneIt.hasNext()) {
            Map.Entry<Integer, LaneVisual> e = laneIt.next();
            if (!scratchActiveIds.contains(e.getKey())) {
                safeRemove(e.getValue().ribbon);
                safeRemove(e.getValue().readout);
                laneIt.remove();
            }
        }

        if (scopeVisible && count != lastLaneCount) {
            destroyScopeEntities();
            lastLaneCount = count;
        }

        // Update viewer sets every 4 ticks or when empty.
        boolean rescan = (tickCounter & 3) == 1 || textViewers.isEmpty();
        if (rescan) {
            scratchTextShouldSee.clear();
            scratchShaderShouldSee.clear();
            double rcx = regionBox.minX() + regionBox.spanX() * 0.5;
            double rcy = regionBox.minY() + regionBox.spanY() * 0.5;
            double rcz = regionBox.minZ() + regionBox.spanZ() * 0.5;
            for (Player p : world.getPlayers()) {
                Location pl = p.getLocation();
                double dx = pl.getX() - rcx, dy = pl.getY() - rcy, dz = pl.getZ() - rcz;
                boolean nearRegion = (dx * dx + dy * dy + dz * dz) <= VIEW_DISTANCE_SQ
                        || regionBox.inflatedBy(64).contains(pl);
                boolean nearScope = false;
                if (scopeVisible) {
                    double sx = pl.getX() - scopeX, sy = pl.getY() - scopeY, sz = pl.getZ() - scopeZ;
                    nearScope = (sx * sx + sy * sy + sz * sz) <= VIEW_DISTANCE_SQ;
                }
                if (nearRegion || nearScope) {
                    UUID id = p.getUniqueId();
                    scratchTextShouldSee.add(id);
                    if (SpigotPackServer.isReady() && SpigotPackServer.hasPackLoaded(id)) {
                        scratchShaderShouldSee.add(id);
                    }
                }
            }
            syncViewerSet(textViewers, scratchTextShouldSee, false);
            syncViewerSet(shaderViewers, scratchShaderShouldSee, true);
        }

        // Scope header.
        if (scopeVisible) {
            if (scopeHeader == null || !scopeHeader.isValid()) {
                scopeHeader = createScopeHeader(world, count);
                showToSet(scopeHeader, textViewers);
                lastHeaderKey = null;
            }
            String trigDesc = triggerChannel == 0
                    ? "Free"
                    : "CH" + triggerChannel + (frozen ? " [FROZEN]" : (armed ? (single ? " [SINGLE]" : " [ARMED]") : " [HOLD]"));
            String headerKey = regionName + "|" + count + "|" + trigDesc;
            if (!headerKey.equals(lastHeaderKey)) {
                lastHeaderKey = headerKey;
                ChatColor tc = frozen ? ChatColor.YELLOW : (triggerChannel != 0 ? ChatColor.GREEN : ChatColor.AQUA);
                scopeHeader.setText(ChatColor.AQUA + "" + ChatColor.BOLD + "⚡ "
                        + ChatColor.WHITE + ChatColor.BOLD + regionName
                        + ChatColor.GRAY + "  •  64t Scope (" + count + " ch)  •  Trigger: "
                        + tc + ChatColor.BOLD + trigDesc);
            }
        }

        int ox = regionBox.minX();
        int oy = regionBox.minY();
        int oz = regionBox.minZ();

        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) {
                break;
            }
            int chId = packed[base];
            int wx = ox + packed[base + 1];
            int wy = oy + packed[base + 2];
            int wz = oz + packed[base + 3];
            int cur = packed[base + 4];
            int minV = packed[base + 5];
            int maxV = packed[base + 6];
            int risingEdges = packed[base + 7];
            int lastPeriod = packed[base + 8];
            int lastPulse = packed[base + 9];
            int dutyX10 = packed[base + 10];
            int colorId = Math.floorMod(chId - 1, 16);
            String label = labels.getOrDefault(chId, "");

            PinVisual pin = pins.get(chId);
            if (pin == null || !pin.pinBox.isValid() || !pin.badge.isValid()) {
                if (pin != null) {
                    safeRemove(pin.pinBox);
                    safeRemove(pin.badge);
                }
                ItemDisplay boxEnt = createPinBoxEntity(world, wx, wy, wz);
                TextDisplay badgeEnt = createPinBadgeEntity(world, wx, wy, wz);
                pin = new PinVisual(chId, wx, wy, wz, boxEnt, badgeEnt);
                pins.put(chId, pin);
                showToSet(boxEnt, shaderViewers);
                showToSet(badgeEnt, textViewers);
            }

            int pinColor = SpigotPackServer.encodeProbePin(colorId, cur);
            if (pinColor != pin.lastPinColor) {
                pin.lastPinColor = pinColor;
                pin.pinBox.setItemStack(SpigotShaderOverlay.buildShaderItem(pinColor));
            }

            if (cur != pin.lastBadgeCur || !label.equals(pin.lastBadgeLabel)) {
                pin.lastBadgeCur = cur;
                pin.lastBadgeLabel = label;
                String lblPart = (!label.isEmpty() && !label.equalsIgnoreCase("CH" + chId))
                        ? ChatColor.GRAY + " " + label : "";
                ChatColor valCol = cur > 0 ? ChatColor.WHITE : ChatColor.DARK_GRAY;
                pin.badge.setText(channelChatColor(chId) + "" + ChatColor.BOLD + "● CH" + chId
                        + lblPart + " " + valCol + ChatColor.BOLD + cur);
            }

            if (scopeVisible) {
                LaneVisual lane = lanes.get(chId);
                if (lane == null || !lane.ribbon.isValid() || !lane.readout.isValid()) {
                    if (lane != null) {
                        safeRemove(lane.ribbon);
                        safeRemove(lane.readout);
                    }
                    ItemDisplay rib = createScopeRibbonEntity(world, i, count);
                    TextDisplay rdt = createScopeReadoutEntity(world, i, count);
                    lane = new LaneVisual(rib, rdt);
                    lanes.put(chId, lane);
                    showToSet(rib, shaderViewers);
                    showToSet(rdt, textViewers);
                }

                int sampleBase = base + PACKED_CHANNEL_META;
                boolean waveChanged = !lane.colorsInitialized;
                int prevVal = packed[sampleBase];
                for (int col = 0; col < SpigotPackServer.SCOPE_COLUMNS; col++) {
                    int v = packed[sampleBase + col];
                    int flags = ((col == triggerCol) ? 1 : 0)
                            | (((col & 3) == 0) ? 2 : 0)
                            | (frozen ? 4 : 0);
                    int enc = SpigotPackServer.encodeScopeSlice(v, prevVal, colorId, flags);
                    if (lane.lastColors[col] != enc) {
                        lane.lastColors[col] = enc;
                        waveChanged = true;
                    }
                    prevVal = v;
                }
                if (waveChanged) {
                    lane.colorsInitialized = true;
                    lane.ribbon.setItemStack(buildScopeItem(lane.lastColors));
                }

                if (cur != lane.lastCur || minV != lane.lastMin || maxV != lane.lastMax
                        || risingEdges != lane.lastEdges || lastPeriod != lane.lastPeriod
                        || lastPulse != lane.lastPulse || dutyX10 != lane.lastDuty
                        || !label.equals(lane.lastReadoutLabel)) {
                    lane.lastCur = cur;
                    lane.lastMin = minV;
                    lane.lastMax = maxV;
                    lane.lastEdges = risingEdges;
                    lane.lastPeriod = lastPeriod;
                    lane.lastPulse = lastPulse;
                    lane.lastDuty = dutyX10;
                    lane.lastReadoutLabel = label;
                    lane.readout.setText(formatLaneReadout(
                            chId, label, cur, minV, maxV, risingEdges, lastPeriod, lastPulse, dutyX10));
                }
            }
        }
    }

    private static String formatLaneReadout(
            int chId, String label, int cur, int minV, int maxV,
            int risingEdges, int lastPeriod, int lastPulse, int dutyX10
    ) {
        String shortLabel = (label == null || label.isBlank()) ? ""
                : " " + (label.length() <= 12 ? label : label.substring(0, 11) + "…");
        ChatColor valCol = cur > 0 ? ChatColor.WHITE : ChatColor.DARK_GRAY;
        String line1 = channelChatColor(chId) + "" + ChatColor.BOLD + "CH" + chId + shortLabel
                + "  " + valCol + ChatColor.BOLD + String.format(Locale.ROOT, "%2d", cur);
        String metrics;
        if (lastPeriod > 0) {
            metrics = String.format(Locale.ROOT, "%.1fHz · pw %dt · %.0f%%",
                    20.0 / lastPeriod, lastPulse, dutyX10 / 10.0);
        } else if (risingEdges > 0) {
            metrics = String.format(Locale.ROOT, "pw %dt · %d↑ · %.0f%%",
                    lastPulse, risingEdges, dutyX10 / 10.0);
        } else {
            metrics = String.format(Locale.ROOT, "DC %d..%d", minV, maxV);
        }
        return line1 + "\n" + ChatColor.GRAY + metrics;
    }

    private double laneCenterY(int laneIndex, int totalLanes) {
        int rowFromBottom = (totalLanes - 1) - laneIndex;
        return scopeY - 0.35 + rowFromBottom * LANE_STEP;
    }

    private ItemDisplay createPinBoxEntity(World world, int wx, int wy, int wz) {
        return world.spawn(new Location(world, wx + 0.5, wy + 0.5, wz + 0.5), ItemDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setItemDisplayTransform(ItemDisplay.ItemDisplayTransform.NONE);
            d.setBrightness(SHADER_BRIGHTNESS);
            d.setTransformation(new Transformation(
                    new Vector3f(0f, 0f, 0f),
                    new Quaternionf(),
                    new Vector3f(1.045f, 1.045f, 1.045f),
                    new Quaternionf()
            ));
            d.setViewRange(6.0f);
            d.setShadowRadius(0.0f);
        });
    }

    private TextDisplay createPinBadgeEntity(World world, int wx, int wy, int wz) {
        return world.spawn(new Location(world, wx + 0.5, wy + 1.18, wz + 0.5), TextDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setBillboard(Display.Billboard.CENTER);
            d.setBrightness(FULL_BRIGHT);
            d.setBackgroundColor(Color.fromARGB(0xB8, 0x08, 0x10, 0x18));
            d.setShadowed(true);
            d.setSeeThrough(true);
            d.setLineWidth(160);
            d.setTransformation(new Transformation(
                    new Vector3f(0f, 0f, 0f),
                    new Quaternionf(),
                    new Vector3f(0.45f, 0.45f, 0.45f),
                    new Quaternionf()
            ));
            d.setViewRange(4.0f);
        });
    }

    private TextDisplay createScopeHeader(World world, int totalLanes) {
        double topY = scopeY - 0.35 + (totalLanes - 1) * LANE_STEP + LANE_HEIGHT * 0.5 + 0.16;
        Quaternionf textRot = new Quaternionf().rotationY((float) Math.toRadians(180.0 - scopeYaw));
        return world.spawn(new Location(world, scopeX, topY, scopeZ), TextDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setBillboard(Display.Billboard.FIXED);
            d.setBrightness(FULL_BRIGHT);
            d.setBackgroundColor(Color.fromARGB(0xD8, 0x05, 0x0A, 0x12));
            d.setShadowed(true);
            d.setLineWidth(380);
            d.setTransformation(new Transformation(
                    new Vector3f(0f, 0f, 0f), textRot, new Vector3f(0.55f, 0.55f, 0.55f), new Quaternionf()
            ));
            d.setViewRange(6.0f);
        });
    }

    private ItemDisplay createScopeRibbonEntity(World world, int laneIndex, int totalLanes) {
        Quaternionf itemRot = new Quaternionf().rotationY((float) Math.toRadians(-scopeYaw));
        return world.spawn(new Location(world, scopeX, laneCenterY(laneIndex, totalLanes), scopeZ), ItemDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setItemDisplayTransform(ItemDisplay.ItemDisplayTransform.NONE);
            d.setBrightness(SHADER_BRIGHTNESS);
            d.setTransformation(new Transformation(
                    new Vector3f(0f, 0f, 0f), itemRot, new Vector3f(LANE_WIDTH, LANE_HEIGHT, 1.0f), new Quaternionf()
            ));
            d.setViewRange(6.0f);
            d.setShadowRadius(0.0f);
        });
    }

    private TextDisplay createScopeReadoutEntity(World world, int laneIndex, int totalLanes) {
        double angleRad = Math.toRadians(180.0 - scopeYaw);
        double rightX = Math.cos(angleRad);
        double rightZ = -Math.sin(angleRad);
        double leftOffset = -(LANE_WIDTH * 0.5 + 1.05);
        Location loc = new Location(
                world,
                scopeX + rightX * leftOffset,
                laneCenterY(laneIndex, totalLanes) - 0.14,
                scopeZ + rightZ * leftOffset
        );
        Quaternionf textRot = new Quaternionf().rotationY((float) angleRad);
        return world.spawn(loc, TextDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setBillboard(Display.Billboard.FIXED);
            d.setBrightness(FULL_BRIGHT);
            d.setBackgroundColor(Color.fromARGB(0xD8, 0x06, 0x0B, 0x12));
            d.setShadowed(true);
            d.setAlignment(TextDisplay.TextAlignment.RIGHT);
            d.setLineWidth(170);
            d.setTransformation(new Transformation(
                    new Vector3f(0f, 0f, 0f), textRot, new Vector3f(0.45f, 0.45f, 0.45f), new Quaternionf()
            ));
            d.setViewRange(6.0f);
        });
    }

    private static ItemStack buildScopeItem(int[] sliceColors) {
        ItemStack stack = new ItemStack(Material.PAPER);
        ItemMeta meta = stack.getItemMeta();
        if (meta != null) {
            meta.setItemModel(SCOPE_MODEL_ID);
            CustomModelDataComponent cmd = meta.getCustomModelDataComponent();
            List<Color> colors = new ArrayList<>(sliceColors.length);
            for (int c : sliceColors) {
                colors.add(Color.fromRGB(c & 0xFFFFFF));
            }
            cmd.setColors(colors);
            meta.setCustomModelDataComponent(cmd);
            stack.setItemMeta(meta);
        }
        return stack;
    }

    private void syncViewerSet(Set<UUID> current, Set<UUID> shouldSee, boolean shaderOnly) {
        Iterator<UUID> it = current.iterator();
        while (it.hasNext()) {
            UUID id = it.next();
            if (!shouldSee.contains(id)) {
                it.remove();
                Player p = Bukkit.getPlayer(id);
                if (p != null) {
                    hideAllFrom(p, shaderOnly);
                }
            }
        }
        for (UUID id : shouldSee) {
            if (current.add(id)) {
                Player p = Bukkit.getPlayer(id);
                if (p != null) {
                    showAllTo(p, shaderOnly);
                }
            }
        }
    }

    private void showToSet(Display entity, Set<UUID> viewers) {
        for (UUID id : viewers) {
            Player p = Bukkit.getPlayer(id);
            if (p != null) {
                p.showEntity(plugin, entity);
            }
        }
    }

    private void showAllTo(Player p, boolean shaderOnly) {
        if (shaderOnly) {
            for (PinVisual pin : pins.values()) {
                if (pin.pinBox.isValid()) p.showEntity(plugin, pin.pinBox);
            }
            for (LaneVisual lane : lanes.values()) {
                if (lane.ribbon.isValid()) p.showEntity(plugin, lane.ribbon);
            }
        } else {
            for (PinVisual pin : pins.values()) {
                if (pin.badge.isValid()) p.showEntity(plugin, pin.badge);
            }
            if (scopeHeader != null && scopeHeader.isValid()) {
                p.showEntity(plugin, scopeHeader);
            }
            for (LaneVisual lane : lanes.values()) {
                if (lane.readout.isValid()) p.showEntity(plugin, lane.readout);
            }
        }
    }

    private void hideAllFrom(Player p, boolean shaderOnly) {
        if (shaderOnly) {
            for (PinVisual pin : pins.values()) {
                if (pin.pinBox.isValid()) p.hideEntity(plugin, pin.pinBox);
            }
            for (LaneVisual lane : lanes.values()) {
                if (lane.ribbon.isValid()) p.hideEntity(plugin, lane.ribbon);
            }
        } else {
            for (PinVisual pin : pins.values()) {
                if (pin.badge.isValid()) p.hideEntity(plugin, pin.badge);
            }
            if (scopeHeader != null && scopeHeader.isValid()) {
                p.hideEntity(plugin, scopeHeader);
            }
            for (LaneVisual lane : lanes.values()) {
                if (lane.readout.isValid()) p.hideEntity(plugin, lane.readout);
            }
        }
    }

    private void destroyScopeEntities() {
        safeRemove(scopeHeader);
        scopeHeader = null;
        for (LaneVisual lane : lanes.values()) {
            safeRemove(lane.ribbon);
            safeRemove(lane.readout);
        }
        lanes.clear();
        lastHeaderKey = null;
        lastLaneCount = -1;
    }

    private void destroyAllPins() {
        for (PinVisual pin : pins.values()) {
            safeRemove(pin.pinBox);
            safeRemove(pin.badge);
        }
        pins.clear();
    }

    private static void safeRemove(Display d) {
        if (d != null && d.isValid()) {
            d.remove();
        }
    }
}
