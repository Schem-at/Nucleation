package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

/**
 * Shared pure-Java (zero external dependencies) report DTOs, JSON parsers, concise
 * actionbar formatters, and multi-line chat summary builders for all 6 Nucleation
 * Core pillars so Fabric and Spigot/Paper render identical, crisp UX.
 */
public final class NucleationCoreUi {

    private NucleationCoreUi() {}

    // -------------------------------------------------------------------------
    // Auto-Stack
    // -------------------------------------------------------------------------

    public record AutoStackCandidate(
            int index,
            String mode,
            String label,
            double coveragePct,
            int[] currentUnits,
            int[][] vectors,
            int[] regionMin,
            int[] regionMax,
            int[] cellMin,
            int[] cellMax,
            String rawJson
    ) {
        /** Quick-click target resize specs (e.g. half, 2x, 4x, 8, 16, 32). */
        public List<String> suggestedTargets() {
            LinkedHashSet<String> out = new LinkedHashSet<>();
            boolean is2d = "2d".equalsIgnoreCase(mode) || (vectors != null && vectors.length >= 2);
            if (!is2d) {
                int cur = (currentUnits != null && currentUnits.length >= 1 && currentUnits[0] > 0)
                        ? currentUnits[0] : 0;
                if (cur > 1) {
                    out.add(Integer.toString(Math.max(1, cur / 2)));
                }
                if (cur > 0) {
                    out.add(Integer.toString(cur * 2));
                    if (cur * 4 <= 256) out.add(Integer.toString(cur * 4));
                }
                for (int preset : new int[]{8, 16, 32}) {
                    if (preset != cur) out.add(Integer.toString(preset));
                }
            } else {
                int c0 = (currentUnits != null && currentUnits.length >= 1 && currentUnits[0] > 0)
                        ? currentUnits[0] : 0;
                int c1 = (currentUnits != null && currentUnits.length >= 2 && currentUnits[1] > 0)
                        ? currentUnits[1] : 0;
                if (c0 > 1 || c1 > 1) {
                    out.add(Math.max(1, c0 / 2) + "x" + Math.max(1, c1 / 2));
                }
                if (c0 > 0 && c1 > 0) {
                    out.add((c0 * 2) + "x" + c1);
                    out.add(c0 + "x" + (c1 * 2));
                    out.add((c0 * 2) + "x" + (c1 * 2));
                }
                for (String preset : new String[]{"4x4", "8x4", "8x8"}) {
                    if (!preset.equals(c0 + "x" + c1)) out.add(preset);
                }
            }
            return List.copyOf(out);
        }

        public String vectorsDisplay() {
            if (vectors == null || vectors.length == 0) return "—";
            StringBuilder sb = new StringBuilder();
            for (int i = 0; i < vectors.length; i++) {
                if (i > 0) sb.append(", ");
                sb.append('[').append(vectors[i][0]).append(',').append(vectors[i][1]).append(',').append(vectors[i][2]).append(']');
            }
            return sb.toString();
        }
    }

    public record AutoStackSummary(
            List<AutoStackCandidate> candidates,
            long elapsedMs,
            String error
    ) {
        public boolean ok() {
            return error == null || error.isBlank();
        }

        public String actionBar() {
            if (!ok()) {
                return "Auto-Stack error: " + truncate(error, 48);
            }
            if (candidates.isEmpty()) {
                return "Auto-Stack: no repeating structure found"
                        + (elapsedMs > 0 ? " · " + elapsedMs + "ms" : "");
            }
            AutoStackCandidate top = candidates.get(0);
            String units = (top.currentUnits() != null && top.currentUnits().length > 0)
                    ? " · " + NucleationPresets.formatUnits(top.currentUnits()) + "u"
                    : "";
            return "Auto-Stack: " + candidates.size() + " match" + (candidates.size() == 1 ? "" : "es")
                    + " · best " + top.mode().toUpperCase(Locale.ROOT)
                    + " " + formatPct(top.coveragePct()) + units
                    + (elapsedMs > 0 ? " · " + elapsedMs + "ms" : "");
        }

        public List<String> chatLines() {
            List<String> lines = new ArrayList<>();
            if (!ok()) {
                lines.add("Auto-Stack failed: " + error);
                return lines;
            }
            if (candidates.isEmpty()) {
                lines.add("Auto-Stack detected no repeating lattice structures"
                        + (elapsedMs > 0 ? " (" + elapsedMs + "ms)." : "."));
                return lines;
            }
            lines.add("Auto-Stack detected " + candidates.size() + " repeating structure"
                    + (candidates.size() == 1 ? "" : "s")
                    + (elapsedMs > 0 ? " (" + elapsedMs + "ms):" : ":"));
            for (AutoStackCandidate c : candidates) {
                String units = (c.currentUnits() != null && c.currentUnits().length > 0)
                        ? " | cur=" + NucleationPresets.formatUnits(c.currentUnits())
                        : "";
                lines.add("  #" + c.index() + " [" + c.mode().toUpperCase(Locale.ROOT) + "] "
                        + c.label() + " (" + formatPct(c.coveragePct()) + units + ") vec=" + c.vectorsDisplay());
                List<String> targets = c.suggestedTargets();
                if (!targets.isEmpty()) {
                    lines.add("     try: " + String.join(", ", targets));
                }
            }
            return lines;
        }
    }

