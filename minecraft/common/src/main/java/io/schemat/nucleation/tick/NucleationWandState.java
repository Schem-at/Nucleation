package io.schemat.nucleation.tick;

import java.util.List;
import java.util.Locale;

/**
 * Pure-Java Omni-Wand mode catalog and per-player Auto-Bus routing settings DTO
 * shared identically by both Fabric and Spigot/Paper servers.
 */
public final class NucleationWandState {

    private NucleationWandState() {}

    /**
     * Omni-Wand tool modes in exact cycling order.
     */
    public enum WandMode {
        BUS(
                "bus",
                "Bus",
                "Bus",
                0x26EBFF,
                HudSpriteAssets.ICON_BOLT,
                "wand_bus",
                HudSpriteAssets.TOOL_BUS,
                "L:Src · Shift+L:Scan · R:Dst · Shift+R:Scan · R-Air:Route"
        ),
        PATH(
                "path",
                "Waypoints",
                "WP",
                0xE066FF,
                HudSpriteAssets.ICON_WAYPOINT,
                "wand_path",
                HudSpriteAssets.TOOL_WP,
                "L:Add WP · R:Pop WP · Shift+R:Pick Block"
        ),
        PROBE(
                "probe",
                "Probe",
                "Prb",
                0x38F28C,
                HudSpriteAssets.ICON_PROBE,
                "wand_probe",
                HudSpriteAssets.TOOL_PROBE,
                "Click:Toggle Probe · Shift+Click:Breakpoint"
        ),
        STACK(
                "stack",
                "Auto-Stack",
                "Stk",
                0xFFB829,
                HudSpriteAssets.ICON_CUBE,
                "wand_stack",
                HudSpriteAssets.TOOL_STACK,
                "L:Pos1 · R:Pos2 · R-Air:Auto-Stack"
        ),
        INSPECT(
                "inspect",
                "Inspect",
                "Ins",
                0x94A3B8,
                HudSpriteAssets.ICON_COMPASS,
                "wand_inspect",
                HudSpriteAssets.TOOL_INSPECT,
                "L:Block Info · R:Inspect & DRC"
        );

        private static final WandMode[] VALUES = values();

        private final String id;
        private final String label;
        private final String shortLabel;
        private final int color;
        private final String icon;
        private final String itemModelId;
        private final String toolIcon;
        private final String hint;

        WandMode(
                String id,
                String label,
                String shortLabel,
                int color,
                String icon,
                String itemModelId,
                String toolIcon,
                String hint
        ) {
            this.id = id;
            this.label = label;
            this.shortLabel = shortLabel;
            this.color = color;
            this.icon = icon;
            this.itemModelId = itemModelId;
            this.toolIcon = toolIcon;
            this.hint = hint;
        }

        public String id() {
            return id;
        }

        public String label() {
            return label;
        }

        public String shortLabel() {
            return shortLabel;
        }

        public int color() {
            return color;
        }

        public String icon() {
            return icon;
        }

        public String itemModelId() {
            return itemModelId;
        }

        public String toolIcon() {
            return toolIcon;
        }

        public String hint() {
            return hint;
        }

        public WandMode next() {
            return VALUES[(ordinal() + 1) % VALUES.length];
        }

        public WandMode prev() {
            return VALUES[(ordinal() + VALUES.length - 1) % VALUES.length];
        }

        /**
         * Parses a mode id or common alias, returning {@code null} when blank or unrecognized.
         */
        public static WandMode fromString(String raw) {
            if (raw == null || raw.isBlank()) {
                return null;
            }
            return switch (raw.trim().toLowerCase(Locale.ROOT)) {
                case "bus", "route", "autobus", "auto_bus", "auto-bus" -> BUS;
                case "path", "wp", "waypoint", "waypoints", "via" -> PATH;
                case "probe", "probes", "prb", "bp", "breakpoint" -> PROBE;
                case "stack", "stk", "autostack", "auto_stack", "auto-stack" -> STACK;
                case "inspect", "ins", "drc", "info" -> INSPECT;
                default -> null;
            };
        }
    }

