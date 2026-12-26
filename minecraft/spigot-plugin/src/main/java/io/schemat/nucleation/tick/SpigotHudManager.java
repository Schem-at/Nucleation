package io.schemat.nucleation.tick;

import io.schemat.nucleation.tick.NucleationWandState.BusSettings;
import io.schemat.nucleation.tick.NucleationWandState.WandMode;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import net.md_5.bungee.api.ChatColor;
import net.md_5.bungee.api.ChatMessageType;
import net.md_5.bungee.api.chat.BaseComponent;
import net.md_5.bungee.api.chat.ClickEvent;
import net.md_5.bungee.api.chat.HoverEvent;
import net.md_5.bungee.api.chat.ObjectComponent;
import net.md_5.bungee.api.chat.TextComponent;
import net.md_5.bungee.api.chat.hover.content.Text;
import net.md_5.bungee.api.chat.objects.SpriteObject;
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

    private static final String HUD_FONT = "nucleation:hud";
    private static final String DEFAULT_FONT = "minecraft:default";
    private static final java.awt.Color NO_SHADOW = new java.awt.Color(0, 0, 0, 0);
    private static final java.awt.Color TEXT_SHADOW = new java.awt.Color(0x04, 0x08, 0x10, 0xB0);
    private static final int PILL_PAD_LEFT = 5;
    private static final int PILL_PAD_RIGHT = 5;
    private static final int PILL_GAP = 4;
    private static final int RGB_DIM_DOT = 0x3B4C5E;
    private static final int RGB_INACTIVE_ICON = 0x8A96A8;
    private static final int RGB_EQ_OFF = 0x94A3B8;
    private static final int RGB_SUMMARY_TEXT = 0xCBD5E1;

    private static final Map<UUID, PlayerHudState> STATES = new HashMap<>();
    private static final Set<UUID> WAND_BAR_ACTIVE = new HashSet<>();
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

    public static void deferActionBar(UUID id, int ticks) {
        if (id == null || ticks <= 0) return;
        PlayerHudState st = STATES.computeIfAbsent(id, k -> new PlayerHudState());
        st.deferUntilTick = Math.max(st.deferUntilTick, tickCounter + ticks);
    }

    /** Immediately displays the Omni-Wand toolbar above the player's hotbar (clearing transient defer). */
    public static void pushWandToolbar(Player player) {
        if (player == null || !player.isOnline()) return;
        UUID id = player.getUniqueId();
        if (SpigotPlacementManager.hasGhost(id)) return;
        PlayerHudState st = STATES.get(id);
        if (st != null) {
            st.deferUntilTick = 0L;
        }
        player.spigot().sendMessage(ChatMessageType.ACTION_BAR, buildWandToolbar(player));
        WAND_BAR_ACTIVE.add(id);
    }

    public static void onPlayerDisconnect(UUID id) {
        WAND_BAR_ACTIVE.remove(id);
        PlayerHudState st = STATES.remove(id);
        if (st != null) hideBossBar(st);
    }

    public static void clearAll() {
        WAND_BAR_ACTIVE.clear();
        for (PlayerHudState st : STATES.values()) {
            hideBossBar(st);
        }
        STATES.clear();
    }

    public static void onServerTick() {
        tickCounter++;
        if ((tickCounter & 3L) != 0L) return;

        // 1. Live Omni-Wand toolbar (works even when persistent /nuc hud is OFF).
        for (Player p : Bukkit.getOnlinePlayers()) {
            UUID id = p.getUniqueId();
            if (SpigotWandManager.isHoldingWand(p)) {
                PlayerHudState st = STATES.get(id);
                if (st != null && st.mode.usesBossBar()) {
                    SpigotRegionEngine r = SpigotRegionManager.resolveTarget(null, p);
                    if (r != null) renderBossBar(p, st, r);
                    else hideBossBar(st);
                }
                if (!SpigotPlacementManager.hasGhost(id) && (st == null || tickCounter >= st.deferUntilTick)) {
                    p.spigot().sendMessage(ChatMessageType.ACTION_BAR, buildWandToolbar(p));
                    WAND_BAR_ACTIVE.add(id);
                }
            } else if (WAND_BAR_ACTIVE.remove(id)) {
                PlayerHudState st = STATES.get(id);
                if (st == null || !st.mode.usesActionBar()) {
                    p.spigot().sendMessage(ChatMessageType.ACTION_BAR, new TextComponent(""));
                }
            }
        }

        // 2. Normal region HUD for players NOT currently holding the Omni-Wand.
        if (STATES.isEmpty()) return;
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
            if (SpigotWandManager.isHoldingWand(p)) {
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

    /**
     * Builds the 2nd Hotbar Glass Slot Dock for the Nucleation Omni-Wand using
     * {@code nucleation:hud} 18x18 glass slots, bespoke 2x HiDPI tool icons, and live
     * {@link SpriteObject} carrier-block swatch when the pack is loaded, or a clean
     * colored plain-text fallback otherwise.
     */
    public static TextComponent buildWandToolbar(Player player) {
        WandMode active = SpigotWandManager.getMode(player);
        String summary = SpigotWandManager.getContextSummary(player, active);
        boolean hasPack = SpigotPackServer.isReady() && SpigotPackServer.hasPackLoaded(player.getUniqueId());
        if (!hasPack) {
            return buildWandToolbarPlain(active, summary);
        }

        TextComponent root = new TextComponent("");
        WandMode[] modes = WandMode.values();
        for (int i = 0; i < modes.length; i++) {
            if (i > 0) {
                root.addExtra(hudSpan(HudSpriteAssets.shift(1), 0xFFFFFF));
            }
            WandMode m = modes[i];
            boolean isActive = (m == active);
            root.addExtra(hudSpan(HudSpriteAssets.SLOT_IDLE, 0xFFFFFF));
            if (isActive) {
                root.addExtra(hudSpan(HudSpriteAssets.shift(-HudSpriteAssets.SLOT_ADVANCE), 0xFFFFFF));
                root.addExtra(hudSpan(HudSpriteAssets.SLOT_ACTIVE, m.color()));
            }
            root.addExtra(hudSpan(HudSpriteAssets.shift(-16), 0xFFFFFF));
            root.addExtra(hudSpan(m.toolIcon(), isActive ? 0xFFFFFF : RGB_INACTIVE_ICON));
            root.addExtra(hudSpan(HudSpriteAssets.shift(2), 0xFFFFFF));
        }

        if (active == WandMode.BUS || active == WandMode.PATH) {
            BusSettings settings = SpigotAutoBusWand.getSettingsCopy(player.getUniqueId());
            root.addExtra(hudSpan(HudSpriteAssets.shift(2), 0xFFFFFF));
            root.addExtra(hudSpan(HudSpriteAssets.SLOT_DIV, 0xFFFFFF));
            root.addExtra(hudSpan(HudSpriteAssets.shift(2), 0xFFFFFF));

            // Live carrier-block swatch inside centered 8x8 machined bezel window (+5px offset)
            root.addExtra(hudSpan(HudSpriteAssets.SLOT_SWATCH, 0xFFFFFF));
            root.addExtra(hudSpan(HudSpriteAssets.shift(-13), 0xFFFFFF));
            try {
                root.addExtra(createBlockSwatchComponent(settings.resolveBlockAtlasSprite()));
                root.addExtra(hudSpan(HudSpriteAssets.shift(5), 0xFFFFFF));
            } catch (Throwable ignored) {
                root.addExtra(hudSpan(HudSpriteAssets.ICON_CUBE, 0xFFFFFF));
                root.addExtra(hudSpan(HudSpriteAssets.shift(
                        HudSpriteAssets.SLOT_ADVANCE - 5 - HudSpriteAssets.ICON_ADVANCE), 0xFFFFFF));
            }

            // Equalizer toggle slot (18x18)
            root.addExtra(hudSpan(HudSpriteAssets.shift(1), 0xFFFFFF));
            root.addExtra(hudSpan(HudSpriteAssets.SLOT_IDLE, 0xFFFFFF));
            root.addExtra(hudSpan(HudSpriteAssets.shift(-16), 0xFFFFFF));
            root.addExtra(hudSpan(
                    settings.equalize ? HudSpriteAssets.TOOL_EQ_ON : HudSpriteAssets.TOOL_EQ_OFF,
                    settings.equalize ? 0xFFFFFF : RGB_EQ_OFF));
            root.addExtra(hudSpan(HudSpriteAssets.shift(2), 0xFFFFFF));

            // Compact info glass pill tinted with active mode color
            root.addExtra(hudSpan(HudSpriteAssets.shift(PILL_GAP), 0xFFFFFF));
            GlassPill infoPill = new GlassPill(active.color())
                    .text(active.label(), active.color(), true)
                    .text(" · ", RGB_DIM_DOT, false)
                    .text(settings.compactBlockLabel(), RGB_SUMMARY_TEXT, false)
                    .text(" · m" + settings.margin, RGB_SUMMARY_TEXT, false);
            String counts = extractPinCounts(summary);
            if (!counts.isEmpty()) {
                infoPill.text(" · ", RGB_DIM_DOT, false)
                        .text(counts, RGB_SUMMARY_TEXT, false);
            }
            infoPill.appendTo(root);
        } else {
            root.addExtra(hudSpan(HudSpriteAssets.shift(2), 0xFFFFFF));
            root.addExtra(hudSpan(HudSpriteAssets.SLOT_DIV, 0xFFFFFF));
            root.addExtra(hudSpan(HudSpriteAssets.shift(3), 0xFFFFFF));
            GlassPill ctxPill = new GlassPill(active.color())
                    .text(active.label(), active.color(), true);
            if (summary != null && !summary.isEmpty()) {
                String truncatedSummary = HudSpriteAssets.truncateToPx(summary, 185, false);
                ctxPill.text(" · ", RGB_DIM_DOT, false)
                        .text(truncatedSummary, RGB_SUMMARY_TEXT, false);
            }
            ctxPill.appendTo(root);
        }
        return root;
    }

    private static BaseComponent createBlockSwatchComponent(String spriteId) {
        return SpigotCompat.SPRITE_COMPONENTS ? BlockSwatch.create(spriteId) : new TextComponent("▪");
    }

    /** Kept apart because servers before 1.21.9 cannot load a class that uses ObjectComponent. */
    private static final class BlockSwatch {
        static BaseComponent create(String spriteId) {
            ObjectComponent swatch = new ObjectComponent(new SpriteObject("minecraft:blocks", spriteId));
            swatch.setColor(ChatColor.WHITE);
            swatch.setShadowColor(NO_SHADOW);
            return swatch;
        }
    }

    private static String extractPinCounts(String summary) {
        if (summary == null || summary.isEmpty()) {
            return "";
        }
        int sep = summary.lastIndexOf(" · ");
        return sep >= 0 ? summary.substring(sep + 3) : summary;
    }

    private static TextComponent buildWandToolbarPlain(WandMode active, String summary) {
        TextComponent root = new TextComponent("");
        TextComponent bolt = new TextComponent("⚡ ");
        bolt.setColor(chatColor(active.color()));
        bolt.setBold(true);
        root.addExtra(bolt);

        WandMode[] modes = WandMode.values();
        for (int i = 0; i < modes.length; i++) {
            if (i > 0) {
                TextComponent sp = new TextComponent(" ");
                root.addExtra(sp);
            }
            WandMode m = modes[i];
            if (m == active) {
                TextComponent tok = new TextComponent("[" + m.shortLabel() + "]");
                tok.setColor(chatColor(m.color()));
                tok.setBold(true);
                root.addExtra(tok);
            } else {
                TextComponent tok = new TextComponent(m.shortLabel());
                tok.setColor(ChatColor.DARK_GRAY);
                root.addExtra(tok);
            }
        }
        if (summary != null && !summary.isEmpty()) {
            TextComponent sep = new TextComponent(" │ ");
            sep.setColor(ChatColor.DARK_GRAY);
            root.addExtra(sep);
            TextComponent sum = new TextComponent(summary);
            sum.setColor(ChatColor.GRAY);
            root.addExtra(sum);
        }
        return root;
    }

    private static TextComponent hudSpan(String text, int rgb) {
        TextComponent c = new TextComponent(text);
        c.setFont(HUD_FONT);
        c.setColor(chatColor(rgb));
        c.setBold(false);
        SpigotCompat.setShadow(c, NO_SHADOW);
        return c;
    }

    private static TextComponent defaultSpan(String text, int rgb, boolean bold) {
        TextComponent c = new TextComponent(text);
        c.setFont(DEFAULT_FONT);
        c.setColor(chatColor(rgb));
        c.setBold(bold);
        SpigotCompat.setShadow(c, TEXT_SHADOW);
        return c;
    }

    private static ChatColor chatColor(int rgb) {
        return ChatColor.of(String.format(Locale.ROOT, "#%06X", rgb & 0xFFFFFF));
    }

    private static final class GlassPill {
        private final int rimRgb;
        private final List<PillPart> parts = new ArrayList<>(12);
        private int innerWidthPx = 0;

        GlassPill(int rimRgb) {
            this.rimRgb = rimRgb;
        }

        GlassPill icon(String glyph, int rgb) {
            parts.add(new PillPart(PillKind.ICON, glyph, rgb, false, HudSpriteAssets.ICON_ADVANCE));
            innerWidthPx += HudSpriteAssets.ICON_ADVANCE;
            return this;
        }

        GlassPill text(String text, int rgb, boolean bold) {
            if (text != null && !text.isEmpty()) {
                int w = HudSpriteAssets.measureText(text, bold);
                parts.add(new PillPart(PillKind.TEXT, text, rgb, bold, w));
                innerWidthPx += w;
            }
            return this;
        }

        GlassPill gap(int px) {
            if (px != 0) {
                parts.add(new PillPart(PillKind.GAP, HudSpriteAssets.shift(px), 0xFFFFFF, false, px));
                innerWidthPx += px;
            }
            return this;
        }

        void appendTo(TextComponent out) {
            int totalW = Math.max(HudSpriteAssets.PILL_CAP_WIDTH * 2, PILL_PAD_LEFT + innerWidthPx + PILL_PAD_RIGHT);
            // 1. Dark obsidian-glass 9-slice backdrop
            out.addExtra(hudSpan(HudSpriteAssets.composePillSlices(totalW, false), 0xFFFFFF));
            out.addExtra(hudSpan(HudSpriteAssets.shift(-totalW), 0xFFFFFF));
            // 2. Dynamically tinted neon rim
            out.addExtra(hudSpan(HudSpriteAssets.composePillSlices(totalW, true), rimRgb));
            out.addExtra(hudSpan(HudSpriteAssets.shift(-totalW + PILL_PAD_LEFT), 0xFFFFFF));
            // 3. Inner widgets
            for (PillPart p : parts) {
                if (p.kind == PillKind.TEXT) {
                    out.addExtra(defaultSpan(p.value, p.rgb, p.bold));
                } else {
                    out.addExtra(hudSpan(p.value, p.rgb));
                }
            }
            // 4. Right padding to align cursor cleanly at exact pill right edge
            int trailing = totalW - PILL_PAD_LEFT - innerWidthPx;
            if (trailing != 0) {
                out.addExtra(hudSpan(HudSpriteAssets.shift(trailing), 0xFFFFFF));
            }
        }
    }

    private enum PillKind { ICON, TEXT, GAP }

    private record PillPart(PillKind kind, String value, int rgb, boolean bold, int widthPx) {}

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
