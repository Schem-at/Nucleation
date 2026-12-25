package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import java.util.Optional;

/**
 * Shared pure-Java catalog of curated SDF presets, shape/palette/export registries,
 * and smart material &amp; unit parsers used identically by both Fabric and Spigot/Paper.
 *
 * <p>Every SDF preset expression in {@link #listSdfPresets()} is written strictly in
 * Nucleation's sandboxed infix SDF language ({@code crates/nucleation/src/sdf/expr.rs}).
 */
public final class NucleationPresets {

    /**
     * Metadata and expression definition for a built-in SDF preset.
     *
     * @param name                stable lowercase identifier (e.g. {@code "gyroid"})
     * @param description         concise one-line description shown in chat and the workbench
     * @param expr                valid Nucleation infix SDF expression
     * @param defaultRadius       recommended half-extent in blocks
     * @param defaultMaterialJson default material spec (block ID or JSON material object)
     * @param category            grouping label ({@code organic}, {@code geometry}, {@code sculpture},
     *                            {@code landscape}, {@code architecture}, {@code fractal})
     */
    public record SdfPreset(
            String name,
            String description,
            String expr,
            int defaultRadius,
            String defaultMaterialJson,
            String category
    ) {}

    private static final List<SdfPreset> SDF_PRESETS = List.of(
            new SdfPreset(
                    "gyroid",
                    "Minimal triply-periodic gyroid shell clipped to a sphere with deepslate-to-prismarine ramp",
                    "let g = sin(x * 0.28) * cos(y * 0.28) + sin(y * 0.28) * cos(z * 0.28) + sin(z * 0.28) * cos(x * 0.28);\n"
                            + "let shell = abs(g) - 0.38;\n"
                            + "max(shell * 3.0, sphere(p, 15.0))",
                    16,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-16,\"hi\":16,\"blocks\":[\"minecraft:deepslate\",\"minecraft:stone\",\"minecraft:prismarine_bricks\",\"minecraft:prismarine\"],\"dither\":true}}",
                    "organic"
            ),
            new SdfPreset(
                    "torus",
                    "Smooth tilted torus with an aging copper oxidation gradient",
                    "let q = rot_x(rot_z(p, 0.35), 0.55);\n"
                            + "torus(q, 11.0, 4.0)",
                    18,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-10,\"hi\":10,\"blocks\":[\"minecraft:copper_block\",\"minecraft:exposed_copper\",\"minecraft:weathered_copper\",\"minecraft:oxidized_copper\"],\"dither\":true}}",
                    "geometry"
            ),
            new SdfPreset(
                    "torus_knot",
                    "Braided (2,3) trefoil knot swept from 32 seamless capsules with molten basalt shell",
                    "let d = 100.0;\n"
                            + "let step = tau / 32.0;\n"
                            + "let prev = vec3(0.0, 0.0, -5.0);\n"
                            + "for i in 0..32 {\n"
                            + "  let t = (i + 1.0) * step;\n"
                            + "  let nx = (sin(t) + 2.0 * sin(2.0 * t)) * 5.0;\n"
                            + "  let ny = -sin(3.0 * t) * 4.5;\n"
                            + "  let nz = (cos(t) - 2.0 * cos(2.0 * t)) * 5.0;\n"
                            + "  let curr = vec3(nx, ny, nz);\n"
                            + "  d = min(d, capsule(p, prev, curr, 2.1));\n"
                            + "  prev = curr;\n"
                            + "}\n"
                            + "d",
                    20,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-8,\"hi\":8,\"blocks\":[\"minecraft:magma_block\",\"minecraft:gilded_blackstone\",\"minecraft:blackstone\",\"minecraft:basalt\"],\"dither\":true}}",
                    "sculpture"
            ),
            new SdfPreset(
                    "terrain",
                    "Rolling FBM & ridged mountain island with layered stone, dirt, grass, and snow",
                    "let base = fbm(vec3(x, 0.0, z), 0.055, 42.0, 4.0) * 9.0;\n"
                            + "let peaks = ridged(vec3(x, 0.0, z), 0.045, 7.0, 3.0) * 10.0 - 2.0;\n"
                            + "let m = smoothstep(0.0, 1.0, length(vec3(x, 0.0, z)) / 24.0);\n"
                            + "let h = mix(peaks + base * 0.5, -10.0, m * m);\n"
                            + "max(y - h, max(-y - 12.0, cylinder(p, 23.0, 22.0)))",
                    24,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-12,\"hi\":10,\"blocks\":[\"minecraft:deepslate\",\"minecraft:stone\",\"minecraft:dirt\",\"minecraft:grass_block\",\"minecraft:snow_block\"],\"dither\":true}}",
                    "landscape"
            ),
            new SdfPreset(
                    "arch",
                    "Pointed gothic stone archway with twin buttress pillars and cornice cap",
                    "let wall = box(p, vec3(11.0, 12.0, 3.0));\n"
                            + "let pillars = box(vec3(abs(x) - 8.5, y, z), vec3(2.8, 12.5, 4.0));\n"
                            + "let cornice = box(p - vec3(0.0, 12.0, 0.0), vec3(12.2, 1.1, 4.4));\n"
                            + "let body = min(smin(wall, pillars, 0.8), cornice);\n"
                            + "let opening_box = box(p - vec3(0.0, -5.0, 0.0), vec3(5.8, 7.2, 8.0));\n"
                            + "let gothic = max(\n"
                            + "  cylinder(rot_x(p - vec3(2.6, 2.2, 0.0), pi * 0.5), 8.4, 8.0),\n"
                            + "  cylinder(rot_x(p - vec3(-2.6, 2.2, 0.0), pi * 0.5), 8.4, 8.0)\n"
                            + ");\n"
                            + "max(body, -min(opening_box, gothic))",
                    16,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-13,\"hi\":13,\"blocks\":[\"minecraft:polished_deepslate\",\"minecraft:mossy_stone_bricks\",\"minecraft:stone_bricks\",\"minecraft:chiseled_stone_bricks\"],\"dither\":true}}",
                    "architecture"
            ),
            new SdfPreset(
                    "dome",
                    "Ribbed hollow geodesic-style dome with 12 polar ribs, collar ring, and skylight oculus",
                    "let shell = abs(sphere(p, 15.0)) - 1.1;\n"
                            + "let half_dome = max(shell, -y - 1.0);\n"
                            + "let base_ring = max(abs(length(vec3(x, 0.0, z)) - 15.0) - 1.2, abs(y + 1.0) - 1.5);\n"
                            + "let rp = repeat_polar(p, 12.0);\n"
                            + "let rib = max(max(abs(sphere(rp, 15.2)) - 0.65, abs(rp.z) - 0.85), -rp.x);\n"
                            + "let ribs = max(rib, -y - 1.0);\n"
                            + "let oculus = cylinder(p - vec3(0.0, 15.0, 0.0), 2.8, 3.0);\n"
                            + "max(min(smin(half_dome, ribs, 0.4), base_ring), -oculus)",
                    18,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-2,\"hi\":16,\"blocks\":[\"minecraft:quartz_bricks\",\"minecraft:smooth_quartz\",\"minecraft:calcite\",\"minecraft:white_concrete\"],\"dither\":true}}",
                    "architecture"
            ),
            new SdfPreset(
                    "island",
                    "Floating sky-island with craggy ridged underside and rolling FBM grass plateau",
                    "let r = length(vec3(x, 0.0, z));\n"
                            + "let top_n = fbm(vec3(x, 0.0, z), 0.07, 11.0, 4.0) * 4.0 + 3.0;\n"
                            + "let bot_n = ridged(vec3(x, y * 0.5, z), 0.09, 23.0, 3.0) * 5.0;\n"
                            + "let cone = -y - 16.0 + r * 0.92 + bot_n * smoothstep(2.0, 14.0, r) - bot_n * 0.35;\n"
                            + "let rim = r - 17.5 + fbm(vec3(x, 5.0, z), 0.08, 37.0, 3.0) * 3.5;\n"
                            + "smax(max(y - top_n, cone), rim, 2.0)",
                    22,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-16,\"hi\":7,\"blocks\":[\"minecraft:deepslate\",\"minecraft:stone\",\"minecraft:cobblestone\",\"minecraft:dirt\",\"minecraft:grass_block\"],\"dither\":true}}",
                    "landscape"
            ),
            new SdfPreset(
                    "cave",
                    "Hollowed spongy karst cavern shell carved with 3D Worley pockets and FBM erosion",
                    "let outer = sphere(p, 16.5);\n"
                            + "let n = fbm(p, 0.09, 101.0, 4.0) * 0.9;\n"
                            + "let cells = worley(p, 0.11, 55.0);\n"
                            + "let cavern = (cells - 0.52) * 8.0 + n * 2.5;\n"
                            + "smax(outer, -cavern, 1.5)",
                    18,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-17,\"hi\":17,\"blocks\":[\"minecraft:deepslate\",\"minecraft:tuff\",\"minecraft:stone\",\"minecraft:dripstone_block\"],\"dither\":true}}",
                    "organic"
            ),
            new SdfPreset(
                    "helix",
                    "Vertical double-helix tower with quantized cross-rungs",
                    "let h = abs(y) - 18.0;\n"
                            + "let ang = y * 0.24;\n"
                            + "let s1 = vec3(cos(ang) * 7.0, y, sin(ang) * 7.0);\n"
                            + "let s2 = vec3(cos(ang + pi) * 7.0, y, sin(ang + pi) * 7.0);\n"
                            + "let strand1 = length(p - s1) - 2.0;\n"
                            + "let strand2 = length(p - s2) - 2.0;\n"
                            + "let rung_y = floor(y / 3.5 + 0.5) * 3.5;\n"
                            + "let rung_a = rung_y * 0.24;\n"
                            + "let ra = vec3(cos(rung_a) * 7.0, rung_y, sin(rung_a) * 7.0);\n"
                            + "let rb = vec3(cos(rung_a + pi) * 7.0, rung_y, sin(rung_a + pi) * 7.0);\n"
                            + "let rungs = capsule(p, ra, rb, 0.85);\n"
                            + "max(smin(min(strand1, strand2), rungs, 0.6), h)",
                    19,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-18,\"hi\":18,\"blocks\":[\"minecraft:purple_concrete\",\"minecraft:magenta_concrete\",\"minecraft:light_blue_concrete\",\"minecraft:cyan_concrete\"],\"dither\":true}}",
                    "sculpture"
            ),
            new SdfPreset(
                    "wave",
                    "3D radial interference wave canopy clipped to a sleek circular disk",
                    "let r = length(vec3(x, 0.0, z));\n"
                            + "let w = sin(r * 0.55) * 3.5 * cos(atan2(z, x) * 3.0) + cos(x * 0.32) * sin(z * 0.32) * 2.5;\n"
                            + "let sheet = abs(y - w) - 1.3;\n"
                            + "max(sheet, cylinder(p, 18.5, 10.0))",
                    20,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-6,\"hi\":6,\"blocks\":[\"minecraft:blue_concrete\",\"minecraft:cyan_concrete\",\"minecraft:light_blue_concrete\",\"minecraft:white_concrete\"],\"dither\":true}}",
                    "sculpture"
            ),
            new SdfPreset(
                    "mandelbulb",
                    "Bounded power-8 Mandelbulb fractal sculpture",
                    "let q = p / 10.5;\n"
                            + "let z = q;\n"
                            + "let dr = 1.0;\n"
                            + "let r = 0.0;\n"
                            + "for i in 0..8 {\n"
                            + "  r = length(z);\n"
                            + "  if r > 2.0 { break; }\n"
                            + "  let theta = acos(clamp(z.y / max(r, 0.0001), -1.0, 1.0)) * 8.0;\n"
                            + "  let phi = atan2(z.z, z.x) * 8.0;\n"
                            + "  let zr = pow(r, 8.0);\n"
                            + "  dr = pow(r, 7.0) * 8.0 * dr + 1.0;\n"
                            + "  z = vec3(sin(theta) * cos(phi), cos(theta), sin(theta) * sin(phi)) * zr + q;\n"
                            + "}\n"
                            + "0.5 * ln(max(r, 0.0001)) * r / dr * 10.5",
                    16,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-14,\"hi\":14,\"blocks\":[\"minecraft:obsidian\",\"minecraft:crying_obsidian\",\"minecraft:purpur_block\",\"minecraft:amethyst_block\"],\"dither\":true}}",
                    "fractal"
            ),
            new SdfPreset(
                    "pillars",
                    "Circular classical temple colonnade with 8 radial pillars, plinth, and entablature ring",
                    "let rp = repeat_polar(p, 8.0);\n"
                            + "let col_p = rp - vec3(13.0, 0.0, 0.0);\n"
                            + "let shaft = cylinder(col_p, 1.6, 10.0);\n"
                            + "let cap_top = box(col_p - vec3(0.0, 10.2, 0.0), vec3(2.3, 0.9, 2.3));\n"
                            + "let cap_bot = box(col_p - vec3(0.0, -10.2, 0.0), vec3(2.3, 0.9, 2.3));\n"
                            + "let cols = min(shaft, min(cap_top, cap_bot));\n"
                            + "let r = length(vec3(x, 0.0, z));\n"
                            + "let entablature = max(abs(r - 13.0) - 2.3, abs(y - 12.2) - 1.4);\n"
                            + "let plinth = max(r - 16.5, abs(y + 12.2) - 1.3);\n"
                            + "min(min(cols, entablature), plinth)",
                    19,
                    "{\"ramp\":{\"channel\":\"y\",\"lo\":-13,\"hi\":13,\"blocks\":[\"minecraft:smooth_sandstone\",\"minecraft:quartz_pillar\",\"minecraft:smooth_quartz\",\"minecraft:chiseled_quartz_block\"],\"dither\":true}}",
                    "architecture"
            )
    );

