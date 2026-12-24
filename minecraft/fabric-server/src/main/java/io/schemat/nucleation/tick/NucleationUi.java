package io.schemat.nucleation.tick;

import net.minecraft.ChatFormatting;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.network.chat.ClickEvent;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.HoverEvent;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.TextColor;
import net.minecraft.server.level.ServerPlayer;

import java.util.Collection;
import java.util.List;
import java.util.Locale;

/**
 * Shared chat UI design system for Nucleation:
 * consistent color hierarchy, non-wrapping compact dashboards, tabbed region
 * controls, clickable categorized help, and clean single-line feedback with
 * zero op-broadcast chat spam.
 */
public final class NucleationUi {
    public static final String TAB_SPEED = "speed";
    public static final String TAB_TIME = "time";
    public static final String TAB_VISUALS = "visuals";
    public static final String TAB_TOOLS = "tools";
    public static final String TAB_CONFIG = "config";

    private NucleationUi() {}

    // -------------------------------------------------------------------------
    // Core Primitives
    // -------------------------------------------------------------------------

    public static MutableComponent brand() {
        return Component.literal("⚡ ").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD);
    }

    public static MutableComponent regionPrefix(String regionName) {
        return Component.literal("⚡ ").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                .append(Component.literal(regionName).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" · ").withStyle(ChatFormatting.DARK_GRAY));
    }

    public static void ok(CommandSourceStack src, String message) {
        src.sendSuccess(() -> brand().append(Component.literal(message).withStyle(ChatFormatting.GRAY)), false);
    }

    public static void okRegion(CommandSourceStack src, RegionEngine r, String message) {
        src.sendSuccess(() -> regionPrefix(r.getName())
                .append(Component.literal(message).withStyle(ChatFormatting.GRAY)), false);
    }

    public static void okRegion(CommandSourceStack src, String regionName, Component body) {
        src.sendSuccess(() -> regionPrefix(regionName).append(body), false);
    }

    public static void fail(CommandSourceStack src, String message) {
        src.sendFailure(Component.literal("✖ " + message).withStyle(ChatFormatting.RED));
    }

    public static MutableComponent pill(String label, String command, String hover, ChatFormatting color) {
        return Component.literal("[" + label + "]").withStyle(s -> s
                .withColor(color)
                .withClickEvent(new ClickEvent.RunCommand(command))
                .withHoverEvent(new HoverEvent.ShowText(Component.literal(hover))));
    }

    public static MutableComponent primaryPill(String label, String command, String hover, ChatFormatting color) {
        return Component.literal("[" + label + "]").withStyle(s -> s
                .withColor(color)
                .withBold(true)
                .withClickEvent(new ClickEvent.RunCommand(command))
                .withHoverEvent(new HoverEvent.ShowText(Component.literal(hover))));
    }

    public static MutableComponent activePill(String label, String command, String hover, ChatFormatting color) {
        return Component.literal("[● " + label + "]").withStyle(s -> s
                .withColor(color)
                .withBold(true)
                .withClickEvent(new ClickEvent.RunCommand(command))
                .withHoverEvent(new HoverEvent.ShowText(Component.literal(hover))));
    }

    public static MutableComponent suggestPill(String label, String command, String hover, ChatFormatting color) {
        return Component.literal("[" + label + "]").withStyle(s -> s
                .withColor(color)
                .withBold(true)
                .withClickEvent(new ClickEvent.SuggestCommand(command))
                .withHoverEvent(new HoverEvent.ShowText(Component.literal(hover))));
    }

    public static MutableComponent sep() {
        return Component.literal(" │ ").withStyle(ChatFormatting.DARK_GRAY);
    }

    public static MutableComponent sp() {
        return Component.literal(" ");
    }

    // -------------------------------------------------------------------------
    // Empty State & Region Index
    // -------------------------------------------------------------------------

    public static void sendHudStatus(CommandSourceStack src, NucleationHudManager.HudMode active, int widgetMask) {
        MutableComponent line = brand()
                .append(Component.literal("HUD ").withStyle(ChatFormatting.GRAY))
                .append(hudPill("Compact", "compact", active == NucleationHudManager.HudMode.COMPACT))
                .append(sp())
                .append(hudPill("Cockpit", "cockpit", active == NucleationHudManager.HudMode.BAR && widgetMask == HudProfile.PRESET_COCKPIT))
                .append(sp())
                .append(hudPill("Debug", "debug", active == NucleationHudManager.HudMode.DEBUG))
                .append(sp())
                .append(hudPill("Sidebar", "sidebar", active == NucleationHudManager.HudMode.SIDEBAR))
                .append(sp())
                .append(hudPill("Boss", "boss", active == NucleationHudManager.HudMode.BOSS))
                .append(sp())
                .append(pill("📌 Pin 3D", "/nuc hud pin", "Pin a composable 3D glass panel onto the nearest region face", ChatFormatting.YELLOW))
                .append(sp())
                .append(hudPill("Off", "off", active == NucleationHudManager.HudMode.OFF));
        src.sendSuccess(() -> line, false);
        if (active != NucleationHudManager.HudMode.OFF && active.usesActionBar()) {
            MutableComponent widgets = Component.literal("  Widgets ").withStyle(ChatFormatting.DARK_GRAY);
            String[][] wDefs = {
                    {"Speed", "speed", String.valueOf(HudProfile.WIDGET_SPEED)},
                    {"Scope", "scope", String.valueOf(HudProfile.WIDGET_SCOPE)},
                    {"Probes", "probes", String.valueOf(HudProfile.WIDGET_PROBES)},
                    {"Timing", "timing", String.valueOf(HudProfile.WIDGET_TIMING)},
                    {"Status", "status", String.valueOf(HudProfile.WIDGET_STATUS)},
            };
            for (int i = 0; i < wDefs.length; i++) {
                int bit = Integer.parseInt(wDefs[i][2]);
                boolean on = HudProfile.has(widgetMask, bit);
                if (i > 0) widgets.append(sp());
                widgets.append(on
                        ? primaryPill(wDefs[i][0], "/nuc hud widget " + wDefs[i][1] + " off", "Hide " + wDefs[i][0] + " widget", ChatFormatting.GREEN)
                        : pill(wDefs[i][0], "/nuc hud widget " + wDefs[i][1] + " on", "Show " + wDefs[i][0] + " widget", ChatFormatting.DARK_GRAY));
            }
            src.sendSuccess(() -> widgets, false);
        }
    }

    public static void sendHudStatus(CommandSourceStack src, NucleationHudManager.HudMode active) {
        sendHudStatus(src, active, HudProfile.PRESET_COCKPIT);
    }

    public static void sendPinnedHudControls(CommandSourceStack src, String regionName, String headline, int mask) {
        String preset = HudProfile.presetLabelForMask(mask);
        MutableComponent line = brand()
                .append(Component.literal(regionName).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" · " + headline + "  ").withStyle(ChatFormatting.GREEN))
                .append(pinPresetPill("Compact", "compact", regionName, "compact".equals(preset)))
                .append(sp())
                .append(pinPresetPill("Cockpit", "cockpit", regionName, "cockpit".equals(preset)))
                .append(sp())
                .append(pinPresetPill("Probes", "probes", regionName, "probes".equals(preset)))
                .append(sp())
                .append(pinPresetPill("Timing", "timing", regionName, "timing".equals(preset)))
                .append(sp())
                .append(pinPresetPill("Debug", "debug", regionName, "debug".equals(preset)))
                .append(sp())
                .append(pill("✕ Unpin", "/nuc hud unpin " + regionName, "Remove pinned 3D HUDs from this region", ChatFormatting.RED));
        src.sendSuccess(() -> line, false);
    }

    private static MutableComponent pinPresetPill(String label, String preset, String regionName, boolean active) {
        String cmd = "/nuc hud pin preset " + preset + " " + regionName;
        String hover = "Switch pinned 3D panel to '" + preset + "' preset (" + HudProfile.describeWidgets(HudProfile.maskForPreset(preset)) + ")";
        return active
                ? primaryPill(label, cmd, hover, ChatFormatting.AQUA)
                : pill(label, cmd, hover, ChatFormatting.GRAY);
    }

    private static MutableComponent hudPill(String label, String key, boolean active) {
        String cmd = "/nuc hud " + key;
        String hover = switch (key) {
            case "compact" -> "Minimal single glass pill above hotbar (stays out of the way)";
            case "cockpit", "bar" -> "Adaptive 2x HiDPI glass cockpit + 8-bar oscilloscope, live probes & cloud RTT";
            case "debug" -> "Full telemetry preset: Sidebar card + Cockpit glass bar together";
            case "sidebar" -> "Clean translucent right-edge card (no red numbers, zero ActionBar conflict)";
            case "boss" -> "Top progress bar showing live TPS hold-up %";
            default -> "Hide Nucleation HUD";
        };
        return active
                ? primaryPill(label, cmd, hover, ChatFormatting.AQUA)
                : pill(label, cmd, hover, "off".equals(key) ? ChatFormatting.GRAY : ChatFormatting.WHITE);
    }

    public static void sendEmptyMenu(CommandSourceStack src) {
        MutableComponent line1 = brand()
                .append(Component.literal("Nucleation").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" · no active regions").withStyle(ChatFormatting.GRAY));
        MutableComponent line2 = Component.literal("  ")
                .append(suggestPill("+ Bind", "/nuc bind ", "Bind your WorldEdit selection (type a region name)", ChatFormatting.AQUA))
                .append(sp())
                .append(suggestPill("📌 Paste", "/nuc paste ", "Load a .snbt / .schem / .litematic with 3D ghost preview", ChatFormatting.GREEN))
                .append(sp())
                .append(pill("HUD", "/nuc hud", "Toggle live ActionBar telemetry", ChatFormatting.YELLOW))
                .append(sp())
                .append(pill("? Help", "/nuc help", "Browse categorized commands", ChatFormatting.GRAY));
        src.sendSuccess(() -> line1, false);
        src.sendSuccess(() -> line2, false);
    }

    public static void sendRegionList(CommandSourceStack src) {
        Collection<RegionEngine> all = NucleationRegionManager.all();
        if (all.isEmpty()) {
            sendEmptyMenu(src);
            return;
        }
        MutableComponent header = brand()
                .append(Component.literal("Regions").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" (" + all.size() + ")  ").withStyle(ChatFormatting.GRAY))
                .append(suggestPill("+ Bind", "/nuc bind ", "Bind current WorldEdit selection", ChatFormatting.AQUA))
                .append(sp())
                .append(suggestPill("📌 Paste", "/nuc paste ", "Load a schematic with 3D placement ghost", ChatFormatting.GREEN))
                .append(sp())
                .append(pill("HUD", "/nuc hud", "Toggle live ActionBar HUD", ChatFormatting.YELLOW))
                .append(sp())
                .append(pill("?", "/nuc help", "Categorized help", ChatFormatting.GRAY));
        src.sendSuccess(() -> header, false);

        for (RegionEngine r : all) {
            RegionEngine.StepStats st = r.getLastStats();
            ChatFormatting tierColor = tierColor(st.tier());
            String n = r.getName();
            String speedStr;
            ChatFormatting speedColor;
            if (r.isWarpActive()) {
                speedStr = "Warping";
                speedColor = ChatFormatting.LIGHT_PURPLE;
            } else if (r.isPaused()) {
                speedStr = "Paused";
                speedColor = ChatFormatting.YELLOW;
            } else {
                double target = r.getTargetTps();
                double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
                double pct = r.getHoldUpPct();
                speedStr = String.format(Locale.ROOT, "%s TPS (%s)",
                        RegionEngine.formatTps(actual), RegionEngine.formatRate(r.getRate()));
                speedColor = (r.getRate() < 1.0 && pct >= 90.0) ? ChatFormatting.AQUA : RegionEngine.holdUpColor(pct);
            }

            MutableComponent row = Component.literal("  ● ").withStyle(tierColor)
                    .append(Component.literal(n).withStyle(s -> s
                            .withColor(ChatFormatting.WHITE)
                            .withBold(true)
                            .withClickEvent(new ClickEvent.RunCommand("/nuc ui speed " + n))
                            .withHoverEvent(new HoverEvent.ShowText(Component.literal("Open dashboard for '" + n + "'")))))
                    .append(Component.literal("  " + st.modeName()).withStyle(tierColor))
                    .append(Component.literal("  " + speedStr + "  ").withStyle(speedColor))
                    .append(pill("Open", "/nuc ui speed " + n, "Open controls for '" + n + "'", ChatFormatting.AQUA))
                    .append(sp())
                    .append(r.isPaused()
                            ? pill("▶", "/nuc resume " + n, "Resume '" + n + "'", ChatFormatting.GREEN)
                            : pill("⏸", "/nuc pause " + n, "Pause '" + n + "'", ChatFormatting.YELLOW))
                    .append(sp())
                    .append(pill("✕", "/nuc unbind " + n, "Sync blocks and unbind '" + n + "'", ChatFormatting.RED));
            src.sendSuccess(() -> row, false);
        }
    }

    // -------------------------------------------------------------------------
    // Tabbed Compact Region Dashboard (Always 4 crisp non-wrapping lines!)
    // -------------------------------------------------------------------------

    public static void sendDashboard(CommandSourceStack src, RegionEngine r, String requestedTab) {
        String tab = normalizeTab(requestedTab);
        RegionEngine.StepStats st = r.getLastStats();
        ChatFormatting tierCol = tierColor(st.tier());
        String n = r.getName();

        double targetTps = r.getTargetTps();
        double actualTps = r.hasTpsMeasurement() ? r.getActualTps() : targetTps;
        double holdUpPct = r.getHoldUpPct();
        double rate = r.getRate();
        String bottleneck = r.getBottleneckLabel();
        int overflow = r.getPendingOverflowBlocks();
        int mapCount = r.getOverlappingMapCount();

        ChatFormatting healthCol = r.isWarpActive()
                ? ChatFormatting.LIGHT_PURPLE
                : (r.isPaused()
                        ? ChatFormatting.YELLOW
                        : (rate < 1.0 && holdUpPct >= 90.0 ? ChatFormatting.AQUA : RegionEngine.holdUpColor(holdUpPct)));

        String speedBadge = r.isWarpActive()
                ? String.format(Locale.ROOT, "Warping %,d/%,d", r.getWarpExecutedTicks(), r.getWarpRequestedTicks())
                : (r.isPaused()
                        ? "Paused"
                        : String.format(Locale.ROOT, "%s TPS (%s · %.0f%%)",
                                RegionEngine.formatTps(actualTps), RegionEngine.formatRate(rate), holdUpPct));

        String techHover = String.format(
                Locale.ROOT,
                "%s (%dx%dx%d = %,d blocks)\nTarget: %s TPS (%s) · Actual: %s TPS (%.1f%%)\nSim: %.2f ms · Flush: %.2f ms (%d deltas%s, budget %dms)\nTotal ticks: %,d · Checkpoint: %s\nMaps: %d · Visuals: %s · Shader: %s\nJIT: %,d B · Plans: %d",
                st.technicalTierName(),
                r.getBox().getXSpan(), r.getBox().getYSpan(), r.getBox().getZSpan(),
                r.getVolume(),
                RegionEngine.formatTps(targetTps), RegionEngine.formatRate(rate),
                RegionEngine.formatTps(actualTps), holdUpPct,
                r.getAvgSimMs(), r.getAvgFlushMs(),
                r.getLastBlockDeltas(),
                overflow > 0 ? " +" + overflow + " queued" : "",
                r.getFlushBudgetMs(),
                st.totalTicks(),
                r.hasCheckpoint() ? "@" + r.getCheckpointTick() : "none",
                mapCount,
                r.describeVisualModeFriendly(),
                r.getShaderStyleName(),
                st.jitCodeBytes(),
                st.compiledCompiles()
        );

        // Line 1: Header with hoverable telemetry + compact nav
        MutableComponent header = Component.literal("⚡ ").withStyle(tierCol, ChatFormatting.BOLD)
                .append(Component.literal(n).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" · ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal(st.modeName()).withStyle(s -> s
                        .withColor(tierCol)
                        .withBold(true)
                        .withHoverEvent(new HoverEvent.ShowText(Component.literal(techHover)))))
                .append(Component.literal(" · ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal(speedBadge).withStyle(s -> s
                        .withColor(healthCol)
                        .withBold(true)
                        .withHoverEvent(new HoverEvent.ShowText(Component.literal(techHover)))));
        if (!"holding".equals(bottleneck)) {
            header.append(Component.literal(" [" + bottleneck + "]").withStyle(ChatFormatting.RED));
        }
        String refusal = r.getRefusal();
        if (refusal != null) {
            header.append(Component.literal(" ⚠ " + refusal).withStyle(ChatFormatting.RED));
        }
        if (src.getPlayer() != null) {
            int count = NucleationRegionManager.all().size();
            header.append(Component.literal("  "))
                    .append(pill("Regions:" + count, "/nuc list", "All bound regions", ChatFormatting.GRAY))
                    .append(sp())
                    .append(pill("?", "/nuc help", "Quick command guide", ChatFormatting.DARK_GRAY));
        }
        src.sendSuccess(() -> header, false);

        if (src.getPlayer() == null) {
            return;
        }

        // Line 2: Clean 5-tab bar
        MutableComponent tabs = Component.literal("  ")
                .append(tabPill("Speed", TAB_SPEED, tab, n))
                .append(sp())
                .append(tabPill("Time", TAB_TIME, tab, n))
                .append(sp())
                .append(tabPill("Visuals", TAB_VISUALS, tab, n))
                .append(sp())
                .append(tabPill("Debug", TAB_TOOLS, tab, n))
                .append(sp())
                .append(tabPill("Config", TAB_CONFIG, tab, n));
        src.sendSuccess(() -> tabs, false);

        // Lines 3–4: Active tab body (always 2 tight lines!)
        switch (tab) {
            case TAB_TIME -> sendTimeTab(src, r);
            case TAB_VISUALS -> sendVisualsTab(src, r);
            case TAB_TOOLS -> sendToolsTab(src, r);
            case TAB_CONFIG -> sendConfigTab(src, r);
            default -> sendSpeedTab(src, r);
        }
    }

    private static MutableComponent tabPill(String label, String key, String activeTab, String regionName) {
        String cmd = "/nuc ui " + key + " " + regionName;
        if (key.equals(activeTab)) {
            return activePill(label, cmd, "Viewing " + label + " controls", ChatFormatting.AQUA);
        }
        return pill(label, cmd, "Open " + label + " controls", ChatFormatting.GRAY);
    }

    private static void sendSpeedTab(CommandSourceStack src, RegionEngine r) {
        String n = r.getName();
        double rate = r.getRate();
        MutableComponent row1 = Component.literal("  ")
                .append(r.isPaused()
                        ? primaryPill("▶ Play", "/nuc resume " + n, "Resume ticking '" + n + "'", ChatFormatting.GREEN)
                        : primaryPill("⏸ Pause", "/nuc pause " + n, "Pause ticking '" + n + "'", ChatFormatting.YELLOW))
                .append(sp())
                .append(pill("+1t", "/nuc step 1 " + n, "Step 1 tick while paused", ChatFormatting.AQUA))
                .append(sep())
                .append(ratePill("2 TPS", 0.1, rate, n))
                .append(sp())
                .append(ratePill("5 TPS", 0.25, rate, n))
                .append(sp())
                .append(ratePill("20", 1.0, rate, n))
                .append(sp())
                .append(ratePill("10×", 10.0, rate, n))
                .append(sp())
                .append(ratePill("100×", 100.0, rate, n));

        MutableComponent row2 = Component.literal("  ")
                .append(r.isWarpActive()
                        ? primaryPill("■ Stop Warp", "/nuc stop " + n, "Cancel running background warp", ChatFormatting.RED)
                        : pill("⚡ Warp 1kt", "/nuc warp 1000 " + n, "Fast-forward 1,000 ticks in background", ChatFormatting.LIGHT_PURPLE))
                .append(sp())
                .append(pill("💾 Save", "/nuc save " + n, "Save instant checkpoint", ChatFormatting.GREEN))
                .append(sp())
                .append(pill("↩ Rewind", "/nuc rewind " + n, "Restore last checkpoint", ChatFormatting.GOLD))
                .append(sep())
                .append(suggestPill("📌 Paste", "/nuc paste ", "Load a schematic with 3D ghost", ChatFormatting.AQUA))
                .append(sp())
                .append(pill("✕ Unbind", "/nuc unbind " + n, "Sync blocks and return to vanilla", ChatFormatting.RED));

        src.sendSuccess(() -> row1, false);
        src.sendSuccess(() -> row2, false);
    }

    private static MutableComponent ratePill(String label, double targetRate, double currentRate, String n) {
        boolean active = Math.abs(currentRate - targetRate) < Math.max(0.005, targetRate * 0.02);
        String hover = String.format(Locale.ROOT, "Set speed to %s (%.1f TPS)",
                RegionEngine.formatRate(targetRate), targetRate * 20.0);
        String cmd = "/nuc rate " + targetRate + " " + n;
        return active
                ? primaryPill(label, cmd, hover, ChatFormatting.AQUA)
                : pill(label, cmd, hover, ChatFormatting.WHITE);
    }

    private static void sendTimeTab(CommandSourceStack src, RegionEngine r) {
        String n = r.getName();
        long[] hist = r.getHistoryInfo();
        boolean rec = hist[0] != 0L;
        MutableComponent row1 = Component.literal("  ")
                .append(pill("💾 Save", "/nuc save " + n, "Save state checkpoint", ChatFormatting.GREEN))
                .append(sp())
                .append(pill("↩ Rewind", "/nuc rewind " + n, "Restore last saved checkpoint", ChatFormatting.GOLD))
                .append(sep())
                .append(rec
                        ? primaryPill("● Rec (" + hist[1] + ")", "/nuc record off " + n, "Stop recording tick history", ChatFormatting.RED)
                        : pill("○ Rec", "/nuc record on " + n, "Record tick history for time-travel scrubbing", ChatFormatting.GOLD))
                .append(sp())
                .append(pill("Clear", "/nuc record clear " + n, "Free recorded tick frames", ChatFormatting.GRAY));

        MutableComponent row2 = Component.literal("  ")
                .append(pill("◀-10", "/nuc back 10 " + n, "Scrub back 10 ticks", ChatFormatting.AQUA))
                .append(sp())
                .append(pill("◀-1", "/nuc back 1 " + n, "Scrub back 1 tick", ChatFormatting.AQUA))
                .append(sp())
                .append(pill("▶+1", "/nuc fwd 1 " + n, "Scrub forward 1 tick", ChatFormatting.AQUA))
                .append(sp())
                .append(pill("▶+10", "/nuc fwd 10 " + n, "Scrub forward 10 ticks", ChatFormatting.AQUA))
                .append(sep())
                .append(pill("Warp Idle", "/nuc warp idle " + n, "Fast-forward until settled", ChatFormatting.LIGHT_PURPLE))
                .append(sp())
                .append(pill("■ Stop", "/nuc stop " + n, "Cancel warp", ChatFormatting.RED));

        src.sendSuccess(() -> row1, false);
        src.sendSuccess(() -> row2, false);
    }

    private static void sendVisualsTab(CommandSourceStack src, RegionEngine r) {
        String n = r.getName();
        int s = r.getShaderStyle();
        MutableComponent row1 = Component.literal("  Shader ")
                .withStyle(ChatFormatting.GRAY)
                .append(stylePill("Field", "field", s == NucleationPackServer.STYLE_FIELD, n))
                .append(sp())
                .append(stylePill("Frame", "frame", s == NucleationPackServer.STYLE_FRAME, n))
                .append(sp())
                .append(stylePill("Grid", "grid", s == NucleationPackServer.STYLE_GRID, n))
                .append(sp())
                .append(stylePill("Corners", "corners", s == NucleationPackServer.STYLE_CORNERS, n))
                .append(sp())
                .append(stylePill("Wave", "wavefront", s == NucleationPackServer.STYLE_WAVEFRONT, n))
                .append(sp())
                .append(stylePill("Heat", "heatmap", s == NucleationPackServer.STYLE_HEATMAP, n))
                .append(sp())
                .append(stylePill("Off", "off", s == NucleationPackServer.STYLE_OFF, n));
        MutableComponent demoRow = Component.literal("  Demo ")
                .withStyle(ChatFormatting.GRAY)
                .append(stylePill("Optics", "optics", s == NucleationPackServer.STYLE_OPTICS, n))
                .append(sp())
                .append(stylePill("Plasma", "plasma", s == NucleationPackServer.STYLE_PLASMA, n))
                .append(sp())
                .append(stylePill("Crystal", "crystal", s == NucleationPackServer.STYLE_CRYSTAL, n))
                .append(sp())
                .append(stylePill("Singularity", "singularity", s == NucleationPackServer.STYLE_SINGULARITY, n))
                .append(sp())
                .append(stylePill("Mandelbulb", "mandelbulb", s == NucleationPackServer.STYLE_MANDELBULB, n));

        String vm = r.describeVisualMode();
        ServerPlayer sp = src.getPlayer();
        NucleationHudManager.HudMode hudMode = sp != null
                ? NucleationHudManager.getMode(sp.getUUID())
                : NucleationHudManager.HudMode.OFF;
        MutableComponent row2 = Component.literal("  Filter ")
                .withStyle(ChatFormatting.GRAY)
                .append(visPill("All", "all", "all".equals(vm), n))
                .append(sp())
                .append(visPill("NoDust", "nodust", "nodust".equals(vm), n))
                .append(sp())
                .append(visPill("Display", "display", "display".equals(vm), n))
                .append(sp())
                .append(visPill("Map", "map", "map".equals(vm), n))
                .append(sep())
                .append(pill("Sync", "/nuc sync " + n, "Force-flush all skipped visual blocks", ChatFormatting.GREEN));

        MutableComponent row3 = Component.literal("  HUD ")
                .withStyle(ChatFormatting.GRAY)
                .append(hudPill("Compact", "compact", hudMode == NucleationHudManager.HudMode.COMPACT))
                .append(sp())
                .append(hudPill("Cockpit", "cockpit", hudMode == NucleationHudManager.HudMode.BAR))
                .append(sp())
                .append(hudPill("Debug", "debug", hudMode == NucleationHudManager.HudMode.DEBUG))
                .append(sp())
                .append(hudPill("Sidebar", "sidebar", hudMode == NucleationHudManager.HudMode.SIDEBAR))
                .append(sp())
                .append(hudPill("Boss", "boss", hudMode == NucleationHudManager.HudMode.BOSS))
                .append(sp())
                .append(hudPill("Off", "off", hudMode == NucleationHudManager.HudMode.OFF))
                .append(sep())
                .append(r.getPinnedHudCount() > 0
                        ? primaryPill("📌 Pin (" + r.getPinnedHudCount() + ")", "/nuc hud pin " + n,
                                "Pin another 3D glass HUD onto the face you're looking at", ChatFormatting.AQUA)
                        : pill("📌 Pin", "/nuc hud pin " + n,
                                "Pin a 3D glass HUD directly onto this region's surface", ChatFormatting.GREEN));
        if (r.getPinnedHudCount() > 0) {
            row3.append(sp()).append(pill("✕", "/nuc hud unpin " + n, "Unpin 3D HUDs from this region", ChatFormatting.RED));
        }

        src.sendSuccess(() -> row1, false);
        src.sendSuccess(() -> demoRow, false);
        src.sendSuccess(() -> row2, false);
        src.sendSuccess(() -> row3, false);
    }

    private static MutableComponent stylePill(String label, String key, boolean active, String n) {
        String cmd = "/nuc shader " + key + " " + n;
        return active
                ? primaryPill(label, cmd, "Active shader overlay", ChatFormatting.AQUA)
                : pill(label, cmd, "Switch shader overlay to " + label, ChatFormatting.WHITE);
    }

    private static MutableComponent visPill(String label, String key, boolean active, String n) {
        String cmd = "/nuc visual " + key + " " + n;
        return active
                ? primaryPill(label, cmd, "Active visual filter", ChatFormatting.AQUA)
                : pill(label, cmd, "Switch visual filter to " + label, ChatFormatting.WHITE);
    }

    private static void sendToolsTab(CommandSourceStack src, RegionEngine r) {
        String n = r.getName();
        MutableComponent row1 = Component.literal("  Probes ")
                .withStyle(ChatFormatting.GRAY)
                .append(pill("+ Probe", "/nuc probe", "Attach probe to looked-at block", ChatFormatting.LIGHT_PURPLE))
                .append(sp())
                .append(suggestPill("+ Bus", "/nuc probe bus data 8", "Auto-probe a multi-bit bus starting at looked-at block", ChatFormatting.LIGHT_PURPLE))
                .append(sp())
                .append(pill("Wand", "/nuc probe wand", "Right-click: probe · Sneak+Right-click: breakpoint", ChatFormatting.AQUA))
                .append(sp())
                .append(pill("List:" + r.getProbeCount(), "/nuc probe list " + n, "Open live multimeter readout", ChatFormatting.WHITE))
                .append(sep())
                .append(r.isScopeVisible()
                        ? primaryPill("Scope:ON", "/nuc scope off " + n, "Hide 3D Logic Analyzer panel", ChatFormatting.GREEN)
                        : pill("Scope", "/nuc scope " + n, "Place floating 3D Logic Analyzer", ChatFormatting.AQUA))
                .append(sp())
                .append(pill("VCD", "/nuc scope export " + n, "Export 64-tick GTKWave .vcd trace", ChatFormatting.GRAY));

        MutableComponent row2 = Component.literal("  Debug  ").withStyle(ChatFormatting.GRAY);
        if (r.isBreakpointArmed()) {
            row2.append(primaryPill("🎯 " + r.getBreakpointSummary(), "/nuc break " + n, "Inspect active hardware breakpoint", ChatFormatting.GOLD))
                    .append(sp())
                    .append(pill("✕ Disarm", "/nuc break clear " + n, "Disarm hardware breakpoint", ChatFormatting.RED));
        } else if (r.isBreakpointHit()) {
            row2.append(primaryPill("🎯 HIT " + r.getBreakpointSummary(), "/nuc break " + n, "Open breakpoint scrub controls", ChatFormatting.YELLOW))
                    .append(sp())
                    .append(pill("◀-1t", "/nuc back 1 " + n, "Scrub back 1 tick", ChatFormatting.AQUA))
                    .append(sp())
                    .append(pill("▶+1t", "/nuc step 1 " + n, "Step forward 1 tick", ChatFormatting.GREEN))
                    .append(sp())
                    .append(pill("Re-arm", "/nuc break arm " + n, "Re-arm breakpoint & resume", ChatFormatting.GOLD));
        } else {
            row2.append(pill("🎯 Breakpoints", "/nuc break " + n, "Open hardware breakpoint panel", ChatFormatting.GOLD));
            if (r.getProbeCount() > 0) {
                row2.append(sp())
                        .append(pill("Break Here", "/nuc break here", "Arm rising-edge breakpoint on looked-at block", ChatFormatting.YELLOW));
            }
        }
        row2.append(sep())
                .append(pill("Fuzz", "/nuc fuzz quick door " + n, "Run 64-seed reliability fuzz", ChatFormatting.GOLD))
                .append(sp())
                .append(pill("Evolve", "/nuc evolve 20 32 fast " + n, "Optimize repeater/comparator timings", ChatFormatting.LIGHT_PURPLE))
                .append(sp())
                .append(pill("Apply", "/nuc evolve apply " + n, "Apply winning evolved timings", ChatFormatting.GREEN));

        src.sendSuccess(() -> row1, false);
        src.sendSuccess(() -> row2, false);
    }

    // -------------------------------------------------------------------------
    // Unified Probe, Scope & Breakpoint Panels
    // -------------------------------------------------------------------------

    public static void sendProbeList(CommandSourceStack src, RegionEngine r, int[] packed) {
        String n = r.getName();
        ProbeScopeModel.FrameSnapshot frame = ProbeScopeModel.decode(packed);
        if (frame.count() <= 0) {
            MutableComponent empty = regionPrefix(n)
                    .append(Component.literal("No probes attached  ").withStyle(ChatFormatting.GRAY))
                    .append(pill("+ Probe", "/nuc probe", "Attach probe to looked-at block", ChatFormatting.AQUA))
                    .append(sp())
                    .append(pill("Wand", "/nuc probe wand", "Right-click: probe · Sneak+Right-click: breakpoint", ChatFormatting.YELLOW))
                    .append(sp())
                    .append(suggestPill("+ Bus", "/nuc probe bus data 8", "Auto-probe multi-bit redstone bus", ChatFormatting.LIGHT_PURPLE));
            src.sendSuccess(() -> empty, false);
            return;
        }

        String badge = frame.modeBadge(
                r.getBreakpointChannel(), r.isBreakpointArmed(), r.getBreakpointMode(), r.getBreakpointThreshold());
        MutableComponent header = regionPrefix(n)
                .append(Component.literal("Probes (" + frame.count() + ") ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(badge + "  ").withStyle(r.isBreakpointArmed() ? ChatFormatting.GOLD : ChatFormatting.AQUA, ChatFormatting.BOLD))
                .append(r.isScopeVisible()
                        ? primaryPill("Scope:ON", "/nuc scope off " + n, "Hide 3D Logic Analyzer", ChatFormatting.GREEN)
                        : pill("Scope", "/nuc scope " + n, "Place 3D Logic Analyzer", ChatFormatting.AQUA))
                .append(sp())
                .append(pill("Break", "/nuc break " + n, "Open hardware breakpoint panel", ChatFormatting.GOLD))
                .append(sp())
                .append(pill("VCD", "/nuc scope export " + n, "Export 64-tick VCD trace", ChatFormatting.LIGHT_PURPLE))
                .append(sp())
                .append(pill("Clear", "/nuc probe clear " + n, "Remove all probes", ChatFormatting.RED));
        src.sendSuccess(() -> header, false);

        int ox = r.getBox().minX();
        int oy = r.getBox().minY();
        int oz = r.getBox().minZ();
        for (ProbeScopeModel.ChannelSnapshot ch : frame.channels()) {
            int chId = ch.channelId();
            int wx = ox + ch.relX();
            int wy = oy + ch.relY();
            int wz = oz + ch.relZ();
            String label = r.getProbeLabel(chId);
            TextColor tc = ProbeScopeOverlay.channelTextColor(chId);
            boolean isBrk = r.getBreakpointChannel() == chId && (r.isBreakpointArmed() || r.isBreakpointHit());
            String detailHover = String.format(
                    Locale.ROOT,
                    "CH%d · %s\nPos: (%d, %d, %d)\nSignal: %d · %s · Δt %s\nEdges: %d · Duty: %.0f%%\nClick to rename",
                    chId, label, wx, wy, wz, ch.current(), ch.metricLabel(), ch.deltaLabel(), ch.edges(), ch.dutyX10() / 10.0);

            MutableComponent row = Component.literal("  ")
                    .append(Component.literal(isBrk ? "🎯 " : "● ")
                            .withStyle(s -> s.withColor(isBrk ? TextColor.fromLegacyFormat(ChatFormatting.GOLD) : tc).withBold(true)))
                    .append(Component.literal(String.format(Locale.ROOT, "CH%-2d %-9s ", chId, ProbeScopeModel.truncate(label, 9)))
                            .withStyle(s -> s
                                    .withColor(ChatFormatting.WHITE)
                                    .withClickEvent(new ClickEvent.SuggestCommand("/nuc probe rename " + chId + " "))
                                    .withHoverEvent(new HoverEvent.ShowText(Component.literal(detailHover)))))
                    .append(Component.literal(String.format(Locale.ROOT, "%2d ", ch.current()))
                            .withStyle(ch.current() > 0 ? ChatFormatting.GREEN : ChatFormatting.DARK_GRAY, ChatFormatting.BOLD));

            // Last 16 ticks with dim-baseline / bright-active contrast
            List<ProbeScopeModel.WaveRun> runs = ProbeScopeModel.buildWaveRuns(
                    packed, ch.sampleBase(), -1, ProbeScopeModel.SCOPE_COLUMNS - 16, 16, false);
            for (ProbeScopeModel.WaveRun run : runs) {
                if (run.kind() == 1) {
                    row.append(Component.literal(run.glyphs()).withStyle(s -> s.withColor(tc)));
                } else {
                    row.append(Component.literal(run.glyphs()).withStyle(ChatFormatting.DARK_GRAY));
                }
            }

            ChatFormatting deltaCol = switch (ch.deltaKind()) {
                case 0 -> ChatFormatting.YELLOW;
                case 1 -> ChatFormatting.GREEN;
                case 2 -> ChatFormatting.AQUA;
                default -> ChatFormatting.DARK_GRAY;
            };
            row.append(Component.literal(" " + ch.deltaLabel()).withStyle(deltaCol, ChatFormatting.BOLD))
                    .append(Component.literal(" " + ch.metricLabel() + " ").withStyle(ChatFormatting.GRAY))
                    .append(isBrk
                            ? primaryPill("🎯", "/nuc break clear " + n, "Disarm breakpoint on CH" + chId, ChatFormatting.GOLD)
                            : pill("🎯", "/nuc break " + chId + " rising " + n, "Arm rising-edge breakpoint on CH" + chId, ChatFormatting.YELLOW))
                    .append(sp())
                    .append(pill("Trig", "/nuc scope trigger " + chId + " single " + n, "Single-shot scope trigger on CH" + chId, ChatFormatting.AQUA))
                    .append(sp())
                    .append(pill("×", "/nuc probe remove " + chId + " " + n, "Remove CH" + chId, ChatFormatting.RED));
            src.sendSuccess(() -> row, false);
        }
    }

    public static void sendBreakpointPanel(CommandSourceStack src, RegionEngine r) {
        String n = r.getName();
        if (r.isBreakpointArmed()) {
            String lbl = r.getProbeLabel(r.getBreakpointChannel());
            MutableComponent line = regionPrefix(n)
                    .append(Component.literal("🎯 ARMED ").withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD))
                    .append(Component.literal(r.getBreakpointSummary() + " (" + lbl + ")  ").withStyle(ChatFormatting.WHITE))
                    .append(pill("Scope", "/nuc scope " + n, "Show 3D Logic Analyzer", ChatFormatting.AQUA))
                    .append(sp())
                    .append(pill("✕ Disarm", "/nuc break clear " + n, "Disarm breakpoint", ChatFormatting.RED));
            src.sendSuccess(() -> line, false);
            return;
        }
        if (r.isBreakpointHit()) {
            String lbl = r.getProbeLabel(r.getBreakpointChannel());
            MutableComponent line1 = regionPrefix(n)
                    .append(Component.literal("🎯 HIT ").withStyle(ChatFormatting.YELLOW, ChatFormatting.BOLD))
                    .append(Component.literal(r.getBreakpointSummary() + " (" + lbl + ") @ #" + r.getLastStats().totalTicks() + "  ")
                            .withStyle(ChatFormatting.GRAY))
                    .append(pill("◀ -1t", "/nuc back 1 " + n, "Scrub back 1 tick", ChatFormatting.AQUA))
                    .append(sp())
                    .append(pill("◀ -5t", "/nuc back 5 " + n, "Scrub back 5 ticks", ChatFormatting.AQUA))
                    .append(sp())
                    .append(pill("▶ +1t", "/nuc step 1 " + n, "Step forward 1 tick", ChatFormatting.GREEN))
                    .append(sp())
                    .append(pill("▶ Resume", "/nuc resume " + n, "Resume running", ChatFormatting.GREEN))
                    .append(sp())
                    .append(primaryPill("🎯 Re-arm", "/nuc break arm " + n, "Re-arm breakpoint & resume", ChatFormatting.GOLD))
                    .append(sp())
                    .append(pill("✕ Clear", "/nuc break clear " + n, "Clear breakpoint", ChatFormatting.RED));
            src.sendSuccess(() -> line1, false);
            return;
        }

        int[] packed = r.fetchProbesPacked();
        ProbeScopeModel.FrameSnapshot frame = ProbeScopeModel.decode(packed);
        MutableComponent head = regionPrefix(n)
                .append(Component.literal("Breakpoints").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" · idle  ").withStyle(ChatFormatting.GRAY))
                .append(pill("🎯 Break Here", "/nuc break here", "Auto-probe & arm rising-edge breakpoint on looked-at block", ChatFormatting.GOLD))
                .append(sp())
                .append(pill("Wand", "/nuc probe wand", "Right-click: probe · Sneak+Right-click: breakpoint", ChatFormatting.AQUA));
        src.sendSuccess(() -> head, false);

        if (frame.count() <= 0) {
            src.sendSuccess(() -> Component.literal("  Attach a probe first, or look at a block and click [🎯 Break Here].")
                    .withStyle(ChatFormatting.GRAY), false);
            return;
        }

        MutableComponent pick = Component.literal("  Arm: ").withStyle(ChatFormatting.DARK_GRAY);
        int shown = Math.min(frame.channels().size(), 6);
        for (int i = 0; i < shown; i++) {
            ProbeScopeModel.ChannelSnapshot ch = frame.channels().get(i);
            String lbl = ProbeScopeModel.truncate(r.getProbeLabel(ch.channelId()), 7);
            if (i > 0) pick.append(sp());
            pick.append(pill("CH" + ch.channelId() + " " + lbl + " ↑",
                    "/nuc break " + ch.channelId() + " rising " + n,
                    "Pause on rising edge of CH" + ch.channelId() + " (" + lbl + ")",
                    ChatFormatting.YELLOW));
        }
        if (frame.channels().size() > shown) {
            pick.append(sp()).append(pill("All…", "/nuc probe list " + n, "View all channels", ChatFormatting.GRAY));
        }
        src.sendSuccess(() -> pick, false);
    }

    public static void sendScopeControls(CommandSourceStack src, RegionEngine r, String headline) {
        String n = r.getName();
        MutableComponent msg = regionPrefix(n)
                .append(Component.literal(headline + "  ").withStyle(ChatFormatting.AQUA))
                .append(pill("Re-arm", "/nuc scope arm " + n, "Arm next single-shot edge capture", ChatFormatting.GREEN))
                .append(sp())
                .append(pill("Live", "/nuc scope trigger free " + n, "Switch to live scrolling mode", ChatFormatting.YELLOW))
                .append(sp())
                .append(pill("Break", "/nuc break " + n, "Open hardware breakpoint panel", ChatFormatting.GOLD))
                .append(sp())
                .append(pill("VCD", "/nuc scope export " + n, "Export 64-tick waveform to GTKWave .vcd", ChatFormatting.LIGHT_PURPLE))
                .append(sp())
                .append(pill("Hide", "/nuc scope off " + n, "Hide 3D Logic Analyzer panel", ChatFormatting.GRAY));
        src.sendSuccess(() -> msg, false);
    }

    private static void sendConfigTab(CommandSourceStack src, RegionEngine r) {
        String n = r.getName();
        MutableComponent row1 = Component.literal("  ")
                .append(togglePill("Turbo", r.isJitEnabled(), "/nuc set jit " + !r.isJitEnabled() + " " + n,
                        "Toggle Cranelift native JIT compilation"))
                .append(sp())
                .append(togglePill("AutoOpt", r.isAutocompileEnabled(), "/nuc set autocompile " + !r.isAutocompileEnabled() + " " + n,
                        "Toggle automatic live optimization after edits"))
                .append(sp())
                .append(togglePill("Follow", r.isAutoFollow(), "/nuc set follow " + !r.isAutoFollow() + " " + n,
                        "Auto-slide bounds to follow flying machines"))
                .append(sp())
                .append(togglePill("Stretch", r.isPulseStretch(), "/nuc set stretch " + !r.isPulseStretch() + " " + n,
                        "Stretch fast (>20 TPS) boundary pulses onto vanilla buses"));

        MutableComponent row2 = Component.literal("  ")
                .append(togglePill("KeepLoaded", r.isKeepLoaded(), "/nuc set keeploaded " + !r.isKeepLoaded() + " " + n,
                        "Force-load chunks overlapping this region"))
                .append(sp())
                .append(togglePill("FastWire", r.isFastWire(), "/nuc set fastwire " + !r.isFastWire() + " " + n,
                        "Experimental fast wire solver"))
                .append(sep())
                .append(pill("↻ Reload", "/nuc set reload " + n, "Re-read region blocks from world", ChatFormatting.YELLOW))
                .append(sp())
                .append(pill("Outline", "/nuc set outline 10 " + n, "Show 10s 3D particle border", ChatFormatting.AQUA));

        src.sendSuccess(() -> row1, false);
        src.sendSuccess(() -> row2, false);
    }

    private static MutableComponent togglePill(String label, boolean on, String cmd, String hover) {
        return pill(label + ":" + (on ? "ON" : "OFF"), cmd, hover, on ? ChatFormatting.GREEN : ChatFormatting.GRAY);
    }

    // -------------------------------------------------------------------------
    // Categorized Compact Help (Zero wall-of-text!)
    // -------------------------------------------------------------------------

    public static void sendHelp(CommandSourceStack src, String topic) {
        String t = topic == null ? "basics" : topic.toLowerCase(Locale.ROOT);
        MutableComponent header = brand()
                .append(Component.literal("Help").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" · ").withStyle(ChatFormatting.DARK_GRAY))
                .append(helpTab("Basics", "basics", t))
                .append(sp())
                .append(helpTab("Paste", "paste", t))
                .append(sp())
                .append(helpTab("Time", "time", t))
                .append(sp())
                .append(helpTab("Visuals", "visuals", t))
                .append(sp())
                .append(helpTab("Tools", "tools", t))
                .append(sp())
                .append(helpTab("Config", "config", t));
        src.sendSuccess(() -> header, false);

        switch (t) {
            case "paste" -> {
                helpLine(src, "/nuc paste <file> [name]", "Open live 3D shader/hologram placement ghost (.snbt/.schem/.litematic/.nbt)");
                helpLine(src, "/nuc paste <file> <name> <x y z>", "Lossless zero-update paste & bind at exact coordinates");
                helpLine(src, "/nuc confirm  ·  /nuc cancel", "Paste at ghost position or dismiss preview");
                helpLine(src, "/nuc rotate [deg]  ·  /nuc lock", "Rotate 90° CW or lock ghost to fly around & inspect");
                helpLine(src, "/nuc nudge <dx dy dz>  ·  /nuc undo", "Fine-tune ghost offset or undo last paste & restore terrain");
            }
            case "time" -> {
                helpLine(src, "/nuc save  ·  /nuc rewind", "Instant tick snapshot & lossless restore");
                helpLine(src, "/nuc step [ticks]  ·  /nuc pause|resume", "Single-step paused simulation or resume playback");
                helpLine(src, "/nuc warp <ticks|idle>  ·  /nuc stop", "Async background fast-forward (server stays 20 TPS)");
                helpLine(src, "/nuc record [on|off|clear]", "Record tick history for time-travel scrubbing");
                helpLine(src, "/nuc back|fwd [n]  ·  /nuc scrub <frame>", "Step backward or forward through recorded ticks");
            }
            case "visuals" -> {
                helpLine(src, "/nuc shader <field|frame|grid|corners|wavefront|heatmap|off>", "3D shader containment overlay");
                helpLine(src, "/nuc visual <all|nodust|display|map>", "Skip heavy visual block updates (simulation stays exact)");
                helpLine(src, "/nuc sync", "Force-flush all visually skipped blocks & maps");
                helpLine(src, "/nuc hud [compact|cockpit|debug|probes|timing|sidebar|boss|off]", "Switch composable HUD preset or toggle widgets");
                helpLine(src, "/nuc hud pin [here|face <dir>|preset <p>|scale <x>|off]", "Pin a composable 3D glass HUD onto a region face");
            }
            case "tools", "debug" -> {
                helpLine(src, "/nuc probe [wand|add <lbl>|bus <lbl> [bits]|rename <ch> <lbl>|list]", "Redstone probes (Wand: Sneak+click = breakpoint)");
                helpLine(src, "/nuc break [here|<ch|label> [rising|falling|gt|lt|eq]|arm|clear]", "Hardware breakpoint: auto-records & pauses on hit");
                helpLine(src, "/nuc scope [off|arm|export|trigger <free|ch|label> ...]", "Floating 3D 64-tick logic analyzer & VCD export");
                helpLine(src, "/nuc fuzz <quick|seeds N|locationality WxHxL|spam csv|replay>", "Multi-core reliability fuzzer");
                helpLine(src, "/nuc evolve [gens] [pop] [preset]  ·  /nuc evolve apply", "Genetic repeater/comparator timing optimizer");
            }
            case "config" -> {
                helpLine(src, "/nuc set <jit|autocompile|fastwire> <bool>", "Toggle Cranelift JIT, auto-optimization, or fast wire");
                helpLine(src, "/nuc set <follow|stretch|keeploaded> <bool>", "Flying-machine auto-follow, bus pulse stretch, chunk keep-load");
                helpLine(src, "/nuc set <flush|budget> <val>", "Tune flush tick interval or per-tick MSPT budget");
                helpLine(src, "/nuc set reload  ·  /nuc set outline [sec]", "Reload blocks from world or flash 3D particle border");
                helpLine(src, "/nuc worker <connect|local|status|migrate>", "Offload region ticking to a remote nucleation-worker machine");
            }
            default -> {
                helpLine(src, "/nuc", "Open compact tabbed dashboard for your current region");
                helpLine(src, "/nuc bind [name] [from to]", "Accelerate WorldEdit selection or explicit box");
                helpLine(src, "/nuc paste <file> [name]", "Preview & losslessly paste .snbt / .schem / .litematic / .nbt");
                helpLine(src, "/nuc tps <value|reset>  ·  /nuc rate <mult>", "Set region speed in TPS (e.g. 2, 20, 200) or multiplier");
                helpLine(src, "/nuc list  ·  /nuc unbind [name|all]", "List active regions or return region to vanilla");
            }
        }
    }

    private static MutableComponent helpTab(String label, String key, String active) {
        String cmd = "/nuc help " + key;
        return key.equals(active)
                ? primaryPill(label, cmd, "Viewing " + label + " help", ChatFormatting.AQUA)
                : pill(label, cmd, "Show " + label + " commands", ChatFormatting.GRAY);
    }

    private static void helpLine(CommandSourceStack src, String usage, String desc) {
        String baseCmd = usage.split("\\s+·\\s+")[0].split("\\s+<")[0].split("\\s+\\[")[0];
        MutableComponent row = Component.literal("  ")
                .append(Component.literal(usage).withStyle(s -> s
                        .withColor(ChatFormatting.AQUA)
                        .withClickEvent(new ClickEvent.SuggestCommand(baseCmd + " "))
                        .withHoverEvent(new HoverEvent.ShowText(Component.literal("Click to insert '" + baseCmd + "'")))))
                .append(Component.literal(" — " + desc).withStyle(ChatFormatting.GRAY));
        src.sendSuccess(() -> row, false);
    }

    private static String normalizeTab(String tab) {
        if (tab == null) {
            return TAB_SPEED;
        }
        return switch (tab.toLowerCase(Locale.ROOT)) {
            case TAB_TIME, "t" -> TAB_TIME;
            case TAB_VISUALS, "vis", "v" -> TAB_VISUALS;
            case TAB_TOOLS, "debug", "dbg", "lab" -> TAB_TOOLS;
            case TAB_CONFIG, "settings", "set" -> TAB_CONFIG;
            default -> TAB_SPEED;
        };
    }

    public static ChatFormatting tierColor(int tier) {
        return switch (tier) {
            case 3 -> ChatFormatting.GREEN;
            case 2 -> ChatFormatting.AQUA;
            case 1 -> ChatFormatting.LIGHT_PURPLE;
            default -> ChatFormatting.GOLD;
        };
    }
}