    /**
     * Parses JSON from {@code nativeDetectAutoStack}. Accepts either a bare JSON array
     * of structures (as emitted by {@code nucleation::autostack::detect_structures_json})
     * or a wrapper object with {@code structures}/{@code candidates}, {@code elapsedMs}, and {@code error}.
     */
    public static AutoStackSummary parseAutoStack(String json) {
        if (json == null || json.isBlank()) {
            return new AutoStackSummary(List.of(), 0L, "empty response");
        }
        try {
            Object root = parseJson(json);
            long elapsedMs = 0L;
            String error = null;
            List<Object> arr;
            List<String> rawItems;

            if (root instanceof List<?> list) {
                arr = new ArrayList<>(list);
                rawItems = splitTopLevelArrayJson(json);
            } else if (root instanceof Map<?, ?> map) {
                elapsedMs = getLong(map, 0L, "elapsedMs", "elapsed_ms");
                error = getString(map, null, "error");
                Object listObj = firstPresent(map, "candidates", "structures", "items");
                if (listObj instanceof List<?> list) {
                    arr = new ArrayList<>(list);
                    rawItems = null;
                } else {
                    arr = List.of();
                    rawItems = List.of();
                }
            } else {
                return new AutoStackSummary(List.of(), 0L, "unexpected JSON root");
            }

            List<AutoStackCandidate> out = new ArrayList<>(arr.size());
            for (int i = 0; i < arr.size(); i++) {
                if (!(arr.get(i) instanceof Map<?, ?> m)) continue;
                int index = getInt(m, i, "index");
                String mode = getString(m, "1d", "mode");
                int[][] vectors = getVec3Array(m, "vectors");
                int[] regionMin = getVec3(m, "regionMin", "region_min");
                int[] regionMax = getVec3(m, "regionMax", "region_max");
                int[] cellMin = getVec3(m, "cellMin", "cell_min");
                int[] cellMax = getVec3(m, "cellMax", "cell_max");

                double covPct;
                if (hasKey(m, "coveragePct", "coverage_pct")) {
                    covPct = getDouble(m, 0.0, "coveragePct", "coverage_pct");
                } else {
                    double rawCov = getDouble(m, 0.0, "coverage");
                    covPct = rawCov <= 1.0 ? rawCov * 100.0 : rawCov;
                }

                int[] currentUnits = getIntArray(m, "currentUnits", "current_units", "units");
                if (currentUnits.length == 0 && vectors.length > 0 && regionMin != null && regionMax != null) {
                    currentUnits = inferCurrentUnits(vectors, regionMin, regionMax);
                }

                String label = getString(m, null, "label");
                if (label == null || label.isBlank()) {
                    label = mode.toUpperCase(Locale.ROOT) + " repeat · " + formatPct(covPct);
                }

                String rawJson = getString(m, null, "structureJson", "structure_json", "rawJson");
                if (rawJson == null || rawJson.isBlank()) {
                    rawJson = (rawItems != null && i < rawItems.size())
                            ? rawItems.get(i)
                            : toJson(m);
                }

                out.add(new AutoStackCandidate(
                        index, mode, label, covPct, currentUnits, vectors,
                        regionMin, regionMax, cellMin, cellMax, rawJson
                ));
            }
            return new AutoStackSummary(List.copyOf(out), elapsedMs, error);
        } catch (IllegalArgumentException e) {
            return new AutoStackSummary(List.of(), 0L, e.getMessage());
        }
    }

    // -------------------------------------------------------------------------
    // Auto-Bus
    // -------------------------------------------------------------------------

    public record AutoBusLane(int bit, boolean routed, int delayRt, int length, String error) {}

    /** Structured failed-pin/waypoint diagnostic reported by {@code route_net}/{@code route_bus}. */
    public record FailedPin(int x, int y, int z, String label, int bit, String role, String reason) {
        public String shortBadgeText() {
            String tag = (label != null && !label.isBlank()) ? label : (role != null ? role.toUpperCase(Locale.ROOT) : "PIN");
            String msg = (reason != null && !reason.isBlank()) ? reason : "route failed";
            return "✖ " + tag + ": " + truncate(msg, 46);
        }
    }

    /** Parses the structured {@code failedPins} array from route metadata JSON. */
    public static List<FailedPin> parseFailedPins(String metaJson) {
        if (metaJson == null || metaJson.isBlank()) {
            return List.of();
        }
        try {
            Object root = parseJson(metaJson);
            if (!(root instanceof Map<?, ?> m)) {
                return List.of();
            }
            Object raw = m.get("failedPins");
            if (!(raw instanceof List<?> list) || list.isEmpty()) {
                return List.of();
            }
            List<FailedPin> out = new ArrayList<>(list.size());
            for (Object item : list) {
                if (!(item instanceof Map<?, ?> fm)) continue;
                Object posObj = fm.get("pos");
                if (!(posObj instanceof List<?> pList) || pList.size() < 3) continue;
                int x = toInt(pList.get(0), 0);
                int y = toInt(pList.get(1), 0);
                int z = toInt(pList.get(2), 0);
                String label = getString(fm, "", "label");
                int bit = getInt(fm, -1, "bit");
                String role = getString(fm, "pin", "role");
                String reason = getString(fm, "blocked", "reason");
                out.add(new FailedPin(x, y, z, label, bit, role, reason));
            }
            return List.copyOf(out);
        } catch (IllegalArgumentException ignored) {
            return List.of();
        }
    }

    private static int toInt(Object o, int def) {
        return o instanceof Number n ? n.intValue() : def;
    }

    public record AutoBusReport(
            int bits,
            int routedBits,
            int failedBits,
            int blocksPlaced,
            int minDelayRt,
            int maxDelayRt,
            int skewRt,
            boolean equalized,
            int drcCount,
            List<AutoBusLane> lanes,
            long elapsedMs,
            String error
    ) {
        public boolean ok() {
            return error == null || error.isBlank();
        }

        public String actionBar() {
            if (!ok()) {
                return "Auto-Bus error: " + truncate(error, 48);
            }
            String status = failedBits > 0
                    ? routedBits + "/" + bits + "b"
                    : bits + "b";
            String delayPart = maxDelayRt == minDelayRt
                    ? maxDelayRt + "rt (" + skewRt + " skew)"
                    : minDelayRt + "-" + maxDelayRt + "rt (" + skewRt + " skew)";
            return "⚡ Auto-Bus " + status
                    + " · " + blocksPlaced + " blks"
                    + " · " + delayPart
                    + " · " + drcCount + " DRC"
                    + " · " + elapsedMs + "ms";
        }

        public List<String> chatLines() {
            List<String> lines = new ArrayList<>();
            if (!ok()) {
                lines.add("Auto-Bus failed: " + error);
                return lines;
            }
            lines.add("Auto-Bus " + bits + "-bit: " + routedBits + "/" + bits + " routed"
                    + (failedBits > 0 ? " (" + failedBits + " failed)" : "")
                    + ", " + blocksPlaced + " blocks, delay "
                    + (minDelayRt == maxDelayRt ? maxDelayRt + "rt" : minDelayRt + "–" + maxDelayRt + "rt")
                    + " (skew " + skewRt + "rt" + (equalized ? ", equalized" : "") + "), "
                    + drcCount + " DRC issue" + (drcCount == 1 ? "" : "s")
                    + " in " + elapsedMs + "ms.");
            if (!lanes.isEmpty()) {
                for (AutoBusLane lane : lanes) {
                    if (lane.routed()) {
                        lines.add("  bit " + lane.bit() + ": ok · " + lane.delayRt() + "rt · len " + lane.length());
                    } else {
                        lines.add("  bit " + lane.bit() + ": FAILED"
                                + (lane.error() != null && !lane.error().isBlank() ? " — " + lane.error() : ""));
                    }
                }
            }
            return lines;
        }
    }

