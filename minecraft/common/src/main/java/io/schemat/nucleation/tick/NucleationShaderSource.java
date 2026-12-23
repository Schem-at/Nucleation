package io.schemat.nucleation.tick;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.Locale;
import java.util.zip.CRC32;
import java.util.zip.Deflater;

/**
 * Shared GLSL core shader source, model definitions, translucent atlas sprite, and
 * 24-bit CustomModelData tint encoders for Nucleation's 3D region containment fields,
 * holographic probe pins, hardware breakpoint targeting reticles, and activity voxels.
 *
 * <p>Key visual engineering:
 * <ul>
 *   <li>Translucent ({@code alpha = 254/255}) sprite triggers MC 26.3's OIT translucent
 *       pipeline for smooth anti-aliased wireframes, bloom halos, and Fresnel glass.</li>
 *   <li>Per-face exact block dimensions are encoded directly into the 3 face tints
 *       ({@code tintindex 0=Y-faces, 1=Z-faces, 2=X-faces}) and passed as a {@code flat}
 *       vertex output — zero noisy {@code dFdx/dFdy} determinant inversions at grazing angles.</li>
 *   <li>{@code if (!gl_FrontFacing) discard;} eliminates 100% of double-sided coplanar
 *       Z-fighting while remaining cleanly visible from both outside and inside regions.</li>
 * </ul>
 */
public final class NucleationShaderSource {
    public static final int MAGIC_MASK = 0xFF8000;
    public static final int MAGIC_PREFIX = 0xF88000;
    /** Exact-span per-face encoding: {@code 0xE00000 | (style<<17) | (state<<14) | (boost2<<12) | (uSpan6<<6) | vSpan6}. */
    public static final int FACE_MAGIC_PREFIX = 0xE00000;
    public static final int SCOPE_MAGIC_PREFIX = 0xF70000;
    public static final int PIN_MAGIC_PREFIX = 0xF60000;
    public static final int VOXEL_MAGIC_PREFIX = 0xF50000;
    public static final int SCOPE_COLUMNS = 64;

    public static final int VOXEL_MODE_WAVEFRONT = 0;
    public static final int VOXEL_MODE_HEATMAP = 1;

    public static final int STYLE_OFF = 0;
    public static final int STYLE_FIELD = 1;
    public static final int STYLE_FRAME = 2;
    public static final int STYLE_GRID = 3;
    public static final int STYLE_CORNERS = 4;
    public static final int STYLE_WAVEFRONT = 5;
    public static final int STYLE_HEATMAP = 6;
    /** Internal style for the live ticking-activity highlight box inside a region. */
    public static final int STYLE_ACTIVITY = 7;

    public static final int STATE_DYNAMIC = 0;
    public static final int STATE_LIVE_COMPILED = 1;
    public static final int STATE_CRANELIFT_JIT = 2;
    public static final int STATE_WARPING = 3;
    public static final int STATE_PAUSED = 4;
    public static final int STATE_SLOWMO = 5;
    public static final int STATE_BREAKPOINT_HIT = 6;

    public static final int PIN_STATE_PROBE = 0;
    public static final int PIN_STATE_BREAKPOINT_ARMED = 1;
    public static final int PIN_STATE_BREAKPOINT_HIT = 2;

    private NucleationShaderSource() {}

    /** Quantize a physical block span (1..384) into 6 bits (1..32 exact, 34..64 by 2, 72..128 by 8, 160..384 by 32). */
    public static int encodeSpan6(int blocks) {
        int b = Math.max(1, Math.min(384, blocks));
        if (b <= 32) {
            return b - 1; // 0..31 -> 1..32
        }
        if (b <= 64) {
            return 32 + Math.min(15, (b - 33) / 2); // 32..47 -> 34..64
        }
        if (b <= 128) {
            return 48 + Math.min(7, (b - 65) / 8); // 48..55 -> 72..128
        }
        return 56 + Math.min(7, (b - 129) / 32); // 56..63 -> 160..384
    }

    /** Encode one axis-aligned face tint with exact physical `(spanU, spanV)` dimensions. */
    public static int encodeFaceColor(int style, int state, int boost0to15, int spanU, int spanV) {
        int s = Math.max(0, Math.min(7, style));
        int st = Math.max(0, Math.min(7, state));
        int b2 = Math.max(0, Math.min(3, (boost0to15 + 3) / 4));
        int u6 = encodeSpan6(spanU);
        int v6 = encodeSpan6(spanV);
        return FACE_MAGIC_PREFIX | (s << 17) | (st << 14) | (b2 << 12) | (u6 << 6) | v6;
    }

    /** Build the 3-tint list (`[Y-faces(X,Z), Z-faces(X,Y), X-faces(Z,Y)]`) for a region box. */
    public static List<Integer> encodeBoxColors(int style, int state, int boost0to15, int spanX, int spanY, int spanZ) {
        return List.of(
                encodeFaceColor(style, state, boost0to15, spanX, spanZ),
                encodeFaceColor(style, state, boost0to15, spanX, spanY),
                encodeFaceColor(style, state, boost0to15, spanZ, spanY)
        );
    }

    /** Build a 3-tint uniform list for 1×1×1 markers (probe pins, breakpoint reticles, activity voxels). */
    public static List<Integer> uniformBoxColors(int color) {
        return List.of(color, color, color);
    }

    /** Legacy single-tint encoder (kept for fallback compatibility). */
    public static int encodeColor(int style, int state, int intensity) {
        int s = Math.max(0, Math.min(7, style));
        int st = Math.max(0, Math.min(7, state));
        int lvl = Math.max(0, Math.min(15, intensity));
        return MAGIC_PREFIX | (s << 11) | (st << 7) | (lvl << 3);
    }

    public static int encodeScopeSlice(int val, int prevVal, int colorId, int flags) {
        int v = Math.max(0, Math.min(15, val));
        int pv = Math.max(0, Math.min(15, prevVal));
        int c = colorId & 15;
        int f = flags & 15;
        return SCOPE_MAGIC_PREFIX | (v << 12) | (pv << 8) | (c << 4) | f;
    }

    /**
     * Encode a 3D glowing block probe or hardware breakpoint pin:
     * {@code R = 0xF6, G = colorId (0..15), B = (pinState << 4) | signal (0..15)}.
     */
    public static int encodeProbePin(int colorId, int signal, int pinState) {
        int c = colorId & 15;
        int st = Math.max(0, Math.min(3, pinState));
        int s = Math.max(0, Math.min(15, signal));
        return PIN_MAGIC_PREFIX | (c << 8) | (st << 4) | s;
    }

    public static int encodeProbePin(int colorId, int signal) {
        return encodeProbePin(colorId, signal, PIN_STATE_PROBE);
    }

    public static int encodeActivityVoxel(int mode, int intensity) {
        int m = mode & 0xFF;
        int v = Math.max(0, Math.min(255, intensity));
        return VOXEL_MAGIC_PREFIX | (m << 8) | v;
    }

