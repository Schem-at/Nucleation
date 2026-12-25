package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.UUID;
import net.md_5.bungee.api.ChatColor;
import net.md_5.bungee.api.ChatMessageType;
import net.md_5.bungee.api.chat.ClickEvent;
import net.md_5.bungee.api.chat.HoverEvent;
import net.md_5.bungee.api.chat.TextComponent;
import net.md_5.bungee.api.chat.hover.content.Text;
import org.bukkit.Bukkit;
import org.bukkit.boss.BarColor;
import org.bukkit.boss.BarStyle;
import org.bukkit.boss.BossBar;
import org.bukkit.entity.Player;

/**
 * Composable per-player HUD manager for Paper / Spigot driven by {@link HudProfile}
 * widget bitflags — 1:1 UX parity with the Fabric edition.
 */
public final class SpigotHudManager {
    public enum HudMode {
        OFF("off", "Off"),
        COMPACT("compact", "Compact"),
        BAR("cockpit", "Cockpit"),
        DEBUG("debug", "Debug"),
        BOSS("boss", "BossBar");

        public final String key;
        public final String label;

        HudMode(String key, String label) {
            this.key = key;
            this.label = label;
        }

        public boolean usesActionBar() {
            return this == COMPACT || this == BAR || this == DEBUG;
        }

        public boolean usesBossBar() {
            return this == BOSS || this == DEBUG;
        }
    }

    private static final class PlayerHudState {
        HudMode mode = HudMode.OFF;
        HudMode preferredMode = HudMode.COMPACT;
        int widgetMask = HudProfile.PRESET_COMPACT;
        long deferUntilTick = 0L;
        BossBar bossBar = null;
    }

    private static final Map<UUID, PlayerHudState> STATES = new HashMap<>();
    private static long tickCounter = 0L;

    private SpigotHudManager() {}

    public static HudMode getMode(UUID id) {
        PlayerHudState st = STATES.get(id);
        return st != null ? st.mode : HudMode.OFF;
    }

    public static int getWidgetMask(UUID id) {
        PlayerHudState st = STATES.get(id);
        return st != null ? st.widgetMask : HudProfile.PRESET_COMPACT;
    }

    public static HudMode toggle(Player player) {
        PlayerHudState st = STATES.computeIfAbsent(player.getUniqueId(), k -> new PlayerHudState());
        HudMode next = st.mode == HudMode.OFF ? st.preferredMode : HudMode.OFF;
        return setMode(player, next);
    }

    public static HudMode setMode(Player player, HudMode newMode) {
        PlayerHudState st = STATES.computeIfAbsent(player.getUniqueId(), k -> new PlayerHudState());
        HudMode prev = st.mode;
        if (prev.usesBossBar() && !newMode.usesBossBar()) {
            hideBossBar(st);
        }
        if (prev.usesActionBar() && !newMode.usesActionBar()) {
            player.spigot().sendMessage(ChatMessageType.ACTION_BAR, new TextComponent(""));
        }
        st.mode = newMode;
        if (newMode == HudMode.COMPACT) st.widgetMask = HudProfile.PRESET_COMPACT;
        else if (newMode == HudMode.BAR) st.widgetMask = HudProfile.PRESET_COCKPIT;
        else if (newMode == HudMode.DEBUG) st.widgetMask = HudProfile.PRESET_DEBUG;
        if (newMode != HudMode.OFF) {
            st.preferredMode = newMode;
            SpigotRegionEngine r = SpigotRegionManager.resolveTarget(null, player);
            if (r != null) {
                renderPlayer(player, st, r);
            }
        }
        return newMode;
    }

    public static int setPreset(Player player, String presetName) {
        String norm = HudProfile.normalizePreset(presetName);
        int mask = HudProfile.maskForPreset(norm);
        if (mask <= 0) mask = HudProfile.PRESET_COCKPIT;
        PlayerHudState st = STATES.computeIfAbsent(player.getUniqueId(), k -> new PlayerHudState());
        HudMode target = switch (norm) {
            case "compact" -> HudMode.COMPACT;
            case "debug" -> HudMode.DEBUG;
            default -> HudMode.BAR;
        };
        setMode(player, target);
        st.widgetMask = mask;
        SpigotRegionEngine r = SpigotRegionManager.resolveTarget(null, player);
        if (r != null) renderPlayer(player, st, r);
        return mask;
    }