    public static AutoBusReport parseAutoBus(String json) {
        if (json == null || json.isBlank()) {
            return new AutoBusReport(0, 0, 0, 0, 0, 0, 0, false, 0, List.of(), 0L, "empty response");
        }
        try {
            Object root = parseJson(json);
            if (!(root instanceof Map<?, ?> m)) {
                return new AutoBusReport(0, 0, 0, 0, 0, 0, 0, false, 0, List.of(), 0L, "expected JSON object");
            }
            String error = getString(m, null, "error");
            long elapsedMs = getLong(m, 0L, "elapsedMs", "elapsed_ms");

            List<AutoBusLane> lanes = new ArrayList<>();
            Object laneObj = firstPresent(m, "lanes", "perBit", "per_bit", "results");
            if (laneObj instanceof List<?> list) {
                for (int i = 0; i < list.size(); i++) {
                    if (!(list.get(i) instanceof Map<?, ?> lm)) continue;
                    int bit = getInt(lm, i, "bit", "lane", "index");
                    String laneErr = getString(lm, null, "error", "reason");
                    boolean routed = getBool(lm, laneErr == null || laneErr.isBlank(), "routed", "ok", "success");
                    int delayRt = getInt(lm, 0, "delayRt", "delay_rt", "delay");
                    int length = getInt(lm, 0, "length", "len", "steps");
                    lanes.add(new AutoBusLane(bit, routed, delayRt, length, laneErr));
                }
            }

            int bits = getInt(m, lanes.size(), "bits", "width", "totalBits", "total_bits");
            int routedBits = getInt(m, (int) lanes.stream().filter(AutoBusLane::routed).count(),
                    "routedBits", "routed_bits");
            int failedBits = getInt(m, Math.max(0, bits - routedBits), "failedBits", "failed_bits");
            int blocksPlaced = getInt(m, 0, "blocksPlaced", "blocks_placed", "placedBlocks", "blocks");

            int minDelay = 0;
            int maxDelay = 0;
            boolean hasLaneDelay = lanes.stream().anyMatch(AutoBusLane::routed);
            if (hasLaneDelay) {
                minDelay = lanes.stream().filter(AutoBusLane::routed).mapToInt(AutoBusLane::delayRt).min().orElse(0);
                maxDelay = lanes.stream().filter(AutoBusLane::routed).mapToInt(AutoBusLane::delayRt).max().orElse(0);
            }
            int minDelayRt = getInt(m, minDelay, "minDelayRt", "min_delay_rt", "minRt", "min_rt");
            int maxDelayRt = getInt(m, maxDelay, "maxDelayRt", "max_delay_rt", "maxRt", "max_rt");
            int skewRt = getInt(m, Math.max(0, maxDelayRt - minDelayRt), "skewRt", "skew_rt", "skew");
            boolean equalized = getBool(m, skewRt == 0 && routedBits > 0, "equalized");
            int drcCount = getInt(m, 0, "drcViolations", "drc_violations", "drcCount", "drc_count", "violations");

            return new AutoBusReport(
                    bits, routedBits, failedBits, blocksPlaced,
                    minDelayRt, maxDelayRt, skewRt, equalized, drcCount,
                    List.copyOf(lanes), elapsedMs, error
            );
        } catch (IllegalArgumentException e) {
            return new AutoBusReport(0, 0, 0, 0, 0, 0, 0, false, 0, List.of(), 0L, e.getMessage());
        }
    }

    // -------------------------------------------------------------------------
    // DRC
    // -------------------------------------------------------------------------

    public record DrcIssue(String kind, int x, int y, int z, String detail) {
        public String tpCommand() {
            return "/tp @s " + x + " " + y + " " + z;
        }
    }

    public record DrcReport(int count, long elapsedMs, List<DrcIssue> issues, String error) {
        public boolean ok() {
            return error == null || error.isBlank();
        }

        public boolean clean() {
            return ok() && count == 0 && issues.isEmpty();
        }

        public String actionBar() {
            if (!ok()) {
                return "DRC error: " + truncate(error, 48);
            }
            if (clean()) {
                return "✓ DRC clean · 0 issues" + (elapsedMs > 0 ? " · " + elapsedMs + "ms" : "");
            }
            int shown = Math.max(count, issues.size());
            return "⚠ DRC: " + shown + " issue" + (shown == 1 ? "" : "s")
                    + (elapsedMs > 0 ? " · " + elapsedMs + "ms" : "");
        }

        public List<String> chatLines() {
            List<String> lines = new ArrayList<>();
            if (!ok()) {
                lines.add("DRC failed: " + error);
                return lines;
            }
            if (clean()) {
                lines.add("DRC clean — 0 violations found"
                        + (elapsedMs > 0 ? " (" + elapsedMs + "ms)." : "."));
                return lines;
            }
            int total = Math.max(count, issues.size());
            lines.add("DRC found " + total + " issue" + (total == 1 ? "" : "s")
                    + (elapsedMs > 0 ? " (" + elapsedMs + "ms):" : ":"));
            int limit = Math.min(issues.size(), 12);
            for (int i = 0; i < limit; i++) {
                DrcIssue iss = issues.get(i);
                lines.add("  [" + iss.kind() + "] (" + iss.x() + ", " + iss.y() + ", " + iss.z() + ") "
                        + iss.detail());
            }
            if (issues.size() > limit) {
                lines.add("  … and " + (issues.size() - limit) + " more.");
            }
            return lines;
        }
    }

