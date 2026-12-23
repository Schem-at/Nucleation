package io.schemat.nucleation.tick;

import net.minecraft.ChatFormatting;
import net.minecraft.core.BlockPos;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.numbers.BlankFormat;
import net.minecraft.network.chat.numbers.FixedFormat;
import net.minecraft.network.protocol.game.ClientboundResetScorePacket;
import net.minecraft.network.protocol.game.ClientboundSetDisplayObjectivePacket;
import net.minecraft.network.protocol.game.ClientboundSetObjectivePacket;
import net.minecraft.network.protocol.game.ClientboundSetScorePacket;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerBossEvent;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.BossEvent;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.scores.DisplaySlot;
import net.minecraft.world.scores.Objective;
import net.minecraft.world.scores.Scoreboard;
import net.minecraft.world.scores.criteria.ObjectiveCriteria;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;

/**
 * Per-player live telemetry HUD supporting three clean, server-side display styles:
 * <ul>
 *   <li>{@link HudMode#SIDEBAR} — packet-only translucent right-edge card with aligned
 *       key/value columns ({@link FixedFormat}, zero red numbers) and zero ActionBar conflicts.</li>
 *   <li>{@link HudMode#BOSS} — persistent top progress meter showing live TPS hold-up %
 *       (or warp progress) with color-coded health.</li>
 *   <li>{@link HudMode#BAR} — sleek, minimal single-line ActionBar that yields automatically
 *       to placement ghosts and transient G4mespeed / probe toasts.</li>
 * </ul>
 */
public final class NucleationHudManager {
    public enum HudMode {
        OFF("off", "Off"),
        SIDEBAR("sidebar", "Sidebar"),
        BOSS("boss", "BossBar"),
        BAR("bar", "ActionBar");

        public final String key;
        public final String label;

        HudMode(String key, String label) {
            this.key = key;
            this.label = label;
        }
    }

    private static final String SIDEBAR_OBJ_NAME = "nuc_hud";
    private static final int MAX_SIDEBAR_ROWS = 12;
    private static final Scoreboard DUMMY_SCOREBOARD = new Scoreboard();
    private static final String[] ROW_OWNERS = new String[MAX_SIDEBAR_ROWS];
    static {
        for (int i = 0; i < MAX_SIDEBAR_ROWS; i++) {
            ROW_OWNERS[i] = "nuc_r" + i;
        }
    }

    private record SidebarRow(Component left, Component right) {}

    private static final class PlayerHudState {
        HudMode mode = HudMode.OFF;
        HudMode preferredMode = HudMode.SIDEBAR;
        long actionBarDeferUntilTick = 0L;

        // Sidebar packet-diff state
        boolean sidebarVisible = false;
        Component lastSidebarTitle = null;
        int lastSidebarRowCount = 0;
        final Component[] lastLeft = new Component[MAX_SIDEBAR_ROWS];
        final Component[] lastRight = new Component[MAX_SIDEBAR_ROWS];

        // BossBar state
        ServerBossEvent bossBar = null;
    }

    private static final Map<UUID, PlayerHudState> STATES = new HashMap<>();
    private static long tickCounter = 0L;

    private NucleationHudManager() {}

    // -------------------------------------------------------------------------
    // Public API
    // -------------------------------------------------------------------------

    public static HudMode getMode(UUID playerUuid) {
        PlayerHudState st = STATES.get(playerUuid);
        return st != null ? st.mode : HudMode.OFF;
    }

    public static boolean isEnabled(UUID playerUuid) {
        return getMode(playerUuid) != HudMode.OFF;
    }

    public static boolean hasBossHud(UUID playerUuid) {
        return getMode(playerUuid) == HudMode.BOSS;
    }