    /**
     * Double-sided 1×1×1 cube model with per-axis {@code tintindex} (`0=up/down`, `1=north/south`, `2=east/west`).
     * UVs are slightly inset (`0.002..15.998`) so {@code texelFetch + fract(atlasPx)} reconstructs
     * exact continuous 0..1 face UVs with zero boundary wrap and zero dependence on {@code gl_VertexIndex}.
     */
    public static String buildRegionModelJson() {
        return """
                {
                  "ambientocclusion": false,
                  "textures": {
                    "face": "nucleation:item/region_field",
                    "particle": "nucleation:item/region_field"
                  },
                  "elements": [
                    {
                      "from": [0, 0, 0],
                      "to": [16, 16, 16],
                      "shade": false,
                      "faces": {
                        "down":  {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 0},
                        "up":    {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 0},
                        "north": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 1},
                        "south": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 1},
                        "west":  {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 2},
                        "east":  {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 2}
                      }
                    },
                    {
                      "from": [0, 0, 0], "to": [16, 0, 16], "shade": false,
                      "faces": {"up": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 0}}
                    },
                    {
                      "from": [0, 16, 0], "to": [16, 16, 16], "shade": false,
                      "faces": {"down": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 0}}
                    },
                    {
                      "from": [0, 0, 0], "to": [16, 16, 0], "shade": false,
                      "faces": {"south": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 1}}
                    },
                    {
                      "from": [0, 0, 16], "to": [16, 16, 16], "shade": false,
                      "faces": {"north": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 1}}
                    },
                    {
                      "from": [0, 0, 0], "to": [0, 16, 16], "shade": false,
                      "faces": {"east": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 2}}
                    },
                    {
                      "from": [16, 0, 0], "to": [16, 16, 16], "shade": false,
                      "faces": {"west": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 2}}
                    }
                  ]
                }
                """;
    }

    public static String buildRegionItemJson() {
        return """
                {
                  "model": {
                    "type": "minecraft:model",
                    "model": "nucleation:region_field",
                    "tints": [
                      {"type": "minecraft:custom_model_data", "index": 0, "default": -1},
                      {"type": "minecraft:custom_model_data", "index": 1, "default": -1},
                      {"type": "minecraft:custom_model_data", "index": 2, "default": -1}
                    ]
                  }
                }
                """;
    }

    public static String buildScopeLaneModelJson() {
        StringBuilder sb = new StringBuilder(8192);
        sb.append("{\n  \"ambientocclusion\": false,\n");
        sb.append("  \"textures\": {\"face\": \"nucleation:item/region_field\", \"particle\": \"nucleation:item/region_field\"},\n");
        sb.append("  \"elements\": [\n");
        for (int i = 0; i < SCOPE_COLUMNS; i++) {
            double x0 = i * (16.0 / SCOPE_COLUMNS);
            double x1 = (i + 1) * (16.0 / SCOPE_COLUMNS);
            sb.append(String.format(Locale.ROOT,
                    "    {\"from\":[%.4f,0,8],\"to\":[%.4f,16,8],\"shade\":false,\"faces\":{"
                            + "\"south\":{\"uv\":[0.002,0.002,15.998,15.998],\"texture\":\"#face\",\"tintindex\":%d},"
                            + "\"north\":{\"uv\":[0.002,0.002,15.998,15.998],\"texture\":\"#face\",\"tintindex\":%d}}}%s\n",
                    x0, x1, i, i, (i + 1 < SCOPE_COLUMNS) ? "," : ""));
        }
        sb.append("  ]\n}\n");
        return sb.toString();
    }

    public static String buildScopeLaneItemJson() {
        StringBuilder sb = new StringBuilder(4096);
        sb.append("{\n  \"model\": {\n    \"type\": \"minecraft:model\",\n    \"model\": \"nucleation:scope_lane\",\n    \"tints\": [\n");
        for (int i = 0; i < SCOPE_COLUMNS; i++) {
            sb.append("      {\"type\":\"minecraft:custom_model_data\",\"index\":")
                    .append(i)
                    .append(",\"default\":-1}")
                    .append(i + 1 < SCOPE_COLUMNS ? ",\n" : "\n");
        }
        sb.append("    ]\n  }\n}\n");
        return sb.toString();
    }

    /**
     * Generates a 16×16 UV-index lookup RGBA PNG ({@code R = x * 17, G = y * 17, B = 255, A = 254}):
     * <ul>
     *   <li>{@code alpha = 254 (0xFE)} routes all quads into MC 26.3's OIT translucent pass.</li>
     *   <li>{@code (R, G)} stores exact integer texel coordinates {@code (0..15, 0..15)} so the
     *       fragment shader reconstructs continuous 32-bit float face UVs via
     *       {@code (texelFetch(Sampler0, px, 0).rg * 15 + fract(atlasPx)) / 16} — 100% immune to
     *       Sodium/ImmediatelyFast vertex-batch {@code gl_VertexIndex} shifts and flickering!</li>
     * </ul>
     */
    public static byte[] buildTranslucentWhitePng16() throws IOException {
        int w = 16;
        int h = 16;
        byte[] raw = new byte[(1 + w * 4) * h];
        for (int y = 0; y < h; y++) {
            int row = y * (1 + w * 4);
            raw[row] = 0;
            for (int x = 0; x < w; x++) {
                int p = row + 1 + x * 4;
                raw[p] = (byte) (x * 17);     // 0..255 exact (x / 15)
                raw[p + 1] = (byte) (y * 17); // 0..255 exact (y / 15)
                raw[p + 2] = (byte) 0xFF;
                raw[p + 3] = (byte) 0xFE;     // 254/255: triggers translucent OIT pass
            }
        }
        Deflater def = new Deflater(Deflater.BEST_COMPRESSION);
        def.setInput(raw);
        def.finish();
        ByteArrayOutputStream compressed = new ByteArrayOutputStream();
        byte[] buf = new byte[256];
        while (!def.finished()) {
            int n = def.deflate(buf);
            compressed.write(buf, 0, n);
        }
        def.end();

        ByteArrayOutputStream png = new ByteArrayOutputStream();
        png.write(new byte[]{(byte) 0x89, 'P', 'N', 'G', 0x0D, 0x0A, 0x1A, 0x0A});
        byte[] ihdr = new byte[13];
        writeInt(ihdr, 0, w);
        writeInt(ihdr, 4, h);
        ihdr[8] = 8;
        ihdr[9] = 6;
        writePngChunk(png, "IHDR", ihdr);
        writePngChunk(png, "IDAT", compressed.toByteArray());
        writePngChunk(png, "IEND", new byte[0]);
        return png.toByteArray();
    }

