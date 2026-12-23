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
 * overlay for Spigot/Paper, powered by shared {@link ProbeScopeModel}.
 *
 * <p>All spawned display entities are marked {@code setPersistent(false)} and
 * {@code setVisibleByDefault(false)} so zero entities ever save to chunk NBT.
 */
final class SpigotProbeScopeOverlay {
    static final int PACKED_HEADER_LEN = ProbeScopeModel.PACKED_HEADER_LEN;
    static final int PACKED_CHANNEL_META = ProbeScopeModel.PACKED_CHANNEL_META;
    static final int PACKED_CHANNEL_STRIDE = ProbeScopeModel.PACKED_CHANNEL_STRIDE;
    private static final double VIEW_DISTANCE_SQ = 112.0 * 112.0;

    static int channelColorRgb(int channelId) {
        return ProbeScopeModel.channelColorRgb(channelId);
    }

    static ChatColor channelChatColor(int channelId) {
        return ChatColor.of(new java.awt.Color(channelColorRgb(channelId)));
    }

    static int findRisingEdgeCol(int[] packed, int sampleBase, int minCol) {
        return ProbeScopeModel.findRisingEdgeCol(packed, sampleBase, minCol);
    }

    private static final class PinVisual {
        final int channelId;
        final int wx, wy, wz;
        final ItemDisplay pinBox;
        final TextDisplay badge;
        int lastPinColor = -1;
        int lastBadgeCur = Integer.MIN_VALUE;
        String lastBadgeLabel = null;
        int lastBadgeBrkState = -1;
        int hitTick = 0;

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

    private int breakpointChannel = 0;
    private boolean breakpointArmed = false;
    private int breakpointMode = 0;
    private int breakpointThreshold = 0;
    private boolean breakpointHit = false;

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