    /**
     * Mutable per-player Auto-Bus routing settings with validation, clamping,
     * toolbar summaries, and JNI JSON serialization.
     */
    public static final class BusSettings {
        public static final String DEFAULT_SUPPORT_BLOCK = "minecraft:smooth_stone";
        public static final boolean DEFAULT_EQUALIZE = true;
        public static final int DEFAULT_MARGIN = 8;
        public static final int MIN_MARGIN = 2;
        public static final int MAX_MARGIN = 32;
        public static final int DEFAULT_REFRESH = 13;
        public static final int MIN_REFRESH = 4;
        public static final int MAX_REFRESH = 14;
        public static final int DEFAULT_STAIR_CAP = 4;
        public static final int MIN_STAIR_CAP = 1;
        public static final int MAX_STAIR_CAP = 12;

        public static final List<String> BLOCK_PRESETS = List.of(
                "smooth_stone",
                "white_concrete",
                "stone",
                "quartz_block",
                "iron_block",
                "wool",
                "concrete",
                "terracotta"
        );

        public String supportBlock = DEFAULT_SUPPORT_BLOCK;
        public boolean equalize = DEFAULT_EQUALIZE;
        public int margin = DEFAULT_MARGIN;
        public int refresh = DEFAULT_REFRESH;
        public int stairCap = DEFAULT_STAIR_CAP;
        /** {@code null} = auto (paints floor for wool/concrete/terracotta families), {@code true} = always paint solid floor, {@code false} = air-only bridging. */
        public Boolean paintFloor = null;
        /** Auto-reverse destination pins when bus ribbon is crossed/twisted. */
        public boolean antiTwist = false;
        /** Comparator zero-loss signal-strength (0..15) preservation mode. */
        public boolean analog = false;
        /** Allow 3D over/under bridges & 0-tick glass upward towers ({@code false} keeps planar). */
        public boolean bridge = true;

        public BusSettings() {}

        public BusSettings(String supportBlock, boolean equalize, int margin, int refresh, int stairCap) {
            this.supportBlock = normalizeSupportBlockOrDefault(supportBlock);
            this.equalize = equalize;
            this.margin = clamp(margin, MIN_MARGIN, MAX_MARGIN);
            this.refresh = clamp(refresh, MIN_REFRESH, MAX_REFRESH);
            this.stairCap = clamp(stairCap, MIN_STAIR_CAP, MAX_STAIR_CAP);
        }

        public BusSettings copy() {
            BusSettings copy = new BusSettings();
            copy.supportBlock = this.supportBlock;
            copy.equalize = this.equalize;
            copy.margin = this.margin;
            copy.refresh = this.refresh;
            copy.stairCap = this.stairCap;
            copy.paintFloor = this.paintFloor;
            copy.antiTwist = this.antiTwist;
            copy.analog = this.analog;
            copy.bridge = this.bridge;
            return copy;
        }

        public void reset() {
            this.supportBlock = DEFAULT_SUPPORT_BLOCK;
            this.equalize = DEFAULT_EQUALIZE;
            this.margin = DEFAULT_MARGIN;
            this.refresh = DEFAULT_REFRESH;
            this.stairCap = DEFAULT_STAIR_CAP;
            this.paintFloor = null;
            this.antiTwist = false;
            this.analog = false;
            this.bridge = true;
        }

        public String paintFloorLabel() {
            if (paintFloor == null) return "AUTO";
            return paintFloor ? "ON" : "OFF";
        }

        public String shortBlockLabel() {
            String raw = normalizeSupportBlockOrDefault(supportBlock);
            if (isPerLaneFamily(raw)) {
                return raw + " (per-lane)";
            }
            return stripMinecraftPrefix(raw);
        }