    public static DrcReport parseDrc(String json) {
        if (json == null || json.isBlank()) {
            return new DrcReport(0, 0L, List.of(), "empty response");
        }
        try {
            Object root = parseJson(json);
            long elapsedMs = 0L;
            String error = null;
            List<Object> arr;
            int explicitCount = -1;

            if (root instanceof List<?> list) {
                arr = new ArrayList<>(list);
            } else if (root instanceof Map<?, ?> m) {
                elapsedMs = getLong(m, 0L, "elapsedMs", "elapsed_ms");
                error = getString(m, null, "error");
                if (hasKey(m, "count", "total")) {
                    explicitCount = getInt(m, 0, "count", "total");
                }
                Object listObj = firstPresent(m, "issues", "violations", "items");
                arr = listObj instanceof List<?> list ? new ArrayList<>(list) : List.of();
            } else {
                return new DrcReport(0, 0L, List.of(), "unexpected JSON root");
            }

            List<DrcIssue> issues = new ArrayList<>(arr.size());
            for (Object item : arr) {
                if (!(item instanceof Map<?, ?> im)) continue;
                String kind = getString(im, "violation", "kind", "rule", "code", "type");
                int[] pos = getVec3(im, "at", "pos", "position");
                List<?> diodes = im.get("diodes") instanceof List<?> dl ? dl : null;
                if (pos == null && diodes != null && !diodes.isEmpty() && diodes.get(0) instanceof List<?> d0 && d0.size() >= 3) {
                    pos = new int[]{asInt(d0.get(0), 0), asInt(d0.get(1), 0), asInt(d0.get(2), 0)};
                }
                int x = pos != null ? pos[0] : getInt(im, 0, "x");
                int y = pos != null ? pos[1] : getInt(im, 0, "y");
                int z = pos != null ? pos[2] : getInt(im, 0, "z");
                String detail = getString(im, "", "detail", "message", "msg", "description");
                if (detail == null || detail.isBlank()) {
                    List<String> parts = new ArrayList<>();
                    if (hasKey(im, "block")) {
                        String blk = shortBlock(getString(im, "", "block"));
                        if (!blk.isEmpty() && !"—".equals(blk)) parts.add(blk);
                    }
                    if (hasKey(im, "distance")) {
                        String dist = getString(im, "", "distance");
                        if (!dist.isEmpty()) parts.add("signal distance " + dist);
                    }
                    if (diodes != null && !diodes.isEmpty()) {
                        parts.add(diodes.size() + " diode" + (diodes.size() == 1 ? "" : "s") + " in cycle");
                    }
                    detail = parts.isEmpty() ? kind.replace('_', ' ') : String.join(" · ", parts);
                }
                issues.add(new DrcIssue(kind, x, y, z, detail));
            }
            int count = explicitCount >= 0 ? explicitCount : issues.size();
            return new DrcReport(count, elapsedMs, List.copyOf(issues), error);
        } catch (IllegalArgumentException e) {
            return new DrcReport(0, 0L, List.of(), e.getMessage());
        }
    }

    // -------------------------------------------------------------------------
    // Palette Gradient
    // -------------------------------------------------------------------------

    public record PaletteEntry(String block, String hex, int r, int g, int b) {}

    public record PaletteGradientReport(
            String palette,
            String fromHex,
            String toHex,
            int steps,
            boolean distinct,
            List<PaletteEntry> entries,
            long elapsedMs,
            String error
    ) {
        public boolean ok() {
            return error == null || error.isBlank();
        }

        public String recolorCommand() {
            if (entries.isEmpty()) return "";
            StringBuilder sb = new StringBuilder("/nuc recolor ");
            for (int i = 0; i < entries.size(); i++) {
                if (i > 0) sb.append(',');
                sb.append(shortBlock(entries.get(i).block()));
            }
            return sb.toString();
        }

        public String actionBar() {
            if (!ok()) {
                return "Palette error: " + truncate(error, 48);
            }
            return "Palette (" + palette + "): " + entries.size() + " stops "
                    + fromHex + " → " + toHex
                    + (elapsedMs > 0 ? " · " + elapsedMs + "ms" : "");
        }

        public List<String> chatLines() {
            List<String> lines = new ArrayList<>();
            if (!ok()) {
                lines.add("Palette gradient failed: " + error);
                return lines;
            }
            lines.add("Palette '" + palette + "' (" + fromHex + " → " + toHex + ", "
                    + entries.size() + " stops" + (distinct ? ", distinct" : "") + "):");
            for (int i = 0; i < entries.size(); i++) {
                PaletteEntry e = entries.get(i);
                lines.add("  " + (i + 1) + ". " + e.hex() + "  " + shortBlock(e.block()));
            }
            if (!entries.isEmpty()) {
                lines.add("  apply: " + recolorCommand());
            }
            return lines;
        }
    }

    public static PaletteGradientReport parsePaletteGradient(String json) {
        if (json == null || json.isBlank()) {
            return new PaletteGradientReport("solid", "", "", 0, false, List.of(), 0L, "empty response");
        }
        try {
            Object root = parseJson(json);
            if (!(root instanceof Map<?, ?> m)) {
                return new PaletteGradientReport("solid", "", "", 0, false, List.of(), 0L, "expected JSON object");
            }
            String error = getString(m, null, "error");
            long elapsedMs = getLong(m, 0L, "elapsedMs", "elapsed_ms");
            String palette = getString(m, "solid", "palette");
            String fromHex = getString(m, "", "from", "fromHex", "start");
            String toHex = getString(m, "", "to", "toHex", "end");
            boolean distinct = getBool(m, false, "distinct", "distinctRamp", "distinct_ramp");

            List<PaletteEntry> entries = new ArrayList<>();
            Object arrObj = firstPresent(m, "entries", "stops", "blocks", "gradient");
            if (arrObj instanceof List<?> list) {
                for (Object item : list) {
                    if (item instanceof String s) {
                        entries.add(new PaletteEntry(NucleationPresets.normalizeBlockId(s), "#808080", 128, 128, 128));
                    } else if (item instanceof Map<?, ?> em) {
                        String block = NucleationPresets.normalizeBlockId(getString(em, "minecraft:stone", "block", "id", "name"));
                        int r = getInt(em, 128, "r");
                        int g = getInt(em, 128, "g");
                        int b = getInt(em, 128, "b");
                        Object rgbObj = em.get("rgb");
                        if (rgbObj instanceof List<?> rgb && rgb.size() >= 3) {
                            r = asInt(rgb.get(0), r);
                            g = asInt(rgb.get(1), g);
                            b = asInt(rgb.get(2), b);
                        }
                        String hex = getString(em, null, "hex", "color");
                        String normHex = NucleationPresets.normalizeHexColor(hex);
                        if (normHex == null) {
                            normHex = String.format(Locale.ROOT, "#%02x%02x%02x", clamp255(r), clamp255(g), clamp255(b));
                        } else if (!hasKey(em, "r") && rgbObj == null) {
                            r = Integer.parseInt(normHex.substring(1, 3), 16);
                            g = Integer.parseInt(normHex.substring(3, 5), 16);
                            b = Integer.parseInt(normHex.substring(5, 7), 16);
                        }
                        entries.add(new PaletteEntry(block, normHex, clamp255(r), clamp255(g), clamp255(b)));
                    }
                }
            }
            int steps = getInt(m, entries.size(), "steps");
            if ((fromHex == null || fromHex.isBlank()) && !entries.isEmpty()) {
                fromHex = entries.get(0).hex();
            }
            if ((toHex == null || toHex.isBlank()) && !entries.isEmpty()) {
                toHex = entries.get(entries.size() - 1).hex();
            }
            return new PaletteGradientReport(palette, fromHex, toHex, steps, distinct, List.copyOf(entries), elapsedMs, error);
        } catch (IllegalArgumentException e) {
            return new PaletteGradientReport("solid", "", "", 0, false, List.of(), 0L, e.getMessage());
        }
    }

