package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.function.IntFunction;

/**
 * Shared pure-Java data model, palette, and waveform/timing analyzer for Nucleation
 * multimeter probes, 64-tick Logic Analyzer panels, and hardware breakpoints.
 *
 * <p>Used identically by both Fabric and Paper/Spigot so channel colors, {@code Δt}
 * rising-edge skew, pulse metrics, and trigger/breakpoint labels never drift.
 */
public final class ProbeScopeModel {
    public static final int SCOPE_COLUMNS = 64;
    public static final int PACKED_HEADER_LEN = 6;
    public static final int PACKED_CHANNEL_META = 11;
    public static final int PACKED_CHANNEL_STRIDE = PACKED_CHANNEL_META + SCOPE_COLUMNS;

    public static final String SPARKS = "▁▂▃▄▅▆▇█";

    public static final int MODE_RISING = 0;
    public static final int MODE_FALLING = 1;
    public static final int MODE_GT = 2;
    public static final int MODE_LT = 3;
    public static final int MODE_EQ = 4;

    /** 16-color neon channel palette matching {@code nucChannelColor()} in {@code item.fsh} 1:1. */
    public static final int[] CHANNEL_RGB = {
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

    private ProbeScopeModel() {}

    public static int channelColorRgb(int channelId) {
        return CHANNEL_RGB[Math.floorMod(channelId - 1, CHANNEL_RGB.length)];
    }

    public static String abbreviateBlockName(String path) {
        if (path == null || path.isEmpty()) {
            return "probe";
        }
        return switch (path) {
            case "redstone_wire" -> "wire";
            case "redstone_torch", "redstone_wall_torch" -> "torch";
            case "redstone_lamp" -> "lamp";
            case "redstone_block" -> "rblock";
            case "sticky_piston" -> "spiston";
            case "comparator" -> "comp";
            case "repeater" -> "rep";
            case "observer" -> "obs";
            case "target" -> "target";
            case "calibrated_sculk_sensor" -> "sculk";
            case "note_block" -> "note";
            case "daylight_detector" -> "solar";
            default -> path.length() > 10 ? path.substring(0, 10) : path;
        };
    }

    public static String truncate(String s, int max) {
        if (s == null) return "";
        return s.length() <= max ? s : s.substring(0, Math.max(1, max - 1)) + "…";
    }

    public static String formatConditionShort(int mode, int threshold) {
        return switch (mode) {
            case MODE_FALLING -> "↓";
            case MODE_GT -> ">" + threshold;
            case MODE_LT -> "<" + threshold;
            case MODE_EQ -> "=" + threshold;
            default -> "↑";
        };
    }

    public static String formatConditionWord(int mode, int threshold) {
        return switch (mode) {
            case MODE_FALLING -> "falling";
            case MODE_GT -> ">" + threshold;
            case MODE_LT -> "<" + threshold;
            case MODE_EQ -> "==" + threshold;
            default -> "rising";
        };
    }

    public static String formatBreakpointSummary(int channelId, int mode, int threshold) {
        if (channelId <= 0) {
            return "none";
        }
        return "CH" + channelId + " " + formatConditionWord(mode, threshold);
    }

    /**
     * Find the first rising edge (0 -&gt; &gt;0) in a 64-tick channel window.
     * If {@code minCol >= 0}, prefers the first rising edge at or after {@code minCol};
     * otherwise falls back to the earliest rising edge in the window.
     */
    public static int findRisingEdgeCol(int[] packed, int sampleBase, int minCol) {
        int earliest = -1;
        for (int c = 1; c < SCOPE_COLUMNS; c++) {
            int prev = packed[sampleBase + c - 1];
            int cur = packed[sampleBase + c];
            if (prev == 0 && cur > 0) {
                if (earliest < 0) {
                    earliest = c;
                }
                if (minCol < 0 || c >= minCol) {
                    return c;
                }
            }
        }
        return earliest;
    }

    public record ChannelSnapshot(
            int channelId,
            int relX, int relY, int relZ,
            int current,
            int edges,
            int period,
            int pulse,
            int dutyX10,
            int sampleBase,
            String deltaLabel,
            int deltaKind, // 0=ref, 1=aligned(0t), 2=skewed, 3=none
            String metricLabel
    ) {}

    public record FrameSnapshot(
            int count,
            int triggerChannel,
            int triggerCol,
            boolean armed,
            boolean singleShot,
            boolean frozen,
            int refChannelId,
            int refEdgeCol,
            List<ChannelSnapshot> channels
    ) {
        public String modeBadge(int breakpointChannel, boolean breakpointArmed, int breakpointMode, int breakpointThreshold) {
            if (breakpointChannel > 0 && breakpointArmed) {
                return "🎯 BRK CH" + breakpointChannel + formatConditionShort(breakpointMode, breakpointThreshold);
            }
            if (breakpointChannel > 0 && frozen) {
                return "🎯 HIT CH" + breakpointChannel + formatConditionShort(breakpointMode, breakpointThreshold);
            }
            if (triggerChannel <= 0) {
                return "● LIVE";
            }
            if (frozen) {
                return "■ CAPTURED CH" + triggerChannel;
            }
            return armed
                    ? (singleShot ? "◎ ARMED CH" + triggerChannel : "◎ AUTO CH" + triggerChannel)
                    : "⏸ HOLD CH" + triggerChannel;
        }
    }

    public static FrameSnapshot decode(int[] packed) {
        if (packed == null || packed.length < PACKED_HEADER_LEN || packed[0] <= 0) {
            return new FrameSnapshot(0, 0, -1, false, false, false, 0, -1, List.of());
        }
        int count = packed[0];
        int triggerCh = packed[1];
        int triggerCol = packed[2];
        int trigFlags = packed[3];
        boolean armed = (trigFlags & 1) != 0;
        boolean single = (trigFlags & 2) != 0;
        boolean frozen = (trigFlags & 4) != 0;

        int refChId = triggerCh > 0 ? triggerCh : packed[PACKED_HEADER_LEN];
        int refEdgeCol = -1;
        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) break;
            if (packed[base] == refChId) {
                refEdgeCol = (triggerCh == refChId && triggerCol >= 0)
                        ? triggerCol
                        : findRisingEdgeCol(packed, base + PACKED_CHANNEL_META, -1);
                break;
            }
        }