    public static HudMode setMode(ServerPlayer player, HudMode newMode) {
        PlayerHudState st = STATES.computeIfAbsent(player.getUUID(), k -> new PlayerHudState());
        HudMode prev = st.mode;
        if (prev == newMode) {
            return newMode;
        }
        if (prev == HudMode.SIDEBAR) {
            hideSidebar(player, st);
        } else if (prev == HudMode.BOSS) {
            hideBossBar(st);
        } else if (prev == HudMode.BAR) {
            player.sendOverlayMessage(Component.empty());
        }
        st.mode = newMode;
        if (newMode != HudMode.OFF) {
            st.preferredMode = newMode;
            RegionEngine target = resolveHudRegion(player);
            if (target != null) {
                renderPlayer(player, st, target);
            }
        }
        return newMode;
    }

    public static HudMode toggle(ServerPlayer player) {
        PlayerHudState st = STATES.computeIfAbsent(player.getUUID(), k -> new PlayerHudState());
        HudMode next = (st.mode == HudMode.OFF) ? st.preferredMode : HudMode.OFF;
        return setMode(player, next);
    }

    /** Temporarily pause ActionBar HUD ticks so a toast (G4mespeed, probe wand, etc.) stays readable. */
    public static void deferActionBar(UUID playerUuid, int ticks) {
        if (playerUuid == null) {
            return;
        }
        PlayerHudState st = STATES.get(playerUuid);
        if (st != null) {
            st.actionBarDeferUntilTick = Math.max(st.actionBarDeferUntilTick, tickCounter + ticks);
        }
    }

    public static void onPlayerDisconnect(UUID playerUuid) {
        PlayerHudState st = STATES.remove(playerUuid);
        if (st != null) {
            hideBossBar(st);
        }
    }

    public static void clearAll() {
        for (PlayerHudState st : STATES.values()) {
            hideBossBar(st);
        }
        STATES.clear();
    }

    public static void onServerTick(MinecraftServer server) {
        tickCounter++;
        if (STATES.isEmpty() || (tickCounter & 3L) != 0L) {
            return;
        }
        List<UUID> stale = null;
        for (Map.Entry<UUID, PlayerHudState> entry : STATES.entrySet()) {
            UUID uuid = entry.getKey();
            PlayerHudState st = entry.getValue();
            if (st.mode == HudMode.OFF) {
                continue;
            }
            ServerPlayer player = server.getPlayerList().getPlayer(uuid);
            if (player == null) {
                if (stale == null) {
                    stale = new ArrayList<>();
                }
                stale.add(uuid);
                continue;
            }
            RegionEngine target = resolveHudRegion(player);
            if (target == null) {
                if (st.mode == HudMode.SIDEBAR) {
                    hideSidebar(player, st);
                } else if (st.mode == HudMode.BOSS) {
                    hideBossBar(st);
                }
                continue;
            }
            renderPlayer(player, st, target);
        }
        if (stale != null) {
            for (UUID id : stale) {
                onPlayerDisconnect(id);
            }
        }
    }

    // -------------------------------------------------------------------------
    // Region Resolution (prefer inside -> within 64 blocks -> sole region)
    // -------------------------------------------------------------------------

    private static RegionEngine resolveHudRegion(ServerPlayer player) {
        var all = NucleationRegionManager.all();
        if (all.isEmpty()) {
            return null;
        }
        ResourceKey<Level> dim = player.level().dimension();
        BlockPos pos = player.blockPosition();

        // 1. Inside a region
        for (RegionEngine r : all) {
            if (r.getDimension().equals(dim) && r.contains(pos)) {
                return r;
            }
        }
        // 2. Nearest region within 64 blocks
        RegionEngine nearest = null;
        double bestDistSq = 64.0 * 64.0;
        for (RegionEngine r : all) {
            if (!r.getDimension().equals(dim)) {
                continue;
            }
            BoundingBox b = r.getBox();
            int cx = Math.max(b.minX(), Math.min(pos.getX(), b.maxX()));
            int cy = Math.max(b.minY(), Math.min(pos.getY(), b.maxY()));
            int cz = Math.max(b.minZ(), Math.min(pos.getZ(), b.maxZ()));
            double d2 = pos.distSqr(new BlockPos(cx, cy, cz));
            if (d2 <= bestDistSq) {
                bestDistSq = d2;
                nearest = r;
            }
        }
        if (nearest != null) {
            return nearest;
        }
        // 3. Fallback to sole bound region in same dimension
        if (all.size() == 1) {
            RegionEngine only = all.iterator().next();
            if (only.getDimension().equals(dim)) {
                return only;
            }
        }
        return null;
    }