    public void setBreakpointState(int channelId, boolean armed, int mode, int threshold, boolean hit) {
        if (this.breakpointChannel != channelId
                || this.breakpointArmed != armed
                || this.breakpointMode != mode
                || this.breakpointThreshold != threshold
                || this.breakpointHit != hit) {
            this.breakpointChannel = channelId;
            this.breakpointArmed = armed;
            this.breakpointMode = mode;
            this.breakpointThreshold = threshold;
            this.breakpointHit = hit;
            this.lastPanelHash = Long.MIN_VALUE;
        }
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

    public int findChannelByLabel(String token) {
        if (token == null || token.isBlank()) {
            return -1;
        }
        String t = token.trim();
        for (Map.Entry<Integer, String> e : labels.entrySet()) {
            if (t.equalsIgnoreCase(e.getValue())) {
                return e.getKey();
            }
        }
        return -1;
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

    public void clearPinsOnly() {
        destroyAllPins();
        lastPanelHash = Long.MIN_VALUE;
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
        if (world == null || (count <= 0 && !scopeVisible)) {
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
            int brkState = (breakpointChannel == chId)
                    ? (breakpointArmed ? 1 : (breakpointHit ? 2 : 0))
                    : 0;

            PinVisual pin = pins.get(chId);
            if (pin == null || !pin.pinBox.isValid() || !pin.badge.isValid()) {
                if (pin != null) {
                    safeRemove(pin.pinBox);
                    safeRemove(pin.badge);
                }
                ItemDisplay boxEnt = createPinBoxEntity(world, wx, wy, wz);
                TextDisplay badgeEnt = createPinBadgeEntity(world, wx, wy, wz, brkState > 0);
                pin = new PinVisual(chId, wx, wy, wz, boxEnt, badgeEnt);
                pins.put(chId, pin);
                showToSet(boxEnt, shaderViewers);
                showToSet(badgeEnt, textViewers);
            }

            if (brkState == 2 && pin.lastBadgeBrkState != 2) {
                pin.hitTick = (int) (world.getGameTime() & 63L);
            }
            int pinColor = NucleationShaderSource.encodeProbePin(colorId, cur, brkState, brkState == 2 ? pin.hitTick : 0);
            if (pinColor != pin.lastPinColor) {
                pin.lastPinColor = pinColor;
                pin.pinBox.setItemStack(SpigotShaderOverlay.buildShaderItem(pinColor));
                float s = brkState > 0 ? 1.065f : 1.045f;
                pin.pinBox.setTransformation(new Transformation(
                        new Vector3f(0, 0, 0), new Quaternionf(), new Vector3f(s, s, s), new Quaternionf()));
            }

            if (cur != pin.lastBadgeCur || !label.equals(pin.lastBadgeLabel) || brkState != pin.lastBadgeBrkState) {
                pin.lastBadgeCur = cur;
                pin.lastBadgeLabel = label;
                pin.lastBadgeBrkState = brkState;
                pin.badge.setSeeThrough(false);
                pin.badge.setBackgroundColor(Color.fromARGB(0xA4, 0x07, 0x0C, 0x14));
                String lblPart = (!label.isEmpty() && !label.equalsIgnoreCase("CH" + chId))
                        ? " " + ProbeScopeModel.truncate(label, 9) : "";
                ChatColor valCol = cur > 0 ? ChatColor.WHITE : ChatColor.DARK_GRAY;
                if (brkState == 2) {
                    pin.badge.setText(ChatColor.RED + "" + ChatColor.BOLD + "HIT "
                            + ChatColor.GOLD + ChatColor.BOLD + chId
                            + ChatColor.WHITE + lblPart
                            + ChatColor.YELLOW + ChatColor.BOLD + " · " + cur);
                } else if (brkState == 1) {
                    pin.badge.setText(ChatColor.GOLD + "" + ChatColor.BOLD + "BRK "
                            + channelChatColor(chId) + ChatColor.BOLD + chId
                            + ChatColor.GRAY + lblPart
                            + valCol + ChatColor.BOLD + " · " + cur);
                } else {
                    pin.badge.setText(channelChatColor(chId) + "" + ChatColor.BOLD + "● " + chId
                            + ChatColor.GRAY + lblPart + " " + valCol + ChatColor.BOLD + cur);
                }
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
            long hash = ProbeScopeModel.computePanelHash(
                    packed, regionName,
                    breakpointChannel, breakpointArmed, breakpointMode, breakpointThreshold,
                    this::getLabel);
            if (panelNew || hash != lastPanelHash) {
                lastPanelHash = hash;
                scopePanel.setText(buildLogicAnalyzerText(packed, regionName));
            }
        }
    }

    private String buildLogicAnalyzerText(int[] packed, String regionName) {
        ProbeScopeModel.FrameSnapshot frame = ProbeScopeModel.decode(packed);
        String badge = frame.modeBadge(breakpointChannel, breakpointArmed, breakpointMode, breakpointThreshold);
        ChatColor badgeCol = (breakpointChannel > 0 && (breakpointArmed || frame.frozen()))
                ? ChatColor.GOLD
                : (frame.frozen() ? ChatColor.YELLOW : (frame.triggerChannel() > 0 ? ChatColor.GREEN : ChatColor.AQUA));

        StringBuilder sb = new StringBuilder(512);
        sb.append(ChatColor.AQUA).append(ChatColor.BOLD).append("⚡ ")
                .append(ChatColor.WHITE).append(ChatColor.BOLD).append(regionName)
                .append(ChatColor.DARK_GRAY).append(" · Scope  ")
                .append(badgeCol).append(ChatColor.BOLD).append(badge);

        if (frame.count() <= 0) {
            sb.append("\n").append(ChatColor.GRAY).append("No probes attached yet")
                    .append("\n").append(ChatColor.DARK_GRAY).append("Right-click blocks with Probe Wand or run /nuc probe");
            return sb.toString();
        }

        for (ProbeScopeModel.ChannelSnapshot ch : frame.channels()) {
            ChatColor cc = channelChatColor(ch.channelId());
            String label = ProbeScopeModel.truncate(getLabel(ch.channelId()), 8);
            boolean isBrk = breakpointChannel == ch.channelId() && (breakpointArmed || breakpointHit);

            sb.append("\n")
                    .append(isBrk ? ChatColor.GOLD : cc).append(ChatColor.BOLD).append(isBrk ? "🎯 " : "● ")
                    .append(ChatColor.WHITE).append(String.format(Locale.ROOT, "%-2d %-8s ", ch.channelId(), label))
                    .append(ch.current() > 0 ? ChatColor.GREEN : ChatColor.DARK_GRAY).append(ChatColor.BOLD)
                    .append(String.format(Locale.ROOT, "%2d ", ch.current()));

            List<ProbeScopeModel.WaveRun> runs = ProbeScopeModel.buildWaveRuns(
                    packed, ch.sampleBase(), frame.triggerCol(), 0, ProbeScopeModel.SCOPE_COLUMNS, true);
            for (ProbeScopeModel.WaveRun run : runs) {
                if (run.kind() == 2) {
                    sb.append(ChatColor.YELLOW).append(ChatColor.BOLD).append(run.glyphs());
                } else if (run.kind() == 1) {
                    sb.append(cc).append(run.glyphs());
                } else {
                    sb.append(ChatColor.DARK_GRAY).append(run.glyphs());
                }
            }

            ChatColor deltaCol = switch (ch.deltaKind()) {
                case 0 -> ChatColor.YELLOW;
                case 1 -> ChatColor.GREEN;
                case 2 -> ChatColor.AQUA;
                default -> ChatColor.DARK_GRAY;
            };
            sb.append("  ").append(deltaCol).append(ChatColor.BOLD)
                    .append(String.format(Locale.ROOT, "%-4s ", ch.deltaLabel()))
                    .append(ChatColor.GRAY).append(ch.metricLabel());
        }

        sb.append("\n").append(ChatColor.DARK_GRAY)
                .append("64t window (2t/col) · /nuc scope arm | live | export · /nuc break");
        return sb.toString();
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

    private TextDisplay createPinBadgeEntity(World world, int wx, int wy, int wz, boolean seeThrough) {
        return world.spawn(new Location(world, wx + 0.5, wy + 1.12, wz + 0.5), TextDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setBillboard(Display.Billboard.CENTER);
            d.setBrightness(new Display.Brightness(15, 15));
            d.setBackgroundColor(Color.fromARGB(0xA4, 0x07, 0x0C, 0x14));
            d.setShadowed(true);
            d.setSeeThrough(false);
            d.setLineWidth(140);
            d.setTransformation(new Transformation(
                    new Vector3f(0, 0, 0), new Quaternionf(), new Vector3f(0.34f, 0.34f, 0.34f), new Quaternionf()));
            d.setViewRange(3.5f);
        });
    }

    private TextDisplay createScopePanel(World world) {
        return world.spawn(new Location(world, scopeX, scopeY - 0.3, scopeZ), TextDisplay.class, d -> {
            d.setPersistent(false);
            d.setVisibleByDefault(false);
            d.setBillboard(Display.Billboard.VERTICAL);
            d.setBrightness(new Display.Brightness(15, 15));
            d.setBackgroundColor(Color.fromARGB(0xE8, 0x07, 0x0C, 0x16));
            d.setShadowed(true);
            d.setAlignment(TextDisplay.TextAlignment.LEFT);
            d.setLineWidth(760);
            d.setTransformation(new Transformation(
                    new Vector3f(0, 0, 0), new Quaternionf(), new Vector3f(0.56f, 0.56f, 0.56f), new Quaternionf()));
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