    // -------------------------------------------------------------------------
    // Inspect
    // -------------------------------------------------------------------------

    public record InspectReport(
            String source,
            int width,
            int height,
            int length,
            long nonAirBlocks,
            int paletteSize,
            int tileEntities,
            int entities,
            List<String> topBlocks,
            long elapsedMs,
            String error
    ) {
        public boolean ok() {
            return error == null || error.isBlank();
        }

        public String actionBar() {
            if (!ok()) {
                return "Inspect error: " + truncate(error, 48);
            }
            return "Inspect " + width + "×" + height + "×" + length
                    + " · " + nonAirBlocks + " blks"
                    + " · " + paletteSize + " types"
                    + (tileEntities > 0 ? " · " + tileEntities + " BEs" : "")
                    + (elapsedMs > 0 ? " · " + elapsedMs + "ms" : "");
        }

        public List<String> chatLines() {
            List<String> lines = new ArrayList<>();
            if (!ok()) {
                lines.add("Inspect failed: " + error);
                return lines;
            }
            lines.add("Inspect '" + source + "': " + width + "×" + height + "×" + length
                    + ", " + nonAirBlocks + " non-air blocks, " + paletteSize + " block types, "
                    + tileEntities + " block entities, " + entities + " entities"
                    + (elapsedMs > 0 ? " (" + elapsedMs + "ms)" : "") + ".");
            if (!topBlocks.isEmpty()) {
                lines.add("  top: " + String.join(", ", topBlocks));
            }
            return lines;
        }
    }

    public static InspectReport parseInspect(String json) {
        return parseInspect(json, "region");
    }

    public static InspectReport parseInspect(String json, String fallbackSource) {
        if (json == null || json.isBlank()) {
            return new InspectReport("", 0, 0, 0, 0L, 0, 0, 0, List.of(), 0L, "empty response");
        }
        try {
            Object root = parseJson(json);
            if (!(root instanceof Map<?, ?> m)) {
                return new InspectReport("", 0, 0, 0, 0L, 0, 0, 0, List.of(), 0L, "expected JSON object");
            }
            String error = getString(m, null, "error");
            long elapsedMs = getLong(m, 0L, "elapsedMs", "elapsed_ms");
            String fallback = (fallbackSource == null || fallbackSource.isBlank()) ? "region" : fallbackSource;
            String source = getString(m, null, "source", "name", "file");
            if (source == null || source.isBlank() || "region".equals(source)) {
                source = fallback;
            }
            int[] size = getVec3(m, "size", "dimensions", "dims");
            int w = size != null ? size[0] : getInt(m, 0, "width", "w");
            int h = size != null ? size[1] : getInt(m, 0, "height", "h");
            int l = size != null ? size[2] : getInt(m, 0, "length", "l", "depth");
            long nonAir = getLong(m, 0L, "nonAirBlocks", "non_air_blocks", "nonAir", "blocks", "totalBlocks");
            int paletteSize = getInt(m, 0, "paletteCount", "palette_count", "paletteSize", "palette_size", "uniqueBlocks", "unique_blocks");
            int be = getInt(m, 0, "tileEntities", "tile_entities", "blockEntities", "block_entities");
            int ents = getInt(m, 0, "entities");

            List<String> topBlocks = new ArrayList<>();
            Object topObj = firstPresent(m, "topBlocks", "top_blocks", "histogram");
            if (topObj instanceof List<?> list) {
                for (Object item : list) {
                    if (item instanceof String s) {
                        topBlocks.add(shortBlock(s));
                    } else if (item instanceof Map<?, ?> tm) {
                        String b = shortBlock(getString(tm, "?", "block", "name", "id"));
                        long c = getLong(tm, -1L, "count", "n");
                        topBlocks.add(c >= 0 ? b + " (" + c + ")" : b);
                    }
                }
            }
            return new InspectReport(source, w, h, l, nonAir, paletteSize, be, ents,
                    List.copyOf(topBlocks), elapsedMs, error);
        } catch (IllegalArgumentException e) {
            return new InspectReport("", 0, 0, 0, 0L, 0, 0, 0, List.of(), 0L, e.getMessage());
        }
    }

    // -------------------------------------------------------------------------
    // Diff
    // -------------------------------------------------------------------------

    public record DiffReport(
            long totalChanged,
            long added,
            long removed,
            long replaced,
            long unchanged,
            int width,
            int height,
            int length,
            List<String> samples,
            long elapsedMs,
            String error
    ) {
        public boolean ok() {
            return error == null || error.isBlank();
        }

        public boolean identical() {
            return ok() && totalChanged == 0 && added == 0 && removed == 0 && replaced == 0;
        }

        public String actionBar() {
            if (!ok()) {
                return "Diff error: " + truncate(error, 48);
            }
            if (identical()) {
                return "✓ Diff: identical" + (elapsedMs > 0 ? " · " + elapsedMs + "ms" : "");
            }
            return "Diff: " + totalChanged + " Δ (+" + added + " -" + removed + " ~" + replaced + ")"
                    + (elapsedMs > 0 ? " · " + elapsedMs + "ms" : "");
        }

        public List<String> chatLines() {
            List<String> lines = new ArrayList<>();
            if (!ok()) {
                lines.add("Diff failed: " + error);
                return lines;
            }
            if (identical()) {
                lines.add("Diff: regions are identical (" + unchanged + " matching blocks"
                        + (elapsedMs > 0 ? ", " + elapsedMs + "ms" : "") + ").");
                return lines;
            }
            lines.add("Diff: " + totalChanged + " changed (+" + added + " added, -" + removed
                    + " removed, ~" + replaced + " replaced, " + unchanged + " unchanged)"
                    + (width > 0 ? " over " + width + "×" + height + "×" + length : "")
                    + (elapsedMs > 0 ? " in " + elapsedMs + "ms" : "") + ".");
            int limit = Math.min(samples.size(), 10);
            for (int i = 0; i < limit; i++) {
                lines.add("  " + samples.get(i));
            }
            if (samples.size() > limit) {
                lines.add("  … and " + (samples.size() - limit) + " more.");
            }
            return lines;
        }
    }