    public static String patchVertexShader(String base) {
        String header = """
                #include <minecraft:globals.glsl>
                layout(location = 7) flat out vec4 nucInfo;
                layout(location = 8) flat out vec3 nucMeta;
                layout(location = 9) out vec3 nucViewPos;
                layout(location = 10) out vec3 nucViewNormal;

                float nucDecodeSpan6(int code) {
                    if (code < 32) return float(code + 1);
                    if (code < 48) return float(34 + (code - 32) * 2);
                    if (code < 56) return float(72 + (code - 48) * 8);
                    return float(160 + (code - 56) * 32);
                }

                void nucVertex() {
                    nucInfo = vec4(0.0);
                    nucMeta = vec3(8.0, 8.0, 0.0);
                    nucViewPos = (ModelViewMat * vec4(Position, 1.0)).xyz;
                    nucViewNormal = mat3(ModelViewMat) * Normal;
                    if (UV2.x != 240 || UV2.y != 208) return;
                    ivec3 bytes = ivec3(round(Color.rgb * 255.0));
                    if (bytes.r == 0xf7) {
                        int packed = (bytes.g << 8) | bytes.b;
                        nucInfo = vec4(10.0, float(packed), 0.0, 0.0);
                        return;
                    }
                    if (bytes.r == 0xf6) {
                        int packed = (bytes.g << 8) | bytes.b;
                        nucInfo = vec4(9.0, float(packed), 0.0, 0.0);
                        return;
                    }
                    if (bytes.r == 0xf5) {
                        int packed = (bytes.g << 8) | bytes.b;
                        nucInfo = vec4(8.0, float(packed), 0.0, 0.0);
                        return;
                    }
                    int tag = (bytes.r << 16) | (bytes.g << 8) | bytes.b;
                    if ((tag & 0xf00000) == 0xe00000) {
                        // Exact per-face span encoding (zero derivative jitter!)
                        int style = (tag >> 17) & 7;
                        int state = (tag >> 14) & 7;
                        float boost = float((tag >> 12) & 3) / 3.0;
                        float spanU = nucDecodeSpan6((tag >> 6) & 63);
                        float spanV = nucDecodeSpan6(tag & 63);
                        nucInfo = vec4(float(style), float(state), 0.0, 0.0);
                        nucMeta = vec3(spanU, spanV, boost);
                        return;
                    }
                    if ((tag & 0xff8000) != 0xf88000) return;
                    int style = (tag >> 11) & 7;
                    int state = (tag >> 7) & 7;
                    float boost = float((tag >> 3) & 15) / 15.0;
                    nucInfo = vec4(float(style), float(state), 0.0, 0.0);
                    nucMeta = vec3(12.0, 12.0, boost);
                }

                void main() {
                """;
        String out = base
                .replace("void main() {", header)
                .replace(
                        "gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0);",
                        "nucVertex();\n    gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0);"
                )
                .replace(
                        "Normal, Color);",
                        "Normal, nucInfo.x > 0.5 ? vec4(1.0) : Color);"
                );
        if (!out.contains("nucVertex();")) {
            throw new IllegalStateException("Failed to patch item.vsh for Nucleation shader");
        }
        return out;
    }