    private static final List<String> PALETTE_NAMES = List.of(
            "solid", "all", "concrete", "wool", "terracotta", "wood", "grayscale", "structural", "decorative"
    );

    private static final List<String> SHAPE_NAMES = List.of(
            "sphere", "ellipsoid", "cylinder", "cone", "torus", "pyramid", "disk", "box", "line", "bezier"
    );

    private static final List<String> EXPORT_FORMATS = List.of(
            "schem", "litematic", "nbt", "snbt", "mcstructure", "glb", "usdz"
    );

    private NucleationPresets() {}

    /** Immutable list of curated SDF presets. */
    public static List<SdfPreset> listSdfPresets() {
        return SDF_PRESETS;
    }

    /** Names of all curated SDF presets in display order. */
    public static List<String> listSdfPresetNames() {
        List<String> names = new ArrayList<>(SDF_PRESETS.size());
        for (SdfPreset p : SDF_PRESETS) {
            names.add(p.name());
        }
        return List.copyOf(names);
    }

    /** Case-insensitive lookup (treats {@code -} and {@code _} interchangeably). */
    public static Optional<SdfPreset> findSdfPreset(String name) {
        if (name == null || name.isBlank()) {
            return Optional.empty();
        }
        String key = name.trim().toLowerCase(Locale.ROOT).replace('-', '_');
        for (SdfPreset p : SDF_PRESETS) {
            if (p.name().equals(key)) {
                return Optional.of(p);
            }
        }
        return Optional.empty();
    }