    public static int setWidget(Player player, int widgetBit, Boolean explicit) {
        PlayerHudState st = STATES.computeIfAbsent(player.getUniqueId(), k -> new PlayerHudState());
        if (st.mode == HudMode.OFF || !st.mode.usesActionBar()) {
            setMode(player, HudMode.BAR);
        }
        boolean nextVal = explicit != null ? explicit : !HudProfile.has(st.widgetMask, widgetBit);
        st.widgetMask = HudProfile.setWidget(st.widgetMask, widgetBit, nextVal);
        SpigotRegionEngine r = SpigotRegionManager.resolveTarget(null, player);
        if (r != null) renderPlayer(player, st, r);
        return st.widgetMask;
    }

    public static void showBreakpointToast(Player player, String regionName, int chId, String label, long tick) {
        PlayerHudState st = STATES.computeIfAbsent(player.getUniqueId(), k -> new PlayerHudState());
        st.deferUntilTick = Math.max(st.deferUntilTick, tickCounter + 70L);
        String text = ChatColor.GOLD + "" + ChatColor.BOLD + "🎯 BREAK "
                + ChatColor.AQUA + "CH" + chId + " " + ChatColor.WHITE + label
                + ChatColor.GRAY + " #" + formatCount(tick);
        player.spigot().sendMessage(ChatMessageType.ACTION_BAR, new TextComponent(text));
    }

    public static void onPlayerDisconnect(UUID id) {
        PlayerHudState st = STATES.remove(id);
        if (st != null) hideBossBar(st);
    }

    public static void clearAll() {
        for (PlayerHudState st : STATES.values()) {
            hideBossBar(st);
        }
        STATES.clear();
    }

    public static void onServerTick() {
        tickCounter++;
        if (STATES.isEmpty() || (tickCounter & 3L) != 0L) return;
        List<UUID> stale = null;
        for (Map.Entry<UUID, PlayerHudState> e : STATES.entrySet()) {
            PlayerHudState st = e.getValue();
            if (st.mode == HudMode.OFF) continue;
            Player p = Bukkit.getPlayer(e.getKey());
            if (p == null || !p.isOnline()) {
                if (stale == null) stale = new ArrayList<>();
                stale.add(e.getKey());
                continue;
            }
            SpigotRegionEngine r = SpigotRegionManager.resolveTarget(null, p);
            if (r == null) {
                hideBossBar(st);
                continue;
            }
            renderPlayer(p, st, r);
        }
        if (stale != null) {
            for (UUID u : stale) onPlayerDisconnect(u);
        }
    }

    private static void renderPlayer(Player player, PlayerHudState st, SpigotRegionEngine r) {
        if (st.mode.usesBossBar()) {
            renderBossBar(player, st, r);
        }
        if (st.mode.usesActionBar() && tickCounter >= st.deferUntilTick) {
            int mask = st.mode == HudMode.DEBUG
                    ? (st.widgetMask & ~(HudProfile.WIDGET_SPEED | HudProfile.WIDGET_SCOPE))
                    : st.widgetMask;
            if (mask != 0) {
                String bar = formatActionBar(r, mask, tickCounter);
                if (!bar.isEmpty()) {
                    player.spigot().sendMessage(ChatMessageType.ACTION_BAR, new TextComponent(bar));
                }
            }
        }
    }

