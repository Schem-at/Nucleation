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
import org.bukkit.World;
import org.bukkit.entity.Display;
import org.bukkit.entity.ItemDisplay;
import org.bukkit.entity.Player;
import org.bukkit.entity.TextDisplay;
import org.bukkit.util.Transformation;
import org.joml.Quaternionf;
import org.joml.Vector3f;

/**
 * Pure-Bukkit unlimited-channel probe pins &amp; unified billboard 64-tick Logic Analyzer
 * overlay for Spigot/Paper.
 *
 * <p>All spawned display entities are marked {@code setPersistent(false)} and
 * {@code setVisibleByDefault(false)} so zero entities ever save to chunk NBT.
 */
final class SpigotProbeScopeOverlay {
    static final int PACKED_HEADER_LEN = 6;
    static final int PACKED_CHANNEL_META = 11;
    static final int PACKED_CHANNEL_STRIDE = PACKED_CHANNEL_META + SpigotPackServer.SCOPE_COLUMNS;
    private static final double VIEW_DISTANCE_SQ = 112.0 * 112.0;
    private static final String SPARKS = "▁▂▃▄▅▆▇█";

    static final int[] CHANNEL_RGB = {
            0x26EBFF, 0xFF4DD1, 0x52FF73, 0xFFB829,
            0xFF6157, 0x6BADFF, 0xC26BFF, 0x3DFFC7,
            0xFFEB52, 0xFF7AA8, 0x29C7C2, 0x8A8FFF,
            0xFF9E6B, 0xC2FF47, 0xDBADFF, 0xF2F7FF
    };

    static int channelColorRgb(int channelId) {
        return CHANNEL_RGB[Math.floorMod(channelId - 1, CHANNEL_RGB.length)];
    }

    static ChatColor channelChatColor(int channelId) {
        return ChatColor.of(new java.awt.Color(channelColorRgb(channelId)));
    }

    static int findRisingEdgeCol(int[] packed, int sampleBase, int minCol) {
        int cols = SpigotPackServer.SCOPE_COLUMNS;
        int earliest = -1;
        for (int c = 1; c < cols; c++) {
            if (packed[sampleBase + c - 1] == 0 && packed[sampleBase + c] > 0) {
                if (earliest < 0) earliest = c;
                if (minCol < 0 || c >= minCol) return c;
            }
        }
        return earliest;
    }

    private static final class PinVisual {
        final int channelId;
        final int wx, wy, wz;
        final ItemDisplay pinBox;
        final TextDisplay badge;
        int lastPinColor = -1;
        int lastBadgeCur = Integer.MIN_VALUE;
        String lastBadgeLabel = null;

        PinVisual(int chId, int wx, int wy, int wz, ItemDisplay pinBox, TextDisplay badge) {
            this.channelId = chId;
            this.wx = wx;
            this.wy = wy;
            this.wz = wz;
            this.pinBox = pinBox;
            this.badge = badge;
        }
    }

    private final NucleationSpigotPlugin plugin;
    private final IntBox regionBox;
    private final Map<Integer, String> labels = new LinkedHashMap<>();
    private final Map<Integer, PinVisual> pins = new LinkedHashMap<>();

    private boolean scopeVisible = false;
    private double scopeX, scopeY, scopeZ;
    private float scopeYaw = 0.0f;
    private TextDisplay scopePanel = null;
    private long lastPanelHash = Long.MIN_VALUE;

    private final Set<UUID> shaderViewers = new HashSet<>();
    private final Set<UUID> textViewers = new HashSet<>();
    private final Set<UUID> scratchTextShouldSee = new HashSet<>();
    private final Set<UUID> scratchShaderShouldSee = new HashSet<>();
    private final Set<Integer> scratchActiveIds = new HashSet<>();
    private int tickCounter = 0;
    private int viewerProbeTick = 0;
    private boolean cachedHasNearbyPlayers = true;

