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
 *       pipeline for linear-light ACES optical-bench shaders (machined graphite, coated
 *       thin-film glass, and recessed HDR filaments).</li>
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
    /** Demo inward encoding (demos 0..3): {@code 0xD00000 | (demoIdx<<18) | (state<<15) | (ix<<10) | (iy<<5) | iz}. */
    public static final int DEMO_MAGIC_PREFIX = 0xD00000;
    /** Demo outward encoding (demos 0..3): {@code 0xC00000 | (demoIdx<<18) | (state<<15) | (ix<<10) | (iy<<5) | iz}. */
    public static final int DEMO_OUTWARD_PREFIX = 0xC00000;
    /** Extended demo inward encoding (demos 4..7): {@code 0xB00000 | ((demoIdx-4)<<18) | (state<<15) | (ix<<10) | (iy<<5) | iz}. */
    public static final int DEMO_EXT_MAGIC_PREFIX = 0xB00000;
    /** Extended demo outward encoding (demos 4..7): {@code 0xA00000 | ((demoIdx-4)<<18) | (state<<15) | (ix<<10) | (iy<<5) | iz}. */
    public static final int DEMO_EXT_OUTWARD_PREFIX = 0xA00000;
    /** 32-entry table mirrored by NUC_SPANS in the vertex shader (1..20 exact!). */
    private static final int[] DEMO_SPANS = {
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
            17, 18, 19, 20, 22, 24, 28, 32, 40, 48, 64, 96, 128, 192, 256, 384};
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
    /** Tech demo set. Drawn on the inward faces only; see {@link NucleationDemoShaders}. */
    public static final int STYLE_OPTICS = 12;
    public static final int STYLE_PLASMA = 13;
    public static final int STYLE_CRYSTAL = 14;
    public static final int STYLE_SINGULARITY = 15;
    public static final int STYLE_MANDELBULB = 16;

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

    public static boolean isDemoStyle(int style) {
        return style >= STYLE_OPTICS && style <= STYLE_MANDELBULB;
    }

    private static int nearestDemoSpan(int blocks) {
        int best = 0;
        for (int i = 1; i < DEMO_SPANS.length; i++) {
            if (Math.abs(DEMO_SPANS[i] - blocks) < Math.abs(DEMO_SPANS[best] - blocks)) {
                best = i;
            }
        }
        return best;
    }

    /** Encode a demo volume face tint with all three spans (5 bits each, 1..20 exact). */
    public static int encodeDemoColor(int prefix, int style, int state, int boost0to15, int spanX, int spanY, int spanZ) {
        int demo = Math.max(0, Math.min(7, style - STYLE_OPTICS)) & 3;
        int st = Math.max(0, Math.min(7, state));
        int ix = nearestDemoSpan(spanX);
        int iy = nearestDemoSpan(spanY);
        int iz = nearestDemoSpan(spanZ);
        return prefix | (demo << 18) | (st << 15) | (ix << 10) | (iy << 5) | iz;
    }

    /** Encode an inward demo volume tint (retained for API compatibility). */
    public static int encodeDemoColor(int style, int state, int boost0to15, int spanX, int spanY, int spanZ) {
        int prefix = (style - STYLE_OPTICS) >= 4 ? DEMO_EXT_MAGIC_PREFIX : DEMO_MAGIC_PREFIX;
        return encodeDemoColor(prefix, style, state, boost0to15, spanX, spanY, spanZ);
    }

    /** Build the 6-tint list (`outward [Y,Z,X]` + `inward [Y,Z,X]`) for a double-sided region box. */
    public static List<Integer> encodeBoxColors(int style, int state, int boost0to15, int spanX, int spanY, int spanZ) {
        if (isDemoStyle(style)) {
            // Outward front faces run the 3D raymarch when outside; inward far faces take over when inside.
            boolean ext = (style - STYLE_OPTICS) >= 4;
            int outPrefix = ext ? DEMO_EXT_OUTWARD_PREFIX : DEMO_OUTWARD_PREFIX;
            int inPrefix = ext ? DEMO_EXT_MAGIC_PREFIX : DEMO_MAGIC_PREFIX;
            int dOut = encodeDemoColor(outPrefix, style, state, boost0to15, spanX, spanY, spanZ);
            int dIn = encodeDemoColor(inPrefix, style, state, boost0to15, spanX, spanY, spanZ);
            return List.of(dOut, dOut, dOut, dIn, dIn, dIn);
        }
        int cY = encodeFaceColor(style, state, boost0to15, spanX, spanZ);
        int cZ = encodeFaceColor(style, state, boost0to15, spanX, spanY);
        int cX = encodeFaceColor(style, state, boost0to15, spanZ, spanY);
        return List.of(cY, cZ, cX, cY, cZ, cX);
    }

    /**
     * Build a 3-tint outward-only list for 1×1×1 3D raymarched markers (probe pins, breakpoint
     * gyroscopes, X-Ray wavefront/heatmap plasma orbs). Inward faces (`tintindex 3..5`) automatically
     * fall back to {@code 0xF40000} and are hardware-culled in the vertex shader so raymarching never
     * double-renders on the far interior wall.
     */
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

    /** As above, plus the game tick of a breakpoint hit (mod 64) in the unused bits 15..12 and 7..6. */
    public static int encodeProbePin(int colorId, int signal, int pinState, int hitTick) {
        int h = hitTick & 63;
        return encodeProbePin(colorId, signal, pinState) | ((h >> 2) << 12) | ((h & 3) << 6);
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
                      "faces": {"up": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 3}}
                    },
                    {
                      "from": [0, 16, 0], "to": [16, 16, 16], "shade": false,
                      "faces": {"down": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 3}}
                    },
                    {
                      "from": [0, 0, 0], "to": [16, 16, 0], "shade": false,
                      "faces": {"south": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 4}}
                    },
                    {
                      "from": [0, 0, 16], "to": [16, 16, 16], "shade": false,
                      "faces": {"north": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 4}}
                    },
                    {
                      "from": [0, 0, 0], "to": [0, 16, 16], "shade": false,
                      "faces": {"east": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 5}}
                    },
                    {
                      "from": [16, 0, 0], "to": [16, 16, 16], "shade": false,
                      "faces": {"west": {"uv": [0.002, 0.002, 15.998, 15.998], "texture": "#face", "tintindex": 5}}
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
                      {"type": "minecraft:custom_model_data", "index": 2, "default": -1},
                      {"type": "minecraft:custom_model_data", "index": 3, "default": 15990784},
                      {"type": "minecraft:custom_model_data", "index": 4, "default": 15990784},
                      {"type": "minecraft:custom_model_data", "index": 5, "default": 15990784}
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
                layout(location = 11) flat out vec3 nucObjNormal;
                layout(location = 12) out vec3 nucViewTangent;
                layout(location = 13) flat out vec3 nucDims;

                const int NUC_SPANS[32] = int[32](
                    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
                    17, 18, 19, 20, 22, 24, 28, 32, 40, 48, 64, 96, 128, 192, 256, 384);

                float nucDecodeSpan6(int code) {
                    if (code < 32) return float(code + 1);
                    if (code < 48) return float(34 + (code - 32) * 2);
                    if (code < 56) return float(72 + (code - 48) * 8);
                    return float(160 + (code - 56) * 32);
                }

                vec3 nucFaceTangentObj(vec3 n) {
                    vec3 an = abs(n);
                    // ItemDisplayRenderer rotates models 180 deg around Y (Axis.YP, PI), flipping +U on up/down to -X
                    if (an.y > 0.5) return vec3(-1.0, 0.0, 0.0);
                    if (an.z > 0.5) return vec3(n.z > 0.0 ? 1.0 : -1.0, 0.0, 0.0);
                    return vec3(0.0, 0.0, n.x > 0.0 ? -1.0 : 1.0);
                }

                void nucVertex() {
                    nucInfo = vec4(0.0);
                    nucMeta = vec3(8.0, 8.0, 0.0);
                    nucDims = vec3(1.0);
                    nucViewPos = (ModelViewMat * vec4(Position, 1.0)).xyz;
                    nucViewNormal = mat3(ModelViewMat) * Normal;
                    nucObjNormal = Normal;
                    nucViewTangent = mat3(ModelViewMat) * nucFaceTangentObj(Normal);
                    if (UV2.x != 240 || UV2.y != 208) return;
                    ivec3 bytes = ivec3(round(Color.rgb * 255.0));
                    if (bytes.r == 0xf4) {
                        // Inward-face cull marker for 1x1x1 3D raymarched cubes
                        nucInfo = vec4(11.0, 0.0, 0.0, 0.0);
                        return;
                    }
                    if (bytes.r == 0xf7) {
                        int packed = (bytes.g << 8) | bytes.b;
                        nucInfo = vec4(10.0, float(packed), 0.0, 0.0);
                        return;
                    }
                    if (bytes.r == 0xf6) {
                        int packed = (bytes.g << 8) | bytes.b;
                        // Both probes and 3D split-bezel breakpoints get projective Reverse-Z X-Ray so
                        // 3D beads/bezels inside solid redstone blocks are never occluded by the block itself!
                        nucInfo = vec4(9.0, float(packed), 1.0, 0.0);
                        return;
                    }
                    if (bytes.r == 0xf5) {
                        int packed = (bytes.g << 8) | bytes.b;
                        // Wavefront & heatmap 3D plasma orbs shine right through solid blocks (projective X-Ray!)
                        nucInfo = vec4(8.0, float(packed), 1.0, 0.0);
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
                    int hi = tag & 0xf00000;
                    if (hi == 0xd00000 || hi == 0xc00000 || hi == 0xb00000 || hi == 0xa00000) {
                        // Tech demo volume: all three spans on every face (1..20 exact); w=1.0 outward, 0.0 inward
                        nucDims = vec3(
                            float(NUC_SPANS[(tag >> 10) & 31]),
                            float(NUC_SPANS[(tag >> 5) & 31]),
                            float(NUC_SPANS[tag & 31])
                        );
                        vec3 an = abs(Normal);
                        vec2 face = (an.y > 0.5) ? nucDims.xz : ((an.z > 0.5) ? nucDims.xy : nucDims.zy);
                        float isOut = (hi == 0xc00000 || hi == 0xa00000) ? 1.0 : 0.0;
                        float demoBase = (hi == 0xa00000 || hi == 0xb00000) ? 16.0 : 12.0;
                        nucInfo = vec4(demoBase + float((tag >> 18) & 3), float((tag >> 15) & 7), 0.0, isOut);
                        nucMeta = vec3(face, 0.0);
                        return;
                    }
                    if ((tag & 0xff8000) != 0xf88000) return;
                    int style = (tag >> 11) & 7;
                    int state = (tag >> 7) & 7;
                    float boost = float((tag >> 3) & 15) / 15.0;
                    nucInfo = vec4(float(style), float(state), 0.0, 0.0);
                    nucMeta = vec3(12.0, 12.0, boost);
                }

                void nucAdjustClipPos() {
                    if (nucInfo.x > 10.5 && nucInfo.x < 11.5) {
                        // Cull inward faces of 1x1x1 raymarched cubes before rasterization
                        gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
                        return;
                    }
                    if (nucInfo.z > 0.5) {
                        // MC 26.3 uses Reverse-Z (CompareOp.GREATER_THAN_OR_EQUAL: near = 1.0, far = 0.0/-1.0).
                        // Projective-exact compression near the near plane passes through ALL solid blocks
                        // while preserving relative depth ordering and exact near-plane clipping!
                        #ifdef RENDERPEARL_DEPTH_IS_ZERO_TO_ONE
                        gl_Position.z = gl_Position.z * 0.02 + 0.975 * gl_Position.w;
                        #else
                        gl_Position.z = gl_Position.z * 0.02 + 0.96 * gl_Position.w;
                        #endif
                    }
                }

                void main() {
                """;
        String out = base
                .replace("void main() {", header)
                .replace(
                        "gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0);",
                        "nucVertex();\n    gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0);\n    nucAdjustClipPos();"
                )
                .replace(
                        "Normal, Color);",
                        "Normal, nucInfo.x > 0.5 ? vec4(1.0) : Color);"
                );
        if (!out.contains("nucAdjustClipPos();")) {
            throw new IllegalStateException("Failed to patch item.vsh for Nucleation shader");
        }
        return out;
    }

    public static String patchFragmentShader(String base) {
        String header = """
                #ifndef GLINT
                #include <minecraft:globals.glsl>
                #endif
                #ifndef OIT
                #include <minecraft:projection.glsl>
                #endif
                layout(location = 7) flat in vec4 nucInfo;
                layout(location = 8) flat in vec3 nucMeta;
                layout(location = 9) in vec3 nucViewPos;
                layout(location = 10) in vec3 nucViewNormal;
                layout(location = 11) flat in vec3 nucObjNormal;
                layout(location = 12) in vec3 nucViewTangent;
                layout(location = 13) flat in vec3 nucDims;

                // ---------------------------------------------------------------------
                // Coverage: every edge is box-filtered against its true pixel footprint
                // ---------------------------------------------------------------------

                // Coverage of a signed distance (negative inside) for pixel width fw
                float nucCov(float d, float fw) {
                    return clamp(0.5 - d / max(fw, 1e-5), 0.0, 1.0);
                }

                // Hairline: never thinner than one pixel, dims by its real coverage instead of crawling
                float nucHair(float d, float halfW, float fw) {
                    float w = max(halfW, 0.5 * fw);
                    return nucCov(d - w, fw) * (halfW / w);
                }

                // Dot with the same energy-conserving behaviour in two dimensions
                float nucDot(float d, float r, float fw) {
                    float w = max(r, 0.5 * fw);
                    float k = r / w;
                    return nucCov(d - w, fw) * k * k;
                }

                // Windowed inverse-square glow: exactly zero at d >= r, so interiors stay clear
                float nucHalo(float d, float r) {
                    float x = d / max(r, 1e-5);
                    float x2 = x * x;
                    float w = max(1.0 - x2, 0.0);
                    return w * w / (1.0 + 24.0 * x2);
                }

                // ---------------------------------------------------------------------
                // Colour: shade in linear light, leave through ACES
                // ---------------------------------------------------------------------

                vec3 nucToLinear(vec3 c) {
                    return pow(max(c, vec3(0.0)), vec3(2.2));
                }

                // ACES RRT+ODT fit (Stephen Hill), then display encoding. Hot emitters roll to white.
                vec3 nucFilm(vec3 x) {
                    const mat3 mIn = mat3(
                        0.59719, 0.07600, 0.02840,
                        0.35458, 0.90834, 0.13383,
                        0.04823, 0.01566, 0.83777);
                    const mat3 mOut = mat3(
                         1.60475, -0.10208, -0.00327,
                        -0.53108,  1.10813, -0.07276,
                        -0.07367, -0.00605,  1.07602);
                    vec3 v = mIn * max(x, vec3(0.0));
                    vec3 a = v * (v + 0.0245786) - 0.000090537;
                    vec3 b = v * (0.983729 * v + 0.4329510) + 0.238081;
                    return pow(clamp(mOut * (a / b), 0.0, 1.0), vec3(1.0 / 2.2));
                }

                float nucSchlick(float c, float f0) {
                    float m = clamp(1.0 - c, 0.0, 1.0);
                    float m2 = m * m;
                    return f0 + (1.0 - f0) * m2 * m2 * m;
                }

                // Two-beam thin-film interference (n = 1.45) with half-wave loss; mean value 0.5
                vec3 nucThinFilm(float cosI, float nm) {
                    float cosT = sqrt(1.0 - (1.0 - cosI * cosI) / 2.1025);
                    float opd = 2.9 * nm * cosT;
                    return 0.5 - 0.5 * cos(6.2831853 * opd / vec3(612.0, 549.0, 465.0));
                }

                // Analytic photo studio in world axes: overhead softbox, side strip, dim dome
                float nucStudio(vec3 d) {
                    float dome = 0.035 + 0.11 * smoothstep(-0.35, 0.95, d.y);
                    vec2 k = abs(d.xz / max(d.y, 0.08) - vec2(0.35, -0.25)) - vec2(0.95, 0.34);
                    float key = (1.0 - smoothstep(0.0, 0.45, max(k.x, k.y))) * smoothstep(0.06, 0.28, d.y);
                    float f = dot(d, vec3(-0.8, 0.0, 0.6));
                    vec2 m = vec2(dot(d, vec3(0.6, 0.0, 0.8)), d.y) / max(f, 0.08);
                    float strip = (1.0 - smoothstep(0.0, 0.14, abs(m.x) - 0.10))
                                * (1.0 - smoothstep(0.0, 0.35, abs(m.y - 0.15) - 0.90))
                                * smoothstep(0.08, 0.24, f);
                    return dome + 2.4 * key + 1.4 * strip;
                }

                // Studio reflection off a thin-film coated surface
                vec3 nucCoat(vec3 n, vec3 rd, float f0, float nm) {
                    float c = clamp(-dot(n, rd), 0.0, 1.0);
                    float fr = min(nucSchlick(c, f0), 0.5);
                    vec3 tint = mix(vec3(1.0), 1.7 * nucThinFilm(c, nm), 0.55);
                    return nucStudio(reflect(rd, n)) * fr * tint;
                }

                // ---------------------------------------------------------------------
                // Compositing: premultiplied body plus emission, resolved once
                // ---------------------------------------------------------------------

                // Place a layer in front. e is emitted or reflected light, already scaled by coverage.
                void nucOver(inout vec4 body, inout vec3 emit, vec3 col, float a, vec3 e) {
                    body = vec4(col * a + body.rgb * (1.0 - a), a + body.a * (1.0 - a));
                    emit = e + emit * (1.0 - a);
                }

                vec4 nucFinalize(vec3 rgb, float alpha) {
                    // MC 26.3's OIT_ITEM_SNIPPET defines ALPHA_CUTOUT=0.1 even on translucent OIT passes,
                    // so NEVER force alpha=1.0 or hard-cut at 0.22 under #ifdef ALPHA_CUTOUT!
                    if (alpha < 0.01) {
                        discard;
                    }
                    return vec4(rgb, clamp(alpha, 0.0, 0.96));
                }

                vec4 nucResolve(vec4 body, vec3 emit) {
                    vec3 b = nucFilm(body.rgb / max(body.a, 1e-4)) * body.a;
                    vec3 g = nucFilm(emit);
                    vec3 pm = b + g - b * g;
                    float a = max(body.a, max(pm.r, max(pm.g, pm.b)));
                    vec3 rgb = pm / max(a, 1e-4);
                    // Sub-LSB dither keeps the dark gradients free of banding
                    float ign = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
                    return nucFinalize(clamp(rgb + (ign - 0.5) / 255.0, 0.0, 1.0), a);
                }

                // ---------------------------------------------------------------------
                // Face basis and cube-space rays (world axes)
                // ---------------------------------------------------------------------

                void nucFaceBasis(out vec3 T, out vec3 B, out vec3 N) {
                    N = normalize(nucObjNormal);
                    vec3 an = abs(N);
                    // ItemDisplayRenderer rotates models 180 deg around Y, so +U on up/down faces is -X
                    T = (an.y > 0.5) ? vec3(-1.0, 0.0, 0.0)
                      : ((an.z > 0.5) ? vec3(N.z > 0.0 ? 1.0 : -1.0, 0.0, 0.0)
                                      : vec3(0.0, 0.0, N.x > 0.0 ? -1.0 : 1.0));
                    B = cross(T, N);
                }

                vec3 nucWorldRay(vec3 T, vec3 B, vec3 N) {
                    vec3 Nv = normalize(nucViewNormal);
                    vec3 Tv = normalize(nucViewTangent);
                    vec3 Bv = normalize(cross(Tv, Nv));
                    vec3 V = normalize(nucViewPos);
                    return normalize(T * dot(V, Tv) + B * dot(V, Bv) + N * dot(V, Nv));
                }

                // Seamless ray in [-0.5, 0.5]^3
                void nucCubeRay(vec2 uv, out vec3 ro, out vec3 rd) {
                    vec3 T, B, N;
                    nucFaceBasis(T, B, N);
                    ro = T * (uv.x - 0.5) + B * (uv.y - 0.5) + N * 0.5;
                    rd = nucWorldRay(T, B, N);
                }

                // ---------------------------------------------------------------------
                // SDFs and marching
                // ---------------------------------------------------------------------

                float nucSdRect(vec2 p, vec2 b, float r) {
                    vec2 q = abs(p) - b + vec2(r);
                    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
                }

                float nucSdRoundBox(vec3 p, float b, float r) {
                    vec3 q = abs(p) - vec3(b - r);
                    return min(max(q.x, max(q.y, q.z)), 0.0) + length(max(q, 0.0)) - r;
                }

                // Split machined bezel. ring = (radius, half thickness, half height, half gap).
                // x = distance to the graphite halves, y = distance to the luminous core between them.
                vec2 nucBezel(vec3 p, vec4 ring) {
                    float rad = length(p.xz);
                    float halves = nucSdRect(vec2(rad - ring.x, abs(p.y) - ring.w - ring.z), ring.yz, 0.006);
                    float slot = max(min(abs(p.x), abs(p.z)) - 0.012, ring.x + 0.4 * ring.y - rad);
                    halves = max(halves, -slot);
                    float core = nucSdRect(vec2(rad - ring.x, p.y), vec2(0.62 * ring.y, ring.w + 0.004), 0.002);
                    return vec2(halves, core);
                }

                vec3 nucBezelNormal(vec3 p, vec4 ring) {
                    const float e = 0.0015;
                    const vec2 k = vec2(1.0, -1.0);
                    return normalize(
                        k.xyy * nucBezel(p + k.xyy * e, ring).x +
                        k.yyx * nucBezel(p + k.yyx * e, ring).x +
                        k.yxy * nucBezel(p + k.yxy * e, ring).x +
                        k.xxx * nucBezel(p + k.xxx * e, ring).x);
                }

                // Bounded march: starts and ends on the enclosing sphere, skips rays that miss it.
                // Returns (coverage, ray distance); near misses give an antialiased silhouette.
                vec2 nucMarchBezel(vec3 ro, vec3 rd, vec4 ring, float pf) {
                    float bound = length(vec2(ring.x + ring.y, 2.0 * ring.z + ring.w)) + pf;
                    float b = dot(ro, rd);
                    float disc = bound * bound - dot(ro, ro) + b * b;
                    if (disc <= 0.0) return vec2(0.0, 10.0);
                    float h = sqrt(disc);
                    float s = max(-b - h, 0.0);
                    float sEnd = -b + h;
                    float best = 10.0;
                    float sBest = s;
                    for (int i = 0; i < 24; i++) {
                        vec2 m = nucBezel(ro + rd * s, ring);
                        float d = min(m.x, m.y);
                        if (d < best) {
                            best = d;
                            sBest = s;
                        }
                        if (d < 0.0012 || s > sEnd) break;
                        s += max(d, 0.004);
                    }
                    return vec2(clamp(1.0 - max(best - 0.0012, 0.0) / pf, 0.0, 1.0), sBest);
                }

                // World to ring frame: slow yaw, then a fixed tilt
                mat3 nucGimbal(float yaw, float tilt) {
                    float cy = cos(yaw), sy = sin(yaw);
                    float ct = cos(tilt), st = sin(tilt);
                    return mat3(1.0, 0.0, 0.0,  0.0, ct, st,  0.0, -st, ct)
                         * mat3(cy, 0.0, -sy,  0.0, 1.0, 0.0,  sy, 0.0, cy);
                }

                const vec3 NUC_GRAPHITE = vec3(0.028, 0.030, 0.034);
                const vec3 NUC_SMOKE = vec3(0.010, 0.012, 0.015);

                // Mitred L bracket in corner space: run/across are the larger/smaller edge distances
                float nucFitting(float run, float across, float len, float wid, float runFw, float acrossFw) {
                    return nucCov(across - wid, acrossFw) * nucCov(run + across - len, max(runFw, acrossFw));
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

                // Planck's law at the three display wavelengths, white at 6500 K, unit luminance
                vec3 nucBlackbody(float kelvin) {
                    const vec3 um = vec3(0.612, 0.549, 0.465);
                    vec3 b = vec3(1.0) / (pow(um, vec3(5.0)) * (exp(14387.77 / (um * kelvin)) - 1.0));
                    b *= vec3(1.1546, 1.0268, 0.9364);
                    return b / dot(b, vec3(0.2126, 0.7152, 0.0722));
                }

                // Six-blade aperture. x = distance to the opening (negative inside), y = distance to a blade seam, z = blade
                vec3 nucIris(vec2 p, float ra, float swirl) {
                    float c = cos(swirl), s = sin(swirl);
                    p = vec2(c * p.x - s * p.y, s * p.x + c * p.y);
                    vec2 n = vec2(1.0, 0.0);
                    float prev = dot(p, vec2(0.5, -0.8660254)) - ra;
                    vec3 res = vec3(-10.0, 10.0, 0.0);
                    for (int k = 0; k < 6; k++) {
                        float v = dot(p, n) - ra;
                        float u = dot(p, vec2(-n.y, n.x));
                        res.x = max(res.x, v);
                        if (u > 0.57735 * ra) res.y = min(res.y, abs(v));
                        if (v >= 0.0 && prev < 0.0) res.z = float(k);
                        prev = v;
                        n = vec2(0.5 * n.x - 0.8660254 * n.y, 0.8660254 * n.x + 0.5 * n.y);
                    }
                    return res;
                }

                // ---------------------------------------------------------------------
                // Probe (0), breakpoint armed (1), breakpoint hit (2)
                // ---------------------------------------------------------------------
                vec4 nucShadePin(int packed, vec2 uv, vec2 uvFw) {
                    int cid = (packed >> 8) & 15;
                    int pinState = (packed >> 4) & 3;
                    int sig = packed & 15;
                    float sigNorm = float(sig) / 15.0;
                    float t = GameTime * 1200.0;
                    bool isProbe = (pinState == 0);
                    bool isHit = (pinState == 2);

                    vec2 fw = clamp(uvFw, vec2(0.0005), vec2(0.5));
                    float pf = clamp(min(uvFw.x, uvFw.y), 0.0012, 0.08);
                    vec3 ro, rd;
                    nucCubeRay(uv, ro, rd);

                    // One lamp colour and one level drive every emitter on the object
                    vec3 lamp;
                    float level;
                    float lensR;
                    vec4 ring;
                    if (isProbe) {
                        vec3 ch = nucToLinear(nucChannelColor(cid));
                        lamp = mix(ch, vec3(dot(ch, vec3(0.2126, 0.7152, 0.0722))), 0.10);
                        level = (sig > 0) ? mix(0.55, 2.8, sigNorm * sigNorm) : 0.14;
                        lensR = 0.140;
                        ring = vec4(0.225, 0.014, 0.014, 0.0020);
                    } else if (isHit) {
                        lamp = vec3(1.00, 0.094, 0.008);
                        level = 3.8 + 1.0 * sin(t * 3.14159265);
                        lensR = 0.195;
                        ring = vec4(0.350, 0.030, 0.025, 0.038);
                    } else {
                        lamp = vec3(0.93, 0.27, 0.012);
                        level = 1.8;
                        lensR = 0.195;
                        ring = vec4(0.350, 0.030, 0.030, 0.0025);
                    }

                    // Glass lens: analytic sphere. Snell keeps the interior impact parameter at rho / n.
                    float b = dot(ro, rd);
                    float rho = sqrt(max(dot(ro, ro) - b * b, 0.0));
                    float lensS = -b - sqrt(max(lensR * lensR - rho * rho, 0.0));
                    vec3 lensN = normalize(ro + rd * lensS);
                    float inner = min(rho, lensR) / 1.5;
                    float chord = 2.0 * sqrt(max(lensR * lensR - inner * inner, 0.0));
                    float lensCov = nucCov(rho - lensR, pf);
                    float lensA = lensCov * (1.0 - exp(-(isProbe ? 9.0 : 13.0) * chord));

                    float pupilR = lensR * (isHit ? 0.40 : 0.32);
                    float pupil = isHit ? nucCov(inner - pupilR, pf)
                                        : nucHair(abs(inner - pupilR), 0.0035, pf);
                    float bead = isProbe ? nucDot(inner, 0.020, pf) : 0.0;
                    float lensFill = nucHalo(inner, lensR / 1.5) * (isHit ? 0.30 : 0.10);
                    vec3 lensE = lamp * level * (pupil + bead + lensFill)
                               + nucCoat(lensN, rd, 0.045, 330.0);
                    lensE *= lensCov;

                    // Bezel: marched in its own frame, one revolution of precession per 12 s
                    float yaw = isHit ? 0.6 : t * 0.52359878;
                    mat3 M = nucGimbal(yaw, isProbe ? 0.0 : 0.42);
                    vec3 rRo = M * ro;
                    vec3 rRd = M * rd;

                    // Breakpoint aperture: six blades in the ring plane, under the glass dome.
                    // On a hit it springs open at the hit tick and re-cocks every 3.2 s.
                    float irisCov = 0.0;
                    float irisS = 20.0;
                    vec3 irisE = vec3(0.0);
                    if (!isProbe) {
                        float stamp = float((((packed >> 12) & 15) << 2) | ((packed >> 6) & 3));
                        float age = mod(GameTime * 24000.0 - stamp, 64.0) / 20.0;
                        float dil = isHit ? (1.0 - exp(-8.0 * age) * cos(20.0 * age)) * (1.0 - smoothstep(2.90, 3.15, age)) : 0.0;
                        float ra = mix(0.050, 0.150, dil);
                        float swirl = 1.10 * dil;
                        float side = (rRo.y > 0.0) ? 1.0 : -1.0;
                        float py = (abs(rRd.y) < 1e-3) ? -side * 1e-3 : rRd.y;

                        // Blades outside the dome
                        irisS = -rRo.y / py;
                        vec2 ip = rRo.xz + rRd.xz * irisS;
                        vec3 iris = nucIris(ip, ra, swirl);
                        float ipR = length(ip);
                        float irisPf = pf / max(abs(rRd.y), 0.15);
                        irisCov = (irisS > 0.0) ? nucCov(ipR - 0.326, irisPf) * nucCov(-iris.x, irisPf) : 0.0;
                        float tone = iris.z * 1.04719755 - swirl;
                        vec3 bladeN = normalize(vec3(0.16 * cos(tone), side, 0.16 * sin(tone))) * M;
                        irisE = (nucCoat(bladeN, rd, 0.110, 270.0)
                               + lamp * level * (0.10 * nucHalo(max(iris.x, 0.0), 0.12) + 0.05 * nucHair(iris.y, 0.0016, irisPf))) * irisCov;

                        // Blades and lamp seen through the dome: each wavelength refracts to its own spot
                        vec3 sp = ro + rd * lensS;
                        vec3 seen = vec3(0.0);
                        vec3 spR = M * sp;
                        const vec3 domeIor = vec3(1.44, 1.50, 1.59);
                        for (int c = 0; c < 3; c++) {
                            vec3 q = M * refract(rd, lensN, 1.0 / domeIor[c]);
                            float qy = (abs(q.y) < 1e-3) ? -side * 1e-3 : q.y;
                            float qs = -spR.y / qy;
                            vec2 qp = spR.xz + q.xz * qs;
                            float inside = step(0.0, qs) * nucCov(length(qp) - lensR, pf);
                            vec3 ir = nucIris(qp, ra, swirl);
                            float open = nucCov(ir.x, pf);
                            float bore = 0.30 + 0.70 * nucHalo(length(qp), 2.2 * ra);
                            float blade = 0.05 * nucHalo(max(ir.x, 0.0), 0.09) + 0.04 * nucHair(ir.y, 0.0016, pf);
                            seen[c] = inside * mix(blade, bore, open);
                        }
                        lensA = lensCov * 0.93;
                        lensE = (lamp * level * seen * 1.35 + nucCoat(lensN, rd, 0.045, 330.0)) * lensCov;
                    }

                    vec2 mr = nucMarchBezel(rRo, rRd, ring, pf);
                    float ringCov = mr.x;
                    vec3 ringE = vec3(0.0);
                    if (ringCov > 0.001) {
                        vec3 hp = rRo + rRd * mr.y;
                        vec2 parts = nucBezel(hp, ring);
                        vec3 n = nucBezelNormal(hp, ring) * M;
                        float isCore = step(parts.y, parts.x);
                        // Light from the core grazes the facing edges of the graphite halves
                        float spill = nucHalo(max(abs(hp.y) - ring.w, 0.0), 0.030) * (isHit ? 0.16 : 0.05);
                        vec3 metal = nucCoat(n, rd, 0.090, 290.0) + lamp * level * spill;
                        ringE = mix(metal, lamp * level * 1.25, isCore) * ringCov;
                    }

                    vec4 body = vec4(0.0);
                    vec3 emit = vec3(0.0);
                    if (!isProbe) {
                        emit += lamp * level * nucHalo(rho, 0.46) * (isHit ? 0.050 : 0.018);
                    }
                    // Lens, bezel and blades, composited far to near
                    vec3 depth = vec3(lensS, mr.y, irisS);
                    for (int k = 0; k < 3; k++) {
                        float far = max(depth.x, max(depth.y, depth.z));
                        if (depth.z == far) {
                            nucOver(body, emit, NUC_GRAPHITE, 0.94 * irisCov, irisE);
                            depth.z = -100.0;
                        } else if (depth.y == far) {
                            nucOver(body, emit, NUC_GRAPHITE, 0.94 * ringCov, ringE);
                            depth.y = -100.0;
                        } else {
                            nucOver(body, emit, NUC_SMOKE, lensA, lensE);
                            depth.x = -100.0;
                        }
                    }

                    // Mitred corner brackets on the block surface, with a hairline inlay
                    vec2 e = 0.5 - abs(uv - 0.5);
                    bool alongX = e.y < e.x;
                    float across = alongX ? e.y : e.x;
                    float run = alongX ? e.x : e.y;
                    float acrossFw = alongX ? fw.y : fw.x;
                    float runFw = alongX ? fw.x : fw.y;
                    float clasp = nucFitting(run, across, 0.19, 0.030, runFw, acrossFw);
                    float inlay = nucHair(abs(across - 0.015), 0.0035, acrossFw) * nucCov(run - 0.150, runFw);
                    nucOver(body, emit, NUC_GRAPHITE, 0.84 * clasp, lamp * level * inlay * 0.45);

                    // Probe gauge: 15 countable ticks, every fifth one longer
                    if (isProbe) {
                        float idx = (0.80 - uv.y) * 25.0;
                        float idxFw = fw.y * 25.0;
                        float cell = floor(idx);
                        float inRange = step(0.0, idx) * step(idx, 14.999);
                        float tick = nucCov(abs(idx - cell - 0.5) - 0.27, idxFw);
                        tick = mix(tick, 0.54, smoothstep(0.5, 1.2, idxFw));
                        float major = step(3.5, mod(cell, 5.0));
                        float halfLen = mix(0.020, 0.034, major);
                        float bar = nucCov(abs(1.0 - uv.x - 0.050 - halfLen) - halfLen, fw.x);
                        float gauge = tick * bar * inRange;
                        float lit = step(cell + 0.5, float(sig));
                        nucOver(body, emit, NUC_GRAPHITE, gauge * 0.72, lamp * gauge * lit * 1.5);
                    }
                    return nucResolve(body, emit);
                }

                // ---------------------------------------------------------------------
                // Wavefront (0) and heatmap (1) voxels
                // ---------------------------------------------------------------------

                // Cooling ember: a true blackbody, 10500 K when just changed, 1400 K when old. Linear light.
                vec3 nucWavefrontColor(float v) {
                    return nucBlackbody(mix(1400.0, 10500.0, v * v));
                }

                // Luminance-ordered thermal ramp: indigo, crimson, orange, straw. Linear light.
                vec3 nucHeatmapColor(float v) {
                    vec3 c = mix(vec3(0.035, 0.012, 0.160), vec3(0.420, 0.020, 0.220), smoothstep(0.0, 0.36, v));
                    c = mix(c, vec3(1.000, 0.220, 0.020), smoothstep(0.30, 0.70, v));
                    return mix(c, vec3(1.000, 0.780, 0.320), smoothstep(0.68, 1.0, v));
                }

                vec4 nucShadeVoxel(int packed, vec2 uv, vec2 uvFw) {
                    int mode = (packed >> 8) & 255;
                    float lvl = clamp(float(packed & 255) / 255.0, 0.0, 1.0);
                    if (lvl < 0.01) {
                        discard;
                    }
                    float pf = clamp(min(uvFw.x, uvFw.y), 0.0012, 0.08);
                    vec3 ro, rd;
                    nucCubeRay(uv, ro, rd);
                    float b = dot(ro, rd);
                    float rho2 = max(dot(ro, ro) - b * b, 0.0);
                    float rho = sqrt(rho2);

                    vec4 body = vec4(0.0);
                    vec3 emit = vec3(0.0);

                    if (mode != 0) {
                        // Density (1 - r^2/R^2)^2 integrates along a ray to (16/15) R (h/R)^5: no marching, no edge
                        float x = sqrt(max(1.0 - rho2 / 0.2304, 0.0));
                        float x2 = x * x;
                        float k = x2 * x2 * x;
                        vec3 heat = nucHeatmapColor(lvl);
                        float a = 1.0 - exp(-k * mix(0.26, 0.78, lvl));
                        float kernel = nucDot(rho, 0.032, pf);
                        nucOver(body, emit, NUC_SMOKE, a,
                                heat * (k * mix(0.65, 2.60, lvl) + kernel * mix(0.75, 3.40, lvl)));
                        return nucResolve(body, emit);
                    }

                    // Wavefront: fixed-size optical glass prism with cooling incandescent ember inside
                    const float cellB = 0.280;
                    const float cellR = 0.075;
                    float bound = 0.435 + pf;
                    float disc = bound * bound - rho2;
                    if (disc <= 0.0) {
                        discard;
                    }
                    float s = max(-b - sqrt(disc), 0.0);
                    float sEnd = -b + sqrt(disc);
                    float best = 10.0;
                    float sBest = s;
                    for (int i = 0; i < 16; i++) {
                        float d = nucSdRoundBox(ro + rd * s, cellB, cellR);
                        if (d < best) {
                            best = d;
                            sBest = s;
                        }
                        if (d < 0.0012 || s > sEnd) break;
                        s += max(d, 0.006);
                    }
                    float cov = clamp(1.0 - max(best - 0.0012, 0.0) / pf, 0.0, 1.0);
                    vec3 hp = ro + rd * sBest;
                    vec3 n = normalize(sign(hp) * max(abs(hp) - vec3(cellB - cellR), 0.0) + vec3(1e-6));

                    // Beer-Lambert through the cell, using the slab exit distance
                    vec3 safeRd = mix(vec3(1e-4), rd, step(vec3(1e-4), abs(rd)));
                    vec3 tOut = (sign(safeRd) * cellB - ro) / safeRd;
                    float chord = max(min(tOut.x, min(tOut.y, tOut.z)) - sBest, 0.0);
                    float presence = smoothstep(0.0, 0.25, lvl);
                    float a = cov * presence * (0.24 + 0.62 * (1.0 - exp(-4.2 * chord)));

                    // Each wavelength refracts to its own ember, plus one internal reflection off the exit facet
                    const vec3 cellIor = vec3(1.48, 1.53, 1.61);
                    vec3 ember = vec3(0.0);
                    for (int c = 0; c < 3; c++) {
                        vec3 q = refract(rd, n, 1.0 / cellIor[c]);
                        vec3 sq = mix(vec3(1e-4), q, step(vec3(1e-4), abs(q)));
                        vec3 tq = (sign(sq) * cellB - hp) / sq;
                        float te = min(tq.x, min(tq.y, tq.z));
                        vec3 ex = hp + q * te;
                        vec3 back = q * (vec3(1.0) - 2.0 * step(tq, vec3(te)));
                        float b1 = dot(hp, q);
                        float b2 = dot(ex, back);
                        vec2 r2 = vec2(dot(hp, hp) - b1 * b1, dot(ex, ex) - b2 * b2);
                        vec2 x = sqrt(max(vec2(1.0) - r2 / vec2(0.026, 0.020), vec2(0.0)));
                        vec2 x2 = x * x;
                        ember[c] = dot(x2 * x2 * x, vec2(1.0, 0.22 * step(b2, 0.0)));
                    }
                    vec3 wave = nucWavefrontColor(lvl);
                    vec3 e = wave * (ember * mix(0.35, 2.60, lvl * lvl) + 0.05 * lvl)
                           + nucCoat(n, rd, 0.065, 310.0) * presence * 1.4;
                    nucOver(body, emit, NUC_SMOKE, a, e * cov);
                    return nucResolve(body, emit);
                }

                // Reconstruct exact 32-bit float face UVs [0..1]x[0..1] directly from atlas texCoord0 +
                // mip-0 UV-index sprite: immune to Sodium/ImmediatelyFast gl_VertexIndex shifts.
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

                // Lamp colour (linear, pre-exposed). Deep primaries on purpose: ACES lifts and desaturates them.
                // w is the pulse speed in blocks per second.
                // Speeds are chosen so the 12-block pulse train is seamless when GameTime wraps at 1200 s.
                vec4 nucStateLamp(int state, float t) {
                    if (state == 1) return vec4(0.360, 0.035, 1.150, 5.0);  // Fast: violet
                    if (state == 2) return vec4(0.180, 0.720, 0.900, 10.0); // Turbo JIT: ice
                    if (state == 3) return vec4(0.004, 0.620, 0.170, 22.0); // Warping: emerald
                    if (state == 4) return vec4(0.800, 0.035, 0.030, 0.0);  // Paused: red, still
                    if (state == 5) return vec4(0.012, 0.130, 1.100, 0.7);  // Slow-mo: cobalt
                    if (state == 6) return vec4(vec3(1.000, 0.094, 0.008) * (1.6 + 0.5 * sin(t * 3.14159265)), 0.0); // Hit
                    return vec4(0.950, 0.270, 0.012, 2.0);                         // Live: tungsten amber
                }

                // Project a world-block distance along the current camera ray through MC's ProjMat
                // into exact device depth (works identically under Vulkan Reverse-Z and OpenGL Forward-Z).
                float nucProjectDepth(float sBlocks) {
                    vec3 vp = nucViewPos * (max(sBlocks, 0.06) / max(length(nucViewPos), 1e-5));
                    vec4 clip = ProjMat * vec4(vp, 1.0);
                    float z = clip.z / max(clip.w, 1e-5);
                    #ifndef RENDERPEARL_DEPTH_IS_ZERO_TO_ONE
                    z = z * 0.5 + 0.5;
                    #endif
                    return clamp(z, 0.00001, 0.99999);
                }

                #ifdef OIT_TRANSMITTANCE
                void nucAddTransmittanceAtDepth(float transmittance, float deviceDepth) {
                    float coefficients[OIT_COEFF_COUNT];
                    for (int i = 0; i < OIT_COEFF_COUNT; i++) {
                        coefficients[i] = 0.0;
                    }
                    float absorbance = toAbsorbance(transmittance);
                    float originalDepth = normalizeDepth(deviceDepth);
                    float depth = originalDepth * float(OIT_NUMBER_OF_DEPTH_BINS - 1) / float(OIT_NUMBER_OF_DEPTH_BINS);
                    coefficients[0] = absorbance * (1.0 - depth);
                    int depthBinIndex = int(floor(originalDepth * float(OIT_NUMBER_OF_DEPTH_BINS - 1)));
                    int treeIndex = depthBinIndex + OIT_COEFF_COUNT;
                    for (int waveletLevel = 0; waveletLevel <= OIT_WAVELET_RANK; waveletLevel++) {
                        int power = OIT_WAVELET_RANK - waveletLevel;
                        int parentIndex = treeIndex >> 1;
                        float indexAtParentLevel = float(parentIndex & ((1 << power) - 1));
                        int isRightHalf = treeIndex & 1;
                        int waveletSign = 1 - (isRightHalf << 1);
                        float waveletWidth = exp2(-float(power));
                        float waveletHeightScale = exp2(float(power) * 0.5);
                        float depthOffsetRelativeToWavelet = depth - waveletWidth * indexAtParentLevel;
                        float distanceFromWaveletEdge = float(isRightHalf) * waveletWidth + float(waveletSign) * depthOffsetRelativeToWavelet;
                        coefficients[parentIndex] = distanceFromWaveletEdge * waveletHeightScale * absorbance;
                        treeIndex = parentIndex;
                    }
                    for (int attachmentIndex = 0; attachmentIndex < OIT_COEFF_ATTACHMENT_COUNT; attachmentIndex++) {
                        for (int i = 0; i < 4; i++) {
                            coeff[attachmentIndex][i] = coefficients[attachmentIndex * 4 + i];
                        }
                    }
                }
                #endif

                #ifdef OIT_ALPHA_ONLY
                void nucExecuteAlphaOnlyPhase(float deviceDepth, float alpha) {
                    #ifdef OIT_DEPTH_BOUNDS
                    if (alpha < 0.01) {
                        discard;
                    }
                    calculateDepthBounds(deviceDepth, alpha);
                    #elif defined(OIT_ADDITIVE)
                    discard;
                    #elif defined(OIT_TRANSMITTANCE)
                    nucAddTransmittanceAtDepth(1.0 - alpha, deviceDepth);
                    #endif
                }
                #endif

                #ifdef OIT_ACCUMULATE
                vec4 nucCalculateFinalColor(vec4 color, float deviceDepth) {
                    color.rgb = mix(overlayColor.rgb, color.rgb, overlayColor.a);
                    color *= lightMapColor;
                    #ifdef GLINT
                    vec4 glintColor = GlintAlpha * texture(GlintSampler, texCoordGlint);
                    color.rgb += glintColor.rgb * glintColor.rgb;
                    #endif
                    #ifdef OIT_ADDITIVE
                    float transmittance = 1.0;
                    float accumAlpha = 0.0;
                    #else
                    float transmittance = 1.0 - color.a;
                    float accumAlpha = color.a;
                    #endif
                    float sampledTransmittance = sampleTransmittance(ivec2(gl_FragCoord.xy), normalizeDepth(deviceDepth), transmittance);
                    color = vec4(color.rgb * color.a, accumAlpha) * sampledTransmittance;
                    vec4 fogColor = vec4(FogColor.rgb * color.a, FogColor.a);
                    return apply_fog(color, sphericalVertexDistance, cylindricalVertexDistance, FogEnvironmentalStart, FogEnvironmentalEnd, FogRenderDistanceStart, FogRenderDistanceEnd, fogColor);
                }
                #endif

                //NUC_DEMO_LIBRARY

                vec4 nucShadeField(out float outDepth) {
                    outDepth = gl_FragCoord.z;
                    // Eliminates double-sided coplanar Z-fighting whether GL_CULL_FACE is on or off
                    if (!gl_FrontFacing) {
                        discard;
                    }

                    int style = int(nucInfo.x + 0.5);
                    int state = int(nucInfo.y + 0.5);
                    bool isOutward = nucInfo.w > 0.5;
                    vec2 uvFw;
                    vec2 uv = nucExactFaceUv(uvFw);
                    if (style == 10) return nucShadeScope(state, uv);
                    if (style == 9)  return nucShadePin(state, uv, uvFw);
                    if (style == 8)  return nucShadeVoxel(state, uv, uvFw);

                    float t = GameTime * 1200.0;
                    vec2 size = max(nucMeta.xy, vec2(1.0));
                    float boost = clamp(nucMeta.z, 0.0, 1.0);
                    float dim = min(size.x, size.y);

                    vec3 T, B, N;
                    nucFaceBasis(T, B, N);
                    vec3 rd = nucWorldRay(T, B, N);
                    float cosV = clamp(abs(dot(rd, N)), 0.0, 1.0);

                    // Block-space position, distance to edges, and true per-axis pixel footprint
                    vec2 pos = uv * size;
                    vec2 e = min(pos, size - pos);
                    vec2 fw = clamp(uvFw * size, vec2(0.0005), vec2(2.0));
                    float fwMax = max(fw.x, fw.y);
                    // Same world-space origin on every face, so graduations and grids meet at the edges
                    vec2 g = vec2((T.x + T.y + T.z > 0.0) ? pos.x : size.x - pos.x,
                                  (B.x + B.y + B.z > 0.0) ? pos.y : size.y - pos.y);

                    bool alongX = e.y < e.x;
                    float across   = alongX ? e.y  : e.x;
                    float run      = alongX ? e.x  : e.y;
                    float along    = alongX ? g.x  : g.y;
                    float acrossFw = alongX ? fw.y : fw.x;
                    float alongFw  = alongX ? fw.x : fw.y;

                    // A pulse with a sharp head and long tail. Its speed is the simulation speed.
                    vec4 st = nucStateLamp(state, t);
                    vec3 lamp = st.rgb;
                    float ph = fract((t * st.w - along) / 12.0);
                    float pulse = (st.w > 0.0) ? exp(-9.0 * ph) * smoothstep(0.0, 0.03, ph) : 0.0;

                    vec4 body = vec4(0.0);
                    vec3 emit = vec3(0.0);

                    if (style == 7) {
                        // Activity: drafting dash centred on block boundaries, so corners always close
                        float fade = 0.30 + 0.70 * boost;
                        float dash = nucCov(abs(fract(along + 0.5) - 0.5) - 0.22, alongFw);
                        dash = mix(dash, 0.44, smoothstep(0.2, 0.5, alongFw));
                        float seat = nucCov(across - 0.034, acrossFw);
                        float ink = nucHair(abs(across - 0.017), 0.0055, acrossFw) * dash;
                        nucOver(body, emit, NUC_GRAPHITE, seat * dash * 0.55 * fade, lamp * ink * 1.3 * fade);
                        return nucResolve(body, emit);
                    }

                    // Outward front faces: demo sits behind front frame rails, so trace demo first.
                    // Inward far faces: singularity sits behind far frame, while optics/plasma/crystal sit in front.
                    float demoS = 1e5;
                    if (style >= 12 && (isOutward || style == 15)) {
                        nucDemo(style, uv, T, B, N, rd, isOutward, st, t, boost, body, emit, demoS);
                    }

                    // Per-style balance. The construction is shared.
                    bool cage = (style == 5 || style == 6);
                    float railA = cage ? 0.40 : 0.86;
                    float fitA  = cage ? 0.58 : 0.92;
                    float gain  = cage ? 0.22 : 1.0;
                    float edgeLen = alongX ? size.x : size.y;
                    float reach = min(1.20, edgeLen * 0.34);
                    float reachCut  = (style == 4) ? nucCov(run - reach, alongFw) : 1.0;
                    float reachFade = (style == 4) ? 1.0 - smoothstep(reach * 0.45, reach, run) : 1.0;

                    // Glass pane (Field only):
                    // - With OIT (improvedTransparency=true): continuous smoked thin-film optical glass on walls.
                    // - Without OIT (improvedTransparency=false / Sodium): ItemDisplay writes depth before
                    //   translucent terrain (redstone_dust has force_translucent=true in MC 26.3), so a solid
                    //   pane would clip redstone behind it. Instead, render a tight optical rim bevel + sleek
                    //   45-deg thin-film interference ribs so >95% of wall pixels discard and redstone stays
                    //   100% visible from every angle!
                    if (style == 1) {
                        bool isWall = abs(N.y) < 0.5;
                        float height = clamp(g.y / size.y, 0.0, 1.0);
                        float nm = mix(460.0, 240.0, height)
                                 + 22.0 * sin(g.x * 0.42 + 1.2 * sin(g.y * 0.30) + t * 0.20943951);
                        float fr = nucSchlick(cosV, 0.06);
                        vec3 film = mix(vec3(0.55), nucThinFilm(cosV, nm), 0.72) * 1.85;
                        float sweep = isWall
                                ? pow(max(0.5 + 0.5 * sin(g.y * 0.85 - t * max(0.35, st.w * 0.22)), 0.0), 8.0)
                                : 0.0;

                        #ifdef OIT
                        float rimSpan = isWall ? min(0.75, dim * 0.42) : min(0.22, dim * 0.22);
                        float rim = max(1.0 - across / max(rimSpan, 0.01), 0.0);
                        float angleMask = isWall ? (1.0 - smoothstep(0.68, 0.90, cosV)) : 0.0;
                        float tau = (0.045 * angleMask + 0.18 * rim * rim) / max(cosV, 0.18);
                        if (tau > 0.008) {
                            vec3 glassEmit = (nucStudio(reflect(rd, N)) * fr * film * 0.55
                                            + lamp * (0.14 * rim * rim + sweep * 0.22))
                                           * max(angleMask, rim * rim);
                            nucOver(body, emit, NUC_SMOKE, 1.0 - exp(-tau), glassEmit);
                        }
                        #else
                        // Non-OIT safe optical field: tight inner bevel + angled thin-film optical ribs
                        float rimSpan = isWall ? min(0.20, dim * 0.20) : min(0.14, dim * 0.14);
                        float rim = max(1.0 - across / max(rimSpan, 0.01), 0.0);
                        float bevelA = rim * rim * (isWall ? 0.24 : 0.14);

                        float ribMask = 0.0;
                        if (isWall) {
                            // 45-deg architectural optical ribs spaced every 1.0 block (96% open -> zero redstone clip!)
                            float diagCoord = (g.x + g.y) * 0.70710678;
                            float diagFw = max(fw.x, fw.y) * 0.70710678;
                            float dRib = abs(fract(diagCoord + 0.5) - 0.5);
                            float nearRib = 1.0 - smoothstep(0.22, 0.75, diagFw);
                            float angleFade = 0.35 + 0.65 * (1.0 - smoothstep(0.55, 0.92, cosV));
                            ribMask = nucHair(dRib, 0.014, diagFw) * nearRib * angleFade;
                        }
                        float fieldA = max(bevelA, ribMask * (0.34 + 0.28 * sweep));
                        if (fieldA > 0.012) {
                            vec3 ribCol = mix(film * (0.38 + 0.55 * fr), lamp * 1.4, 0.35 + 0.45 * sweep);
                            vec3 bevelCol = nucStudio(reflect(rd, N)) * fr * film * 0.45 + lamp * 0.22;
                            vec3 fieldEmit = mix(bevelCol * rim * rim, ribCol, clamp(ribMask * 1.4, 0.0, 1.0));
                            nucOver(body, emit, NUC_SMOKE, fieldA, fieldEmit * (0.45 + 0.85 * ribMask + 0.70 * sweep));
                        }
                        #endif
                    }

                    // Survey grid (Grid only): crisp block dots, 4-block blueprint hairlines & registration crosses
                    if (style == 3) {
                        vec2 g1 = abs(fract(g + 0.5) - 0.5);
                        vec2 g4 = abs(fract(g * 0.25 + 0.5) - 0.5) * 4.0;
                        float near1 = 1.0 - smoothstep(0.18, 0.55, fwMax);
                        float near4 = 1.0 - smoothstep(0.75, 2.20, fwMax);
                        float dots = nucDot(length(g1), 0.028, fwMax) * near1;
                        float lines = max(nucHair(g4.x, 0.011, fw.x), nucHair(g4.y, 0.011, fw.y)) * near4;
                        float marks = max(nucHair(g4.x, 0.015, fw.x) * nucCov(g4.y - 0.24, fw.y),
                                          nucHair(g4.y, 0.015, fw.y) * nucCov(g4.x - 0.24, fw.x)) * near4;
                        vec3 ink = mix(vec3(0.75, 0.85, 0.96), lamp, 0.38);
                        nucOver(body, emit, NUC_GRAPHITE, max(marks * 0.65, lines * 0.34),
                                ink * (dots * 0.55 + lines * 0.42 + marks * 0.95));
                    }

                    // Uniform physical mitred corner fitting (identical 0.30-block hardware across all 3 meeting faces!)
                    float fitL = min(0.30, edgeLen * 0.30);
                    float fit = nucFitting(run, across, fitL, 0.082, alongFw, acrossFw);

                    // Ruler graduations: one per block, longer every fourth (strictly outside corner fittings)
                    if (style <= 3) {
                        float a1 = abs(fract(along + 0.5) - 0.5);
                        float a4 = abs(fract(along * 0.25 + 0.5) - 0.5) * 4.0;
                        float minor = nucHair(a1, 0.0060, alongFw) * nucCov(across - 0.092, acrossFw)
                                    * (1.0 - smoothstep(0.15, 0.45, alongFw));
                        float major = nucHair(a4, 0.0075, alongFw) * nucCov(across - 0.150, acrossFw)
                                    * (1.0 - smoothstep(0.60, 1.80, alongFw));
                        float outsideFit = nucCov(fitL + 0.02 - run, alongFw);
                        float grad = max(minor * 0.45, major) * outsideFit;
                        nucOver(body, emit, NUC_GRAPHITE, grad * 0.50, vec3(0.62, 0.66, 0.72) * grad * 0.42);
                    }

                    // Graphite rail: chamfered on both sides, flat land carrying the filament channel
                    float rail = nucCov(across - 0.052, acrossFw) * reachCut;
                    float detail = clamp(1.0 - acrossFw / 0.030, 0.0, 1.0);
                    vec3 inward = alongX ? (pos.y < 0.5 * size.y ? B : -B) : (pos.x < 0.5 * size.x ? T : -T);
                    float cham = smoothstep(0.039, 0.045, across) - (1.0 - smoothstep(0.006, 0.012, across));
                    vec3 railN = normalize(N + inward * cham * detail * 0.75);
                    vec3 sheen = nucCoat(railN, rd, 0.070, 300.0);
                    nucOver(body, emit, NUC_GRAPHITE, rail * railA, sheen * rail * railA);

                    // Filament and its compact halo. Edits raise the lamp instead of adding another effect.
                    float drive = (1.25 + 3.40 * pulse + 1.20 * boost) * gain * reachFade * (1.0 - fit);
                    float dFil = abs(across - 0.026);
                    float filament = nucHair(dFil, 0.0065, acrossFw) * reachCut;
                    float halo = nucHalo(dFil, 0.17) * clamp(0.17 / acrossFw, 0.0, 1.0) * 0.040;
                    emit += lamp * drive * (filament + halo);

                    // Fitting on top, with a lit inner arris and a pilot lamp
                    float arris = nucHair(abs(across - 0.078), 0.0040, acrossFw) * nucCov(run + across - fitL, alongFw);
                    vec3 fitE = nucCoat(N, rd, 0.070, 300.0) + vec3(0.10, 0.105, 0.115) * arris;
                    nucOver(body, emit, NUC_GRAPHITE, fit * fitA, fitE * fit * fitA);
                    float dLed = length(e - vec2(0.041));
                    emit += lamp * (nucDot(dLed, 0.013, fwMax) * 2.4 + nucHalo(dLed, 0.12) * 0.05)
                          * (cage ? 0.40 : 1.0) * (1.0 + boost);

                    float frameCov = max(rail * railA, fit * fitA);
                    if (style >= 12 && style != 15 && !isOutward) {
                        nucDemo(style, uv, T, B, N, rd, isOutward, st, t, boost, body, emit, demoS);
                    }

                    if (style >= 12 && demoS < 1e4) {
                        if (isOutward) {
                            if (frameCov < 0.15) {
                                outDepth = nucProjectDepth(demoS);
                            }
                        } else if (demoS < length(nucViewPos) - 0.02 || frameCov < 0.15) {
                            outDepth = nucProjectDepth(demoS);
                        }
                    }

                    return nucResolve(body, emit);
                }

                void main() {
                """;
        // A method call, so javac cannot fold both sources into one constant past the 65535-byte limit
        header = header.replace("//NUC_DEMO_LIBRARY", NucleationDemoShaders.glsl());
        String out = base
                .replace("void main() {", header)
                .replace(
                        "color *= vertexColor * ColorModulator;",
                        "color *= vertexColor * ColorModulator;\n    float nucFragDepth = gl_FragCoord.z;\n    if (nucInfo.x > 0.5) { color = nucShadeField(nucFragDepth); }"
                )
                .replace(
                        "executeAlphaOnlyPhase(gl_FragCoord.z, color.a);",
                        "nucExecuteAlphaOnlyPhase(nucFragDepth, color.a);\n    gl_FragDepth = nucFragDepth;"
                )
                .replace(
                        "fragColor = calculateFinalColor(color);",
                        "#ifdef OIT_ACCUMULATE\n    fragColor = (nucInfo.x > 11.5) ? nucCalculateFinalColor(color, nucFragDepth) : calculateFinalColor(color);\n    #else\n    fragColor = calculateFinalColor(color);\n    #endif\n    gl_FragDepth = nucFragDepth;"
                );
        if (!out.contains("nucShadeField(nucFragDepth)") || !out.contains("gl_FragDepth = nucFragDepth;")) {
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
                        if (bytes.r == 0xf4) {
                            nucInfo = vec4(11.0, 0.0, 0.0, 0.0);
                        } else if ((bytes.r & 0xf0) == 0xd0 || (bytes.r & 0xf0) == 0xb0) {
                            nucInfo = vec4(11.0, 0.0, 0.0, 0.0); // 1.21 clients: cull inward demo faces
                        } else if ((bytes.r & 0xf0) == 0xc0 || (bytes.r & 0xf0) == 0xa0) {
                            int tag = (bytes.r << 16) | (bytes.g << 8) | bytes.b;
                            nucInfo = vec4(2.0, float((tag >> 15) & 7), 0.0, 0.0); // 1.21 clients: outward falls back to frame
                            nucMeta = vec3(12.0, 12.0, 0.0);
                        } else if (bytes.r == 0xf7) {
                            nucInfo = vec4(10.0, float((bytes.g << 8) | bytes.b), 0.0, 0.0);
                        } else if (bytes.r == 0xf6) {
                            int packed = (bytes.g << 8) | bytes.b;
                            float xray = (((packed >> 4) & 3) >= 1) ? 1.0 : 0.0;
                            nucInfo = vec4(9.0, float(packed), xray, 0.0);
                        } else if (bytes.r == 0xf5) {
                            nucInfo = vec4(8.0, float((bytes.g << 8) | bytes.b), 1.0, 0.0);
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
                    if (nucInfo.x > 10.5) {
                        gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
                    } else if (nucInfo.z > 0.5) {
                        gl_Position.z = gl_Position.z * 0.02 - 0.96 * gl_Position.w;
                    }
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

                float nucSdRoundedBox(vec2 p, vec2 b, float r) {
                    vec2 q = abs(p) - b + vec2(r);
                    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
                }

                vec4 nucShadePin(int packed, vec2 uv) {
                    int cid = (packed >> 8) & 15;
                    int pinState = (packed >> 4) & 3;
                    int sig = packed & 15;
                    float sigNorm = float(sig) / 15.0;
                    float t = GameTime * 1200.0;
                    vec2 c = uv - 0.5;
                    vec2 ac = abs(c);
                    float r = length(c);
                    float ang = (r > 1e-4) ? atan(c.y, c.x) : 0.0;
                    float dBox = abs(nucSdRoundedBox(c, vec2(0.455), 0.15));
                    float clasp = (1.0 - smoothstep(0.018, 0.036, dBox)) * smoothstep(0.14, 0.24, min(ac.x, ac.y));
                    if (pinState == 0) {
                        vec3 chCol = nucChannelColor(cid);
                        float alpha = max(clasp * 0.92, (1.0 - smoothstep(0.010, 0.025, dBox)) * 0.26);
                        if (alpha < 0.02) discard;
                        return vec4(mix(chCol * (0.60 + 0.40 * sigNorm), vec3(1.0), clasp * 0.28 * sigNorm), alpha);
                    }
                    bool isHit = (pinState == 2);
                    vec3 gold = vec3(1.00, 0.78, 0.22);
                    vec3 coral = vec3(1.00, 0.28, 0.26);
                    vec3 col = isHit ? mix(gold, coral, 0.5 + 0.5 * sin(t * 2.6)) : gold;
                    float irisR = (isHit ? 0.25 : 0.22) + 0.014 * sin(3.0 * ang - t * 1.1);
                    float iris = 1.0 - smoothstep(0.014, 0.032, abs(r - irisR));
                    float alpha = max(max(clasp * 0.94, iris * 0.92), exp(-r / (isHit ? 0.08 : 0.04)) * 0.45);
                    if (alpha < 0.02) discard;
                    return vec4(mix(col, vec3(1.0), 0.32), alpha);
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
                    float cornerDist = length(bEdge);
                    float minFaceDim = min(faceBlocks.x, faceBlocks.y);
                    vec2 blockFw = uvFw * faceBlocks;
                    float edgeFw = clamp((bEdge.x < bEdge.y) ? blockFw.x : blockFw.y, 0.005, 0.04);
                    float filletR = min(0.62, minFaceDim * 0.34);
                    float sdMeniscus = -nucSdRoundedBox(bPos - faceBlocks * 0.5, faceBlocks * 0.5, filletR);
                    float outer = 1.0 - smoothstep(0.020 - edgeFw * 0.5, 0.024 + edgeFw * 0.5, minEdge);
                    float arc = 1.0 - smoothstep(0.015 - edgeFw * 0.5, 0.020 + edgeFw * 0.5, abs(sdMeniscus));
                    float web = (1.0 - smoothstep(-edgeFw * 1.5, edgeFw, sdMeniscus)) * 0.24;
                    float bead = exp(-cornerDist / 0.075) * 0.80;
                    float inCorner = 1.0 - smoothstep(filletR * 0.85, filletR * 1.55, cornerDist);
                    float alpha = (style == 4)
                            ? max(max(outer * inCorner * 0.90, arc * inCorner * 0.92), max(web, bead))
                            : max(max(outer * 0.86, arc * 0.88), max(web, bead));
                    if (alpha < 0.02) discard;
                    vec3 primary = vec3(1.00, 0.68, 0.16);
                    if (state == 1) primary = vec3(0.72, 0.34, 1.00);
                    else if (state == 2) primary = vec3(0.14, 0.92, 1.00);
                    else if (state == 3) primary = vec3(0.14, 1.00, 0.62);
                    else if (state == 4) primary = vec3(1.00, 0.28, 0.36);
                    else if (state == 5) primary = vec3(0.28, 0.82, 1.00);
                    else if (state == 6) primary = vec3(1.00, 0.52, 0.22);
                    return vec4(mix(primary, vec3(1.0), bead * 0.65), alpha);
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