    public static DiffReport parseDiff(String json) {
        if (json == null || json.isBlank()) {
            return new DiffReport(0L, 0L, 0L, 0L, 0L, 0, 0, 0, List.of(), 0L, "empty response");
        }
        try {
            Object root = parseJson(json);
            if (!(root instanceof Map<?, ?> m)) {
                return new DiffReport(0L, 0L, 0L, 0L, 0L, 0, 0, 0, List.of(), 0L, "expected JSON object");
            }
            String error = getString(m, null, "error");
            long elapsedMs = getLong(m, 0L, "elapsedMs", "elapsed_ms");
            long added = getLong(m, 0L, "added");
            long removed = getLong(m, 0L, "removed");
            long replaced = getLong(m, 0L, "replaced", "changed", "modified");
            long swapped = getLong(m, 0L, "swapped");
            long unchanged = getLong(m, 0L, "unchanged", "same");
            long totalChanged = getLong(m, added + removed + replaced + swapped,
                    "totalChanged", "total_changed", "diffCount", "diff_count", "distance");
            int[] size = getVec3(m, "size", "dimensions");
            int w = size != null ? size[0] : getInt(m, 0, "width");
            int h = size != null ? size[1] : getInt(m, 0, "height");
            int l = size != null ? size[2] : getInt(m, 0, "length");

            List<String> samples = new ArrayList<>();
            Object sampObj = firstPresent(m, "sampleChanges", "sample_changes", "samples", "changes", "entries");
            if (sampObj instanceof List<?> list) {
                for (Object item : list) {
                    if (item instanceof String s) {
                        samples.add(s);
                    } else if (item instanceof Map<?, ?> sm) {
                        int x = getInt(sm, 0, "x");
                        int y = getInt(sm, 0, "y");
                        int z = getInt(sm, 0, "z");
                        String from = shortBlock(getString(sm, "air", "from", "before"));
                        String to = shortBlock(getString(sm, "air", "to", "after"));
                        samples.add("(" + x + "," + y + "," + z + ") " + from + " → " + to);
                    }
                }
            }
            return new DiffReport(totalChanged, added, removed, replaced, unchanged,
                    w, h, l, List.copyOf(samples), elapsedMs, error);
        } catch (IllegalArgumentException e) {
            return new DiffReport(0L, 0L, 0L, 0L, 0L, 0, 0, 0, List.of(), 0L, e.getMessage());
        }
    }

    // -------------------------------------------------------------------------
    // Normalize
    // -------------------------------------------------------------------------

    public record NormalizeReport(
            String target,
            long changedBlocks,
            long totalBlocks,
            int paletteBefore,
            int paletteAfter,
            List<String> notes,
            long elapsedMs,
            String error
    ) {
        public boolean ok() {
            return error == null || error.isBlank();
        }

        public String actionBar() {
            if (!ok()) {
                return "Normalize error: " + truncate(error, 48);
            }
            String pal = (paletteBefore > 0 || paletteAfter > 0)
                    ? " · pal " + paletteBefore + "→" + paletteAfter
                    : "";
            return "Normalize → " + target
                    + " · " + changedBlocks + " updated"
                    + pal
                    + (elapsedMs > 0 ? " · " + elapsedMs + "ms" : "");
        }

        public List<String> chatLines() {
            List<String> lines = new ArrayList<>();
            if (!ok()) {
                lines.add("Normalize failed: " + error);
                return lines;
            }
            lines.add("Normalized to '" + target + "': " + changedBlocks + " / " + totalBlocks
                    + " blocks updated"
                    + ((paletteBefore > 0 || paletteAfter > 0)
                    ? " (palette " + paletteBefore + " → " + paletteAfter + ")"
                    : "")
                    + (elapsedMs > 0 ? " in " + elapsedMs + "ms" : "") + ".");
            for (String note : notes) {
                lines.add("  • " + note);
            }
            return lines;
        }
    }

    public static NormalizeReport parseNormalize(String json) {
        if (json == null || json.isBlank()) {
            return new NormalizeReport("", 0L, 0L, 0, 0, List.of(), 0L, "empty response");
        }
        try {
            Object root = parseJson(json);
            if (!(root instanceof Map<?, ?> m)) {
                return new NormalizeReport("", 0L, 0L, 0, 0, List.of(), 0L, "expected JSON object");
            }
            String error = getString(m, null, "error");
            long elapsedMs = getLong(m, 0L, "elapsedMs", "elapsed_ms");
            String target = getString(m, "canonical", "preset", "target", "version", "profile");
            long changed = getLong(m, 0L, "changedBlocks", "changed_blocks", "updated", "changed");
            long total = getLong(m, 0L, "totalBlocks", "total_blocks", "blocks");
            int palBefore = getInt(m, 0, "paletteBefore", "palette_before");
            int palAfter = getInt(m, 0, "paletteAfter", "palette_after", "paletteCount", "palette_count");

            List<String> notes = new ArrayList<>();
            if (m.get("report") instanceof Map<?, ?> rep) {
                if (changed == 0L) {
                    changed = getLong(rep, 0L, "blocks_modified", "blocksModified", "changed", "remapped_blocks");
                }
                Object repNotes = firstPresent(rep, "steps", "notes", "warnings");
                if (repNotes instanceof List<?> rlist) {
                    for (Object item : rlist) {
                        if (item != null) notes.add(String.valueOf(item));
                    }
                }
            }
            Object noteObj = firstPresent(m, "notes", "warnings", "changes");
            if (noteObj instanceof List<?> list) {
                for (Object item : list) {
                    if (item != null) notes.add(String.valueOf(item));
                }
            }
            return new NormalizeReport(target, changed, total, palBefore, palAfter,
                    List.copyOf(notes), elapsedMs, error);
        } catch (IllegalArgumentException e) {
            return new NormalizeReport("", 0L, 0L, 0, 0, List.of(), 0L, e.getMessage());
        }
    }

    // -------------------------------------------------------------------------
    // Helpers
    // -------------------------------------------------------------------------

    private static int[] inferCurrentUnits(int[][] vectors, int[] regionMin, int[] regionMax) {
        int[] out = new int[Math.min(vectors.length, 2)];
        for (int i = 0; i < out.length; i++) {
            int[] v = vectors[i];
            int dominantAxis = 0;
            int bestAbs = Math.abs(v[0]);
            for (int a = 1; a < 3; a++) {
                if (Math.abs(v[a]) > bestAbs) {
                    bestAbs = Math.abs(v[a]);
                    dominantAxis = a;
                }
            }
            if (bestAbs == 0) {
                out[i] = 1;
            } else {
                int span = regionMax[dominantAxis] - regionMin[dominantAxis] + 1;
                out[i] = Math.max(1, (span + bestAbs - 1) / bestAbs);
            }
        }
        return out;
    }

    public static String shortBlock(String block) {
        if (block == null || block.isEmpty()) return "—";
        return block.startsWith("minecraft:") ? block.substring("minecraft:".length()) : block;
    }