    public static String patchFragmentShader(String base) {
        String header = """
                #ifndef GLINT
                #include <minecraft:globals.glsl>
                #endif
                layout(location = 7) flat in vec4 nucInfo;
                layout(location = 8) flat in vec3 nucMeta;
                layout(location = 9) in vec3 nucViewPos;
                layout(location = 10) in vec3 nucViewNormal;

                float nucHexDist(vec2 p) {
                    p = abs(p);
                    return max(dot(p, normalize(vec2(1.0, 1.7320508))), p.x);
                }

                float nucHexGrid(vec2 p) {
                    vec2 r = vec2(1.0, 1.7320508);
                    vec2 h = r * 0.5;
                    vec2 a = mod(p, r) - h;
                    vec2 b = mod(p - h, r) - h;
                    vec2 gv = dot(a, a) < dot(b, b) ? a : b;
                    return 0.5 - nucHexDist(gv);
                }

                vec3 nucChannelColor(int cid) {
                    int idx = cid & 15;
                    if (idx == 0)  return vec3(0.15, 0.92, 1.00); // Cyan
                    if (idx == 1)  return vec3(1.00, 0.30, 0.82); // Magenta
                    if (idx == 2)  return vec3(0.32, 1.00, 0.45); // Lime
                    if (idx == 3)  return vec3(1.00, 0.72, 0.16); // Amber
                    if (idx == 4)  return vec3(1.00, 0.38, 0.34); // Coral
                    if (idx == 5)  return vec3(0.42, 0.68, 1.00); // Sky
                    if (idx == 6)  return vec3(0.76, 0.42, 1.00); // Violet
                    if (idx == 7)  return vec3(0.24, 1.00, 0.78); // Mint
                    if (idx == 8)  return vec3(1.00, 0.92, 0.32); // Gold
                    if (idx == 9)  return vec3(1.00, 0.48, 0.66); // Rose
                    if (idx == 10) return vec3(0.16, 0.78, 0.76); // Teal
                    if (idx == 11) return vec3(0.54, 0.56, 1.00); // Indigo
                    if (idx == 12) return vec3(1.00, 0.62, 0.42); // Peach
                    if (idx == 13) return vec3(0.76, 1.00, 0.28); // Chartreuse
                    if (idx == 14) return vec3(0.86, 0.68, 1.00); // Lavender
                    return vec3(0.95, 0.97, 1.00);                // White
                }

                vec4 nucFinalize(vec3 rgb, float alpha) {
                    #ifdef ALPHA_CUTOUT
                    if (alpha < 0.22) {
                        discard;
                    }
                    return vec4(rgb, 1.0);
                    #else
                    if (alpha < 0.01) {
                        discard;
                    }
                    return vec4(rgb, clamp(alpha, 0.0, 0.96));
                    #endif
                }

                vec4 nucShadeScope(int packed, vec2 uv) {
                    int val = (packed >> 12) & 15;
                    int prev = (packed >> 8) & 15;
                    int cid = (packed >> 4) & 15;
                    int flags = packed & 15;

                    vec3 chCol = nucChannelColor(cid);
                    float yNorm = 1.0 - uv.y;
                    float ySig = (yNorm - 0.08) / 0.84 * 15.0;

                    vec3 bg = vec3(0.05, 0.07, 0.11);
                    float laneBorder = step(yNorm, 0.035) + step(0.965, yNorm);
                    vec3 borderCol = ((flags & 4) != 0) ? vec3(0.85, 0.65, 0.22) : vec3(0.18, 0.24, 0.34);
                    bg = mix(bg, borderCol, clamp(laneBorder, 0.0, 1.0));

                    float hGrid = step(abs(ySig - 0.0), 0.25) * 0.16
                                + step(abs(ySig - 8.0), 0.22) * 0.10
                                + step(abs(ySig - 15.0), 0.25) * 0.16;
                    float vGrid = ((flags & 2) != 0 && uv.x < 0.14) ? 0.14 : 0.0;
                    vec3 col = bg + vec3(0.35, 0.48, 0.65) * max(hGrid, vGrid);

                    if (val > 0 && ySig >= 0.0 && ySig <= float(val)) {
                        float fillGrad = mix(0.18, 0.42, clamp(ySig / 15.0, 0.0, 1.0));
                        col = mix(col, chCol, fillGrad);
                    }

                    float hTrace = 1.0 - smoothstep(0.38, 0.85, abs(ySig - float(val)));
                    float vTrace = 0.0;
                    if (prev != val && uv.x < 0.26) {
                        float lo = float(min(prev, val)) - 0.45;
                        float hi = float(max(prev, val)) + 0.45;
                        if (ySig >= lo && ySig <= hi) {
                            vTrace = 1.0 - smoothstep(0.14, 0.26, uv.x);
                        }
                    }

                    float trace = clamp(max(hTrace, vTrace), 0.0, 1.0);
                    vec3 traceRgb = mix(chCol, vec3(1.0), 0.35 * trace);
                    col = mix(col, traceRgb, trace);

                    if ((flags & 1) != 0 && uv.x < 0.24) {
                        col = mix(col, vec3(1.0, 0.32, 0.38), 0.85);
                    }
                    return vec4(col, 0.96);
                }

                // Precision 3D probe clamps & holographic hardware breakpoint targeting reticle
                vec4 nucShadePin(int packed, vec2 uv, vec2 uvFw) {
                    int cid = (packed >> 8) & 15;
                    int pinState = (packed >> 4) & 3; // 0=probe, 1=brk armed, 2=brk hit
                    int sig = packed & 15;
                    float sigNorm = float(sig) / 15.0;
                    float t = GameTime * 1200.0;

                    vec2 edge = min(uv, 1.0 - uv);
                    float minE = min(edge.x, edge.y);
                    float maxE = max(edge.x, edge.y);
                    float fw = clamp((edge.x < edge.y) ? uvFw.x : uvFw.y, 0.004, 0.025);

                    vec2 c = uv - 0.5;
                    float acx = abs(c.x);
                    float acy = abs(c.y);

                    if (pinState == 0) {
                        vec3 chCol = nucChannelColor(cid);
                        float clampW = max(0.042, fw * 1.15);
                        float bracket = (1.0 - smoothstep(clampW - fw, clampW + fw, minE))
                                      * (1.0 - smoothstep(0.24 - fw, 0.26 + fw, maxE));
                        float hair = (1.0 - smoothstep(0.014, 0.014 + fw * 1.2, minE)) * 0.36;
                        float halo = exp(-minE / 0.055) * (1.0 - smoothstep(0.18, 0.32, maxE)) * 0.24;

                        // Live analog 0..15 signal gauge along left & right vertical edges
                        float yUp = 1.0 - uv.y;
                        float inBarZone = (1.0 - smoothstep(0.028, 0.044, edge.x))
                                        * step(0.12, yUp) * step(yUp, 0.88);
                        float fillH = 0.12 + 0.76 * sigNorm;
                        float barFill = inBarZone * (1.0 - smoothstep(fillH - 0.018, fillH + 0.018, yUp));

                        float alpha = clamp(max(max(bracket * 0.90, hair), max(halo, barFill * 0.85)), 0.0, 0.94);
                        vec3 rgb = mix(chCol * (0.58 + 0.42 * sigNorm), vec3(1.0),
                                       clamp(bracket * 0.26 * sigNorm + barFill * 0.30, 0.0, 0.55));
                        return nucFinalize(rgb, alpha);
                    }

                    // Hardware Breakpoint (1 = ARMED, 2 = HIT): holographic CAD targeting reticle
                    bool isHit = (pinState == 2);
                    vec3 gold  = vec3(1.00, 0.76, 0.16);
                    vec3 coral = vec3(1.00, 0.32, 0.24);
                    vec3 coreCol = isHit
                            ? mix(gold, coral, 0.5 + 0.5 * sin(t * 2.8))
                            : mix(gold, vec3(1.00, 0.90, 0.48), 0.35 + 0.35 * sin(t * 1.1));

                    float lockW = max(isHit ? 0.050 : 0.042, fw * 1.25);
                    float lockLen = isHit ? 0.29 : 0.25;
                    float cornerLock = (1.0 - smoothstep(lockW - fw, lockW + fw, minE))
                                     * (1.0 - smoothstep(lockLen - fw, lockLen + fw, maxE));
                    float cornerHalo = exp(-minE / 0.06)
                                     * (1.0 - smoothstep(lockLen - 0.03, lockLen + 0.08, maxE))
                                     * (isHit ? 0.36 : 0.22);

                    float tickLen = isHit ? 0.15 : 0.11;
                    float tickW = max(0.016, fw * 1.0);
                    float hTick = (1.0 - smoothstep(tickW - fw, tickW + fw, acy))
                                * (1.0 - smoothstep(tickLen - fw, tickLen + fw, edge.x));
                    float vTick = (1.0 - smoothstep(tickW - fw, tickW + fw, acx))
                                * (1.0 - smoothstep(tickLen - fw, tickLen + fw, edge.y));
                    float ticks = max(hTick, vTick);

                    float ang = isHit ? (t * 0.45) : (t * 0.22);
                    float ca = cos(ang), sa = sin(ang);
                    vec2 rc = vec2(c.x * ca - c.y * sa, c.x * sa + c.y * ca);
                    float diam = abs(rc.x) + abs(rc.y);
                    float targetR = isHit ? 0.28 : (0.24 + 0.014 * sin(t * 1.4));
                    float ringW = max(0.016, fw * 1.1);
                    float reticle = 1.0 - smoothstep(ringW * 0.5, ringW * 1.5, abs(diam - targetR));
                    float reticleGlow = exp(-abs(diam - targetR) / 0.045) * (isHit ? 0.28 : 0.14);

                    float shock = 0.0;
                    float veil = isHit ? (0.10 + 0.04 * sin(t * 2.8)) : 0.03;
                    if (isHit) {
                        float phase = fract(t * 0.55);
                        float waveR = mix(0.14, 0.72, phase);
                        float d0 = acx + acy;
                        shock = (1.0 - smoothstep(0.014, 0.055, abs(d0 - waveR))) * (1.0 - phase) * 0.72;
                    }

                    float lineMask = max(max(cornerLock, ticks * 0.88), reticle * (isHit ? 0.92 : 0.76));
                    float glowMask = max(max(cornerHalo, reticleGlow), max(shock, veil));
                    float alpha = clamp(max(lineMask * 0.92, glowMask), 0.0, 0.94);

                    vec3 rgb = mix(coreCol, vec3(1.0), clamp(lineMask * 0.34 + shock * 0.45, 0.0, 0.68));
                    return nucFinalize(rgb, alpha);
                }

                vec3 nucWavefrontColor(float v) {
                    vec3 c0 = vec3(0.95, 0.42, 0.10);
                    vec3 c1 = vec3(1.00, 0.76, 0.18);
                    vec3 c2 = vec3(0.18, 0.52, 1.00);
                    vec3 c3 = vec3(0.12, 0.96, 1.00);
                    vec3 c4 = vec3(0.94, 1.00, 1.00);
                    if (v < 0.25) return mix(c0, c1, v / 0.25);
                    if (v < 0.55) return mix(c1, c2, (v - 0.25) / 0.30);
                    if (v < 0.85) return mix(c2, c3, (v - 0.55) / 0.30);
                    return mix(c3, c4, (v - 0.85) / 0.15);
                }

                vec3 nucHeatmapColor(float v) {
                    vec3 c0 = vec3(0.12, 0.38, 1.00);
                    vec3 c1 = vec3(0.14, 0.92, 0.48);
                    vec3 c2 = vec3(1.00, 0.90, 0.14);
                    vec3 c3 = vec3(1.00, 0.16, 0.18);
                    if (v < 0.33) return mix(c0, c1, v / 0.33);
                    if (v < 0.66) return mix(c1, c2, (v - 0.33) / 0.33);
                    return mix(c2, c3, (v - 0.66) / 0.34);
                }

                vec4 nucShadeVoxel(int packed, vec2 uv, vec2 uvFw) {
                    int mode = (packed >> 8) & 255;
                    float lvl = clamp(float(packed & 255) / 255.0, 0.0, 1.0);
                    if (lvl < 0.01) {
                        discard;
                    }
                    vec2 edge = min(uv, 1.0 - uv);
                    float minE = min(edge.x, edge.y);
                    float maxE = max(edge.x, edge.y);
                    float fw = clamp((edge.x < edge.y) ? uvFw.x : uvFw.y, 0.006, 0.03);
                    float t = GameTime * 1200.0;

                    float edgeW = max(0.036 + 0.032 * lvl, fw * 1.15);
                    float border = 1.0 - smoothstep(edgeW - fw, edgeW + fw, minE);
                    float bracket = (1.0 - smoothstep(0.052, 0.090 + 0.025 * lvl, minE)) * step(maxE, 0.32);

                    float scan = 0.5 + 0.5 * sin(((mode == 0) ? (uv.x + uv.y) : (uv.x - uv.y)) * 18.0 - t * (mode == 0 ? 1.8 : 0.7));
                    float glassFill = (0.12 + 0.24 * lvl + 0.12 * scan * lvl) * smoothstep(0.10, 0.90, lvl);

                    vec2 c = abs(uv - 0.5);
                    float core = (1.0 - smoothstep(0.05, 0.15, c.x + c.y)) * smoothstep(0.68, 0.96, lvl) * 0.60;

                    float alpha = clamp(max(max(border * 0.88, bracket * 0.94), max(glassFill, core)), 0.0, 0.92);
                    vec3 baseRgb = (mode == 0) ? nucWavefrontColor(lvl) : nucHeatmapColor(lvl);
                    float hotWhite = clamp(bracket * 0.24 + core * 0.45 + smoothstep(0.82, 1.0, lvl) * 0.26, 0.0, 0.65);
                    vec3 rgb = mix(baseRgb, vec3(1.0), hotWhite) * (0.72 + 0.28 * lvl);
                    return nucFinalize(rgb, alpha);
                }

                // Reconstruct exact 32-bit float face UVs [0..1]x[0..1] directly from atlas texCoord0 +
                // mip-0 UV-index sprite — 100% immune to Sodium/ImmediatelyFast gl_VertexIndex shifts!
                // Screen-space derivatives uvFw are computed purely from linear texCoord0 (zero texel-seam spikes).
                vec2 nucExactFaceUv(out vec2 uvFw) {
                    vec2 atlasSize = vec2(textureSize(Sampler0, 0));
                    vec2 atlasPx = texCoord0 * atlasSize;
                    uvFw = fwidth(atlasPx) / 15.996;
                    vec2 cell = floor(atlasPx);
                    vec2 sub = atlasPx - cell;
                    ivec2 pxCoord = clamp(ivec2(cell), ivec2(0), ivec2(atlasSize) - ivec2(1));
                    vec2 localCell = round(texelFetch(Sampler0, pxCoord, 0).rg * 15.0);
                    vec2 rawPx = localCell + sub;
                    return clamp((rawPx - 0.002) / 15.996, vec2(0.0), vec2(1.0));
                }

                vec4 nucShadeField() {
                    // Eliminate 100% of double-sided coplanar Z-fighting (works whether GL_CULL_FACE is on or off!)
                    if (!gl_FrontFacing) {
                        discard;
                    }

                    int style = int(nucInfo.x + 0.5);
                    int state = int(nucInfo.y + 0.5);
                    vec2 uvFw;
                    vec2 uv = nucExactFaceUv(uvFw);
                    if (style == 10) return nucShadeScope(state, uv);
                    if (style == 9)  return nucShadePin(state, uv, uvFw);
                    if (style == 8)  return nucShadeVoxel(state, uv, uvFw);

                    // Exact CPU-supplied physical block dimensions (ZERO dFdx/dFdy determinant jitter!)
                    vec2 faceBlocks = max(nucMeta.xy, vec2(1.0));
                    float boost = clamp(nucMeta.z, 0.0, 1.0);

                    // Exact smooth vertex-normal Fresnel (zero 2x2 quad derivative noise!)
                    float nLen = length(nucViewNormal);
                    float vLen = length(nucViewPos);
                    float ndotv = (nLen > 1e-6 && vLen > 1e-6)
                            ? abs(dot(nucViewNormal / nLen, -nucViewPos / vLen))
                            : 0.7;
                    float fresnel = pow(clamp(1.0 - ndotv, 0.0, 1.0), 2.2);

                    vec2 bPos = uv * faceBlocks;
                    vec2 bEdge = min(bPos, faceBlocks - bPos);
                    float minEdge = min(bEdge.x, bEdge.y);
                    float maxEdge = max(bEdge.x, bEdge.y);
                    float cornerDist = length(bEdge);
                    float minFaceDim = min(faceBlocks.x, faceBlocks.y);

                    // Smooth, purely linear screen-space pixel width (zero texelFetch discontinuity or diagonal kink!)
                    vec2 blockFw = uvFw * faceBlocks;
                    float fw = clamp(min(blockFw.x, blockFw.y), 0.004, 0.032);
                    float edgeFw = clamp((bEdge.x < bEdge.y) ? blockFw.x : blockFw.y, 0.004, 0.038);

                    float t = GameTime * 1200.0;

                    // Semantic simulation state palette
                    vec3 primary = vec3(1.00, 0.68, 0.16); // 0 Live (warm amber)
                    vec3 accent  = vec3(1.00, 0.93, 0.60);
                    float flowSpeed = 1.6;
                    if (state == 1) {                      // 1 Fast (electric violet -> cyan)
                        primary = vec3(0.72, 0.34, 1.00);
                        accent  = vec3(0.28, 0.90, 1.00);
                        flowSpeed = 2.8;
                    } else if (state == 2) {               // 2 Turbo JIT (crisp cyan -> white-ice)
                        primary = vec3(0.14, 0.92, 1.00);
                        accent  = vec3(0.80, 0.99, 1.00);
                        flowSpeed = 4.2;
                    } else if (state == 3) {               // 3 Warping (luminous emerald)
                        primary = vec3(0.14, 1.00, 0.62);
                        accent  = vec3(0.76, 1.00, 0.92);
                        flowSpeed = 8.5;
                    } else if (state == 4) {               // 4 Paused (crimson-coral, stationary)
                        primary = vec3(1.00, 0.28, 0.36);
                        accent  = vec3(1.00, 0.68, 0.72);
                        flowSpeed = 0.0;
                    } else if (state == 5) {               // 5 Slow-Mo (tranquil glacial blue)
                        primary = vec3(0.28, 0.82, 1.00);
                        accent  = vec3(0.78, 0.97, 1.00);
                        flowSpeed = 0.55;
                    } else if (state == 6) {               // 6 Breakpoint Hit (amber <-> coral alert)
                        float alt = 0.5 + 0.5 * sin(t * 2.4);
                        primary = mix(vec3(1.00, 0.74, 0.16), vec3(1.00, 0.32, 0.26), alt);
                        accent  = vec3(1.00, 0.96, 0.74);
                        flowSpeed = 0.0;
                    }

                    // 1. Sleek, uniform hairline wireframe core + soft translucent bloom halo
                    float coreW = max(0.026 + boost * 0.012, edgeFw * 0.95);
                    float coreLine = 1.0 - smoothstep(coreW - edgeFw * 0.55, coreW + edgeFw * 0.55, minEdge);
                    float edgeHalo = exp(-minEdge / max(0.11 + boost * 0.05, edgeFw * 2.4)) * (0.22 + boost * 0.14);

                    // 2. Harmonious corner L-brackets (smoothly proportioned so 1-block-tall regions never pinch!)
                    float bracketLen = min(1.25, minFaceDim * 0.34);
                    float brkExtra = smoothstep(1.5, 4.0, minFaceDim) * 0.022;
                    float brkW = max(0.036 + brkExtra + boost * 0.014, edgeFw * 1.15);
                    float bracket = (1.0 - smoothstep(brkW - edgeFw * 0.55, brkW + edgeFw * 0.55, minEdge))
                                  * (1.0 - smoothstep(bracketLen - edgeFw, bracketLen + edgeFw, maxEdge));
                    if (state == 4 || state == 6) {
                        float hatch = 0.68 + 0.32 * step(0.45, fract((bPos.x + bPos.y) * 3.5));
                        bracket *= hatch;
                    }
                    // Crisp glowing specular nodes right at the 8 corners of the box
                    float cornerNode = 1.0 - smoothstep(0.045, 0.095 + edgeFw, cornerDist);
                    float cornerVeil = (1.0 - smoothstep(0.12, min(1.1, bracketLen * 1.05), cornerDist))
                                     * (0.08 + 0.12 * fresnel + boost * 0.12);

                    // 3. Precision 4-block architectural ruler ticks (only on edges >= 4 blocks long!)
                    float edgeCoord = (bEdge.x < bEdge.y) ? bPos.y : bPos.x;
                    float edgeLen = (bEdge.x < bEdge.y) ? faceBlocks.y : faceBlocks.x;
                    float tickDist = abs(fract(edgeCoord * 0.25 + 0.5) - 0.5) * 4.0;
                    float rulerTick = step(4.0, edgeLen)
                                    * (1.0 - smoothstep(0.020, 0.020 + fw * 1.2, tickDist))
                                    * (1.0 - smoothstep(0.13, 0.19, minEdge))
                                    * step(bracketLen, maxEdge) * 0.46;

                    // 4. Dual traveling energy packets gliding smoothly along all 12 wireframe edges
                    float perimeterCoord = bPos.x + bPos.y;
                    float p1 = fract(perimeterCoord * 0.085 - t * flowSpeed * 0.075);
                    float p2 = fract(perimeterCoord * 0.085 + t * flowSpeed * 0.055 + 0.5);
                    float packet1 = smoothstep(0.84, 0.985, p1) * (1.0 - smoothstep(0.985, 1.0, p1));
                    float packet2 = smoothstep(0.88, 0.99, p2) * (1.0 - smoothstep(0.99, 1.0, p2)) * 0.65;
                    float edgePacket = (flowSpeed > 0.01 ? max(packet1, packet2) : 0.0)
                                     * max(coreLine, edgeHalo * 2.0);

                    // 5. Style composition
                    float alpha = 0.0;
                    float accentMix = 0.0;

                    if (style == 1) {
                        // Field: full holographic containment showcase — Fresnel hex membrane + sleek frame
                        float hexEdge = 1.0 - smoothstep(0.018, 0.048 + fw * 0.6, nucHexGrid(bPos * 1.15));
                        float cornerHex = (1.0 - smoothstep(0.4, 2.5, cornerDist)) * 0.28;
                        float fresnelHex = hexEdge * (0.04 + 0.36 * fresnel + cornerHex);
                        float glassMembrane = 0.015 + 0.12 * fresnel;
                        float scanP = fract(bPos.y * 0.08 - t * max(0.3, flowSpeed) * 0.04);
                        float scanBand = smoothstep(0.92, 0.985, scanP) * (1.0 - smoothstep(0.985, 1.0, scanP))
                                       * (0.08 + 0.24 * fresnel);

                        float frameA = max(max(coreLine * 0.88, bracket * 0.95), max(edgeHalo, max(rulerTick, cornerNode)));
                        alpha = max(frameA, max(fresnelHex + glassMembrane, scanBand));
                        accentMix = clamp(bracket * 0.35 + cornerNode * 0.75 + edgePacket * 0.85 + scanBand * 1.5, 0.0, 1.0);
                    } else if (style == 2) {
                        // Frame (default): razor-clean CAD containment cage — crystal-clear interior
                        float frameA = max(max(coreLine * 0.84, bracket * 0.94),
                                           max(max(edgeHalo, rulerTick), max(cornerVeil, cornerNode)));
                        alpha = max(frameA, edgePacket * 0.92);
                        accentMix = clamp(bracket * 0.32 + cornerNode * 0.70 + edgePacket * 0.88 + boost * 0.40, 0.0, 1.0);
                    } else if (style == 3) {
                        // Grid: crisp anti-aliased translucent 1-block & 4-block blueprint grid
                        vec2 g1 = abs(fract(bPos + 0.5) - 0.5);
                        float g1Dist = min(g1.x, g1.y);
                        float fine = (1.0 - smoothstep(0.012, 0.012 + fw * 1.2, g1Dist)) * (0.14 + 0.12 * fresnel);
                        vec2 g4 = abs(fract(bPos * 0.25 + 0.5) - 0.5) * 4.0;
                        float g4Dist = min(g4.x, g4.y);
                        float major = (1.0 - smoothstep(0.020, 0.020 + fw * 1.3, g4Dist)) * (0.34 + 0.18 * fresnel);
                        float frameA = max(max(coreLine * 0.86, bracket * 0.94), max(edgeHalo, cornerNode));
                        alpha = max(frameA, max(fine, major));
                        accentMix = clamp(bracket * 0.35 + cornerNode * 0.65 + major * 0.42 + edgePacket * 0.80, 0.0, 1.0);
                    } else if (style == 4) {
                        // Corners: ultra-minimal chamfered L-brackets + subtle corner glow only
                        alpha = max(max(bracket * 0.92, cornerNode), cornerVeil * 0.85);
                        accentMix = clamp(0.30 + cornerNode * 0.70 + edgePacket * 0.80 + boost * 0.40, 0.0, 1.0);
                    } else if (style == 5 || style == 6) {
                        // Wavefront / Heatmap outer cage: subtle frame so interior glowing voxels stand out
                        alpha = max(max(coreLine * 0.48, bracket * 0.78), edgeHalo * 0.45);
                        accentMix = bracket * 0.30;
                    } else {
                        // Activity sub-box (style 7): smooth animated dashed outline
                        float dash = smoothstep(0.35, 0.50, fract((bPos.x + bPos.y) * 0.55 - t * 0.28));
                        float thinEdge = coreLine * dash * 0.78;
                        alpha = max(bracket * 0.80, max(thinEdge, edgeHalo * 0.45));
                        accentMix = 0.45;
                    }

                    float breath = (flowSpeed > 0.01)
                            ? (0.94 + 0.06 * sin(t * max(0.4, flowSpeed * 0.45) + perimeterCoord * 0.18))
                            : 1.0;
                    vec3 hotAccent = mix(accent, vec3(1.0), clamp(cornerNode * 0.55 + edgePacket * 0.50 + boost * 0.45, 0.0, 0.85));
                    vec3 rgb = mix(primary, hotAccent, accentMix) * breath;
                    return nucFinalize(rgb, alpha);
                }

                void main() {
                """;
        String out = base
                .replace("void main() {", header)
                .replace(
                        "color *= vertexColor * ColorModulator;",
                        "color *= vertexColor * ColorModulator;\n    if (nucInfo.x > 0.5) { color = nucShadeField(); }"
                );
        if (!out.contains("nucShadeField()")) {
            throw new IllegalStateException("Failed to patch item.fsh for Nucleation shader");
        }
        return out;
    }