        public String compactBlockLabel() {
            String raw = normalizeSupportBlockOrDefault(supportBlock);
            return switch (raw) {
                case "wool" -> "wool*";
                case "concrete" -> "conc*";
                case "terracotta" -> "terra*";
                case "rainbow" -> "rainb*";
                default -> {
                    String shortName = stripMinecraftPrefix(raw);
                    yield shortName.length() <= 12 ? shortName : shortName.substring(0, 11) + "…";
                }
            };
        }

        /**
         * Resolves {@link #supportBlock} to the corresponding {@code minecraft:block/...}
         * sprite ID inside the {@code minecraft:blocks} atlas.
         */
        public String resolveBlockAtlasSprite() {
            String raw = normalizeSupportBlockOrDefault(supportBlock);
            int bracket = raw.indexOf('[');
            if (bracket >= 0) {
                raw = raw.substring(0, bracket);
            }
            String shortName = stripMinecraftPrefix(raw);
            return switch (shortName) {
                case "wool", "rainbow" -> "minecraft:block/cyan_wool";
                case "concrete" -> "minecraft:block/light_blue_concrete";
                case "terracotta" -> "minecraft:block/orange_terracotta";
                case "quartz_block" -> "minecraft:block/quartz_block_side";
                case "smooth_quartz" -> "minecraft:block/quartz_block_bottom";
                case "grass_block" -> "minecraft:block/grass_block_side";
                case "sandstone" -> "minecraft:block/sandstone";
                case "red_sandstone" -> "minecraft:block/red_sandstone";
                case "chiseled_quartz_block" -> "minecraft:block/chiseled_quartz_block";
                case "quartz_pillar" -> "minecraft:block/quartz_pillar";
                case "deepslate" -> "minecraft:block/deepslate";
                case "basalt" -> "minecraft:block/basalt_side";
                case "polished_basalt" -> "minecraft:block/polished_basalt_side";
                case "bone_block" -> "minecraft:block/bone_block_side";
                case "hay_block" -> "minecraft:block/hay_block_side";
                case "crimson_nylium" -> "minecraft:block/crimson_nylium_side";
                case "warped_nylium" -> "minecraft:block/warped_nylium_side";
                case "crafting_table" -> "minecraft:block/crafting_table_front";
                case "furnace" -> "minecraft:block/furnace_front";
                case "blast_furnace" -> "minecraft:block/blast_furnace_front";
                case "smoker" -> "minecraft:block/smoker_front";
                case "barrel" -> "minecraft:block/barrel_side";
                case "tnt" -> "minecraft:block/tnt_side";
                case "bookshelf" -> "minecraft:block/bookshelf";
                case "dried_kelp_block" -> "minecraft:block/dried_kelp_side";
                case "ancient_debris" -> "minecraft:block/ancient_debris_side";
                case "target" -> "minecraft:block/target_side";
                case "redstone_lamp" -> "minecraft:block/redstone_lamp";
                default -> {
                    if (shortName.endsWith("_wood")) {
                        yield "minecraft:block/" + shortName.substring(0, shortName.length() - 5) + "_log";
                    }
                    yield "minecraft:block/" + shortName;
                }
            };
        }