    public static String formatActionBar(SpigotRegionEngine r, int widgetMask, long frameTick) {
        boolean showSpeed  = HudProfile.has(widgetMask, HudProfile.WIDGET_SPEED);
        boolean showScope  = HudProfile.has(widgetMask, HudProfile.WIDGET_SCOPE);
        boolean showProbes = HudProfile.has(widgetMask, HudProfile.WIDGET_PROBES);
        boolean showTiming = HudProfile.has(widgetMask, HudProfile.WIDGET_TIMING);
        boolean showStatus = HudProfile.has(widgetMask, HudProfile.WIDGET_STATUS);
        boolean compact = (widgetMask == HudProfile.PRESET_COMPACT);

        SpigotRegionEngine.StepStats st = r.getLastStats();
        boolean warping = r.isWarpActive();
        boolean paused = r.isPaused();
        double target = r.getTargetTps();
        double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
        double pct = r.getHoldUpPct();
        boolean lagging = !warping && !paused && r.hasTpsMeasurement() && pct < 75.0;

        StringBuilder sb = new StringBuilder(128);
        if (showSpeed) {
            ChatColor accent = warping ? ChatColor.LIGHT_PURPLE
                    : (paused ? ChatColor.GOLD
                    : (lagging ? ChatColor.RED
                    : (st.tier() == 2 ? ChatColor.AQUA : ChatColor.GREEN)));
            sb.append(accent).append(warping ? "⏩ " : (paused ? "⏸ " : "⚡ "))
              .append(ChatColor.WHITE).append(ChatColor.BOLD).append(r.getName()).append(' ');
            if (warping) {
                long req = Math.max(1L, r.getWarpRequestedTicks());
                long done = Math.min(req, r.getWarpExecutedTicks());
                sb.append(ChatColor.LIGHT_PURPLE).append(ChatColor.BOLD).append((done * 100L / req)).append('%');
            } else if (paused) {
                sb.append(ChatColor.GOLD).append(ChatColor.BOLD).append("Paused");
            } else if (lagging) {
                sb.append(ChatColor.RED).append(ChatColor.BOLD)
                  .append(SpigotRegionEngine.formatTps(actual)).append('/').append(SpigotRegionEngine.formatTps(target))
                  .append(ChatColor.GRAY).append(" TPS");
            } else {
                ChatColor hc = r.getRate() < 1.0 ? ChatColor.AQUA : ChatColor.GREEN;
                sb.append(hc).append(ChatColor.BOLD).append(SpigotRegionEngine.formatTps(actual))
                  .append(ChatColor.GRAY).append(Math.abs(r.getRate() - 1.0) > 1e-3
                          ? (" " + SpigotRegionEngine.formatRate(r.getRate()))
                          : " TPS");
            }
            if (compact && r.isBreakpointArmed()) {
                sb.append(ChatColor.GOLD).append(" 🎯");
            }
        }

        if (compact) {
            if (lagging) {
                double hotMs = Math.max(r.getAvgSimMs(), r.getAvgFlushMs());
                String kind = r.getAvgFlushMs() >= r.getAvgSimMs() ? "flush" : "sim";
                sb.append(ChatColor.DARK_GRAY).append(" · ")
                  .append(ChatColor.YELLOW).append(String.format(Locale.ROOT, "%s %.1fms", kind, hotMs));
            }
            return sb.toString();
        }

        if (showScope && !paused) {
            if (sb.length() > 0) sb.append(ChatColor.DARK_GRAY).append(" │ ");
            if (warping) {
                long req = Math.max(1L, r.getWarpRequestedTicks());
                long done = Math.min(req, r.getWarpExecutedTicks());
                sb.append(ChatColor.LIGHT_PURPLE).append(SpigotRegionEngine.formatHoldUpBar(done * 100.0 / req));
            } else {
                sb.append(SpigotRegionEngine.holdUpColor(pct)).append(SpigotRegionEngine.formatHoldUpBar(pct));
            }
        }

        if (showTiming) {
            if (sb.length() > 0) sb.append(ChatColor.DARK_GRAY).append(" │ ");
            sb.append(ChatColor.WHITE).append('#').append(formatCount(st.totalTicks())).append(' ')
              .append(ChatColor.GRAY).append(String.format(Locale.ROOT, "%.1f/%.1fms", r.getAvgSimMs(), r.getAvgFlushMs()));
        }

        if (showProbes && r.getProbeCount() > 0 && !warping) {
            if (sb.length() > 0) sb.append(ChatColor.DARK_GRAY).append(" │ ");
            sb.append(ChatColor.AQUA).append("◈ ").append(r.getProbeCount()).append('p');
        }

        if (showStatus) {
            if (r.isBreakpointArmed()) {
                if (sb.length() > 0) sb.append(ChatColor.DARK_GRAY).append(" │ ");
                sb.append(ChatColor.GOLD).append(ChatColor.BOLD).append("🎯 CH").append(r.getBreakpointChannel());
            } else if (r.isHistoryRecording()) {
                boolean blink = ((frameTick >> 2) & 1L) == 0L;
                if (sb.length() > 0) sb.append(ChatColor.DARK_GRAY).append(" │ ");
                sb.append(blink ? ChatColor.RED : ChatColor.DARK_RED).append("● ")
                  .append(ChatColor.WHITE).append(r.getHistoryFrameCount());
            }
        }
        return sb.toString();
    }