    /** MC 1.21.4–1.21.11 compatibility vertex shader (Spigot/Paper 1.21 overlay). */
    public static String buildMc121EntityVsh() {
        return """
                #version 150
                #moj_import <minecraft:light.glsl>
                #moj_import <minecraft:fog.glsl>
                #moj_import <minecraft:dynamictransforms.glsl>
                #moj_import <minecraft:projection.glsl>

                in vec3 Position;
                in vec4 Color;
                in vec2 UV0;
                in ivec2 UV1;
                in ivec2 UV2;
                in vec3 Normal;

                uniform sampler2D Sampler1;
                uniform sampler2D Sampler2;

                out float vertexDistance;
                out vec4 vertexColor;
                out vec4 lightMapColor;
                out vec4 overlayColor;
                out vec2 texCoord0;
                flat out vec4 nucInfo;
                flat out vec3 nucMeta;

                float nucDecodeSpan6(int code) {
                    if (code < 32) return float(code + 1);
                    if (code < 48) return float(34 + (code - 32) * 2);
                    if (code < 56) return float(72 + (code - 48) * 8);
                    return float(160 + (code - 56) * 32);
                }

                void main() {
                    nucInfo = vec4(0.0);
                    nucMeta = vec3(8.0, 8.0, 0.0);
                    if (UV2.x == 240 && UV2.y == 208) {
                        ivec3 bytes = ivec3(round(Color.rgb * 255.0));
                        if (bytes.r == 0xf7) {
                            nucInfo = vec4(10.0, float((bytes.g << 8) | bytes.b), 0.0, 0.0);
                        } else if (bytes.r == 0xf6) {
                            nucInfo = vec4(9.0, float((bytes.g << 8) | bytes.b), 0.0, 0.0);
                        } else if (bytes.r == 0xf5) {
                            nucInfo = vec4(8.0, float((bytes.g << 8) | bytes.b), 0.0, 0.0);
                        } else {
                            int tag = (bytes.r << 16) | (bytes.g << 8) | bytes.b;
                            if ((tag & 0xf00000) == 0xe00000) {
                                nucInfo = vec4(float((tag >> 17) & 7), float((tag >> 14) & 7), 0.0, 0.0);
                                nucMeta = vec3(nucDecodeSpan6((tag >> 6) & 63), nucDecodeSpan6(tag & 63), float((tag >> 12) & 3) / 3.0);
                            } else if ((tag & 0xff8000) == 0xf88000) {
                                nucInfo = vec4(float((tag >> 11) & 7), float((tag >> 7) & 7), 0.0, 0.0);
                                nucMeta = vec3(12.0, 12.0, float((tag >> 3) & 15) / 15.0);
                            }
                        }
                    }
                    gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0);
                    vertexDistance = fog_distance(Position, FogShape);
                    vertexColor = minecraft_mix_light(Light0_Direction, Light1_Direction, Normal,
                            nucInfo.x > 0.5 ? vec4(1.0) : Color);
                    lightMapColor = texelFetch(Sampler2, UV2 / 16, 0);
                    overlayColor = texelFetch(Sampler1, UV1, 0);
                    texCoord0 = UV0;
                }
                """;
    }