        /**
         * Validates and updates a single Auto-Bus option, returning a concise confirmation message
         * or throwing {@link IllegalArgumentException} with valid ranges/presets.
         */
        public String setOption(String key, String value) {
            if (key == null || key.isBlank()) {
                throw new IllegalArgumentException(validOptionsHint());
            }
            String normKey = key.trim().toLowerCase(Locale.ROOT);
            String normVal = value == null ? "" : value.trim();
            return switch (normKey) {
                case "block", "support", "supportblock", "support_block", "support-block" -> {
                    String normalized = validateAndNormalizeSupportBlock(normVal);
                    this.supportBlock = normalized;
                    yield "Support block set to " + shortBlockLabel();
                }
                case "equalize", "eq" -> {
                    this.equalize = parseBooleanOption(normVal);
                    yield "Equalize set to " + (this.equalize ? "on" : "off");
                }
                case "margin" -> {
                    int parsed = parseIntOption("margin", normVal, MIN_MARGIN, MAX_MARGIN);
                    this.margin = clamp(parsed, MIN_MARGIN, MAX_MARGIN);
                    yield formatIntUpdate("Margin", this.margin, parsed, MIN_MARGIN, MAX_MARGIN);
                }
                case "refresh" -> {
                    int parsed = parseIntOption("refresh", normVal, MIN_REFRESH, MAX_REFRESH);
                    this.refresh = clamp(parsed, MIN_REFRESH, MAX_REFRESH);
                    yield formatIntUpdate("Refresh", this.refresh, parsed, MIN_REFRESH, MAX_REFRESH);
                }
                case "staircap", "stair_cap", "stair-cap", "stairs" -> {
                    int parsed = parseIntOption("stairCap", normVal, MIN_STAIR_CAP, MAX_STAIR_CAP);
                    this.stairCap = clamp(parsed, MIN_STAIR_CAP, MAX_STAIR_CAP);
                    yield formatIntUpdate("Stair cap", this.stairCap, parsed, MIN_STAIR_CAP, MAX_STAIR_CAP);
                }
                case "paintfloor", "paint_floor", "paint-floor", "floor" -> {
                    if (normVal.equalsIgnoreCase("auto") || normVal.equalsIgnoreCase("default")) {
                        this.paintFloor = null;
                        yield "Floor painting set to auto (paints for wool/concrete/terracotta)";
                    }
                    this.paintFloor = parseBooleanOption(normVal);
                    yield "Floor painting set to " + (this.paintFloor ? "on" : "off");
                }
                case "antitwist", "anti_twist", "anti-twist", "twist" -> {
                    this.antiTwist = parseBooleanOption(normVal);
                    yield "Anti-twist set to " + (this.antiTwist ? "on" : "off");
                }
                case "analog", "hex", "comparator", "ss" -> {
                    this.analog = parseBooleanOption(normVal);
                    yield "Analog signal-strength mode set to " + (this.analog ? "on (comparators)" : "off (digital repeaters)");
                }
                case "bridge", "bridges", "3d" -> {
                    this.bridge = parseBooleanOption(normVal);
                    yield "3D bridges & glass towers set to " + (this.bridge ? "on" : "off (planar)");
                }
                default -> throw new IllegalArgumentException(
                        "Unknown bus option '" + key.trim() + "'. " + validOptionsHint()
                );
            };
        }

        /**
         * Serializes routing options matching {@code crates/mc-tick-jni/src/core_jni.rs}.
         * Omits {@code waypoints} when null or empty, and omits optional overrides
         * ({@code paintFloor}, {@code antiTwist}, {@code analog}, {@code bridge}) when left at their defaults.
         */
        public String toRouteOptsJson(String prefix, List<int[]> waypoints) {
            String safePrefix = (prefix == null || prefix.isBlank()) ? "bus" : prefix.trim();
            String safeSupport = normalizeSupportBlockOrDefault(supportBlock);
            int safeMargin = clamp(margin, MIN_MARGIN, MAX_MARGIN);
            int safeRefresh = clamp(refresh, MIN_REFRESH, MAX_REFRESH);
            int safeStairCap = clamp(stairCap, MIN_STAIR_CAP, MAX_STAIR_CAP);

            StringBuilder sb = new StringBuilder(224);
            sb.append("{\"equalize\":").append(equalize)
                    .append(",\"margin\":").append(safeMargin)
                    .append(",\"refresh\":").append(safeRefresh)
                    .append(",\"stairCap\":").append(safeStairCap)
                    .append(",\"prefix\":\"").append(escapeJson(safePrefix)).append('"')
                    .append(",\"supportBlock\":\"").append(escapeJson(safeSupport)).append('"');
            if (paintFloor != null) {
                sb.append(",\"paintFloor\":").append(paintFloor);
            }
            if (antiTwist) {
                sb.append(",\"antiTwist\":true");
            }
            if (analog) {
                sb.append(",\"analog\":true");
            }
            if (!bridge) {
                sb.append(",\"bridge\":false");
            }

            if (waypoints != null && !waypoints.isEmpty()) {
                boolean wroteAny = false;
                for (int[] wp : waypoints) {
                    if (wp == null || wp.length < 3) {
                        continue;
                    }
                    if (!wroteAny) {
                        sb.append(",\"waypoints\":[");
                        wroteAny = true;
                    } else {
                        sb.append(',');
                    }
                    sb.append('[').append(wp[0]).append(',').append(wp[1]).append(',').append(wp[2]).append(']');
                }
                if (wroteAny) {
                    sb.append(']');
                }
            }
            sb.append('}');
            return sb.toString();
        }