    /** Supported block palette names matching {@code nucleation::building::palette_by_name}. */
    public static List<String> listPaletteNames() {
        return PALETTE_NAMES;
    }

    /** Supported parametric shape names for quick shape generation. */
    public static List<String> listShapeNames() {
        return SHAPE_NAMES;
    }

    /** Supported schematic &amp; 3D mesh export format extensions. */
    public static List<String> listExportFormats() {
        return EXPORT_FORMATS;
    }

    /**
     * Normalizes a bare block name like {@code "quartz_block"} to {@code "minecraft:quartz_block"}.
     * Existing namespaces (e.g. {@code "minecraft:stone"} or {@code "mod:block"}) and block-state
     * properties are preserved cleanly.
     */
    public static String normalizeBlockId(String raw) {
        if (raw == null || raw.isBlank()) {
            return "minecraft:stone";
        }
        String trimmed = raw.trim();
        int bracket = trimmed.indexOf('[');
        String namePart = bracket >= 0 ? trimmed.substring(0, bracket) : trimmed;
        String propsPart = bracket >= 0 ? trimmed.substring(bracket) : "";
        String lowerName = namePart.toLowerCase(Locale.ROOT);
        if (!lowerName.contains(":")) {
            lowerName = "minecraft:" + lowerName;
        }
        return lowerName + propsPart;
    }