        List<ChannelSnapshot> channels = new ArrayList<>(count);
        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) break;
            int chId = packed[base];
            int rx = packed[base + 1];
            int ry = packed[base + 2];
            int rz = packed[base + 3];
            int cur = packed[base + 4];
            int edges = packed[base + 7];
            int period = packed[base + 8];
            int pulse = packed[base + 9];
            int dutyX10 = packed[base + 10];
            int sampleBase = base + PACKED_CHANNEL_META;

            int edgeCol = findRisingEdgeCol(packed, sampleBase, refEdgeCol >= 0 ? Math.max(0, refEdgeCol - 4) : -1);
            String deltaLabel;
            int deltaKind;
            if (chId == refChId) {
                deltaLabel = refEdgeCol >= 0 ? "REF" : "DC";
                deltaKind = 0;
            } else if (refEdgeCol >= 0 && edgeCol >= 0) {
                int dt = edgeCol - refEdgeCol;
                deltaLabel = dt == 0 ? "0t" : String.format(Locale.ROOT, "%+dt", dt);
                deltaKind = dt == 0 ? 1 : 2;
            } else {
                deltaLabel = "—";
                deltaKind = 3;
            }

            String metric;
            if (period > 0) {
                metric = String.format(Locale.ROOT, "pw%dt %.1fHz", pulse, 20.0 / period);
            } else if (pulse > 0) {
                metric = String.format(Locale.ROOT, "pw%dt %.0f%%", pulse, dutyX10 / 10.0);
            } else if (edges > 0) {
                metric = edges + "↑";
            } else {
                metric = cur > 0 ? "HIGH" : "LOW";
            }

            channels.add(new ChannelSnapshot(
                    chId, rx, ry, rz, cur, edges, period, pulse, dutyX10,
                    sampleBase, deltaLabel, deltaKind, metric));
        }

        return new FrameSnapshot(count, triggerCh, triggerCol, armed, single, frozen, refChId, refEdgeCol, channels);
    }

    /**
     * Compact 32-column or 64-column waveform run:
     * {@code kind}: 0 = zero baseline (render dim), 1 = active signal (render bright channel color), 2 = trigger cursor.
     */
    public record WaveRun(int kind, String glyphs) {}

    /**
     * Build high-contrast waveform runs for a channel over {@code columns} samples (starting at the most
     * recent {@code columns} samples when {@code columns < SCOPE_COLUMNS}, or downsampled 2:1 if {@code downsample2x}).
     */
    public static List<WaveRun> buildWaveRuns(int[] packed, int sampleBase, int triggerCol, int startCol, int countCols, boolean downsample2x) {
        List<WaveRun> runs = new ArrayList<>(12);
        StringBuilder curBuf = new StringBuilder(countCols);
        int curKind = -1;

        int step = downsample2x ? 2 : 1;
        for (int c = startCol; c < startCol + countCols; c += step) {
            boolean isTrig = downsample2x
                    ? (triggerCol == c || triggerCol == c + 1)
                    : (triggerCol == c);
            if (isTrig) {
                if (!curBuf.isEmpty()) {
                    runs.add(new WaveRun(curKind, curBuf.toString()));
                    curBuf.setLength(0);
                }
                runs.add(new WaveRun(2, "┃"));
                curKind = -1;
                continue;
            }
            int v = Math.max(0, Math.min(15, packed[sampleBase + c]));
            if (downsample2x && c + 1 < SCOPE_COLUMNS) {
                v = Math.max(v, Math.max(0, Math.min(15, packed[sampleBase + c + 1])));
            }
            int kind = v > 0 ? 1 : 0;
            char glyph = v == 0 ? '▁' : SPARKS.charAt(Math.max(1, (v * 7) / 15));
            if (kind != curKind) {
                if (!curBuf.isEmpty()) {
                    runs.add(new WaveRun(curKind, curBuf.toString()));
                    curBuf.setLength(0);
                }
                curKind = kind;
            }
            curBuf.append(glyph);
        }
        if (!curBuf.isEmpty()) {
            runs.add(new WaveRun(curKind, curBuf.toString()));
        }
        return runs;
    }

    public static long computePanelHash(
            int[] packed,
            String regionName,
            int breakpointChannel,
            boolean breakpointArmed,
            int breakpointMode,
            int breakpointThreshold,
            IntFunction<String> labelLookup
    ) {
        long h = 1469598103934665603L;
        h = (h ^ regionName.hashCode()) * 1099511628211L;
        h = (h ^ breakpointChannel) * 1099511628211L;
        h = (h ^ (breakpointArmed ? 1 : 0)) * 1099511628211L;
        h = (h ^ breakpointMode) * 1099511628211L;
        h = (h ^ breakpointThreshold) * 1099511628211L;
        if (packed == null || packed.length < PACKED_HEADER_LEN) {
            return h;
        }
        int count = packed[0];
        for (int k = 0; k < 4; k++) {
            h = (h ^ packed[k]) * 1099511628211L;
        }
        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) break;
            int chId = packed[base];
            h = (h ^ chId) * 1099511628211L;
            String lbl = labelLookup.apply(chId);
            if (lbl != null) {
                h = (h ^ lbl.hashCode()) * 1099511628211L;
            }
            for (int k = 4; k < PACKED_CHANNEL_STRIDE; k++) {
                h = (h ^ packed[base + k]) * 1099511628211L;
            }
        }
        return h;
    }
}