        /**
         * Formats a concise summary string for the right-side toolbar glass pill.
         */
        public String formatToolbarSummary(int srcCount, int wpCount, int dstCount) {
            int s = Math.max(0, srcCount);
            int w = Math.max(0, wpCount);
            int d = Math.max(0, dstCount);
            int m = clamp(margin, MIN_MARGIN, MAX_MARGIN);
            StringBuilder sb = new StringBuilder(48);
            sb.append(compactBlockLabel())
                    .append(" · ")
                    .append(equalize ? "eq" : "no-eq")
                    .append(" · m")
                    .append(m)
                    .append(" · ")
                    .append(s)
                    .append("S·");
            if (w > 0) {
                sb.append(w).append("W·");
            }
            sb.append(d).append('D');
            return sb.toString();
        }

        @Override
        public boolean equals(Object o) {
            if (this == o) return true;
            if (!(o instanceof BusSettings other)) return false;
            return equalize == other.equalize
                    && margin == other.margin
                    && refresh == other.refresh
                    && stairCap == other.stairCap
                    && antiTwist == other.antiTwist
                    && analog == other.analog
                    && bridge == other.bridge
                    && java.util.Objects.equals(paintFloor, other.paintFloor)
                    && java.util.Objects.equals(supportBlock, other.supportBlock);
        }

        @Override
        public int hashCode() {
            return java.util.Objects.hash(supportBlock, equalize, margin, refresh, stairCap, paintFloor, antiTwist, analog, bridge);
        }

        @Override
        public String toString() {
            return "BusSettings{supportBlock='" + supportBlock
                    + "', equalize=" + equalize
                    + ", margin=" + margin
                    + ", refresh=" + refresh
                    + ", stairCap=" + stairCap
                    + ", paintFloor=" + paintFloor
                    + ", antiTwist=" + antiTwist
                    + ", analog=" + analog
                    + ", bridge=" + bridge + '}';
        }

        private static String validOptionsHint() {
            return "Valid options: block (" + String.join(", ", BLOCK_PRESETS)
                    + ", rainbow, or <block_id>), equalize (on|off), margin ("
                    + MIN_MARGIN + ".." + MAX_MARGIN + "), refresh ("
                    + MIN_REFRESH + ".." + MAX_REFRESH + "), stairCap ("
                    + MIN_STAIR_CAP + ".." + MAX_STAIR_CAP
                    + "), paintFloor (auto|on|off), antiTwist (on|off), analog (on|off), bridge (on|off).";
        }

        private static boolean isPerLaneFamily(String value) {
            return switch (value) {
                case "wool", "concrete", "terracotta", "rainbow" -> true;
                default -> false;
            };
        }

        private static String stripMinecraftPrefix(String id) {
            return id.startsWith("minecraft:") ? id.substring("minecraft:".length()) : id;
        }

        private static String normalizeSupportBlockOrDefault(String raw) {
            if (raw == null || raw.isBlank()) {
                return DEFAULT_SUPPORT_BLOCK;
            }
            String lower = raw.trim().toLowerCase(Locale.ROOT);
            if (isPerLaneFamily(lower)) {
                return lower;
            }
            return lower.contains(":") ? lower : "minecraft:" + lower;
        }