    private static String formatPct(double pct) {
        if (pct == Math.rint(pct)) {
            return ((int) pct) + "%";
        }
        return String.format(Locale.ROOT, "%.1f%%", pct);
    }

    private static String truncate(String s, int max) {
        if (s == null) return "";
        return s.length() <= max ? s : s.substring(0, Math.max(1, max - 1)) + "…";
    }

    private static int clamp255(int v) {
        return Math.max(0, Math.min(255, v));
    }

    private static boolean hasKey(Map<?, ?> m, String... keys) {
        for (String k : keys) {
            if (m.containsKey(k)) return true;
        }
        return false;
    }

    private static Object firstPresent(Map<?, ?> m, String... keys) {
        for (String k : keys) {
            if (m.containsKey(k)) {
                Object v = m.get(k);
                if (v != null) return v;
            }
        }
        return null;
    }

    private static String getString(Map<?, ?> m, String def, String... keys) {
        Object v = firstPresent(m, keys);
        return v == null ? def : String.valueOf(v);
    }

    private static int getInt(Map<?, ?> m, int def, String... keys) {
        Object v = firstPresent(m, keys);
        return asInt(v, def);
    }

    private static long getLong(Map<?, ?> m, long def, String... keys) {
        Object v = firstPresent(m, keys);
        if (v instanceof Number n) return n.longValue();
        if (v instanceof String s) {
            try { return Long.parseLong(s.trim()); } catch (NumberFormatException ignored) {}
        }
        return def;
    }

    private static double getDouble(Map<?, ?> m, double def, String... keys) {
        Object v = firstPresent(m, keys);
        if (v instanceof Number n) return n.doubleValue();
        if (v instanceof String s) {
            try { return Double.parseDouble(s.trim()); } catch (NumberFormatException ignored) {}
        }
        return def;
    }

    private static boolean getBool(Map<?, ?> m, boolean def, String... keys) {
        Object v = firstPresent(m, keys);
        if (v instanceof Boolean b) return b;
        if (v instanceof String s) {
            if ("true".equalsIgnoreCase(s)) return true;
            if ("false".equalsIgnoreCase(s)) return false;
        }
        return def;
    }

    private static int asInt(Object v, int def) {
        if (v instanceof Number n) return n.intValue();
        if (v instanceof String s) {
            try { return Integer.parseInt(s.trim()); } catch (NumberFormatException ignored) {}
        }
        return def;
    }

    private static int[] getIntArray(Map<?, ?> m, String... keys) {
        Object v = firstPresent(m, keys);
        if (!(v instanceof List<?> list) || list.isEmpty()) return new int[0];
        int[] out = new int[list.size()];
        for (int i = 0; i < list.size(); i++) {
            out[i] = asInt(list.get(i), 0);
        }
        return out;
    }

    private static int[] getVec3(Map<?, ?> m, String... keys) {
        Object v = firstPresent(m, keys);
        if (!(v instanceof List<?> list) || list.size() < 3) return null;
        return new int[]{asInt(list.get(0), 0), asInt(list.get(1), 0), asInt(list.get(2), 0)};
    }

    private static int[][] getVec3Array(Map<?, ?> m, String key) {
        Object v = m.get(key);
        if (!(v instanceof List<?> list) || list.isEmpty()) return new int[0][];
        List<int[]> out = new ArrayList<>(list.size());
        for (Object item : list) {
            if (item instanceof List<?> sub && sub.size() >= 3) {
                out.add(new int[]{asInt(sub.get(0), 0), asInt(sub.get(1), 0), asInt(sub.get(2), 0)});
            }
        }
        return out.toArray(new int[0][]);
    }

    // -------------------------------------------------------------------------
    // Zero-dependency RFC 8259 JSON parser & serializer
    // -------------------------------------------------------------------------

    /** Parses a JSON value into {@code Map}, {@code List}, {@code String}, {@code Double}, {@code Boolean}, or {@code null}. */
    public static Object parseJson(String src) {
        if (src == null) throw new IllegalArgumentException("JSON input is null");
        JsonParser p = new JsonParser(src);
        Object val = p.parseValue();
        p.skipWs();
        if (!p.eof()) {
            throw new IllegalArgumentException("Unexpected trailing JSON character at index " + p.pos);
        }
        return val;
    }

    /** Serializes a parsed JSON tree back to compact JSON. */
    public static String toJson(Object value) {
        StringBuilder sb = new StringBuilder();
        writeJson(sb, value);
        return sb.toString();
    }

    private static void writeJson(StringBuilder sb, Object value) {
        if (value == null) {
            sb.append("null");
        } else if (value instanceof Boolean b) {
            sb.append(b ? "true" : "false");
        } else if (value instanceof Number n) {
            double d = n.doubleValue();
            if (Double.isFinite(d) && d == Math.rint(d) && Math.abs(d) < 9e15) {
                sb.append((long) d);
            } else {
                sb.append(n);
            }
        } else if (value instanceof String s) {
            sb.append('"').append(NucleationPresets.jsonEscape(s)).append('"');
        } else if (value instanceof List<?> list) {
            sb.append('[');
            for (int i = 0; i < list.size(); i++) {
                if (i > 0) sb.append(',');
                writeJson(sb, list.get(i));
            }
            sb.append(']');
        } else if (value instanceof Map<?, ?> map) {
            sb.append('{');
            boolean first = true;
            for (Map.Entry<?, ?> e : map.entrySet()) {
                if (!first) sb.append(',');
                first = false;
                sb.append('"').append(NucleationPresets.jsonEscape(String.valueOf(e.getKey()))).append("\":");
                writeJson(sb, e.getValue());
            }
            sb.append('}');
        } else if (value instanceof int[] arr) {
            sb.append(Arrays.toString(arr).replace(" ", ""));
        } else {
            sb.append('"').append(NucleationPresets.jsonEscape(String.valueOf(value))).append('"');
        }
    }

    private static List<String> splitTopLevelArrayJson(String src) {
        List<String> items = new ArrayList<>();
        int i = 0;
        int n = src.length();
        while (i < n && Character.isWhitespace(src.charAt(i))) i++;
        if (i >= n || src.charAt(i) != '[') return items;
        i++;
        while (i < n) {
            while (i < n && Character.isWhitespace(src.charAt(i))) i++;
            if (i >= n || src.charAt(i) == ']') break;
            int start = i;
            int depth = 0;
            boolean inStr = false;
            while (i < n) {
                char c = src.charAt(i);
                if (inStr) {
                    if (c == '\\') {
                        i += 2;
                        continue;
                    }
                    if (c == '"') inStr = false;
                } else {
                    if (c == '"') inStr = true;
                    else if (c == '{' || c == '[') depth++;
                    else if (c == '}' || c == ']') {
                        if (depth == 0) break;
                        depth--;
                    } else if (c == ',' && depth == 0) {
                        break;
                    }
                }
                i++;
            }
            items.add(src.substring(start, i).trim());
            if (i < n && src.charAt(i) == ',') i++;
        }
        return items;
    }

