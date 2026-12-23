package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/**
 * Composable HUD widget &amp; preset model shared by both Fabric and Paper/Spigot
 * across hotbar glass docks, sidebars, and 3D surface/world-pinned panels.
 */
public final class HudProfile {
    /** Core region badge + live TPS + status icon (always crisp). */
    public static final int WIDGET_SPEED  = 1 << 0;
    /** Live 8-bar oscilloscope, warp progress gauge, or time-travel scrubber. */
    public static final int WIDGET_SCOPE  = 1 << 1;
    /** Live color-coded multi-channel redstone probe signal bars. */
    public static final int WIDGET_PROBES = 1 << 2;
    /** Tick counter (#12,400) and sim/flush frame timing (ms). */
    public static final int WIDGET_TIMING = 1 << 3;
    /** Contextual chips: REC LED, checkpoint tick, remote cloud RTT, bottleneck, armed breakpoint. */
    public static final int WIDGET_STATUS = 1 << 4;

    public static final int ALL_WIDGETS =
            WIDGET_SPEED | WIDGET_SCOPE | WIDGET_PROBES | WIDGET_TIMING | WIDGET_STATUS;

    /** Sane, unobtrusive default for hotbar HUD: single compact pill (pops urgent warp/lag/breakpoint). */
    public static final int PRESET_COMPACT = WIDGET_SPEED;
    /** Adaptive cockpit: speed + oscilloscope + probes + status chips. */
    public static final int PRESET_COCKPIT = WIDGET_SPEED | WIDGET_SCOPE | WIDGET_PROBES | WIDGET_STATUS;
    /** Full telemetry: every widget enabled (pairs with Sidebar on hotbar HUD). */
    public static final int PRESET_DEBUG   = ALL_WIDGETS;
    /** Focused signal monitor: speed + probes + status (great for pinned 3D bus panels). */
    public static final int PRESET_PROBES  = WIDGET_SPEED | WIDGET_PROBES | WIDGET_STATUS;
    /** Focused profiler: speed + scope + timing (great for pinned 3D performance panels). */
    public static final int PRESET_TIMING  = WIDGET_SPEED | WIDGET_SCOPE | WIDGET_TIMING;

    public static final List<String> PRESET_NAMES = List.of("compact", "cockpit", "debug", "probes", "timing");
    public static final List<String> WIDGET_NAMES = List.of("speed", "scope", "probes", "timing", "status");

    private HudProfile() {}

    public static boolean has(int mask, int widgetBit) {
        return (mask & widgetBit) != 0;
    }

    public static int maskForPreset(String name) {
        if (name == null || name.isBlank()) {
            return PRESET_COCKPIT;
        }
        return switch (name.toLowerCase(Locale.ROOT).trim()) {
            case "compact", "minimal", "min" -> PRESET_COMPACT;
            case "cockpit", "bar", "default", "standard" -> PRESET_COCKPIT;
            case "debug", "full", "all" -> PRESET_DEBUG;
            case "probes", "signals", "logic" -> PRESET_PROBES;
            case "timing", "perf", "bench" -> PRESET_TIMING;
            default -> -1;
        };
    }

    public static String normalizePreset(String name) {
        if (name == null || name.isBlank()) {
            return "cockpit";
        }
        return switch (name.toLowerCase(Locale.ROOT).trim()) {
            case "compact", "minimal", "min" -> "compact";
            case "cockpit", "bar", "default", "standard" -> "cockpit";
            case "debug", "full", "all" -> "debug";
            case "probes", "signals", "logic" -> "probes";
            case "timing", "perf", "bench" -> "timing";
            default -> "cockpit";
        };
    }

    public static int resolveEffectiveMask(String preset, int explicitMask) {
        if (explicitMask > 0) {
            return explicitMask & ALL_WIDGETS;
        }
        int m = maskForPreset(preset);
        return m > 0 ? m : PRESET_COCKPIT;
    }

    public static int parseWidgetBit(String name) {
        if (name == null) {
            return 0;
        }
        return switch (name.toLowerCase(Locale.ROOT).trim()) {
            case "speed", "tps", "core" -> WIDGET_SPEED;
            case "scope", "spark", "osc", "oscilloscope" -> WIDGET_SCOPE;
            case "probes", "probe", "signals" -> WIDGET_PROBES;
            case "timing", "frame", "ms", "ticks" -> WIDGET_TIMING;
            case "status", "badges", "chips", "cloud" -> WIDGET_STATUS;
            default -> 0;
        };
    }

    public static int setWidget(int mask, int bit, boolean enabled) {
        int next = enabled ? (mask | bit) : (mask & ~bit);
        // Never allow an empty 0-widget panel; keep speed as fallback
        return next == 0 ? WIDGET_SPEED : (next & ALL_WIDGETS);
    }

    public static String presetLabelForMask(int mask) {
        int m = mask & ALL_WIDGETS;
        if (m == PRESET_COMPACT) return "compact";
        if (m == PRESET_COCKPIT) return "cockpit";
        if (m == PRESET_DEBUG) return "debug";
        if (m == PRESET_PROBES) return "probes";
        if (m == PRESET_TIMING) return "timing";
        return "custom";
    }

    public static String describeWidgets(int mask) {
        List<String> on = new ArrayList<>(5);
        if (has(mask, WIDGET_SPEED)) on.add("speed");
        if (has(mask, WIDGET_SCOPE)) on.add("scope");
        if (has(mask, WIDGET_PROBES)) on.add("probes");
        if (has(mask, WIDGET_TIMING)) on.add("timing");
        if (has(mask, WIDGET_STATUS)) on.add("status");
        return String.join(", ", on);
    }
}