    SpigotProbeScopeOverlay(NucleationSpigotPlugin plugin, IntBox regionBox) {
        this.plugin = plugin;
        this.regionBox = regionBox;
    }

    public boolean hasPotentialViewers(World world) {
        if (!textViewers.isEmpty() || !shaderViewers.isEmpty()) {
            return true;
        }
        viewerProbeTick++;
        if ((viewerProbeTick & 7) != 1) {
            return cachedHasNearbyPlayers;
        }
        if (world == null) {
            cachedHasNearbyPlayers = false;
            return false;
        }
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
            if ((dx * dx + dy * dy + dz * dz) <= VIEW_DISTANCE_SQ
                    || regionBox.inflatedBy(64).contains(pl)) {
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

    public void setLabel(int chId, String label) {
        if (label != null && !label.isBlank()) {
            labels.put(chId, label);
            lastPanelHash = Long.MIN_VALUE;
        }
    }

    public String getLabel(int chId) {
        return labels.getOrDefault(chId, "CH" + chId);
    }

    public void removeLabel(int chId) {
        labels.remove(chId);
        lastPanelHash = Long.MIN_VALUE;
    }

    public void clearLabels() {
        labels.clear();
        lastPanelHash = Long.MIN_VALUE;
    }

    public boolean isScopeVisible() { return scopeVisible; }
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
        this.lastPanelHash = Long.MIN_VALUE;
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
            if (!pins.isEmpty() || scopePanel != null) {
                destroy();
            }
            return;
        }

        scratchActiveIds.clear();
        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) break;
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