    public static String formatPinned3dText(SpigotRegionEngine r, int widgetMask, long frameTick) {
        boolean showSpeed  = HudProfile.has(widgetMask, HudProfile.WIDGET_SPEED);
        boolean showScope  = HudProfile.has(widgetMask, HudProfile.WIDGET_SCOPE);
        boolean showProbes = HudProfile.has(widgetMask, HudProfile.WIDGET_PROBES);
        boolean showTiming = HudProfile.has(widgetMask, HudProfile.WIDGET_TIMING);
        boolean showStatus = HudProfile.has(widgetMask, HudProfile.WIDGET_STATUS);

        SpigotRegionEngine.StepStats st = r.getLastStats();
        boolean warping = r.isWarpActive();
        boolean paused = r.isPaused();
        double target = r.getTargetTps();
        double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
        double pct = r.getHoldUpPct();
        boolean lagging = !warping && !paused && r.hasTpsMeasurement() && pct < 75.0;

        StringBuilder row1 = new StringBuilder();
        if (showSpeed) {
            ChatColor accent = warping ? ChatColor.LIGHT_PURPLE
                    : (paused ? ChatColor.GOLD
                    : (lagging ? ChatColor.RED
                    : (st.tier() == 2 ? ChatColor.AQUA : ChatColor.GREEN)));
            row1.append(accent).append(warping ? "⏩ " : (paused ? "⏸ " : "⚡ "))
                .append(ChatColor.WHITE).append(ChatColor.BOLD).append(r.getName()).append("  ");
            if (warping) {
                long req = Math.max(1L, r.getWarpRequestedTicks());
                long done = Math.min(req, r.getWarpExecutedTicks());
                row1.append(ChatColor.LIGHT_PURPLE).append(ChatColor.BOLD).append((done * 100L / req)).append('%');
            } else if (paused) {
                row1.append(ChatColor.GOLD).append(ChatColor.BOLD).append("Paused");
            } else {
                ChatColor hc = lagging ? ChatColor.RED : (r.getRate() < 1.0 ? ChatColor.AQUA : ChatColor.GREEN);
                row1.append(hc).append(ChatColor.BOLD).append(SpigotRegionEngine.formatTps(actual))
                    .append(ChatColor.GRAY).append(" TPS");
            }
        }
        if (showScope) {
            if (row1.length() > 0) row1.append(ChatColor.DARK_GRAY).append("  ");
            row1.append(SpigotRegionEngine.holdUpColor(pct)).append(SpigotRegionEngine.formatHoldUpBar(pct));
        }

        StringBuilder row2 = new StringBuilder();
        if (showTiming) {
            row2.append(ChatColor.WHITE).append('#').append(formatCount(st.totalTicks()))
                .append(ChatColor.GRAY).append(String.format(Locale.ROOT, " · %.1f/%.1fms", r.getAvgSimMs(), r.getAvgFlushMs()));
        }
        if (showProbes && r.getProbeCount() > 0) {
            if (row2.length() > 0) row2.append(ChatColor.DARK_GRAY).append("  ");
            row2.append(ChatColor.AQUA).append("◈ ").append(r.getProbeCount()).append(" probes");
        }
        if (showStatus) {
            if (r.isBreakpointArmed()) {
                if (row2.length() > 0) row2.append(ChatColor.DARK_GRAY).append("  ");
                row2.append(ChatColor.GOLD).append(ChatColor.BOLD).append("🎯 CH").append(r.getBreakpointChannel());
            } else if (r.isHistoryRecording()) {
                if (row2.length() > 0) row2.append(ChatColor.DARK_GRAY).append("  ");
                row2.append(ChatColor.RED).append("● REC ").append(r.getHistoryFrameCount());
            } else if (r.hasCheckpoint()) {
                if (row2.length() > 0) row2.append(ChatColor.DARK_GRAY).append("  ");
                row2.append(ChatColor.GREEN).append("💾 #").append(formatCount(r.getCheckpointTick()));
            }
        }
        if (row2.length() == 0) return row1.toString();
        if (row1.length() == 0) return row2.toString();
        return row1 + "\n" + row2;
    }

    private static void renderBossBar(Player player, PlayerHudState st, SpigotRegionEngine r) {
        double target = r.getTargetTps();
        double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
        double pct = r.getHoldUpPct();
        double progress = r.isWarpActive()
                ? Math.min(1.0, (double) r.getWarpExecutedTicks() / Math.max(1L, r.getWarpRequestedTicks()))
                : (r.isPaused() ? 1.0 : Math.max(0.0, Math.min(1.0, pct / 100.0)));
        BarColor color = r.isWarpActive() ? BarColor.PURPLE
                : (r.isPaused() ? BarColor.WHITE
                : (pct < 70.0 ? BarColor.RED : (pct < 92.0 ? BarColor.YELLOW : (r.getRate() < 1.0 ? BarColor.BLUE : BarColor.GREEN))));
        String title = formatActionBar(r, HudProfile.PRESET_TIMING, tickCounter);
        if (st.bossBar == null) {
            st.bossBar = Bukkit.createBossBar(title, color, BarStyle.SOLID);
            st.bossBar.addPlayer(player);
        } else {
            st.bossBar.setTitle(title);
            st.bossBar.setColor(color);
            if (!st.bossBar.getPlayers().contains(player)) {
                st.bossBar.addPlayer(player);
            }
        }
        st.bossBar.setProgress(progress);
        st.bossBar.setVisible(true);
    }