    /** MC 1.21.4–1.21.11 compatibility fragment shader (Spigot/Paper 1.21 overlay). */
    public static String buildMc121EntityFsh() {
        return """
                #version 150
                #moj_import <minecraft:fog.glsl>
                #moj_import <minecraft:dynamictransforms.glsl>
                #moj_import <minecraft:globals.glsl>

                uniform sampler2D Sampler0;

                in float vertexDistance;
                in vec4 vertexColor;
                in vec4 lightMapColor;
                in vec4 overlayColor;
                in vec2 texCoord0;
                flat in vec4 nucInfo;
                flat in vec3 nucMeta;

                out vec4 fragColor;

                vec3 nucChannelColor(int cid) {
                    int idx = cid & 15;
                    if (idx == 0)  return vec3(0.15, 0.92, 1.00);
                    if (idx == 1)  return vec3(1.00, 0.30, 0.82);
                    if (idx == 2)  return vec3(0.32, 1.00, 0.45);
                    if (idx == 3)  return vec3(1.00, 0.72, 0.16);
                    if (idx == 4)  return vec3(1.00, 0.38, 0.34);
                    if (idx == 5)  return vec3(0.42, 0.68, 1.00);
                    if (idx == 6)  return vec3(0.76, 0.42, 1.00);
                    if (idx == 7)  return vec3(0.24, 1.00, 0.78);
                    if (idx == 8)  return vec3(1.00, 0.92, 0.32);
                    if (idx == 9)  return vec3(1.00, 0.48, 0.66);
                    if (idx == 10) return vec3(0.16, 0.78, 0.76);
                    if (idx == 11) return vec3(0.54, 0.56, 1.00);
                    if (idx == 12) return vec3(1.00, 0.62, 0.42);
                    if (idx == 13) return vec3(0.76, 1.00, 0.28);
                    if (idx == 14) return vec3(0.86, 0.68, 1.00);
                    return vec3(0.95, 0.97, 1.00);
                }

                vec4 nucShadePin(int packed, vec2 uv) {
                    int cid = (packed >> 8) & 15;
                    int pinState = (packed >> 4) & 3;
                    int sig = packed & 15;
                    float sigNorm = float(sig) / 15.0;
                    float t = GameTime * 1200.0;
                    vec2 edge = min(uv, 1.0 - uv);
                    float minE = min(edge.x, edge.y);
                    float maxE = max(edge.x, edge.y);
                    if (pinState == 0) {
                        vec3 chCol = nucChannelColor(cid);
                        float bracket = (1.0 - smoothstep(0.04, 0.06, minE)) * step(maxE, 0.27);
                        float alpha = max(bracket * 0.92, (1.0 - smoothstep(0.015, 0.035, minE)) * 0.35);
                        if (alpha < 0.02) discard;
                        return vec4(mix(chCol * (0.55 + 0.45 * sigNorm), vec3(1.0), bracket * 0.28 * sigNorm), alpha);
                    }
                    bool isHit = (pinState == 2);
                    vec3 gold = vec3(1.00, 0.76, 0.16);
                    vec3 coral = vec3(1.00, 0.32, 0.24);
                    vec3 col = isHit ? mix(gold, coral, 0.5 + 0.5 * sin(t * 2.8)) : gold;
                    vec2 c = uv - 0.5;
                    float diam = abs(c.x) + abs(c.y);
                    float bracket = (1.0 - smoothstep(0.045, 0.065, minE)) * step(maxE, 0.28);
                    float reticle = 1.0 - smoothstep(0.012, 0.032, abs(diam - (isHit ? 0.29 : 0.25)));
                    float alpha = max(bracket * 0.94, reticle * 0.85);
                    if (alpha < 0.02) discard;
                    return vec4(mix(col, vec3(1.0), 0.30), alpha);
                }

                vec2 nucExactFaceUv(out vec2 uvFw) {
                    vec2 atlasSize = vec2(textureSize(Sampler0, 0));
                    vec2 atlasPx = texCoord0 * atlasSize;
                    uvFw = fwidth(atlasPx) / 15.996;
                    vec2 cell = floor(atlasPx);
                    vec2 sub = atlasPx - cell;
                    ivec2 pxCoord = clamp(ivec2(cell), ivec2(0), ivec2(atlasSize) - ivec2(1));
                    vec2 localCell = round(texelFetch(Sampler0, pxCoord, 0).rg * 15.0);
                    vec2 rawPx = localCell + sub;
                    return clamp((rawPx - 0.002) / 15.996, vec2(0.0), vec2(1.0));
                }

                vec4 nucShadeField() {
                    if (!gl_FrontFacing) discard;
                    int style = int(nucInfo.x + 0.5);
                    int state = int(nucInfo.y + 0.5);
                    vec2 uvFw;
                    vec2 uv = nucExactFaceUv(uvFw);
                    if (style == 9) return nucShadePin(state, uv);
                    vec2 faceBlocks = max(nucMeta.xy, vec2(1.0));
                    vec2 bPos = uv * faceBlocks;
                    vec2 bEdge = min(bPos, faceBlocks - bPos);
                    float minEdge = min(bEdge.x, bEdge.y);
                    float maxEdge = max(bEdge.x, bEdge.y);
                    vec2 blockFw = uvFw * faceBlocks;
                    float edgeFw = clamp((bEdge.x < bEdge.y) ? blockFw.x : blockFw.y, 0.005, 0.04);
                    float border = 1.0 - smoothstep(0.024 - edgeFw * 0.5, 0.028 + edgeFw * 0.5, minEdge);
                    float brkLen = min(1.2, min(faceBlocks.x, faceBlocks.y) * 0.34);
                    float bracket = (1.0 - smoothstep(0.036, 0.046 + edgeFw, minEdge)) * step(maxEdge, brkLen);
                    float alpha = (style == 4) ? bracket * 0.92 : max(border * 0.84, bracket * 0.94);
                    if (alpha < 0.02) discard;
                    vec3 primary = vec3(1.00, 0.68, 0.16);
                    if (state == 1) primary = vec3(0.72, 0.34, 1.00);
                    else if (state == 2) primary = vec3(0.14, 0.92, 1.00);
                    else if (state == 3) primary = vec3(0.14, 1.00, 0.62);
                    else if (state == 4) primary = vec3(1.00, 0.28, 0.36);
                    else if (state == 5) primary = vec3(0.28, 0.82, 1.00);
                    else if (state == 6) primary = vec3(1.00, 0.52, 0.22);
                    return vec4(primary, alpha);
                }

                void main() {
                    vec4 color = texture(Sampler0, texCoord0);
                    if (color.a < 0.1) discard;
                    color *= vertexColor * ColorModulator;
                    if (nucInfo.x > 0.5) {
                        color = nucShadeField();
                    } else {
                        color.rgb = mix(overlayColor.rgb, color.rgb, overlayColor.a);
                        color *= lightMapColor;
                    }
                    fragColor = linear_fog(color, vertexDistance, FogStart, FogEnd, FogColor);
                }
                """;
    }

    private static void writeInt(byte[] b, int off, int v) {
        b[off] = (byte) (v >>> 24);
        b[off + 1] = (byte) (v >>> 16);
        b[off + 2] = (byte) (v >>> 8);
        b[off + 3] = (byte) v;
    }

    private static void writePngChunk(ByteArrayOutputStream out, String type, byte[] data) throws IOException {
        byte[] len = new byte[4];
        writeInt(len, 0, data.length);
        byte[] t = type.getBytes(StandardCharsets.US_ASCII);
        CRC32 crc = new CRC32();
        crc.update(t);
        crc.update(data);
        byte[] crcBytes = new byte[4];
        writeInt(crcBytes, 0, (int) crc.getValue());
        out.write(len);
        out.write(t);
        out.write(data);
        out.write(crcBytes);
    }
}