    // -------------------------------------------------------------------------
    // Per-mode Rendering
    // -------------------------------------------------------------------------

    private static void renderPlayer(ServerPlayer player, PlayerHudState st, RegionEngine r) {
        switch (st.mode) {
            case SIDEBAR -> renderSidebar(player, st, r);
            case BOSS -> renderBossBar(player, st, r);
            case BAR -> {
                if (PlacementGhostManager.hasActiveGhost(player.getUUID())) {
                    return;
                }
                if (tickCounter < st.actionBarDeferUntilTick) {
                    return;
                }
                player.sendOverlayMessage(formatActionBar(r));
            }
            case OFF -> {}
        }
    }

    // ---- 1. Clean 1-line ActionBar ----

    public static Component formatActionBar(RegionEngine r) {
        RegionEngine.StepStats st = r.getLastStats();
        ChatFormatting accent = stateAccent(r, st);

        MutableComponent line = Component.literal("⚡ ")
                .withStyle(accent)
                .append(Component.literal(r.getName()).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal("  "));

        if (r.isWarpActive()) {
            long req = Math.max(1L, r.getWarpRequestedTicks());
            long done = Math.min(req, r.getWarpExecutedTicks());
            long pct = done * 100L / req;
            double warpTps = currentWarpTps(r, done);
            line.append(Component.literal(String.format(
                    Locale.ROOT, "Warping %d%% · %s TPS", pct, RegionEngine.formatTps(warpTps)))
                    .withStyle(ChatFormatting.LIGHT_PURPLE, ChatFormatting.BOLD));
        } else if (r.isPaused()) {
            line.append(Component.literal("⏸ Paused").withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD))
                    .append(Component.literal("  t#" + formatCount(st.totalTicks())).withStyle(ChatFormatting.GRAY));
        } else {
            double target = r.getTargetTps();
            double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
            double pct = r.getHoldUpPct();
            ChatFormatting hc = healthColor(r, pct);

            if (pct >= 94.0) {
                line.append(Component.literal(RegionEngine.formatTps(actual) + " TPS").withStyle(hc, ChatFormatting.BOLD));
                if (Math.abs(r.getRate() - 1.0) > 1e-3) {
                    line.append(Component.literal(" (" + RegionEngine.formatRate(r.getRate()) + ")")
                            .withStyle(ChatFormatting.GRAY));
                }
                line.append(Component.literal("  "))
                        .append(healthMeter(pct, hc))
                        .append(Component.literal("  t#" + formatCount(st.totalTicks())).withStyle(ChatFormatting.GRAY));
            } else {
                line.append(Component.literal(String.format(
                        Locale.ROOT, "%s/%s TPS (%.0f%%)",
                        RegionEngine.formatTps(actual), RegionEngine.formatTps(target), pct))
                        .withStyle(hc, ChatFormatting.BOLD))
                        .append(Component.literal("  "))
                        .append(healthMeter(pct, hc));
                String bottleneck = r.getBottleneckLabel();
                double hotMs = Math.max(r.getAvgSimMs(), r.getAvgFlushMs());
                String hotKind = r.getAvgFlushMs() >= r.getAvgSimMs() ? "flush" : "sim";
                line.append(Component.literal(String.format(
                        Locale.ROOT, "  %s %.1fms", hotKind, hotMs)).withStyle(ChatFormatting.YELLOW));
                if (!"holding".equals(bottleneck)) {
                    line.append(Component.literal(" [" + bottleneck + "]").withStyle(ChatFormatting.RED));
                }
            }
        }