    private static void hideBossBar(PlayerHudState st) {
        if (st.bossBar != null) {
            st.bossBar.removeAll();
            st.bossBar.setVisible(false);
            st.bossBar = null;
        }
    }

    public static void sendHudStatus(Player player, HudMode active, int mask) {
        TextComponent line = new TextComponent(ChatColor.AQUA + "⚡ " + ChatColor.GRAY + "HUD ");
        line.addExtra(pill("Compact", "/nuc hud compact", "Minimal single pill above hotbar", active == HudMode.COMPACT));
        line.addExtra(" ");
        line.addExtra(pill("Cockpit", "/nuc hud cockpit", "Adaptive telemetry bar", active == HudMode.BAR && mask == HudProfile.PRESET_COCKPIT));
        line.addExtra(" ");
        line.addExtra(pill("Debug", "/nuc hud debug", "BossBar + full telemetry bar", active == HudMode.DEBUG));
        line.addExtra(" ");
        line.addExtra(pill("Boss", "/nuc hud boss", "Top progress bar", active == HudMode.BOSS));
        line.addExtra(" ");
        line.addExtra(actionPill("📌 Pin 3D", "/nuc hud pin", "Pin composable 3D HUD panel onto nearest region face", ChatColor.YELLOW));
        line.addExtra(" ");
        line.addExtra(pill("Off", "/nuc hud off", "Hide HUD", active == HudMode.OFF));
        player.spigot().sendMessage(line);

        if (active != HudMode.OFF && active.usesActionBar()) {
            TextComponent w = new TextComponent(ChatColor.DARK_GRAY + "  Widgets ");
            String[][] defs = {
                    {"Speed", "speed", String.valueOf(HudProfile.WIDGET_SPEED)},
                    {"Scope", "scope", String.valueOf(HudProfile.WIDGET_SCOPE)},
                    {"Probes", "probes", String.valueOf(HudProfile.WIDGET_PROBES)},
                    {"Timing", "timing", String.valueOf(HudProfile.WIDGET_TIMING)},
                    {"Status", "status", String.valueOf(HudProfile.WIDGET_STATUS)},
            };
            for (int i = 0; i < defs.length; i++) {
                if (i > 0) w.addExtra(" ");
                int bit = Integer.parseInt(defs[i][2]);
                boolean on = HudProfile.has(mask, bit);
                w.addExtra(actionPill(
                        defs[i][0],
                        "/nuc hud widget " + defs[i][1] + (on ? " off" : " on"),
                        (on ? "Hide " : "Show ") + defs[i][0] + " widget",
                        on ? ChatColor.GREEN : ChatColor.DARK_GRAY
                ));
            }
            player.spigot().sendMessage(w);
        }
    }

    public static void sendPinnedControls(Player player, String regionName, String headline, int mask) {
        String preset = HudProfile.presetLabelForMask(mask);
        TextComponent line = new TextComponent(ChatColor.AQUA + "⚡ " + ChatColor.WHITE + ChatColor.BOLD + regionName
                + ChatColor.GREEN + " · " + headline + "  ");
        for (String p : HudProfile.PRESET_NAMES) {
            String lbl = Character.toUpperCase(p.charAt(0)) + p.substring(1);
            line.addExtra(pill(lbl, "/nuc hud pin preset " + p + " " + regionName,
                    "Switch pinned 3D panel to '" + p + "'", p.equals(preset)));
            line.addExtra(" ");
        }
        line.addExtra(actionPill("✕ Unpin", "/nuc hud unpin " + regionName, "Remove pinned 3D HUDs", ChatColor.RED));
        player.spigot().sendMessage(line);
    }

    private static TextComponent pill(String label, String cmd, String hover, boolean active) {
        return actionPill(label, cmd, hover, active ? ChatColor.AQUA : ChatColor.GRAY);
    }

    public static TextComponent actionPill(String label, String cmd, String hover, ChatColor color) {
        TextComponent c = new TextComponent("[" + label + "]");
        c.setColor(color);
        c.setBold(color == ChatColor.AQUA || color == ChatColor.GREEN);
        c.setClickEvent(new ClickEvent(ClickEvent.Action.RUN_COMMAND, cmd));
        c.setHoverEvent(new HoverEvent(HoverEvent.Action.SHOW_TEXT, new Text(hover)));
        return c;
    }

    private static String formatCount(long v) {
        if (v >= 1_000_000L) return String.format(Locale.ROOT, "%.2fM", v / 1_000_000.0);
        return String.format(Locale.ROOT, "%,d", v);
    }
}