        private static String validateAndNormalizeSupportBlock(String raw) {
            if (raw.isEmpty()) {
                throw new IllegalArgumentException(
                        "Support block cannot be empty. Presets: " + String.join(", ", BLOCK_PRESETS)
                                + ", rainbow, or any valid block ID."
                );
            }
            String lower = raw.toLowerCase(Locale.ROOT);
            if (isPerLaneFamily(lower)) {
                return lower;
            }
            int colon = lower.indexOf(':');
            String namespace;
            String path;
            if (colon >= 0) {
                if (lower.indexOf(':', colon + 1) >= 0) {
                    throw invalidBlockException(raw);
                }
                namespace = lower.substring(0, colon);
                path = lower.substring(colon + 1);
            } else {
                namespace = "minecraft";
                path = lower;
            }
            if (!isValidNamespace(namespace) || !isValidPath(path)) {
                throw invalidBlockException(raw);
            }
            return namespace + ":" + path;
        }

        private static IllegalArgumentException invalidBlockException(String raw) {
            return new IllegalArgumentException(
                    "Invalid support block '" + raw + "'. Presets: "
                            + String.join(", ", BLOCK_PRESETS)
                            + ", rainbow, or a valid block ID (e.g. minecraft:smooth_stone)."
            );
        }

        private static boolean isValidNamespace(String s) {
            if (s.isEmpty()) return false;
            for (int i = 0; i < s.length(); i++) {
                char c = s.charAt(i);
                if (!((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '_' || c == '.' || c == '-')) {
                    return false;
                }
            }
            return true;
        }

        private static boolean isValidPath(String s) {
            if (s.isEmpty()) return false;
            for (int i = 0; i < s.length(); i++) {
                char c = s.charAt(i);
                if (!((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '_' || c == '.' || c == '-' || c == '/')) {
                    return false;
                }
            }
            return true;
        }

        private static boolean parseBooleanOption(String raw) {
            return switch (raw.toLowerCase(Locale.ROOT)) {
                case "true", "on", "yes", "1", "enable", "enabled" -> true;
                case "false", "off", "no", "0", "disable", "disabled" -> false;
                default -> throw new IllegalArgumentException(
                        "Invalid equalize value '" + raw + "'. Expected on/off or true/false."
                );
            };
        }

        private static int parseIntOption(String label, String raw, int min, int max) {
            if (raw.isEmpty()) {
                throw new IllegalArgumentException(
                        "Missing integer value for " + label + " (valid range: " + min + ".." + max + ")."
                );
            }
            try {
                return Integer.parseInt(raw);
            } catch (NumberFormatException e) {
                throw new IllegalArgumentException(
                        "Invalid " + label + " value '" + raw + "'. Expected an integer in " + min + ".." + max + "."
                );
            }
        }

        private static String formatIntUpdate(String label, int actual, int requested, int min, int max) {
            if (actual != requested) {
                return label + " set to " + actual + " (clamped to " + min + ".." + max + ")";
            }
            return label + " set to " + actual;
        }

        private static int clamp(int value, int min, int max) {
            return Math.max(min, Math.min(max, value));
        }

        private static String escapeJson(String s) {
            StringBuilder sb = new StringBuilder(s.length() + 8);
            for (int i = 0; i < s.length(); i++) {
                char c = s.charAt(i);
                switch (c) {
                    case '\\' -> sb.append("\\\\");
                    case '"' -> sb.append("\\\"");
                    case '\b' -> sb.append("\\b");
                    case '\f' -> sb.append("\\f");
                    case '\n' -> sb.append("\\n");
                    case '\r' -> sb.append("\\r");
                    case '\t' -> sb.append("\\t");
                    default -> {
                        if (c < 0x20) {
                            sb.append(String.format(Locale.ROOT, "\\u%04x", (int) c));
                        } else {
                            sb.append(c);
                        }
                    }
                }
            }
            return sb.toString();
        }
    }
}