        int ox = regionBox.minX();
        int oy = regionBox.minY();
        int oz = regionBox.minZ();

        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) break;
            int chId = packed[base];
            int wx = ox + packed[base + 1];
            int wy = oy + packed[base + 2];
            int wz = oz + packed[base + 3];
            int cur = packed[base + 4];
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
        }

        if (scopeVisible) {
            boolean panelNew = false;
            if (scopePanel == null || !scopePanel.isValid()) {
                scopePanel = createScopePanel(world);
                showToSet(scopePanel, textViewers);
                panelNew = true;
                lastPanelHash = Long.MIN_VALUE;
            }
            long hash = computePanelHash(packed, count, regionName);
            if (panelNew || hash != lastPanelHash) {
                lastPanelHash = hash;
                scopePanel.setText(buildLogicAnalyzerText(packed, count, regionName));
            }
        }
    }

    private long computePanelHash(int[] packed, int count, String regionName) {
        long h = 1469598103934665603L;
        h = (h ^ regionName.hashCode()) * 1099511628211L;
        for (int k = 0; k < 4; k++) h = (h ^ packed[k]) * 1099511628211L;
        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) break;
            int chId = packed[base];
            h = (h ^ chId) * 1099511628211L;
            h = (h ^ getLabel(chId).hashCode()) * 1099511628211L;
            for (int k = 4; k < PACKED_CHANNEL_STRIDE; k++) {
                h = (h ^ packed[base + k]) * 1099511628211L;
            }
        }
        return h;
    }

    private String buildLogicAnalyzerText(int[] packed, int count, String regionName) {
        int triggerChannel = packed[1];
        int triggerCol = packed[2];
        int trigFlags = packed[3];
        boolean armed = (trigFlags & 1) != 0;
        boolean single = (trigFlags & 2) != 0;
        boolean frozen = (trigFlags & 4) != 0;

        String trigDesc = triggerChannel == 0
                ? "LIVE"
                : "CH" + triggerChannel + (frozen ? " [CAPTURED]" : (armed ? (single ? " [ARMED]" : " [AUTO]") : " [HOLD]"));
        ChatColor tc = frozen ? ChatColor.YELLOW : (triggerChannel != 0 ? ChatColor.GREEN : ChatColor.AQUA);

        int refChId = triggerChannel > 0 ? triggerChannel : packed[PACKED_HEADER_LEN];
        int refEdgeCol = -1;
        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) break;
            if (packed[base] == refChId) {
                refEdgeCol = (triggerChannel == refChId && triggerCol >= 0)
                        ? triggerCol
                        : findRisingEdgeCol(packed, base + PACKED_CHANNEL_META, -1);
                break;
            }
        }

        int cols = SpigotPackServer.SCOPE_COLUMNS;
        StringBuilder sb = new StringBuilder(512);
        sb.append(ChatColor.AQUA).append(ChatColor.BOLD).append("⚡ ")
                .append(ChatColor.WHITE).append(ChatColor.BOLD).append(regionName)
                .append(ChatColor.GRAY).append("  •  Logic Analyzer (64t)  •  ")
                .append(tc).append(ChatColor.BOLD).append(trigDesc)
                .append("\n").append(ChatColor.DARK_GRAY).append("                 ");
        for (int c = 0; c < cols; c++) {
            if (c == triggerCol) sb.append('▼');
            else if (c == 0) sb.append('0');
            else if ((c & 15) == 0) sb.append('┆');
            else if ((c & 7) == 0) sb.append('·');
            else sb.append(' ');
        }
        sb.append("  Δt    Pulse");

        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) break;
            int chId = packed[base];
            int cur = packed[base + 4];
            int edges = packed[base + 7];
            int period = packed[base + 8];
            int pulse = packed[base + 9];
            int dutyX10 = packed[base + 10];
            String label = truncate(getLabel(chId), 8);
            ChatColor cc = channelChatColor(chId);

            int sampleBase = base + PACKED_CHANNEL_META;
            int edgeCol = findRisingEdgeCol(packed, sampleBase, refEdgeCol >= 0 ? Math.max(0, refEdgeCol - 4) : -1);
            String deltaStr;
            ChatColor deltaCol;
            if (chId == refChId) {
                deltaStr = refEdgeCol >= 0 ? "REF " : "DC  ";
                deltaCol = ChatColor.YELLOW;
            } else if (refEdgeCol >= 0 && edgeCol >= 0) {
                int dt = edgeCol - refEdgeCol;
                deltaStr = dt == 0 ? "0t  " : String.format(Locale.ROOT, "%-4s", String.format(Locale.ROOT, "%+dt", dt));
                deltaCol = dt == 0 ? ChatColor.GREEN : ChatColor.AQUA;
            } else {
                deltaStr = "—   ";
                deltaCol = ChatColor.DARK_GRAY;
            }

            String pulseStr = period > 0
                    ? String.format(Locale.ROOT, "pw%-2dt %.1fHz", pulse, 20.0 / period)
                    : (pulse > 0
                            ? String.format(Locale.ROOT, "pw%-2dt %.0f%%", pulse, dutyX10 / 10.0)
                            : (edges > 0 ? edges + "↑" : "DC"));

            sb.append("\n").append(cc).append(ChatColor.BOLD).append("● ")
                    .append(ChatColor.WHITE).append(String.format(Locale.ROOT, "CH%-2d %-8s ", chId, label))
                    .append(cur > 0 ? ChatColor.GREEN : ChatColor.DARK_GRAY).append(ChatColor.BOLD)
                    .append(String.format(Locale.ROOT, "%2d ", cur))
                    .append(cc);
            for (int c = 0; c < cols; c++) {
                if (c == triggerCol) {
                    sb.append(ChatColor.YELLOW).append(ChatColor.BOLD).append('┃').append(cc);
                } else {
                    int v = Math.max(0, Math.min(15, packed[sampleBase + c]));
                    sb.append(SPARKS.charAt((v * 7) / 15));
                }
            }
            sb.append("  ").append(deltaCol).append(ChatColor.BOLD).append(deltaStr)
                    .append(" ").append(ChatColor.GRAY).append(pulseStr);
        }
        return sb.toString();
    }

    private static String truncate(String s, int max) {
        return s.length() <= max ? s : s.substring(0, max - 1) + "…";
    }

    private ItemDisplay createPinBoxEntity(World world, int wx, int wy, int wz) {
        return world.spawn(new Location(world, wx + 0.5, wy + 0.5, wz + 0.5), ItemDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setItemDisplayTransform(ItemDisplay.ItemDisplayTransform.NONE);
            d.setBrightness(new Display.Brightness(15, 13));
            d.setTransformation(new Transformation(
                    new Vector3f(0, 0, 0), new Quaternionf(), new Vector3f(1.045f, 1.045f, 1.045f), new Quaternionf()));
            d.setViewRange(6.0f);
            d.setShadowRadius(0.0f);
            d.setShadowStrength(0.0f);
        });
    }

    private TextDisplay createPinBadgeEntity(World world, int wx, int wy, int wz) {
        return world.spawn(new Location(world, wx + 0.5, wy + 1.18, wz + 0.5), TextDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setBillboard(Display.Billboard.CENTER);
            d.setBrightness(new Display.Brightness(15, 15));
            d.setBackgroundColor(Color.fromARGB(0xB8, 0x08, 0x10, 0x18));
            d.setShadowed(true);
            d.setSeeThrough(true);
            d.setLineWidth(160);
            d.setTransformation(new Transformation(
                    new Vector3f(0, 0, 0), new Quaternionf(), new Vector3f(0.45f, 0.45f, 0.45f), new Quaternionf()));
            d.setViewRange(4.0f);
        });
    }

    private TextDisplay createScopePanel(World world) {
        return world.spawn(new Location(world, scopeX, scopeY - 0.3, scopeZ), TextDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setBillboard(Display.Billboard.VERTICAL);
            d.setBrightness(new Display.Brightness(15, 15));
            d.setBackgroundColor(Color.fromARGB(0xE4, 0x06, 0x0B, 0x14));
            d.setShadowed(true);
            d.setAlignment(TextDisplay.TextAlignment.LEFT);
            d.setLineWidth(1200);
            d.setTransformation(new Transformation(
                    new Vector3f(0, 0, 0), new Quaternionf(), new Vector3f(0.48f, 0.48f, 0.48f), new Quaternionf()));
            d.setViewRange(6.0f);
        });
    }

    private void syncViewerSet(Set<UUID> current, Set<UUID> desired, boolean shaderEntities) {
        Iterator<UUID> it = current.iterator();
        while (it.hasNext()) {
            UUID id = it.next();
            if (!desired.contains(id)) {
                it.remove();
                Player p = Bukkit.getPlayer(id);
                if (p != null) {
                    if (shaderEntities) {
                        for (PinVisual pin : pins.values()) p.hideEntity(plugin, pin.pinBox);
                    } else {
                        for (PinVisual pin : pins.values()) p.hideEntity(plugin, pin.badge);
                        if (scopePanel != null) p.hideEntity(plugin, scopePanel);
                    }
                }
            }
        }
        for (UUID id : desired) {
            if (current.add(id)) {
                Player p = Bukkit.getPlayer(id);
                if (p != null) {
                    if (shaderEntities) {
                        for (PinVisual pin : pins.values()) p.showEntity(plugin, pin.pinBox);
                    } else {
                        for (PinVisual pin : pins.values()) p.showEntity(plugin, pin.badge);
                        if (scopePanel != null) p.showEntity(plugin, scopePanel);
                    }
                }
            }
        }
    }

    private void showToSet(org.bukkit.entity.Entity ent, Set<UUID> viewers) {
        for (UUID id : viewers) {
            Player p = Bukkit.getPlayer(id);
            if (p != null) p.showEntity(plugin, ent);
        }
    }

    private void destroyScopeEntities() {
        safeRemove(scopePanel);
        scopePanel = null;
        lastPanelHash = Long.MIN_VALUE;
    }

    private void destroyAllPins() {
        for (PinVisual pin : pins.values()) {
            safeRemove(pin.pinBox);
            safeRemove(pin.badge);
        }
        pins.clear();
    }

    private static void safeRemove(org.bukkit.entity.Entity e) {
        if (e != null && e.isValid()) {
            e.remove();
        }
    }
}
