package io.schemat.nucleation.tick;

import net.minecraft.ChatFormatting;
import net.minecraft.core.BlockPos;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.FontDescription;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.Style;
import net.minecraft.network.chat.TextColor;
import net.minecraft.network.chat.contents.objects.AtlasSprite;
import net.minecraft.network.chat.numbers.BlankFormat;
import net.minecraft.network.chat.numbers.FixedFormat;
import net.minecraft.network.protocol.game.ClientboundResetScorePacket;
import net.minecraft.network.protocol.game.ClientboundSetDisplayObjectivePacket;
import net.minecraft.network.protocol.game.ClientboundSetObjectivePacket;
import net.minecraft.network.protocol.game.ClientboundSetScorePacket;
import net.minecraft.resources.Identifier;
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
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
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
        COMPACT("compact", "Compact"),
        BAR("cockpit", "Cockpit"),
        DEBUG("debug", "Debug"),
        SIDEBAR("sidebar", "Sidebar"),
        BOSS("boss", "BossBar");

        public final String key;
        public final String label;

        HudMode(String key, String label) {
            this.key = key;
            this.label = label;
        }

        public boolean usesSidebar() {
            return this == SIDEBAR || this == DEBUG;
        }

        public boolean usesActionBar() {
            return this == COMPACT || this == BAR || this == DEBUG;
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
        /** Sane default when toggling HUD on: unobtrusive single glass pill (`COMPACT`). */
        HudMode preferredMode = HudMode.COMPACT;
        /** Composable widget bitmask for ActionBar / Cockpit rendering. */
        int widgetMask = HudProfile.PRESET_COMPACT;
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
    private static final Set<UUID> WAND_BAR_ACTIVE = new HashSet<>();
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
        if (prev.usesSidebar() && !newMode.usesSidebar()) {
            hideSidebar(player, st);
        }
        if (prev == HudMode.BOSS && newMode != HudMode.BOSS) {
            hideBossBar(st);
        }
        if (prev.usesActionBar() && !newMode.usesActionBar()) {
            player.sendOverlayMessage(Component.empty());
        }
        st.mode = newMode;
        if (newMode == HudMode.COMPACT) {
            st.widgetMask = HudProfile.PRESET_COMPACT;
        } else if (newMode == HudMode.BAR) {
            st.widgetMask = HudProfile.PRESET_COCKPIT;
        } else if (newMode == HudMode.DEBUG) {
            st.widgetMask = HudProfile.PRESET_DEBUG;
        }
        if (newMode != HudMode.OFF) {
            st.preferredMode = newMode;
            RegionEngine target = resolveHudRegion(player);
            if (target != null) {
                renderPlayer(player, st, target);
            }
        }
        return newMode;
    }

    public static int getWidgetMask(UUID playerUuid) {
        PlayerHudState st = STATES.get(playerUuid);
        return st != null ? st.widgetMask : HudProfile.PRESET_COMPACT;
    }

    public static int setPreset(ServerPlayer player, String presetName) {
        String raw = presetName == null ? "" : presetName.toLowerCase(Locale.ROOT).trim();
        if ("off".equals(raw) || "none".equals(raw) || "hide".equals(raw)) {
            setMode(player, HudMode.OFF);
            return 0;
        }
        if ("sidebar".equals(raw)) {
            setMode(player, HudMode.SIDEBAR);
            return getWidgetMask(player.getUUID());
        }
        if ("boss".equals(raw) || "bossbar".equals(raw)) {
            setMode(player, HudMode.BOSS);
            return getWidgetMask(player.getUUID());
        }
        String norm = HudProfile.normalizePreset(presetName);
        int mask = HudProfile.maskForPreset(norm);
        if (mask <= 0) {
            mask = HudProfile.PRESET_COCKPIT;
        }
        PlayerHudState st = STATES.computeIfAbsent(player.getUUID(), k -> new PlayerHudState());
        HudMode targetMode = switch (norm) {
            case "compact" -> HudMode.COMPACT;
            case "debug" -> HudMode.DEBUG;
            default -> HudMode.BAR;
        };
        HudMode prev = st.mode;
        if (prev.usesSidebar() && !targetMode.usesSidebar()) {
            hideSidebar(player, st);
        }
        if (prev == HudMode.BOSS && targetMode != HudMode.BOSS) {
            hideBossBar(st);
        }
        st.mode = targetMode;
        st.preferredMode = targetMode;
        st.widgetMask = mask;
        RegionEngine target = resolveHudRegion(player);
        if (target != null) {
            renderPlayer(player, st, target);
        }
        return mask;
    }

    public static int setWidget(ServerPlayer player, int widgetBit, Boolean explicit) {
        PlayerHudState st = STATES.computeIfAbsent(player.getUUID(), k -> new PlayerHudState());
        if (st.mode == HudMode.OFF || !st.mode.usesActionBar()) {
            setMode(player, HudMode.BAR);
        }
        boolean nextVal = explicit != null ? explicit : !HudProfile.has(st.widgetMask, widgetBit);
        st.widgetMask = HudProfile.setWidget(st.widgetMask, widgetBit, nextVal);
        RegionEngine target = resolveHudRegion(player);
        if (target != null) {
            renderPlayer(player, st, target);
        }
        return st.widgetMask;
    }

    /** Shows an unmistakable crimson/gold hardware-debugger breakpoint hit toast above the hotbar. */
    public static void showBreakpointToast(
            ServerPlayer player, String regionName, int channelId, String label, long tick
    ) {
        int chRgb = ProbeScopeOverlay.channelColorRgb(channelId);
        HudKit.Dock dock = HudKit.dock()
                .pill(HudKit.CRIMSON)
                    .icon(NucleationHudAssets.ICON_PAUSE, HudKit.AMBER, "🎯")
                    .gap(3)
                    .text("BREAK HIT", HudKit.AMBER, true)
                    .gap(4)
                    .text("CH" + channelId, chRgb, true)
                    .gap(4)
                    .truncatedText(label, 42, HudKit.WHITE, false)
                    .gap(5)
                    .text("#" + formatCount(tick), HudKit.MUTED, false)
                .done();
        showToast(player, dock, 80);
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
        PlayerHudState st = STATES.computeIfAbsent(playerUuid, k -> new PlayerHudState());
        st.actionBarDeferUntilTick = Math.max(st.actionBarDeferUntilTick, tickCounter + ticks);
    }

    /**
     * Shows a sleek, auto-expiring 2x HiDPI glass pill toast above the player's hotbar
     * (works even when persistent HUD is off; falls back to clean plain text if pack declined).
     */
    public static void showToast(ServerPlayer player, HudKit.Dock dock, int durationTicks) {
        if (player == null || dock == null || dock.isEmpty()) {
            return;
        }
        deferActionBar(player.getUUID(), durationTicks);
        player.sendOverlayMessage(dock.build(NucleationPackServer.hasPackLoaded(player.getUUID())));
    }

    private static final int REGION_NAME_MAX_CHARS = 14;
    private static final int REGION_NAME_MAX_PX = 105;

    private static String clampRegionName(String name) {
        if (name == null || name.length() <= REGION_NAME_MAX_CHARS) {
            return name == null ? "" : name;
        }
        return name.substring(0, REGION_NAME_MAX_CHARS - 1) + "…";
    }

    /** Shows a sleek cyan speed-gauge glass toast (G4mespeed hotkeys / `/nuc tps`). */
    public static void showSpeedToast(ServerPlayer player, String regionName, double tps, double rate, boolean paused) {
        int accent = paused ? HudKit.AMBER : (rate < 1.0 ? HudKit.CYAN : (rate > 1.0 ? HudKit.VIOLET : HudKit.EMERALD));
        String icon = paused ? NucleationHudAssets.ICON_PAUSE
                : (rate < 1.0 ? NucleationHudAssets.ICON_SLOW
                : (rate > 1.0 ? NucleationHudAssets.ICON_WARP : NucleationHudAssets.ICON_BOLT));
        // Logarithmic speed meter mapping 0.2 TPS .. 2000 TPS cleanly across 8 bars
        double logFrac = (Math.log10(Math.max(0.2, tps)) - Math.log10(0.2)) / (Math.log10(2000.0) - Math.log10(0.2));
        float frac = (float) Math.max(0.08, Math.min(1.0, logFrac));

        HudKit.Dock dock = HudKit.dock()
                .pill(accent)
                    .icon(icon, accent, "⚡")
                    .gap(3)
                    .truncatedText(clampRegionName(regionName), REGION_NAME_MAX_PX, HudKit.WHITE, true)
                    .gap(5)
                    .text(RegionEngine.formatTps(tps), accent, true)
                    .text(" TPS", HudKit.MUTED, false)
                    .text(paused ? " · Paused" : "", HudKit.AMBER, false)
                .done()
                .pill(accent)
                    .padding(5, 5)
                    .gauge(8, frac, accent, HudKit.SLATE, RegionEngine.formatRate(rate))
                .done();
        showToast(player, dock, 45);
    }

    /** Shows a channel-colored glass toast when attaching/detaching a redstone probe with the wand. */
    public static void showProbeToast(ServerPlayer player, int channelId, String label, boolean attached) {
        int rgb = ProbeScopeOverlay.channelColorRgb(channelId);
        HudKit.Dock dock = HudKit.dock()
                .pill(attached ? rgb : HudKit.CRIMSON)
                    .icon(NucleationHudAssets.ICON_PROBE, rgb, "◈")
                    .gap(3)
                    .text("CH" + channelId, rgb, true)
                    .gap(4)
                    .truncatedText(label, 52, HudKit.WHITE, false)
                    .gap(5)
                    .text(attached ? "ON" : "OFF", attached ? HudKit.EMERALD : HudKit.CRIMSON, true)
                .done();
        showToast(player, dock, 45);
    }

    /** Shows an emerald/amber glass toast on `/nuc save` or `/nuc rewind`. */
    public static void showCheckpointToast(ServerPlayer player, String regionName, long tick, boolean rewound) {
        int rgb = rewound ? HudKit.AMBER : HudKit.EMERALD;
        HudKit.Dock dock = HudKit.dock()
                .pill(rgb)
                    .icon(NucleationHudAssets.ICON_SAVE, rgb, rewound ? "↩" : "💾")
                    .gap(3)
                    .truncatedText(clampRegionName(regionName), REGION_NAME_MAX_PX, HudKit.WHITE, true)
                    .gap(5)
                    .text(rewound ? "Rewound" : "Saved", rgb, true)
                    .text(" #" + formatCount(tick), HudKit.MUTED, false)
                .done();
        showToast(player, dock, 45);
    }

    /** Formats the sleek slim placement-ghost HUD dock for `/nuc paste <file>`. */
    public static Component formatPlacementHud(
            ServerPlayer player,
            String regionName,
            int sx, int sy, int sz,
            int rotationSteps,
            boolean locked
    ) {
        int rim = locked ? HudKit.AMBER : HudKit.CYAN;
        String facing = switch (Math.floorMod(rotationSteps, 4)) {
            case 1 -> "90° E";
            case 2 -> "180° S";
            case 3 -> "270° W";
            default -> "0° N";
        };
        HudKit.Dock dock = HudKit.dock()
                .pill(rim)
                    .icon(NucleationHudAssets.ICON_CUBE, rim, "▣")
                    .gap(3)
                    .truncatedText(clampRegionName(regionName), REGION_NAME_MAX_PX, HudKit.WHITE, true)
                    .gap(5)
                    .text(sx + "x" + sy + "x" + sz, HudKit.MUTED, false)
                .done()
                .pill(rim)
                    .icon(NucleationHudAssets.ICON_COMPASS, rim, "↻")
                    .gap(3)
                    .text(facing, HudKit.WHITE, true)
                    .gap(5)
                    .text(locked ? "Locked" : "Aiming", rim, true)
                .done();
        return dock.build(NucleationPackServer.hasPackLoaded(player.getUUID()));
    }

    private static final Identifier BLOCKS_ATLAS_ID = Identifier.withDefaultNamespace("blocks");
    private static final Identifier DEFAULT_BLOCK_SPRITE =
            Identifier.fromNamespaceAndPath("minecraft", "block/smooth_stone");
    private static final Style HUD_RAW = Style.EMPTY
            .withFont(NucleationHudAssets.HUD_FONT)
            .withoutShadow();
    private static final Style SWATCH_STYLE = Style.EMPTY
            .withColor(0xFFFFFF)
            .withoutShadow();

    private static Style hudGlyph(int rgb) {
        return HUD_RAW.withColor(TextColor.fromRgb(rgb));
    }

    /** Immediately pushes the 2nd Hotbar Glass Slot Dock (clearing short prior actionbar deferrals). */
    public static void refreshWandToolbar(ServerPlayer player) {
        if (player == null || PlacementGhostManager.hasActiveGhost(player.getUUID())) {
            return;
        }
        if (!NucleationWandManager.isNucleationWand(player.getMainHandItem())) {
            return;
        }
        PlayerHudState st = STATES.get(player.getUUID());
        if (st != null) {
            st.actionBarDeferUntilTick = 0L;
        }
        WAND_BAR_ACTIVE.add(player.getUUID());
        player.sendOverlayMessage(formatWandToolbar(
                player, NucleationPackServer.hasPackLoaded(player.getUUID())));
    }

    /**
     * Renders the 2nd Hotbar Glass Slot Dock when the resource pack is loaded,
     * falling back cleanly to the plain-text toolbar otherwise.
     */
    public static Component formatWandToolbar(ServerPlayer player, boolean hasPack) {
        if (!hasPack) {
            return formatWandToolbarDock(player).buildPlain();
        }
        UUID uuid = player.getUUID();
        NucleationWandState.WandMode active = NucleationWandManager.getMode(player.getMainHandItem());
        NucleationWandState.WandMode[] modes = NucleationWandState.WandMode.values();

        MutableComponent out = Component.empty();
        // 1. 5 machined 18x18 glass tool slots separated by 1px
        for (int i = 0; i < modes.length; i++) {
            if (i > 0) {
                out.append(Component.literal(NucleationHudAssets.shift(1)).withStyle(HUD_RAW));
            }
            NucleationWandState.WandMode m = modes[i];
            boolean isActive = m == active;
            out.append(Component.literal(NucleationHudAssets.SLOT_IDLE).withStyle(hudGlyph(0xFFFFFF)));
            if (isActive) {
                out.append(Component.literal(NucleationHudAssets.shift(-NucleationHudAssets.SLOT_ADVANCE))
                        .withStyle(HUD_RAW));
                out.append(Component.literal(NucleationHudAssets.SLOT_ACTIVE).withStyle(hudGlyph(m.color())));
            }
            out.append(Component.literal(NucleationHudAssets.shift(-16)).withStyle(HUD_RAW));
            out.append(Component.literal(m.toolIcon())
                    .withStyle(hudGlyph(isActive ? 0xFFFFFF : 0x8A96A8)));
            out.append(Component.literal(NucleationHudAssets.shift(2)).withStyle(HUD_RAW));
        }

        if (active == NucleationWandState.WandMode.BUS || active == NucleationWandState.WandMode.PATH) {
            NucleationWandState.BusSettings settings = AutoBusWandManager.getSettings(uuid);
            int srcCount = AutoBusWandManager.getSrcPins(uuid).size();
            int wpCount = AutoBusWandManager.getWaypoints(uuid).size();
            int dstCount = AutoBusWandManager.getDstPins(uuid).size();

            // Divider
            out.append(Component.literal(NucleationHudAssets.shift(2)).withStyle(HUD_RAW));
            out.append(Component.literal(NucleationHudAssets.SLOT_DIV).withStyle(hudGlyph(0xFFFFFF)));
            out.append(Component.literal(NucleationHudAssets.shift(2)).withStyle(HUD_RAW));

            // Live carrier block swatch slot (SLOT_SWATCH + live minecraft:blocks AtlasSprite)
            out.append(Component.literal(NucleationHudAssets.SLOT_SWATCH).withStyle(hudGlyph(0xFFFFFF)));
            out.append(Component.literal(NucleationHudAssets.shift(-13)).withStyle(HUD_RAW));
            Identifier spriteId = Identifier.tryParse(settings.resolveBlockAtlasSprite());
            if (spriteId == null) {
                spriteId = DEFAULT_BLOCK_SPRITE;
            }
            MutableComponent swatch = Component.object(new AtlasSprite(BLOCKS_ATLAS_ID, spriteId))
                    .withStyle(SWATCH_STYLE);
            out.append(swatch);
            out.append(Component.literal(NucleationHudAssets.shift(5)).withStyle(HUD_RAW));

            // Equalizer toggle slot (18x18)
            out.append(Component.literal(NucleationHudAssets.shift(1)).withStyle(HUD_RAW));
            out.append(Component.literal(NucleationHudAssets.SLOT_IDLE).withStyle(hudGlyph(0xFFFFFF)));
            out.append(Component.literal(NucleationHudAssets.shift(-16)).withStyle(HUD_RAW));
            out.append(Component.literal(settings.equalize
                            ? NucleationHudAssets.TOOL_EQ_ON
                            : NucleationHudAssets.TOOL_EQ_OFF)
                    .withStyle(hudGlyph(settings.equalize ? 0xFFFFFF : 0x94A3B8)));
            out.append(Component.literal(NucleationHudAssets.shift(2)).withStyle(HUD_RAW));

            // Compact info glass pill (rim tinted active mode color)
            out.append(Component.literal(NucleationHudAssets.shift(4)).withStyle(HUD_RAW));
            String counts = srcCount + "S·" + (wpCount > 0 ? wpCount + "W·" : "") + dstCount + "D";
            String marginLabel = "m" + settings.margin;
            String sep = " · ";
            int fixedPx = NucleationHudAssets.measureText(active.label(), true)
                    + NucleationHudAssets.measureText(sep, false) * 3
                    + NucleationHudAssets.measureText(marginLabel, false)
                    + NucleationHudAssets.measureText(counts, false);
            int blockBudget = Math.max(28, 196 - fixedPx);
            String blockLabel = NucleationHudAssets.truncateToPx(settings.compactBlockLabel(), blockBudget, false);
            out.append(HudKit.dock()
                    .pill(active.color())
                        .padding(5, 5)
                        .text(active.label(), active.color(), true)
                        .text(sep, 0x475569, false)
                        .text(blockLabel, HudKit.WHITE, false)
                        .text(sep, 0x475569, false)
                        .text(marginLabel, HudKit.MUTED, false)
                        .text(sep, 0x475569, false)
                        .text(counts, HudKit.WHITE, false)
                    .done()
                    .buildGlass());
        } else {
            // Divider
            out.append(Component.literal(NucleationHudAssets.shift(2)).withStyle(HUD_RAW));
            out.append(Component.literal(NucleationHudAssets.SLOT_DIV).withStyle(hudGlyph(0xFFFFFF)));
            out.append(Component.literal(NucleationHudAssets.shift(3)).withStyle(HUD_RAW));

            String ctxText = formatNonBusContext(player, active);
            out.append(HudKit.dock()
                    .pill(active.color())
                        .padding(5, 5)
                        .text(active.label(), active.color(), true)
                        .text(" · ", 0x475569, false)
                        .truncatedText(ctxText, 148, HudKit.WHITE, false)
                    .done()
                    .buildGlass());
        }
        return out;
    }

    private static String formatNonBusContext(ServerPlayer player, NucleationWandState.WandMode active) {
        return switch (active) {
            case PROBE -> {
                RegionEngine r = resolveHudRegion(player);
                yield (r != null && r.getProbeCount() > 0)
                        ? r.getProbeCount() + " probes · Shift:Break"
                        : "Click · Shift:Break";
            }
            case STACK -> NucleationWandManager.formatStackToolbarSummary(player);
            case INSPECT -> "L:BlockInfo · R:Inspect+DRC";
            default -> active.hint();
        };
    }

    /**
     * Builds the compact plain-text fallback Omni-Wand toolbar dock.
     */
    public static HudKit.Dock formatWandToolbarDock(ServerPlayer player) {
        NucleationWandState.WandMode active = NucleationWandManager.getMode(player.getMainHandItem());
        int dimRgb = 0x64748B;

        HudKit.Dock dock = HudKit.dock();
        HudKit.Pill modePill = dock.pill(active.color()).padding(5, 5);
        NucleationWandState.WandMode[] modes = NucleationWandState.WandMode.values();
        for (int i = 0; i < modes.length; i++) {
            if (i > 0) {
                modePill.gap(2).text("·", 0x475569, false).gap(2);
            }
            NucleationWandState.WandMode m = modes[i];
            if (m == active) {
                modePill.icon(m.icon(), m.color(), "")
                        .gap(2)
                        .text(m.shortLabel(), m.color(), true);
            } else {
                modePill.text(m.shortLabel(), dimRgb, false);
            }
        }
        modePill.done();

        UUID uuid = player.getUUID();
        String ctxText = switch (active) {
            case BUS, PATH -> AutoBusWandManager.getSettings(uuid).formatToolbarSummary(
                    AutoBusWandManager.getSrcPins(uuid).size(),
                    AutoBusWandManager.getWaypoints(uuid).size(),
                    AutoBusWandManager.getDstPins(uuid).size());
            default -> formatNonBusContext(player, active);
        };
        dock.pill(active.color())
                .padding(5, 5)
                .truncatedText(ctxText, 168, HudKit.WHITE, false)
            .done();
        return dock;
    }

    public static void onPlayerDisconnect(UUID playerUuid) {
        WAND_BAR_ACTIVE.remove(playerUuid);
        PlayerHudState st = STATES.remove(playerUuid);
        if (st != null) {
            hideBossBar(st);
        }
    }

    public static void clearAll() {
        WAND_BAR_ACTIVE.clear();
        for (PlayerHudState st : STATES.values()) {
            hideBossBar(st);
        }
        STATES.clear();
    }

    public static void onServerTick(MinecraftServer server) {
        tickCounter++;
        if ((tickCounter & 3L) != 0L) {
            return;
        }
        // Live Omni-Wand Glass-Pill Toolbar (works even when persistent region HUD is OFF!)
        for (ServerPlayer player : server.getPlayerList().getPlayers()) {
            UUID uuid = player.getUUID();
            boolean holdingWand = NucleationWandManager.isNucleationWand(player.getMainHandItem());
            if (holdingWand) {
                WAND_BAR_ACTIVE.add(uuid);
                PlayerHudState st = STATES.get(uuid);
                if (!PlacementGhostManager.hasActiveGhost(uuid)
                        && (st == null || tickCounter >= st.actionBarDeferUntilTick)) {
                    player.sendOverlayMessage(formatWandToolbar(
                            player, NucleationPackServer.hasPackLoaded(uuid)));
                }
            } else if (WAND_BAR_ACTIVE.remove(uuid)) {
                PlayerHudState st = STATES.get(uuid);
                if (!PlacementGhostManager.hasActiveGhost(uuid)
                        && (st == null || tickCounter >= st.actionBarDeferUntilTick)) {
                    RegionEngine restoreTarget = (st != null && st.mode.usesActionBar())
                            ? resolveHudRegion(player) : null;
                    if (restoreTarget != null) {
                        Component bar = formatCockpitDock(restoreTarget, tickCounter, st.widgetMask)
                                .build(NucleationPackServer.hasPackLoaded(uuid));
                        player.sendOverlayMessage(bar);
                    } else {
                        player.sendOverlayMessage(Component.empty());
                    }
                }
            }
        }
        if (STATES.isEmpty()) {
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
                if (st.mode.usesSidebar()) {
                    hideSidebar(player, st);
                }
                if (st.mode == HudMode.BOSS) {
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
        if (st.mode.usesSidebar()) {
            renderSidebar(player, st, r);
        }
        if (st.mode == HudMode.BOSS) {
            renderBossBar(player, st, r);
        }
        if (st.mode.usesActionBar()) {
            if (WAND_BAR_ACTIVE.contains(player.getUUID())) {
                return;
            }
            if (PlacementGhostManager.hasActiveGhost(player.getUUID())) {
                return;
            }
            if (tickCounter < st.actionBarDeferUntilTick) {
                return;
            }
            Component bar = formatCockpitDock(r, tickCounter, st.widgetMask)
                    .build(NucleationPackServer.hasPackLoaded(player.getUUID()));
            player.sendOverlayMessage(bar);
        }
    }

    // ---- 1A. Composable Slim 14px Multi-Pill Glass Cockpit (HudKit 9-slice) ----

    public static HudKit.Dock formatCockpitDock(RegionEngine r, long frameTick) {
        return formatCockpitDock(r, frameTick, HudProfile.PRESET_COCKPIT);
    }

    public static HudKit.Dock formatCockpitDock(RegionEngine r, long frameTick, boolean compact) {
        return formatCockpitDock(r, frameTick, compact ? HudProfile.PRESET_COMPACT : HudProfile.PRESET_COCKPIT);
    }

    /**
     * Builds the composable modular HUD dock for a region using {@link HudProfile} widget bitflags.
     */
    public static HudKit.Dock formatCockpitDock(RegionEngine r, long frameTick, int widgetMask) {
        boolean showSpeed  = HudProfile.has(widgetMask, HudProfile.WIDGET_SPEED);
        boolean showScope  = HudProfile.has(widgetMask, HudProfile.WIDGET_SCOPE);
        boolean showProbes = HudProfile.has(widgetMask, HudProfile.WIDGET_PROBES);
        boolean showTiming = HudProfile.has(widgetMask, HudProfile.WIDGET_TIMING);
        boolean showStatus = HudProfile.has(widgetMask, HudProfile.WIDGET_STATUS);
        boolean compact = (widgetMask == HudProfile.PRESET_COMPACT);
        RegionEngine.StepStats st = r.getLastStats();
        boolean warping = r.isWarpActive();
        boolean paused = r.isPaused();
        boolean brkHit = r.isBreakpointHit();
        boolean brkArmed = r.isBreakpointArmed();
        boolean recording = r.isCachedHistoryRecording();
        long histFrames = r.getCachedHistoryFrames();
        long histCursor = r.getCachedHistoryCursor();
        double target = r.getTargetTps();
        double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
        double pct = r.getHoldUpPct();
        boolean lagging = !warping && !paused && r.hasTpsMeasurement() && pct < 75.0;
        boolean warning = !warping && !paused && r.hasTpsMeasurement() && pct < 92.0 && !lagging;
        boolean slowMo = !warping && !paused && r.getRate() < 1.0 && !lagging && !warning;

        int rimRgb;
        String iconGlyph;
        String iconPlain;
        int iconRgb;
        if (warping) {
            rimRgb = HudKit.VIOLET;
            iconGlyph = NucleationHudAssets.ICON_WARP;
            iconPlain = "⏩";
            iconRgb = HudKit.VIOLET;
        } else if (brkHit) {
            rimRgb = HudKit.CRIMSON;
            iconGlyph = NucleationHudAssets.ICON_PAUSE;
            iconPlain = "🎯";
            iconRgb = HudKit.AMBER;
        } else if (paused) {
            rimRgb = HudKit.AMBER;
            iconGlyph = NucleationHudAssets.ICON_PAUSE;
            iconPlain = "⏸";
            iconRgb = HudKit.AMBER;
        } else if (lagging) {
            rimRgb = HudKit.CRIMSON;
            iconGlyph = NucleationHudAssets.ICON_WARN;
            iconPlain = "⚠";
            iconRgb = HudKit.CRIMSON;
        } else if (warning) {
            rimRgb = HudKit.AMBER;
            iconGlyph = NucleationHudAssets.ICON_WARN;
            iconPlain = "⚠";
            iconRgb = HudKit.AMBER;
        } else if (slowMo) {
            rimRgb = HudKit.CYAN;
            iconGlyph = NucleationHudAssets.ICON_SLOW;
            iconPlain = "◔";
            iconRgb = HudKit.CYAN;
        } else {
            rimRgb = st.tier() == 2 ? HudKit.CYAN : HudKit.EMERALD;
            iconGlyph = NucleationHudAssets.ICON_BOLT;
            iconPlain = "⚡";
            iconRgb = rimRgb;
        }

        String valText;
        int valRgb;
        String subText = "";
        if (warping) {
            long req = Math.max(1L, r.getWarpRequestedTicks());
            long done = Math.min(req, r.getWarpExecutedTicks());
            valText = (done * 100L / req) + "%";
            valRgb = HudKit.VIOLET;
            subText = " " + RegionEngine.formatTps(currentWarpTps(r, done));
        } else if (paused || brkHit) {
            valText = "Paused";
            valRgb = HudKit.AMBER;
            subText = " #" + formatCount(st.totalTicks());
        } else if (lagging || warning) {
            valText = RegionEngine.formatTps(actual);
            valRgb = lagging ? HudKit.CRIMSON : HudKit.AMBER;
            subText = "/" + RegionEngine.formatTps(target);
        } else {
            valText = RegionEngine.formatTps(actual);
            valRgb = slowMo ? HudKit.CYAN : HudKit.EMERALD;
            subText = Math.abs(r.getRate() - 1.0) > 1e-3
                    ? " " + RegionEngine.formatRate(r.getRate())
                    : " TPS";
        }

        // Pill 1: Core compact shrink-wrapped telemetry pill
        HudKit.Dock dock = HudKit.dock();
        if (showSpeed) {
            var core = dock.pill(rimRgb)
                    .icon(iconGlyph, iconRgb, iconPlain)
                    .gap(3)
                    .truncatedText(clampRegionName(r.getName()), REGION_NAME_MAX_PX, HudKit.WHITE, true)
                    .gap(5)
                    .text(valText, valRgb, true)
                    .text(subText, HudKit.MUTED, false);
            if (compact) {
                if (brkArmed) {
                    core.sep().text("🎯 CH" + r.getBreakpointChannel(), HudKit.AMBER, true);
                } else if (recording && !brkHit) {
                    boolean blink = ((frameTick >> 2) & 1L) == 0L;
                    core.sep().text("●", blink ? HudKit.CRIMSON : 0x7A242D, false)
                            .gap(2).text(Long.toString(histFrames), HudKit.WHITE, false);
                } else if (paused && !brkHit && histFrames > 0) {
                    core.sep().text((histCursor + 1) + "/" + histFrames, HudKit.AMBER, false);
                }
                if (r.isRemoteBackend()) {
                    core.gap(4).text("☁", HudKit.CYAN, false);
                }
            }
            core.done();
        }

        // Compact preset stays unobtrusive: only pop a second chip for urgent state (breakpoint hit, warp, or lag)
        if (compact) {
            if (brkHit) {
                int chId = r.getBreakpointChannel();
                dock.pill(HudKit.CRIMSON)
                        .padding(5, 5)
                        .text("🎯 HIT", HudKit.AMBER, true)
                        .gap(4)
                        .text("CH" + chId, ProbeScopeOverlay.channelColorRgb(chId), true)
                    .done();
            } else if (warping) {
                long req = Math.max(1L, r.getWarpRequestedTicks());
                long done = Math.min(req, r.getWarpExecutedTicks());
                float frac = Math.max(0.0f, Math.min(1.0f, (float) done / (float) req));
                dock.pill(HudKit.VIOLET)
                        .padding(5, 5)
                        .gauge(NucleationHudAssets.SCOPE_BAR_COUNT, frac, HudKit.VIOLET, HudKit.SLATE, "")
                    .done();
            } else if (lagging) {
                double hotMs = Math.max(r.getAvgSimMs(), r.getAvgFlushMs());
                String kind = r.getAvgFlushMs() >= r.getAvgSimMs() ? "flush" : "sim";
                dock.pill(HudKit.CRIMSON)
                        .padding(5, 5)
                        .text(String.format(Locale.ROOT, "%s %.1fms", kind, hotMs), HudKit.AMBER, false)
                    .done();
            }
            return dock;
        }

        // Pill 2: Adaptive mini oscilloscope / warp gauge / timeline scrubber
        if (showScope) {
        if (warping) {
            long req = Math.max(1L, r.getWarpRequestedTicks());
            long done = Math.min(req, r.getWarpExecutedTicks());
            float frac = Math.max(0.0f, Math.min(1.0f, (float) done / (float) req));
            dock.pill(HudKit.VIOLET)
                    .padding(5, 5)
                    .gauge(NucleationHudAssets.SCOPE_BAR_COUNT, frac, HudKit.VIOLET, HudKit.SLATE, "")
                .done();
        } else if (paused && histFrames > 0) {
            // Live time-travel scrubber chip when paused with recorded history!
            dock.pill(HudKit.AMBER)
                    .padding(5, 5)
                    .timeline(NucleationHudAssets.SCOPE_BAR_COUNT,
                            (int) Math.max(0L, histCursor), (int) histFrames, HudKit.AMBER, HudKit.SLATE)
                    .gap(4)
                    .text((histCursor + 1) + "/" + histFrames, HudKit.MUTED, false)
                .done();
        } else {
            int[] spark = new int[NucleationHudAssets.SCOPE_BAR_COUNT];
            r.copyHudSparkline(spark);
            boolean hasActivity = lagging || warning || slowMo;
            for (int packed : spark) {
                if ((packed >>> 8) != 0) {
                    hasActivity = true;
                    break;
                }
            }
            if (hasActivity) {
                int[] levels = new int[spark.length];
                int[] rgbs = new int[spark.length];
                for (int i = 0; i < spark.length; i++) {
                    int packed = spark[i];
                    levels[i] = packed & 0xFF;
                    int bState = packed >>> 8;
                    rgbs[i] = paused
                            ? (levels[i] > 1 ? HudKit.MUTED_GOLD : HudKit.SLATE)
                            : switch (bState) {
                                case 3 -> HudKit.CRIMSON;
                                case 2 -> HudKit.AMBER;
                                case 4 -> HudKit.CYAN;
                                case 1 -> st.tier() == 2 ? HudKit.CYAN : HudKit.EMERALD;
                                default -> HudKit.SLATE;
                            };
                }
                dock.pill(rimRgb)
                        .padding(5, 5)
                        .bars(levels, rgbs, "")
                    .done();
            }
        }
        } // end showScope

        // Pill 3: Live multi-channel Redstone Probe signal meter
        if (showProbes && r.getProbeCount() > 0 && !warping) {
            List<ProbeScopeOverlay.ProbeReading> readings = r.getLiveProbeReadings(8);
            if (!readings.isEmpty()) {
                int[] levels = new int[readings.size()];
                int[] rgbs = new int[readings.size()];
                for (int i = 0; i < readings.size(); i++) {
                    ProbeScopeOverlay.ProbeReading pr = readings.get(i);
                    int v = Math.max(0, Math.min(15, pr.value()));
                    levels[i] = v == 0 ? 0 : Math.max(2, (v * 10 + 7) / 15);
                    rgbs[i] = v > 0 ? ProbeScopeOverlay.channelColorRgb(pr.channelId()) : HudKit.SLATE;
                }
                dock.pill(HudKit.CYAN)
                        .padding(5, 5)
                        .icon(NucleationHudAssets.ICON_PROBE, HudKit.CYAN, "◈")
                        .gap(3)
                        .bars(levels, rgbs, readings.size() + "p")
                    .done();
            }
        }

        // Pill 4: Compact timing chip (when WIDGET_TIMING enabled)
        if (showTiming) {
            double simMs = r.getAvgSimMs();
            double flushMs = r.getAvgFlushMs();
            int timingRgb = (lagging || flushMs >= 4.0) ? HudKit.AMBER : HudKit.MUTED;
            dock.pill(lagging ? HudKit.CRIMSON : HudKit.SLATE)
                    .padding(5, 5)
                    .text("#" + formatCount(st.totalTicks()), HudKit.WHITE, false)
                    .gap(4)
                    .text(String.format(Locale.ROOT, "%.1f/%.1fms", simMs, flushMs), timingRgb, false)
                .done();
        }

        // Pill 5: Contextual status chips (Breakpoint Hit/Armed / REC / bottleneck / Remote cloud RTT)
        if (showStatus) {
            if (brkHit) {
                int chId = r.getBreakpointChannel();
                dock.pill(HudKit.CRIMSON)
                        .padding(5, 5)
                        .text("🎯 HIT", HudKit.AMBER, true)
                        .gap(4)
                        .text("CH" + chId, ProbeScopeOverlay.channelColorRgb(chId), true)
                    .done();
            } else if (brkArmed) {
                int chId = r.getBreakpointChannel();
                dock.pill(HudKit.AMBER)
                        .padding(5, 5)
                        .text("🎯", HudKit.AMBER, true)
                        .gap(3)
                        .text("CH" + chId, ProbeScopeOverlay.channelColorRgb(chId), true)
                    .done();
            } else if (recording) {
                boolean blink = ((frameTick >> 2) & 1L) == 0L;
                dock.pill(HudKit.CRIMSON)
                        .padding(5, 5)
                        .icon(NucleationHudAssets.ICON_REC, blink ? HudKit.CRIMSON : 0x7A242D, "●")
                        .gap(2)
                        .text(Long.toString(histFrames), HudKit.WHITE, true)
                    .done();
            } else if (lagging && !showTiming) {
                double hotMs = Math.max(r.getAvgSimMs(), r.getAvgFlushMs());
                String kind = r.getAvgFlushMs() >= r.getAvgSimMs() ? "flush" : "sim";
                dock.pill(HudKit.CRIMSON)
                        .padding(5, 5)
                        .text(String.format(Locale.ROOT, "%s %.1fms", kind, hotMs), HudKit.AMBER, false)
                    .done();
            }

            if (r.isRemoteBackend()) {
                double rttMs = r.getLastBackendRttMicros() / 1000.0;
                String rttStr = rttMs >= 10.0
                        ? String.format(Locale.ROOT, "☁ %.0fms", rttMs)
                        : String.format(Locale.ROOT, "☁ %.1fms", rttMs);
                dock.pill(HudKit.CYAN)
                        .padding(5, 5)
                        .text(rttStr, HudKit.CYAN, false)
                    .done();
            }
        }

        return dock;
    }

    public static HudKit.Layered3d buildPinned3dHud(RegionEngine r, long frameTick) {
        return buildPinned3dHud(r, frameTick, HudProfile.PRESET_COCKPIT);
    }

    /**
     * Builds a composable 3D surface/world-pinned glass HUD driven by the exact same
     * {@link HudProfile} widget bitmask as the hotbar cockpit.
     */
    public static HudKit.Layered3d buildPinned3dHud(RegionEngine r, long frameTick, int widgetMask) {
        boolean showSpeed  = HudProfile.has(widgetMask, HudProfile.WIDGET_SPEED);
        boolean showScope  = HudProfile.has(widgetMask, HudProfile.WIDGET_SCOPE);
        boolean showProbes = HudProfile.has(widgetMask, HudProfile.WIDGET_PROBES);
        boolean showTiming = HudProfile.has(widgetMask, HudProfile.WIDGET_TIMING);
        boolean showStatus = HudProfile.has(widgetMask, HudProfile.WIDGET_STATUS);
        boolean compact    = (widgetMask == HudProfile.PRESET_COMPACT);
        RegionEngine.StepStats st = r.getLastStats();
        boolean warping = r.isWarpActive();
        boolean paused = r.isPaused();
        boolean brkHit = r.isBreakpointHit();
        boolean brkArmed = r.isBreakpointArmed();
        boolean recording = r.isCachedHistoryRecording();
        long histFrames = r.getCachedHistoryFrames();
        long histCursor = r.getCachedHistoryCursor();
        double target = r.getTargetTps();
        double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
        double pct = r.getHoldUpPct();
        boolean lagging = !warping && !paused && r.hasTpsMeasurement() && pct < 75.0;
        boolean warning = !warping && !paused && r.hasTpsMeasurement() && pct < 92.0 && !lagging;
        boolean slowMo = !warping && !paused && r.getRate() < 1.0 && !lagging && !warning;

        int rimRgb;
        String iconGlyph;
        String iconPlain;
        int iconRgb;
        if (warping) {
            rimRgb = HudKit.VIOLET;
            iconGlyph = NucleationHudAssets.ICON_WARP;
            iconPlain = "⏩";
            iconRgb = HudKit.VIOLET;
        } else if (brkHit) {
            rimRgb = HudKit.CRIMSON;
            iconGlyph = NucleationHudAssets.ICON_PAUSE;
            iconPlain = "🎯";
            iconRgb = HudKit.AMBER;
        } else if (paused) {
            rimRgb = HudKit.AMBER;
            iconGlyph = NucleationHudAssets.ICON_PAUSE;
            iconPlain = "⏸";
            iconRgb = HudKit.AMBER;
        } else if (lagging) {
            rimRgb = HudKit.CRIMSON;
            iconGlyph = NucleationHudAssets.ICON_WARN;
            iconPlain = "⚠";
            iconRgb = HudKit.CRIMSON;
        } else if (warning) {
            rimRgb = HudKit.AMBER;
            iconGlyph = NucleationHudAssets.ICON_WARN;
            iconPlain = "⚠";
            iconRgb = HudKit.AMBER;
        } else if (slowMo) {
            rimRgb = HudKit.CYAN;
            iconGlyph = NucleationHudAssets.ICON_SLOW;
            iconPlain = "◔";
            iconRgb = HudKit.CYAN;
        } else {
            rimRgb = st.tier() == 2 ? HudKit.CYAN : HudKit.EMERALD;
            iconGlyph = NucleationHudAssets.ICON_BOLT;
            iconPlain = "⚡";
            iconRgb = rimRgb;
        }

        String valText;
        int valRgb;
        String subText;
        if (warping) {
            long req = Math.max(1L, r.getWarpRequestedTicks());
            long done = Math.min(req, r.getWarpExecutedTicks());
            valText = (done * 100L / req) + "%";
            valRgb = HudKit.VIOLET;
            subText = " " + RegionEngine.formatTps(currentWarpTps(r, done));
        } else if (paused || brkHit) {
            valText = "Paused";
            valRgb = HudKit.AMBER;
            subText = " #" + formatCount(st.totalTicks());
        } else if (lagging || warning) {
            valText = RegionEngine.formatTps(actual);
            valRgb = lagging ? HudKit.CRIMSON : HudKit.AMBER;
            subText = "/" + RegionEngine.formatTps(target);
        } else {
            valText = RegionEngine.formatTps(actual);
            valRgb = slowMo ? HudKit.CYAN : HudKit.EMERALD;
            subText = Math.abs(r.getRate() - 1.0) > 1e-3
                    ? " " + RegionEngine.formatRate(r.getRate())
                    : " TPS";
        }

        // Row 1: Primary region pill + live 8-bar scope / warp gauge / timeline scrubber
        HudKit.Dock row1 = HudKit.dock();
        if (showSpeed) {
            var p1 = row1.pill(rimRgb)
                    .icon(iconGlyph, iconRgb, iconPlain)
                    .gap(3)
                    .truncatedText(clampRegionName(r.getName()), REGION_NAME_MAX_PX, HudKit.WHITE, true)
                    .gap(5)
                    .text(valText, valRgb, true)
                    .text(subText, HudKit.MUTED, false);
            if (compact) {
                if (brkHit) {
                    p1.sep().text("🎯 HIT CH" + r.getBreakpointChannel(), HudKit.AMBER, true);
                } else if (brkArmed) {
                    p1.sep().text("🎯 CH" + r.getBreakpointChannel(), HudKit.AMBER, true);
                } else if (recording) {
                    boolean blink = ((frameTick >> 2) & 1L) == 0L;
                    p1.sep().text("●", blink ? HudKit.CRIMSON : 0x7A242D, false)
                            .gap(2).text(Long.toString(histFrames), HudKit.WHITE, false);
                }
            }
            if (!showStatus && r.isRemoteBackend()) {
                p1.gap(4).text("☁", HudKit.CYAN, false);
            }
            p1.done();
        }

        if (showScope) {
        if (warping) {
            long req = Math.max(1L, r.getWarpRequestedTicks());
            long done = Math.min(req, r.getWarpExecutedTicks());
            float frac = Math.max(0.0f, Math.min(1.0f, (float) done / (float) req));
            row1.pill(HudKit.VIOLET)
                    .padding(5, 5)
                    .gauge(NucleationHudAssets.SCOPE_BAR_COUNT, frac, HudKit.VIOLET, HudKit.SLATE, "")
                .done();
        } else if (paused && histFrames > 0) {
            row1.pill(HudKit.AMBER)
                    .padding(5, 5)
                    .timeline(NucleationHudAssets.SCOPE_BAR_COUNT,
                            (int) Math.max(0L, histCursor), (int) histFrames, HudKit.AMBER, HudKit.SLATE)
                    .gap(4)
                    .text((histCursor + 1) + "/" + histFrames, HudKit.MUTED, false)
                .done();
        } else {
            int[] spark = new int[NucleationHudAssets.SCOPE_BAR_COUNT];
            r.copyHudSparkline(spark);
            int[] levels = new int[spark.length];
            int[] rgbs = new int[spark.length];
            for (int i = 0; i < spark.length; i++) {
                int packed = spark[i];
                levels[i] = packed & 0xFF;
                int bState = packed >>> 8;
                rgbs[i] = paused
                        ? (levels[i] > 1 ? HudKit.MUTED_GOLD : HudKit.SLATE)
                        : switch (bState) {
                            case 3 -> HudKit.CRIMSON;
                            case 2 -> HudKit.AMBER;
                            case 4 -> HudKit.CYAN;
                            case 1 -> st.tier() == 2 ? HudKit.CYAN : HudKit.EMERALD;
                            default -> HudKit.SLATE;
                        };
            }
            row1.pill(rimRgb)
                    .padding(5, 5)
                    .bars(levels, rgbs, "")
                .done();
        }
        } // end showScope

        // Row 2: Composable timing + probes + status chips (omitted completely when empty!)
        HudKit.Dock row2 = HudKit.dock();
        if (showTiming) {
            double simMs = r.getAvgSimMs();
            double flushMs = r.getAvgFlushMs();
            int timingRgb = (lagging || flushMs >= 4.0) ? HudKit.AMBER : HudKit.MUTED;
            row2.pill(lagging ? HudKit.CRIMSON : HudKit.SLATE)
                    .text("#" + formatCount(st.totalTicks()), HudKit.WHITE, false)
                    .gap(5)
                    .text(String.format(Locale.ROOT, "%.1f/%.1fms", simMs, flushMs), timingRgb, false)
                .done();
        }

        if (showProbes && r.getProbeCount() > 0) {
            List<ProbeScopeOverlay.ProbeReading> readings = r.getLiveProbeReadings(8);
            if (!readings.isEmpty()) {
                int[] levels = new int[readings.size()];
                int[] rgbs = new int[readings.size()];
                for (int i = 0; i < readings.size(); i++) {
                    ProbeScopeOverlay.ProbeReading pr = readings.get(i);
                    int v = Math.max(0, Math.min(15, pr.value()));
                    levels[i] = v == 0 ? 0 : Math.max(2, (v * 10 + 7) / 15);
                    rgbs[i] = v > 0 ? ProbeScopeOverlay.channelColorRgb(pr.channelId()) : HudKit.SLATE;
                }
                row2.pill(HudKit.CYAN)
                        .padding(5, 5)
                        .icon(NucleationHudAssets.ICON_PROBE, HudKit.CYAN, "◈")
                        .gap(3)
                        .bars(levels, rgbs, readings.size() + "p")
                    .done();
            }
        }

        if (showStatus) {
            if (brkHit) {
                int chId = r.getBreakpointChannel();
                row2.pill(HudKit.CRIMSON)
                        .padding(5, 5)
                        .text("🎯 HIT", HudKit.AMBER, true)
                        .gap(4)
                        .text("CH" + chId, ProbeScopeOverlay.channelColorRgb(chId), true)
                    .done();
            } else if (brkArmed) {
                int chId = r.getBreakpointChannel();
                row2.pill(HudKit.AMBER)
                        .padding(5, 5)
                        .text("🎯", HudKit.AMBER, true)
                        .gap(3)
                        .text("CH" + chId, ProbeScopeOverlay.channelColorRgb(chId), true)
                    .done();
            } else if (recording) {
                boolean blink = ((frameTick >> 2) & 1L) == 0L;
                row2.pill(HudKit.CRIMSON)
                        .padding(5, 5)
                        .icon(NucleationHudAssets.ICON_REC, blink ? HudKit.CRIMSON : 0x7A242D, "●")
                        .gap(2)
                        .text(Long.toString(histFrames), HudKit.WHITE, true)
                    .done();
            } else if (showTiming && r.hasCheckpoint()) {
                row2.pill(HudKit.EMERALD)
                        .padding(5, 5)
                        .icon(NucleationHudAssets.ICON_SAVE, HudKit.EMERALD, "💾")
                        .gap(2)
                        .text("#" + formatCount(r.getCheckpointTick()), HudKit.MUTED, false)
                    .done();
            }

            if (r.isRemoteBackend()) {
                double rttMs = r.getLastBackendRttMicros() / 1000.0;
                String rttStr = rttMs >= 10.0
                        ? String.format(Locale.ROOT, "☁ %.0fms", rttMs)
                        : String.format(Locale.ROOT, "☁ %.1fms", rttMs);
                row2.pill(HudKit.CYAN)
                        .padding(5, 5)
                        .text(rttStr, HudKit.CYAN, false)
                    .done();
            }
        }

        List<HudKit.Layered3d> rows = new ArrayList<>(2);
        if (!row1.isEmpty()) {
            rows.add(row1.buildLayered3d());
        }
        if (!row2.isEmpty()) {
            rows.add(row2.buildLayered3d());
        }
        return rows.isEmpty() ? row1.buildLayered3d() : HudKit.stack3d(rows);
    }

    // ---- 1B. Clean 1-line ActionBar (fallback when resource pack is declined) ----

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

        if (r.isBreakpointHit()) {
            line.append(Component.literal("  🎯 HIT " + r.getBreakpointSummary())
                    .withStyle(ChatFormatting.RED, ChatFormatting.BOLD));
        } else if (r.isBreakpointArmed()) {
            line.append(Component.literal("  🎯 " + r.getBreakpointSummary())
                    .withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD));
        } else if (r.isCachedHistoryRecording()) {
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
        } else if (r.isBreakpointHit()) {
            progress = 1.0f;
            barColor = BossEvent.BossBarColor.RED;
            title.append(Component.literal("🎯 HIT " + r.getBreakpointSummary())
                    .withStyle(ChatFormatting.YELLOW, ChatFormatting.BOLD))
                    .append(Component.literal("  ·  t#" + formatCount(stats.totalTicks())).withStyle(ChatFormatting.GRAY));
        } else if (r.isPaused()) {
            progress = 1.0f;
            barColor = BossEvent.BossBarColor.YELLOW;
            title.append(Component.literal("⏸ Paused").withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD))
                    .append(Component.literal("  │  t#" + formatCount(stats.totalTicks())).withStyle(ChatFormatting.WHITE));
            if (r.isBreakpointArmed()) {
                title.append(Component.literal("  │  🎯 " + r.getBreakpointSummary())
                        .withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD));
            } else if (r.isCachedHistoryRecording()) {
                title.append(Component.literal("  │  ● Rec " + r.getCachedHistoryFrames())
                        .withStyle(ChatFormatting.RED, ChatFormatting.BOLD));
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
                            .withStyle(ChatFormatting.WHITE));
                }
                title.append(Component.literal("  │  t#" + formatCount(stats.totalTicks())).withStyle(ChatFormatting.WHITE));
            } else {
                title.append(Component.literal(String.format(
                        Locale.ROOT, "%s / %s TPS (%.0f%%)",
                        RegionEngine.formatTps(actual), RegionEngine.formatTps(target), pct))
                        .withStyle(hc, ChatFormatting.BOLD))
                        .append(Component.literal(String.format(
                                Locale.ROOT, "  │  sim %.1fms · flush %.1fms",
                                r.getAvgSimMs(), r.getAvgFlushMs())).withStyle(ChatFormatting.YELLOW, ChatFormatting.BOLD));
            }
            if (r.isBreakpointArmed()) {
                title.append(Component.literal("  │  🎯 " + r.getBreakpointSummary())
                        .withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD));
            } else if (r.isCachedHistoryRecording()) {
                title.append(Component.literal("  │  ● Rec " + r.getCachedHistoryFrames())
                        .withStyle(ChatFormatting.RED, ChatFormatting.BOLD));
            }
        }

        if (st.bossBar == null) {
            st.bossBar = new ServerBossEvent(
                    UUID.randomUUID(), title, barColor, BossEvent.BossBarOverlay.PROGRESS);
            st.bossBar.setDarkenScreen(false);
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
            case 3 -> "Cached";
            case 2 -> "JIT";
            case 1 -> "Compiled";
            default -> "Dynamic";
        };
        ChatFormatting tierCol = switch (stats.tier()) {
            case 3 -> ChatFormatting.GREEN;
            case 2 -> ChatFormatting.AQUA;
            case 1 -> ChatFormatting.LIGHT_PURPLE;
            default -> ChatFormatting.GOLD;
        };
        MutableComponent engineVal = Component.literal(shortMode).withStyle(tierCol);
        if (r.isRemoteBackend()) {
            double rttMs = r.getLastBackendRttMicros() / 1000.0;
            engineVal.append(Component.literal(String.format(Locale.ROOT, " · ☁ %.1fms", rttMs))
                    .withStyle(ChatFormatting.AQUA));
        } else {
            int maps = r.getOverlappingMapCount();
            if (maps > 0) {
                engineVal.append(Component.literal(" · " + maps + (maps == 1 ? " map" : " maps"))
                        .withStyle(ChatFormatting.AQUA));
            }
        }
        rows.add(row("Engine", engineVal));

        // Contextual: Hardware breakpoint status (unmistakable when HIT)
        if (r.isBreakpointHit() && rows.size() < MAX_SIDEBAR_ROWS) {
            rows.add(row("Break", Component.literal("🎯 HIT " + r.getBreakpointSummary())
                    .withStyle(ChatFormatting.RED, ChatFormatting.BOLD)));
        } else if (r.isBreakpointArmed() && rows.size() < MAX_SIDEBAR_ROWS) {
            rows.add(row("Break", Component.literal("🎯 " + r.getBreakpointSummary())
                    .withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD)));
        }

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
                Component right = Component.literal(Integer.toString(pr.value()))
                        .withStyle(s -> s.withColor(ProbeScopeOverlay.signalTextColor(pr.value())).withBold(true));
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
            case 3 -> ChatFormatting.GREEN;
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