    /**
     * Smart material resolver accepting:
     * <ul>
     *   <li>{@code null}/blank &rarr; {@code "minecraft:stone"}</li>
     *   <li>JSON starting with <code>{</code> &rarr; passed through trimmed</li>
     *   <li>Weighted list like {@code "deepslate:3,tuff:1"} &rarr; {@code {"weighted":[{"block":"minecraft:deepslate","weight":3},...]}}</li>
     *   <li>Comma-separated ramp like {@code "stone,deepslate,blackstone"} &rarr; {@code {"ramp":{"channel":"y","lo":-16,"hi":16,"blocks":[...],"dither":true}}}</li>
     *   <li>Hex color like {@code "#26ebff"} or {@code "#0ff"} &rarr; {@code {"color":"#26ebff","palette":"solid"}}</li>
     *   <li>Bare block ID like {@code "quartz_block"} &rarr; {@code "minecraft:quartz_block"}</li>
     * </ul>
     */
    public static String resolveMaterialJson(String rawInput) {
        if (rawInput == null || rawInput.isBlank()) {
            return "minecraft:stone";
        }
        String s = rawInput.trim();
        if (s.startsWith("{")) {
            return s;
        }
        if (s.startsWith("#")) {
            String hex = normalizeHexColor(s);
            if (hex != null) {
                return "{\"color\":\"" + hex + "\",\"palette\":\"solid\"}";
            }
            return "minecraft:stone";
        }
        if (s.contains(",")) {
            String[] parts = s.split(",");
            List<String> items = new ArrayList<>(parts.length);
            for (String p : parts) {
                String t = p.trim();
                if (!t.isEmpty()) {
                    items.add(t);
                }
            }
            if (items.isEmpty()) {
                return "minecraft:stone";
            }
            boolean hasWeights = items.stream().anyMatch(NucleationPresets::hasTrailingWeight);
            if (hasWeights) {
                StringBuilder sb = new StringBuilder();
                sb.append("{\"weighted\":[");
                for (int i = 0; i < items.size(); i++) {
                    if (i > 0) sb.append(',');
                    String item = items.get(i);
                    double weight = 1.0;
                    String blockRaw = item;
                    int lastColon = item.lastIndexOf(':');
                    if (lastColon > 0 && lastColon < item.length() - 1) {
                        String tail = item.substring(lastColon + 1).trim();
                        Double parsed = tryParsePositiveDouble(tail);
                        if (parsed != null) {
                            weight = parsed;
                            blockRaw = item.substring(0, lastColon).trim();
                        }
                    }
                    sb.append("{\"block\":\"").append(jsonEscape(normalizeBlockId(blockRaw)))
                            .append("\",\"weight\":").append(formatCompactNumber(weight)).append('}');
                }
                sb.append("]}");
                return sb.toString();
            }
            StringBuilder sb = new StringBuilder();
            sb.append("{\"ramp\":{\"channel\":\"y\",\"lo\":-16,\"hi\":16,\"blocks\":[");
            for (int i = 0; i < items.size(); i++) {
                if (i > 0) sb.append(',');
                sb.append('"').append(jsonEscape(normalizeBlockId(items.get(i)))).append('"');
            }
            sb.append("],\"dither\":true}}");
            return sb.toString();
        }
        return normalizeBlockId(s);
    }