        if (r.isCachedHistoryRecording()) {
            line.append(Component.literal("  ● Rec " + r.getCachedHistoryFrames())
                    .withStyle(ChatFormatting.RED));
        }
        return line;
    }

    // ---- 2. Persistent Top BossBar Meter ----

    private static void renderBossBar(ServerPlayer player, PlayerHudState st, RegionEngine r) {
        RegionEngine.StepStats stats = r.getLastStats();
        float progress;
        BossEvent.BossBarColor barColor;
        MutableComponent title = Component.literal("⚡ ")
                .withStyle(stateAccent(r, stats))
                .append(Component.literal(r.getName()).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal("  "));

        if (r.isWarpActive()) {
            long req = Math.max(1L, r.getWarpRequestedTicks());
            long done = Math.min(req, r.getWarpExecutedTicks());
            progress = Math.max(0.0f, Math.min(1.0f, (float) done / (float) req));
            barColor = BossEvent.BossBarColor.PURPLE;
            double warpTps = currentWarpTps(r, done);
            title.append(Component.literal(String.format(
                    Locale.ROOT, "Warping %.0f%% (%,d / %,d) · %s TPS",
                    progress * 100.0f, done, req, RegionEngine.formatTps(warpTps)))
                    .withStyle(ChatFormatting.LIGHT_PURPLE));
        } else if (r.isPaused()) {
            progress = 1.0f;
            barColor = BossEvent.BossBarColor.WHITE;
            title.append(Component.literal("⏸ Paused").withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD))
                    .append(Component.literal("  ·  t#" + formatCount(stats.totalTicks())).withStyle(ChatFormatting.GRAY));
            if (r.isCachedHistoryRecording()) {
                title.append(Component.literal("  ·  ● Rec " + r.getCachedHistoryFrames())
                        .withStyle(ChatFormatting.RED));
            }
        } else {
            double target = r.getTargetTps();
            double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
            double pct = r.getHoldUpPct();
            progress = (float) Math.max(0.0, Math.min(1.0, pct / 100.0));
            if (pct < 70.0) {
                barColor = BossEvent.BossBarColor.RED;
            } else if (pct < 92.0) {
                barColor = BossEvent.BossBarColor.YELLOW;
            } else if (r.getRate() < 1.0) {
                barColor = BossEvent.BossBarColor.BLUE;
            } else {
                barColor = BossEvent.BossBarColor.GREEN;
            }

            ChatFormatting hc = healthColor(r, pct);
            if (pct >= 94.0) {
                title.append(Component.literal(RegionEngine.formatTps(actual) + " TPS").withStyle(hc, ChatFormatting.BOLD));
                if (Math.abs(r.getRate() - 1.0) > 1e-3) {
                    title.append(Component.literal(" (" + RegionEngine.formatRate(r.getRate()) + ")")
                            .withStyle(ChatFormatting.GRAY));
                }
                title.append(Component.literal("  ·  t#" + formatCount(stats.totalTicks())).withStyle(ChatFormatting.GRAY));
            } else {
                title.append(Component.literal(String.format(
                        Locale.ROOT, "%s / %s TPS (%.0f%%)",
                        RegionEngine.formatTps(actual), RegionEngine.formatTps(target), pct))
                        .withStyle(hc, ChatFormatting.BOLD))
                        .append(Component.literal(String.format(
                                Locale.ROOT, "  ·  sim %.1fms · flush %.1fms",
                                r.getAvgSimMs(), r.getAvgFlushMs())).withStyle(ChatFormatting.YELLOW));
            }
            if (r.isCachedHistoryRecording()) {
                title.append(Component.literal("  ·  ● Rec " + r.getCachedHistoryFrames())
                        .withStyle(ChatFormatting.RED));
            }
        }

        if (st.bossBar == null) {
            st.bossBar = new ServerBossEvent(
                    UUID.randomUUID(), title, barColor, BossEvent.BossBarOverlay.PROGRESS);
            st.bossBar.setProgress(progress);
            st.bossBar.setVisible(true);
            st.bossBar.addPlayer(player);
        } else {
            st.bossBar.setName(title);
            st.bossBar.setColor(barColor);
            st.bossBar.setProgress(progress);
            if (!st.bossBar.getPlayers().contains(player)) {
                st.bossBar.addPlayer(player);
            }
            st.bossBar.setVisible(true);
        }
    }

    private static void hideBossBar(PlayerHudState st) {
        if (st.bossBar != null) {
            st.bossBar.removeAllPlayers();
            st.bossBar.setVisible(false);
            st.bossBar = null;
        }
    }

    // ---- 3. Packet-only Sidebar Telemetry Card (zero red numbers!) ----

    private static void renderSidebar(ServerPlayer player, PlayerHudState st, RegionEngine r) {
        RegionEngine.StepStats stats = r.getLastStats();
        ChatFormatting accent = stateAccent(r, stats);

        Component title = Component.literal("⚡ ")
                .withStyle(accent, ChatFormatting.BOLD)
                .append(Component.literal(r.getName()).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD));

        List<SidebarRow> rows = new ArrayList<>(MAX_SIDEBAR_ROWS);

        // Row 1: Status
        if (r.isWarpActive()) {
            long req = Math.max(1L, r.getWarpRequestedTicks());
            long done = Math.min(req, r.getWarpExecutedTicks());
            long pct = done * 100L / req;
            rows.add(row("Status", Component.literal("⚡ Warp " + pct + "%")
                    .withStyle(ChatFormatting.LIGHT_PURPLE, ChatFormatting.BOLD)));
            rows.add(row("Rate", Component.literal(RegionEngine.formatTps(currentWarpTps(r, done)) + " TPS")
                    .withStyle(ChatFormatting.AQUA)));
        } else if (r.isPaused()) {
            rows.add(row("Status", Component.literal("⏸ Paused")
                    .withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD)));
            rows.add(row("Speed", Component.literal(RegionEngine.formatTps(r.getRate() * 20.0) + " TPS ("
                    + RegionEngine.formatRate(r.getRate()) + ")").withStyle(ChatFormatting.GRAY)));
        } else {
            double target = r.getTargetTps();
            double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
            double pct = r.getHoldUpPct();
            ChatFormatting hc = healthColor(r, pct);

            String speedVal = pct >= 94.0
                    ? (Math.abs(r.getRate() - 1.0) > 1e-3
                            ? RegionEngine.formatTps(actual) + " TPS (" + RegionEngine.formatRate(r.getRate()) + ")"
                            : RegionEngine.formatTps(actual) + " TPS")
                    : RegionEngine.formatTps(actual) + "/" + RegionEngine.formatTps(target) + " TPS";
            rows.add(row("Speed", Component.literal(speedVal).withStyle(hc, ChatFormatting.BOLD)));
            rows.add(row("Health", healthMeter(pct, hc)
                    .append(Component.literal(String.format(Locale.ROOT, " %.0f%%", pct)).withStyle(hc))));
        }

        // Tick counter
        rows.add(row("Tick", Component.literal("#" + formatCount(stats.totalTicks()))
                .withStyle(ChatFormatting.WHITE)));

        // Frame timing (sim / flush ms)
        double simMs = r.getAvgSimMs();
        double flushMs = r.getAvgFlushMs();
        ChatFormatting frameCol = (flushMs >= 4.0 || simMs >= 8.0) ? ChatFormatting.YELLOW : ChatFormatting.GRAY;
        rows.add(row("Frame", Component.literal(String.format(Locale.ROOT, "%.1f / %.1f ms", simMs, flushMs))
                .withStyle(frameCol)));

        // Bottleneck row — ONLY shown when lagging/queued!
        String bottleneck = r.getBottleneckLabel();
        if (!"holding".equals(bottleneck)) {
            rows.add(row("Limit", Component.literal(bottleneck).withStyle(ChatFormatting.RED, ChatFormatting.BOLD)));
        }

        // Engine + maps
        String shortMode = switch (stats.tier()) {
            case 2 -> "JIT";
            case 1 -> "Compiled";
            default -> "Dynamic";
        };
        ChatFormatting tierCol = switch (stats.tier()) {
            case 2 -> ChatFormatting.AQUA;
            case 1 -> ChatFormatting.LIGHT_PURPLE;
            default -> ChatFormatting.GOLD;
        };
        MutableComponent engineVal = Component.literal(shortMode).withStyle(tierCol);
        int maps = r.getOverlappingMapCount();
        if (maps > 0) {
            engineVal.append(Component.literal(" · " + maps + (maps == 1 ? " map" : " maps"))
                    .withStyle(ChatFormatting.AQUA));
        }
        rows.add(row("Engine", engineVal));

        // Contextual: History recording / scrub frames
        boolean rec = r.isCachedHistoryRecording();
        long histFrames = r.getCachedHistoryFrames();
        if (rec) {
            rows.add(row("History", Component.literal("● Rec " + histFrames)
                    .withStyle(ChatFormatting.RED, ChatFormatting.BOLD)));
        } else if (histFrames > 0) {
            long cursor = r.getCachedHistoryCursor();
            rows.add(row("History", Component.literal((cursor + 1) + "/" + histFrames + "f")
                    .withStyle(ChatFormatting.GRAY)));
        }

        // Contextual: Checkpoint saved
        if (r.hasCheckpoint() && rows.size() < MAX_SIDEBAR_ROWS - 1) {
            rows.add(row("Save", Component.literal("💾 #" + formatCount(r.getCheckpointTick()))
                    .withStyle(ChatFormatting.GREEN)));
        }

        // Contextual: Up to 3 live probe channels
        if (r.getProbeCount() > 0 && rows.size() < MAX_SIDEBAR_ROWS) {
            int room = Math.min(3, MAX_SIDEBAR_ROWS - rows.size());
            List<ProbeScopeOverlay.ProbeReading> readings = r.getLiveProbeReadings(room);
            for (ProbeScopeOverlay.ProbeReading pr : readings) {
                String lbl = pr.label();
                if (lbl.length() > 10) {
                    lbl = lbl.substring(0, 9) + "…";
                }
                Component left = Component.literal("● ")
                        .withStyle(s -> s.withColor(ProbeScopeOverlay.channelTextColor(pr.channelId())))
                        .append(Component.literal(lbl).withStyle(ChatFormatting.GRAY));
                Component right = pr.value() > 0
                        ? Component.literal(Integer.toString(pr.value())).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD)
                        : Component.literal("0").withStyle(ChatFormatting.DARK_GRAY);
                rows.add(new SidebarRow(left, right));
            }
        }

        pushSidebarPackets(player, st, title, rows);
    }

    private static void pushSidebarPackets(
            ServerPlayer player,
            PlayerHudState st,
            Component title,
            List<SidebarRow> rows
    ) {
        Objective obj = new Objective(
                DUMMY_SCOREBOARD,
                SIDEBAR_OBJ_NAME,
                ObjectiveCriteria.DUMMY,
                title,
                ObjectiveCriteria.RenderType.INTEGER,
                false,
                BlankFormat.INSTANCE
        );

        if (!st.sidebarVisible) {
            player.connection.send(new ClientboundSetObjectivePacket(obj, ClientboundSetObjectivePacket.METHOD_ADD));
            player.connection.send(new ClientboundSetDisplayObjectivePacket(DisplaySlot.SIDEBAR, obj));
            st.sidebarVisible = true;
            st.lastSidebarTitle = title;
            st.lastSidebarRowCount = 0;
            for (int i = 0; i < MAX_SIDEBAR_ROWS; i++) {
                st.lastLeft[i] = null;
                st.lastRight[i] = null;
            }
        } else if (!title.equals(st.lastSidebarTitle)) {
            player.connection.send(new ClientboundSetObjectivePacket(obj, ClientboundSetObjectivePacket.METHOD_CHANGE));
            st.lastSidebarTitle = title;
        }

        int n = Math.min(rows.size(), MAX_SIDEBAR_ROWS);
        for (int i = 0; i < n; i++) {
            SidebarRow r = rows.get(i);
            if (!r.left().equals(st.lastLeft[i]) || !r.right().equals(st.lastRight[i]) || i >= st.lastSidebarRowCount) {
                int score = MAX_SIDEBAR_ROWS - i;
                player.connection.send(new ClientboundSetScorePacket(
                        ROW_OWNERS[i],
                        SIDEBAR_OBJ_NAME,
                        score,
                        Optional.of(r.left()),
                        Optional.of(new FixedFormat(r.right()))
                ));
                st.lastLeft[i] = r.left();
                st.lastRight[i] = r.right();
            }
        }
        // Clear any leftover rows if the card shrank
        for (int i = n; i < st.lastSidebarRowCount; i++) {
            player.connection.send(new ClientboundResetScorePacket(ROW_OWNERS[i], SIDEBAR_OBJ_NAME));
            st.lastLeft[i] = null;
            st.lastRight[i] = null;
        }
        st.lastSidebarRowCount = n;
    }

    private static void hideSidebar(ServerPlayer player, PlayerHudState st) {
        if (!st.sidebarVisible) {
            return;
        }
        Objective obj = new Objective(
                DUMMY_SCOREBOARD,
                SIDEBAR_OBJ_NAME,
                ObjectiveCriteria.DUMMY,
                Component.empty(),
                ObjectiveCriteria.RenderType.INTEGER,
                false,
                BlankFormat.INSTANCE
        );
        player.connection.send(new ClientboundSetObjectivePacket(obj, ClientboundSetObjectivePacket.METHOD_REMOVE));
        st.sidebarVisible = false;
        st.lastSidebarTitle = null;
        st.lastSidebarRowCount = 0;
        for (int i = 0; i < MAX_SIDEBAR_ROWS; i++) {
            st.lastLeft[i] = null;
            st.lastRight[i] = null;
        }
    }

    // -------------------------------------------------------------------------
    // Formatting Helpers
    // -------------------------------------------------------------------------

    private static SidebarRow row(String label, Component value) {
        return new SidebarRow(Component.literal(label).withStyle(ChatFormatting.GRAY), value);
    }

    private static MutableComponent healthMeter(double pct, ChatFormatting filledColor) {
        int filled = (int) Math.round(Math.max(0.0, Math.min(100.0, pct)) / 20.0);
        String on = "▮".repeat(filled);
        String off = "▯".repeat(5 - filled);
        MutableComponent m = Component.empty();
        if (!on.isEmpty()) {
            m.append(Component.literal(on).withStyle(filledColor));
        }
        if (!off.isEmpty()) {
            m.append(Component.literal(off).withStyle(ChatFormatting.DARK_GRAY));
        }
        return m;
    }

    private static ChatFormatting stateAccent(RegionEngine r, RegionEngine.StepStats st) {
        if (r.isWarpActive()) {
            return ChatFormatting.LIGHT_PURPLE;
        }
        if (r.isPaused()) {
            return ChatFormatting.GOLD;
        }
        if (r.hasTpsMeasurement() && r.getHoldUpPct() < 75.0) {
            return ChatFormatting.RED;
        }
        return switch (st.tier()) {
            case 2 -> ChatFormatting.AQUA;
            case 1 -> ChatFormatting.LIGHT_PURPLE;
            default -> ChatFormatting.GOLD;
        };
    }

    private static ChatFormatting healthColor(RegionEngine r, double pct) {
        if (pct < 70.0) {
            return ChatFormatting.RED;
        }
        if (pct < 92.0) {
            return ChatFormatting.YELLOW;
        }
        return r.getRate() < 1.0 ? ChatFormatting.AQUA : ChatFormatting.GREEN;
    }

    private static double currentWarpTps(RegionEngine r, long done) {
        long elapsedNs = Math.max(1L, System.nanoTime() - r.getWarpStartNs());
        return done * 1e9 / elapsedNs;
    }

    private static String formatCount(long v) {
        if (v >= 1_000_000L) {
            return String.format(Locale.ROOT, "%.2fM", v / 1_000_000.0);
        }
        return String.format(Locale.ROOT, "%,d", v);
    }
}