    private static final int MAX_JSON_DEPTH = 256;

    private static final class JsonParser {
        private final String s;
        private int pos;
        private int depth;

        JsonParser(String s) {
            this.s = s;
        }

        boolean eof() {
            return pos >= s.length();
        }

        void skipWs() {
            while (pos < s.length()) {
                char c = s.charAt(pos);
                if (c == ' ' || c == '\t' || c == '\r' || c == '\n') pos++;
                else break;
            }
        }

        Object parseValue() {
            skipWs();
            if (eof()) throw new IllegalArgumentException("Unexpected end of JSON");
            char c = s.charAt(pos);
            return switch (c) {
                case '{', '[' -> {
                    // Recursion is on the caller's stack; refuse nesting that would overflow it.
                    if (++depth > MAX_JSON_DEPTH) {
                        throw new IllegalArgumentException("JSON nested deeper than " + MAX_JSON_DEPTH);
                    }
                    Object nested = c == '{' ? parseObject() : parseArray();
                    depth--;
                    yield nested;
                }
                case '"' -> parseString();
                case 't' -> parseLiteral("true", Boolean.TRUE);
                case 'f' -> parseLiteral("false", Boolean.FALSE);
                case 'n' -> parseLiteral("null", null);
                default -> {
                    if (c == '-' || (c >= '0' && c <= '9')) yield parseNumber();
                    throw new IllegalArgumentException("Unexpected character '" + c + "' at index " + pos);
                }
            };
        }

        private Map<String, Object> parseObject() {
            pos++; // '{'
            Map<String, Object> map = new LinkedHashMap<>();
            skipWs();
            if (!eof() && s.charAt(pos) == '}') {
                pos++;
                return map;
            }
            while (true) {
                skipWs();
                if (eof() || s.charAt(pos) != '"') {
                    throw new IllegalArgumentException("Expected object key string at index " + pos);
                }
                String key = parseString();
                skipWs();
                if (eof() || s.charAt(pos) != ':') {
                    throw new IllegalArgumentException("Expected ':' at index " + pos);
                }
                pos++;
                map.put(key, parseValue());
                skipWs();
                if (eof()) throw new IllegalArgumentException("Unterminated JSON object");
                char sep = s.charAt(pos++);
                if (sep == '}') return map;
                if (sep != ',') {
                    throw new IllegalArgumentException("Expected ',' or '}' at index " + (pos - 1));
                }
            }
        }

        private List<Object> parseArray() {
            pos++; // '['
            List<Object> list = new ArrayList<>();
            skipWs();
            if (!eof() && s.charAt(pos) == ']') {
                pos++;
                return list;
            }
            while (true) {
                list.add(parseValue());
                skipWs();
                if (eof()) throw new IllegalArgumentException("Unterminated JSON array");
                char sep = s.charAt(pos++);
                if (sep == ']') return list;
                if (sep != ',') {
                    throw new IllegalArgumentException("Expected ',' or ']' at index " + (pos - 1));
                }
            }
        }

        private String parseString() {
            pos++; // '"'
            StringBuilder sb = new StringBuilder();
            while (pos < s.length()) {
                char c = s.charAt(pos++);
                if (c == '"') return sb.toString();
                if (c == '\\') {
                    if (pos >= s.length()) throw new IllegalArgumentException("Unterminated escape sequence");
                    char esc = s.charAt(pos++);
                    switch (esc) {
                        case '"' -> sb.append('"');
                        case '\\' -> sb.append('\\');
                        case '/' -> sb.append('/');
                        case 'b' -> sb.append('\b');
                        case 'f' -> sb.append('\f');
                        case 'n' -> sb.append('\n');
                        case 'r' -> sb.append('\r');
                        case 't' -> sb.append('\t');
                        case 'u' -> {
                            if (pos + 4 > s.length()) {
                                throw new IllegalArgumentException("Truncated \\u escape at index " + pos);
                            }
                            String hex = s.substring(pos, pos + 4);
                            pos += 4;
                            try {
                                sb.append((char) Integer.parseInt(hex, 16));
                            } catch (NumberFormatException e) {
                                throw new IllegalArgumentException("Invalid \\u escape '\\u" + hex + "'");
                            }
                        }
                        default -> throw new IllegalArgumentException("Invalid escape '\\" + esc + "'");
                    }
                } else {
                    sb.append(c);
                }
            }
            throw new IllegalArgumentException("Unterminated JSON string");
        }

        private Object parseLiteral(String expected, Object value) {
            if (!s.startsWith(expected, pos)) {
                throw new IllegalArgumentException("Expected '" + expected + "' at index " + pos);
            }
            pos += expected.length();
            return value;
        }

        private Number parseNumber() {
            int start = pos;
            if (s.charAt(pos) == '-') pos++;
            while (pos < s.length() && Character.isDigit(s.charAt(pos))) pos++;
            if (pos < s.length() && s.charAt(pos) == '.') {
                pos++;
                while (pos < s.length() && Character.isDigit(s.charAt(pos))) pos++;
            }
            if (pos < s.length() && (s.charAt(pos) == 'e' || s.charAt(pos) == 'E')) {
                pos++;
                if (pos < s.length() && (s.charAt(pos) == '+' || s.charAt(pos) == '-')) pos++;
                while (pos < s.length() && Character.isDigit(s.charAt(pos))) pos++;
            }
            String token = s.substring(start, pos);
            try {
                if (token.indexOf('.') < 0 && token.indexOf('e') < 0 && token.indexOf('E') < 0) {
                    return Long.parseLong(token);
                }
                return Double.parseDouble(token);
            } catch (NumberFormatException e) {
                try {
                    return Double.parseDouble(token);
                } catch (NumberFormatException e2) {
                    throw new IllegalArgumentException("Invalid JSON number '" + token + "'");
                }
            }
        }
    }

    /** Utility check for callers wanting to know the list of keys in a parsed report object without deps. */
    public static Set<String> keysOf(String json) {
        Object root = parseJson(json);
        if (root instanceof Map<?, ?> m) {
            Set<String> out = new LinkedHashSet<>();
            for (Object k : m.keySet()) out.add(String.valueOf(k));
            return out;
        }
        return Set.of();
    }
}