    /**
     * Parses an Auto-Stack unit count spec such as {@code "16"}, {@code "8x4"}, {@code "8×4"},
     * or {@code "8,4"} into positive integer unit counts (1D or 2D).
     */
    public static int[] parseStackUnits(String spec) {
        if (spec == null || spec.isBlank()) {
            throw new IllegalArgumentException("Expected unit count like '16' or '8x4'");
        }
        String cleaned = spec.trim().replace('×', 'x').replace('X', 'x').replace(',', 'x');
        String[] parts = cleaned.split("x", -1);
        if (parts.length > 2) {
            throw new IllegalArgumentException(
                    "Auto-stack supports 1D ('16') or 2D ('8x4') unit counts, got '" + spec.trim() + "'"
            );
        }
        int[] out = new int[parts.length];
        for (int i = 0; i < parts.length; i++) {
            String token = parts[i].trim();
            if (token.isEmpty()) {
                throw new IllegalArgumentException(
                        "Invalid unit count '" + spec.trim() + "' (expected positive integers like '16' or '8x4')"
                );
            }
            final int val;
            try {
                val = Integer.parseInt(token);
            } catch (NumberFormatException e) {
                throw new IllegalArgumentException(
                        "Unit count '" + token + "' in '" + spec.trim() + "' is not a valid integer"
                );
            }
            if (val <= 0) {
                throw new IllegalArgumentException(
                        "Unit count must be >= 1, got " + val + " in '" + spec.trim() + "'"
                );
            }
            out[i] = val;
        }
        return out;
    }

    /** Normalizes {@code #RGB} or {@code #RRGGBB} into lowercase {@code #rrggbb}, or {@code null} if invalid. */
    public static String normalizeHexColor(String raw) {
        if (raw == null) return null;
        String s = raw.trim();
        if (s.startsWith("#")) s = s.substring(1);
        if (s.length() == 3 && isAllHex(s)) {
            char r = Character.toLowerCase(s.charAt(0));
            char g = Character.toLowerCase(s.charAt(1));
            char b = Character.toLowerCase(s.charAt(2));
            return "#" + r + r + g + g + b + b;
        }
        if (s.length() == 6 && isAllHex(s)) {
            return "#" + s.toLowerCase(Locale.ROOT);
        }
        return null;
    }

    /** Escapes a Java string for safe embedding inside a JSON double-quoted string literal. */
    public static String jsonEscape(String s) {
        if (s == null) return "";
        StringBuilder sb = new StringBuilder(s.length() + 8);
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '"' -> sb.append("\\\"");
                case '\\' -> sb.append("\\\\");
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

    /**
     * Serializes the shared {@code GET /api/v1/core/capabilities} payload so Fabric and Spigot
     * advertise identical presets, palettes, shapes, and export formats.
     */
    public static String capabilitiesJson(boolean available) {
        StringBuilder sb = new StringBuilder(2048);
        sb.append("{\"available\":").append(available);
        sb.append(",\"presets\":[");
        for (int i = 0; i < SDF_PRESETS.size(); i++) {
            if (i > 0) sb.append(',');
            SdfPreset p = SDF_PRESETS.get(i);
            sb.append('{')
                    .append("\"name\":\"").append(jsonEscape(p.name())).append("\",")
                    .append("\"description\":\"").append(jsonEscape(p.description())).append("\",")
                    .append("\"expr\":\"").append(jsonEscape(p.expr())).append("\",")
                    .append("\"defaultRadius\":").append(p.defaultRadius()).append(',')
                    .append("\"defaultMaterial\":\"").append(jsonEscape(p.defaultMaterialJson())).append("\",")
                    .append("\"category\":\"").append(jsonEscape(p.category())).append('"')
                    .append('}');
        }
        sb.append("],\"palettes\":");
        appendStringArray(sb, PALETTE_NAMES);
        sb.append(",\"shapes\":");
        appendStringArray(sb, SHAPE_NAMES);
        sb.append(",\"formats\":");
        appendStringArray(sb, EXPORT_FORMATS);
        sb.append('}');
        return sb.toString();
    }

    /** Formats an integer array like {@code [8, 4]} into {@code "8x4"}. */
    public static String formatUnits(int[] units) {
        if (units == null || units.length == 0) return "?";
        if (units.length == 1) return Integer.toString(units[0]);
        return Arrays.stream(units)
                .mapToObj(Integer::toString)
                .reduce((a, b) -> a + "x" + b)
                .orElse("?");
    }

    private static void appendStringArray(StringBuilder sb, List<String> list) {
        sb.append('[');
        for (int i = 0; i < list.size(); i++) {
            if (i > 0) sb.append(',');
            sb.append('"').append(jsonEscape(list.get(i))).append('"');
        }
        sb.append(']');
    }

    private static boolean hasTrailingWeight(String item) {
        int lastColon = item.lastIndexOf(':');
        if (lastColon <= 0 || lastColon >= item.length() - 1) {
            return false;
        }
        String tail = item.substring(lastColon + 1).trim();
        return tryParsePositiveDouble(tail) != null;
    }

    private static Double tryParsePositiveDouble(String s) {
        if (s == null || s.isEmpty()) return null;
        try {
            double v = Double.parseDouble(s);
            return (Double.isFinite(v) && v > 0.0) ? v : null;
        } catch (NumberFormatException ignored) {
            return null;
        }
    }

    private static boolean isAllHex(String s) {
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            boolean hex = (c >= '0' && c <= '9')
                    || (c >= 'a' && c <= 'f')
                    || (c >= 'A' && c <= 'F');
            if (!hex) return false;
        }
        return true;
    }

    private static String formatCompactNumber(double v) {
        if (v == Math.rint(v) && Math.abs(v) < 1e12) {
            return Long.toString((long) v);
        }
        return Double.toString(v);
    }
}
