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

    /** Build the 6-tint list (`outward [Y,Z,X]` + `inward [Y,Z,X]`) for a double-sided region box. */
    public static List<Integer> encodeBoxColors(int style, int state, int boost0to15, int spanX, int spanY, int spanZ) {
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
                        int pinState = (packed >> 4) & 3;
                        // Armed & hit 3D gyroscope breakpoints get projective X-Ray so buried triggers stay visible
                        float xray = (pinState >= 1) ? 1.0 : 0.0;
                        nucInfo = vec4(9.0, float(packed), xray, 0.0);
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
                    if ((tag & 0xff8000) != 0xf88000) return;
                    int style = (tag >> 11) & 7;
                    int state = (tag >> 7) & 7;
                    float boost = float((tag >> 3) & 15) / 15.0;
                    nucInfo = vec4(float(style), float(state), 0.0, 0.0);
                    nucMeta = vec3(12.0, 12.0, boost);
                }

                void nucAdjustClipPos() {
                    if (nucInfo.x > 10.5) {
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
                layout(location = 7) flat in vec4 nucInfo;
                layout(location = 8) flat in vec3 nucMeta;
                layout(location = 9) in vec3 nucViewPos;
                layout(location = 10) in vec3 nucViewNormal;
                layout(location = 11) flat in vec3 nucObjNormal;
                layout(location = 12) in vec3 nucViewTangent;

                // Inigo Quilez cubic polynomial smooth-minimum for organic liquid-light SDF filleting
                float nucSmin(float a, float b, float k) {
                    float h = max(k - abs(a - b), 0.0) / max(k, 1e-5);
                    return min(a, b) - h * h * h * k * (1.0 / 6.0);
                }

                // Exact 2D rounded rectangle SDF (negative inside, 0 on contour, positive outside)
                float nucSdRoundedBox(vec2 p, vec2 b, float r) {
                    vec2 q = abs(p) - b + vec2(r);
                    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
                }

                // Exact 2D capsule / line-segment SDF
                float nucSdSegment(vec2 p, vec2 a, vec2 b) {
                    vec2 pa = p - a, ba = b - a;
                    float h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-6), 0.0, 1.0);
                    return length(pa - ba * h);
                }

                // 3D SDF primitives & volumetric minimal surfaces
                mat2 nucRot2(float a) {
                    float c = cos(a), s = sin(a);
                    return mat2(c, -s, s, c);
                }

                float nucSdTorus(vec3 p, vec2 t) {
                    vec2 q = vec2(length(p.xz) - t.x, p.y);
                    return length(q) - t.y;
                }

                float nucSdOctahedron(vec3 p, float s) {
                    p = abs(p);
                    return (p.x + p.y + p.z - s) * 0.57735027;
                }

                float nucGyroid(vec3 p) {
                    return dot(sin(p), cos(p.yzx));
                }

                // Seamless 3D cube-space ray reconstruction in [-0.5, 0.5]^3 (zero seams across all 6 faces!)
                void nucCubeRay(vec2 uv, out vec3 ro, out vec3 rd) {
                    vec3 Nobj = nucObjNormal;
                    vec3 an = abs(Nobj);
                    vec3 Tobj = (an.y > 0.5) ? vec3(-1.0, 0.0, 0.0)
                              : ((an.z > 0.5) ? vec3(Nobj.z > 0.0 ? 1.0 : -1.0, 0.0, 0.0)
                                              : vec3(0.0, 0.0, Nobj.x > 0.0 ? -1.0 : 1.0));
                    vec3 Bobj = cross(Tobj, Nobj);

                    vec3 Nv = normalize(nucViewNormal);
                    vec3 Tv = normalize(nucViewTangent);
                    vec3 Bv = normalize(cross(Tv, Nv));
                    vec3 V  = normalize(nucViewPos);

                    ro = Tobj * (uv.x - 0.5) + Bobj * (uv.y - 0.5) + Nobj * 0.5;
                    rd = normalize(Tobj * dot(V, Tv) + Bobj * dot(V, Bv) + Nobj * dot(V, Nv));
                }

                // 3D Hardware Breakpoint SDF scene: dual counter-rotating gyroscope rings + liquid-crystal octahedron
                vec2 nucBreakpointMap(vec3 p, float t, bool isHit) {
                    // Rotating chamfered octahedron smooth-min'd with pulsing plasma sphere
                    vec3 pc = p;
                    pc.xz = nucRot2(t * (isHit ? 1.8 : 0.85)) * pc.xz;
                    pc.xy = nucRot2(0.38 * sin(t * 0.7)) * pc.xy;
                    float dOct = nucSdOctahedron(pc, isHit ? 0.19 : 0.155) - 0.012;
                    float pulseR = isHit ? (0.12 + 0.025 * sin(t * 4.2)) : (0.088 + 0.010 * sin(t * 1.4));
                    float dCore = nucSmin(dOct, length(p) - pulseR, 0.055);

                    // Outer gimbal torus ring
                    vec3 p1 = p;
                    p1.xy = nucRot2(t * (isHit ? 1.55 : 0.68)) * p1.xy;
                    p1.yz = nucRot2(0.65 + 0.28 * sin(t * 0.52)) * p1.yz;
                    float dR1 = nucSdTorus(p1, vec2(0.365, isHit ? 0.024 : 0.019));

                    // Inner counter-rotating gimbal torus ring
                    vec3 p2 = p;
                    p2.xz = nucRot2(-t * (isHit ? 1.95 : 0.92)) * p2.xz;
                    p2.xy = nucRot2(1.18 + 0.30 * cos(t * 0.61)) * p2.xy;
                    float dR2 = nucSdTorus(p2, vec2(0.280, isHit ? 0.020 : 0.016));

                    float dRings = nucSmin(dR1, dR2, 0.028);
                    return (dCore < dRings) ? vec2(dCore, 0.0) : vec2(dRings, 1.0);
                }

                vec3 nucBreakpointNormal(vec3 p, float t, bool isHit) {
                    const float e = 0.003;
                    vec2 k = vec2(1.0, -1.0);
                    return normalize(
                        k.xyy * nucBreakpointMap(p + k.xyy * e, t, isHit).x +
                        k.yyx * nucBreakpointMap(p + k.yyx * e, t, isHit).x +
                        k.yxy * nucBreakpointMap(p + k.yxy * e, t, isHit).x +
                        k.xxx * nucBreakpointMap(p + k.xxx * e, t, isHit).x
                    );
                }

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

                // Domain-warped organic liquid-light caustic field in [0..1]
                float nucOrgCaustic(vec2 p, float t) {
                    vec2 q = p * 1.15;
                    vec2 w = vec2(
                        sin(q.y * 1.7 + t * 0.65) + 0.55 * cos(q.x * 1.3 - t * 0.45),
                        cos(q.x * 1.6 - t * 0.55) + 0.55 * sin(q.y * 1.4 + t * 0.72)
                    );
                    vec2 r = q + 0.48 * w;
                    float f = 0.5 + 0.5 * sin(r.x * 2.1 + cos(r.y * 1.9 - t * 0.85));
                    float g = 0.5 + 0.5 * cos(r.y * 2.4 - sin(r.x * 1.6 + t * 0.62));
                    return f * g;
                }

                // Organic living cellular membrane (domain-warped rounded bio-cells)
                float nucOrgMembrane(vec2 p, float t) {
                    vec2 warp = 0.17 * vec2(
                        sin(p.y * 1.35 + t * 0.55) + 0.5 * cos((p.x + p.y) * 0.90 - t * 0.35),
                        cos(p.x * 1.25 - t * 0.48) + 0.5 * sin((p.x - p.y) * 0.95 + t * 0.42)
                    );
                    return nucHexGrid(p + warp);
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

                // True 3D raymarched SDF Probe Crystals & X-Ray 3D Hardware Breakpoint Gyroscope!
                vec4 nucShadePin(int packed, vec2 uv, vec2 uvFw) {
                    int cid = (packed >> 8) & 15;
                    int pinState = (packed >> 4) & 3; // 0=probe, 1=brk armed, 2=brk hit
                    int sig = packed & 15;
                    float sigNorm = float(sig) / 15.0;
                    float t = GameTime * 1200.0;

                    vec2 c = uv - 0.5;
                    vec2 ac = abs(c);
                    float fw = clamp(max(uvFw.x, uvFw.y), 0.004, 0.025);

                    // Seamless 3D cube-space ray in [-0.5, 0.5]^3
                    vec3 ro, rd;
                    nucCubeRay(uv, ro, rd);

                    // Sculpted organic rounded-box corner clasps on the outer block bounds
                    float dBox = abs(nucSdRoundedBox(c, vec2(0.46), 0.14));
                    float cornerArcMask = smoothstep(0.16, 0.25, min(ac.x, ac.y));
                    float claspCore = (1.0 - smoothstep(0.015, 0.017 + fw * 1.2, dBox)) * cornerArcMask;
                    float claspGlow = exp(-dBox / 0.050) * cornerArcMask * 0.24;

                    if (pinState == 0) {
                        vec3 chCol = nucChannelColor(cid);

                        // 3D raymarched hovering crystal diamond scaling with live signal 0..15
                        float crysS = mix(0.11, 0.21, sigNorm);
                        float bobY = 0.032 * sin(t * 1.45);
                        float s = 0.02;
                        float minD = 1e5;
                        bool hit = false;
                        vec3 hp = ro;
                        for (int i = 0; i < 16; i++) {
                            vec3 p = ro + rd * s;
                            if (max(abs(p.x), max(abs(p.y), abs(p.z))) > 0.54) break;
                            vec3 q = p - vec3(0.0, bobY, 0.0);
                            q.xz = nucRot2(t * 0.95) * q.xz;
                            float d = nucSdOctahedron(q, crysS) - 0.010;
                            minD = min(minD, d);
                            if (d < 0.004) {
                                hit = true;
                                hp = p;
                                break;
                            }
                            s += max(d, 0.015);
                            if (s > 1.5) break;
                        }

                        vec3 crysRgb = chCol;
                        float crysAlpha = exp(-max(minD, 0.0) / 0.085) * (0.26 + 0.34 * sigNorm);
                        if (hit) {
                            vec3 q = hp - vec3(0.0, bobY, 0.0);
                            q.xz = nucRot2(t * 0.95) * q.xz;
                            const float e = 0.004;
                            vec2 k = vec2(1.0, -1.0);
                            vec3 n3 = normalize(
                                k.xyy * nucSdOctahedron(q + k.xyy * e, crysS) +
                                k.yyx * nucSdOctahedron(q + k.yyx * e, crysS) +
                                k.yxy * nucSdOctahedron(q + k.yxy * e, crysS) +
                                k.xxx * nucSdOctahedron(q + k.xxx * e, crysS)
                            );
                            float f3 = pow(clamp(1.0 - abs(dot(n3, rd)), 0.0, 1.0), 1.8);
                            float diff = 0.45 + 0.55 * max(dot(n3, normalize(vec3(0.5, 0.8, 0.4))), 0.0);
                            crysRgb = mix(chCol * diff * (0.7 + 0.5 * sigNorm), vec3(1.0), 0.25 + 0.55 * f3);
                            crysAlpha = max(crysAlpha, 0.72 + 0.20 * f3);
                        }

                        // Smooth SDF capsule signal meter along left & right edges (0..15)
                        float fillTop = -0.34 + 0.68 * sigNorm;
                        vec2 barP = vec2(ac.x, 0.5 - uv.y);
                        float dTrack = nucSdSegment(barP, vec2(0.46, -0.34), vec2(0.46, 0.34));
                        float dFill = nucSdSegment(barP, vec2(0.46, -0.34), vec2(0.46, fillTop));
                        float track = (1.0 - smoothstep(0.014, 0.016 + fw, dTrack)) * 0.20;
                        float fill = (sig > 0 ? 1.0 : 0.0) * (1.0 - smoothstep(0.022, 0.024 + fw * 1.1, dFill));
                        float meniscusOrb = (sig > 0 ? 1.0 : 0.0)
                                          * exp(-length(barP - vec2(0.46, fillTop)) / 0.045) * 0.55;

                        float surfA = max(max(claspCore * 0.85, claspGlow), max(track, max(fill * 0.88, meniscusOrb)));
                        vec3 surfRgb = mix(chCol * (0.65 + 0.35 * sigNorm), vec3(1.0),
                                           clamp(claspCore * 0.25 + meniscusOrb * 0.55, 0.0, 0.65));
                        float alpha = clamp(max(surfA, crysAlpha), 0.0, 0.94);
                        vec3 rgb = (crysAlpha > surfA) ? crysRgb : mix(surfRgb, crysRgb, clamp(crysAlpha * 0.6, 0.0, 1.0));
                        return nucFinalize(rgb, alpha);
                    }

                    // Hardware Breakpoint (1 = ARMED, 2 = HIT): TRUE 3D RAYMARCHED GYROSCOPE + CRYSTAL CORE (X-RAY!)
                    bool isHit = (pinState == 2);
                    vec3 gold  = vec3(1.00, 0.78, 0.20);
                    vec3 amber = vec3(1.00, 0.50, 0.16);
                    vec3 coral = vec3(1.00, 0.26, 0.24);
                    float pulse = 0.5 + 0.5 * sin(t * (isHit ? 2.8 : 1.1));
                    vec3 ringCol = isHit ? mix(gold, coral, pulse) : mix(gold, amber, 0.35 * pulse);
                    vec3 coreCol = isHit ? mix(vec3(1.0, 0.92, 0.70), coral, 0.45 * pulse) : vec3(1.0, 0.92, 0.62);

                    float s = 0.015;
                    float minD = 1e5;
                    float shockAccum = 0.0;
                    bool hit = false;
                    float partId = 0.0;
                    vec3 hp = ro;
                    float waveR1 = mix(0.10, 0.48, fract(t * 0.55));
                    float waveR2 = mix(0.10, 0.48, fract(t * 0.55 + 0.5));
                    float fade1 = 1.0 - fract(t * 0.55);
                    float fade2 = 1.0 - fract(t * 0.55 + 0.5);

                    for (int i = 0; i < 24; i++) {
                        vec3 p = ro + rd * s;
                        if (max(abs(p.x), max(abs(p.y), abs(p.z))) > 0.55) break;
                        vec2 res = nucBreakpointMap(p, t, isHit);
                        minD = min(minD, res.x);
                        if (isHit) {
                            float pr = length(p);
                            float sh1 = exp(-abs(pr - waveR1) / 0.022) * fade1;
                            float sh2 = exp(-abs(pr - waveR2) / 0.022) * fade2 * 0.7;
                            shockAccum = max(shockAccum, max(sh1, sh2) * (1.0 - smoothstep(0.38, 0.50, pr)));
                        }
                        if (res.x < 0.004) {
                            hit = true;
                            partId = res.y;
                            hp = p;
                            break;
                        }
                        s += max(res.x, 0.014);
                        if (s > 1.55) break;
                    }

                    // Volumetric aura from closest approach to the 3D gyroscope
                    float aura = exp(-max(minD, 0.0) / (isHit ? 0.085 : 0.065)) * (isHit ? 0.58 : 0.38);
                    vec3 objRgb = mix(ringCol, coreCol, 0.45);
                    float objA = max(aura, shockAccum * 0.65);

                    if (hit) {
                        vec3 n3 = nucBreakpointNormal(hp, t, isHit);
                        vec3 lDir = normalize(vec3(0.55, 0.80, 0.35));
                        float diff = 0.40 + 0.60 * max(dot(n3, lDir), 0.0);
                        vec3 hDir = normalize(lDir - rd);
                        float spec = pow(max(dot(n3, hDir), 0.0), 18.0);
                        float rim = pow(clamp(1.0 - abs(dot(n3, rd)), 0.0, 1.0), 2.0);
                        vec3 matCol = (partId < 0.5) ? coreCol : ringCol;
                        objRgb = matCol * (0.65 + 0.55 * diff) + vec3(1.0, 0.96, 0.85) * (0.55 * rim + 0.70 * spec);
                        objA = max(objA, (partId < 0.5) ? 0.92 : 0.88);
                    }

                    if (isHit && shockAccum > 0.05) {
                        objRgb = mix(objRgb, vec3(1.0, 0.86, 0.62), clamp(shockAccum * 0.55, 0.0, 0.65));
                    }

                    float surfA = max(claspCore * 0.72, claspGlow * (isHit ? 1.2 : 0.85));
                    float alpha = clamp(max(objA, surfA), 0.0, 0.94);
                    vec3 rgb = (objA >= surfA) ? objRgb : mix(ringCol, objRgb, clamp(objA, 0.0, 1.0));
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

                // True 3D Raymarched X-Ray Wavefront & Heatmap Organic Plasma Orbs (visible through solid blocks!)
                vec4 nucShadeVoxel(int packed, vec2 uv, vec2 uvFw) {
                    int mode = (packed >> 8) & 255;
                    float lvl = clamp(float(packed & 255) / 255.0, 0.0, 1.0);
                    if (lvl < 0.01) {
                        discard;
                    }
                    vec2 c = uv - 0.5;
                    float fw = clamp(max(uvFw.x, uvFw.y), 0.006, 0.03);
                    float t = GameTime * 1200.0;

                    vec3 ro, rd;
                    nucCubeRay(uv, ro, rd);

                    float orbR = mix(0.10, 0.28, lvl);
                    float phaseSpeed = (mode == 0) ? 2.2 : 0.9;
                    float s = 0.01;
                    float minD = 1e5;
                    bool hit = false;
                    vec3 hp = ro;
                    for (int i = 0; i < 16; i++) {
                        vec3 p = ro + rd * s;
                        if (max(abs(p.x), max(abs(p.y), abs(p.z))) > 0.54) break;
                        float wobble = 0.022 * lvl * sin(p.x * 13.0 + t * phaseSpeed)
                                                   * cos(p.y * 13.0 - t * phaseSpeed * 0.8)
                                                   * sin(p.z * 13.0 + t * phaseSpeed * 0.9);
                        float d = length(p) - orbR + wobble;
                        minD = min(minD, d);
                        if (d < 0.005) {
                            hit = true;
                            hp = p;
                            break;
                        }
                        s += max(d * 0.85, 0.016);
                        if (s > 1.55) break;
                    }

                    // True volumetric glowing plasma heart at ray's closest approach to cube center (0,0,0)
                    float sClosest = max(-dot(ro, rd), 0.0);
                    float rCenter = length(ro + rd * sClosest);
                    float innerHeart = exp(-rCenter / (0.065 + 0.075 * lvl)) * (0.35 + 0.50 * lvl);

                    vec3 baseRgb = (mode == 0) ? nucWavefrontColor(lvl) : nucHeatmapColor(lvl);
                    float aura = exp(-max(minD, 0.0) / (0.095 + 0.075 * lvl)) * (0.22 + 0.30 * lvl);

                    vec3 rgb = mix(baseRgb, vec3(1.0), clamp(innerHeart * 0.72, 0.0, 0.82));
                    float orbA = max(aura, innerHeart * 0.78);
                    if (hit) {
                        vec3 n3 = normalize(hp + vec3(
                            0.08 * cos(hp.x * 13.0 + t * phaseSpeed),
                            -0.08 * sin(hp.y * 13.0 - t * phaseSpeed * 0.8),
                            0.08 * cos(hp.z * 13.0 + t * phaseSpeed * 0.9)
                        ));
                        float fres = pow(clamp(1.0 - abs(dot(n3, rd)), 0.0, 1.0), 1.9);
                        rgb = mix(baseRgb * (0.82 + 0.28 * lvl), vec3(1.0),
                                  clamp(0.42 * fres + 0.55 * innerHeart + smoothstep(0.80, 1.0, lvl) * 0.22, 0.0, 0.88));
                        orbA = max(orbA, 0.28 + 0.38 * lvl + 0.26 * fres);
                    }

                    // Delicate rounded outer block hint so X-Ray orbs stay spatially anchored without visual clutter
                    float sdCell = abs(nucSdRoundedBox(c, vec2(0.45), 0.14));
                    float cellHint = (1.0 - smoothstep(0.012, 0.015 + fw * 1.1, sdCell)) * (0.08 + 0.12 * lvl);
                    float alpha = clamp(max(orbA, cellHint), 0.0, 0.82);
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

                    // Organic SDF geometry in exact physical block coordinates
                    vec2 halfSize = faceBlocks * 0.5;
                    vec2 pCentered = bPos - halfSize;
                    float filletR = min(0.62, minFaceDim * 0.34);

                    // Signed distance to the smooth organic meniscus curve tangent to all 4 edges:
                    //   sdMeniscus == 0 on the straight rails & curved corner arcs
                    //   sdMeniscus <  0 inside the 4 curved corner surface-tension webs
                    //   sdMeniscus >  0 inside the open transparent interior of the face
                    float sdMeniscus = -nucSdRoundedBox(pCentered, halfSize, filletR);

                    // Organic traveling bioluminescent plasma waves along the perimeter
                    float flowPhase = (bPos.x + bPos.y) * 0.26 + 0.42 * sin((bPos.x - bPos.y) * 0.42);
                    float wave1 = pow(max(0.5 + 0.5 * sin(flowPhase - t * flowSpeed * 0.52), 0.0), 5.0);
                    float wave2 = pow(max(0.5 + 0.5 * sin(flowPhase * 1.45 + t * flowSpeed * 0.36 + 2.1), 0.0), 7.0) * 0.65;
                    float flowPulse = (flowSpeed > 0.01)
                            ? max(wave1, wave2)
                            : (0.12 + 0.10 * sin(t * 1.4));

                    // Smooth organic caustic field for living iridescent shimmer & corner webs
                    float causticT = t * max(0.18, flowSpeed * 0.28);
                    float caustic = nucOrgCaustic(bPos * 0.55, causticT);
                    float microRipple = 0.008 * sin((bPos.x - bPos.y) * 1.6 - t * max(0.35, flowSpeed * 0.35));

                    // 1. Sleek outer containment filament (exact block boundary) + smooth-min organic swell
                    float dCornerPearl = cornerDist - (0.065 + 0.028 * flowPulse + 0.025 * boost);
                    float dSculpted = nucSmin(minEdge, max(dCornerPearl, 0.0), min(0.16, filletR * 0.45));
                    float outerCoreW = max(0.020 + 0.011 * flowPulse + boost * 0.014, edgeFw * 0.90);
                    float outerCore = 1.0 - smoothstep(outerCoreW - edgeFw * 0.5, outerCoreW + edgeFw * 0.5, dSculpted);
                    float outerBloom = exp(-dSculpted / max(0.095 + 0.055 * flowPulse + boost * 0.06, edgeFw * 2.2))
                                     * (0.20 + 0.16 * flowPulse + boost * 0.18);

                    // 2. Curved inner SDF meniscus ribbon (gracefully fillets all 4 corners like liquid surface tension!)
                    float inCornerZone = 1.0 - smoothstep(filletR * 0.85, filletR * 1.55, cornerDist);
                    float dInnerArc = abs(sdMeniscus + microRipple * inCornerZone);
                    float arcW = max(0.015 + 0.009 * flowPulse, edgeFw * 0.85);
                    float meniscusArc = (1.0 - smoothstep(arcW - edgeFw * 0.5, arcW + edgeFw * 0.5, dInnerArc))
                                      * (0.35 + 0.65 * inCornerZone);
                    float meniscusHalo = exp(-dInnerArc / 0.085) * inCornerZone * (0.26 + 0.18 * flowPulse);

                    // Translucent caustic-lit plasma web suspended inside the 4 curved corner pockets
                    float inWeb = 1.0 - smoothstep(-edgeFw * 1.5, edgeFw, sdMeniscus);
                    float cornerWeb = inWeb * (0.14 + 0.24 * caustic + 0.18 * fresnel + 0.16 * flowPulse);
                    if (state == 4 || state == 6) {
                        // Subtle paused/alert harmonic ripple inside the corner web
                        float pauseBands = 0.65 + 0.35 * sin(cornerDist * 18.0 - (state == 6 ? t * 3.0 : 0.0));
                        cornerWeb *= pauseBands;
                        meniscusArc *= pauseBands;
                    }

                    // Specular pearlescent light bead at each box corner
                    float cornerBead = exp(-cornerDist / (0.065 + 0.030 * flowPulse + 0.035 * boost)) * 0.82;

                    // Soft organic edit-ack ripple wave when the player modifies blocks/containers
                    float editWave = 0.0;
                    if (boost > 0.02) {
                        float waveR = (1.0 - boost) * min(1.4, minFaceDim * 0.48);
                        float dEdit = abs(sdMeniscus - waveR);
                        editWave = exp(-dEdit / 0.075) * boost * 0.62;
                    }

                    // 3D face-space view ray for volumetric parallax gyroid & 3D corner anchor crystals
                    vec3 Nv = normalize(nucViewNormal);
                    vec3 Tv = normalize(nucViewTangent);
                    vec3 Bv = normalize(cross(Tv, Nv));
                    vec3 Vdir = normalize(nucViewPos);
                    vec3 rdFace = normalize(vec3(dot(Vdir, Tv), dot(Vdir, Bv), dot(Vdir, Nv)));

                    // True 3D raymarched hovering crystal anchored inside each corner meniscus pocket!
                    float cornerCrystalA = 0.0;
                    float cornerCrystalHi = 0.0;
                    float anchorOff = min(0.24, minFaceDim * 0.20);
                    float crystalR = min(0.095, minFaceDim * 0.085);
                    if (cornerDist < anchorOff * 2.35 && style != 5 && style != 6 && style != 7) {
                        vec3 cRo = vec3(bEdge - vec2(anchorOff), anchorOff);
                        vec3 cRd = vec3(
                            (bPos.x > halfSize.x) ? -rdFace.x : rdFace.x,
                            (bPos.y > halfSize.y) ? -rdFace.y : rdFace.y,
                            rdFace.z
                        );
                        float cs = 0.01;
                        float cMinD = 1e5;
                        for (int i = 0; i < 12; i++) {
                            vec3 p = cRo + cRd * cs;
                            vec3 q = p;
                            q.xz = nucRot2(t * (0.65 + flowSpeed * 0.14)) * q.xz;
                            q.xy = nucRot2(0.55) * q.xy;
                            float d = nucSdOctahedron(q, crystalR) - 0.006;
                            cMinD = min(cMinD, d);
                            if (d < 0.003) {
                                cornerCrystalA = 0.88;
                                cornerCrystalHi = 0.72;
                                break;
                            }
                            cs += max(d, 0.012);
                            if (cs > anchorOff * 2.6) break;
                        }
                        cornerCrystalA = max(cornerCrystalA, exp(-max(cMinD, 0.0) / 0.055) * 0.45);
                    }

                    // 3. Style composition
                    float alpha = 0.0;
                    float accentMix = 0.0;
                    float pearlMix = 0.0;

                    if (style == 1) {
                        // Field: TRUE 3D VOLUMETRIC RAYMARCHED GYROID MINIMAL SURFACE + Fresnel iridescence!
                        float edgeWeight = (1.0 - smoothstep(0.0, 2.4, sdMeniscus)) * 0.48;
                        float viewWeight = 0.05 + 0.65 * fresnel + edgeWeight;
                        float gyroAccum = 0.0;
                        float gyroAccent = 0.0;
                        float gt = t * max(0.22, flowSpeed * 0.24);
                        for (int i = 0; i < 6; i++) {
                            float depth = 0.08 + float(i) * 0.14;
                            vec3 p3 = vec3(bPos, 0.0) + rdFace * depth;
                            float g = abs(nucGyroid(p3 * 2.05 + vec3(0.0, -gt * 0.55, gt * 0.35)));
                            float layerW = exp(-depth * 1.45);
                            float ridge = exp(-g / 0.14) * layerW;
                            gyroAccum += ridge * 0.26;
                            gyroAccent += ridge * (float(i) / 5.0) * 0.32;
                        }
                        float membrane = clamp(gyroAccum, 0.0, 0.88) * viewWeight;

                        // Undulating organic aurora wave drifting upward across the 3D gyroid field
                        float auroraY = bPos.y + 0.55 * sin(bPos.x * 0.55 + t * 0.35);
                        float aurora = pow(max(0.5 + 0.5 * sin(auroraY * 0.45 - t * max(0.35, flowSpeed * 0.32)), 0.0), 6.0)
                                     * (0.06 + 0.32 * fresnel + 0.22 * membrane);

                        float frameA = max(max(outerCore * 0.88, meniscusArc * 0.90),
                                           max(max(outerBloom, meniscusHalo), max(max(cornerWeb, cornerBead), cornerCrystalA)));
                        alpha = max(frameA, max(membrane + aurora, editWave));
                        accentMix = clamp(meniscusArc * 0.42 + flowPulse * 0.65 + gyroAccent * 1.6 + aurora * 1.4, 0.0, 1.0);
                        pearlMix = clamp(cornerBead * 0.70 + cornerCrystalHi + flowPulse * outerCore * 0.65 + editWave * 0.85, 0.0, 0.88);
                    } else if (style == 2) {
                        // Frame (default): sculpted organic SDF containment meniscus + 3D corner crystals — crystal-clear center!
                        float frameA = max(max(outerCore * 0.86, meniscusArc * 0.88),
                                           max(max(outerBloom, meniscusHalo), max(max(cornerWeb, cornerBead), cornerCrystalA)));
                        alpha = max(frameA, editWave);
                        accentMix = clamp(meniscusArc * 0.45 + cornerWeb * 0.80 + flowPulse * 0.72 + fresnel * 0.25, 0.0, 1.0);
                        pearlMix = clamp(cornerBead * 0.72 + cornerCrystalHi + flowPulse * outerCore * 0.70 + editWave * 0.90, 0.0, 0.88);
                    } else if (style == 3) {
                        // Grid: organic holographic lattice (smooth-min rounded 4-block cross-nodes + delicate 1-block dots)
                        vec2 g1 = abs(fract(bPos + 0.5) - 0.5);
                        float dotNode = 1.0 - smoothstep(0.032, 0.048 + fw, length(g1));
                        float fineLine = (1.0 - smoothstep(0.010, 0.012 + fw * 1.1, min(g1.x, g1.y))) * (0.08 + 0.10 * fresnel);

                        vec2 g4 = abs(fract(bPos * 0.25 + 0.5) - 0.5) * 4.0;
                        float dCross = nucSmin(g4.x, g4.y, 0.14);
                        float majorGrid = (1.0 - smoothstep(0.016, 0.020 + fw * 1.2, dCross))
                                        * (0.22 + 0.22 * fresnel + 0.10 * caustic);
                        float majorNode = exp(-length(g4) / 0.12) * (0.28 + 0.18 * fresnel);

                        float frameA = max(max(outerCore * 0.86, meniscusArc * 0.85), max(outerBloom, max(cornerBead, cornerCrystalA)));
                        alpha = max(frameA, max(max(fineLine, dotNode * 0.22), max(majorGrid, majorNode)));
                        accentMix = clamp(meniscusArc * 0.40 + majorNode * 0.85 + flowPulse * 0.65, 0.0, 1.0);
                        pearlMix = clamp(cornerBead * 0.68 + cornerCrystalHi + majorNode * 0.45 + flowPulse * outerCore * 0.60, 0.0, 0.85);
                    } else if (style == 4) {
                        // Corners: ultra-minimal sculpted organic meniscus arcs + 3D floating corner crystals only
                        float cornerRail = outerCore * inCornerZone;
                        alpha = max(max(cornerRail * 0.90, meniscusArc * 0.92),
                                    max(max(meniscusHalo, cornerWeb * 1.15), max(cornerBead, cornerCrystalA)));
                        accentMix = clamp(0.28 + meniscusArc * 0.45 + flowPulse * 0.60, 0.0, 1.0);
                        pearlMix = clamp(cornerBead * 0.78 + cornerCrystalHi + editWave * 0.80, 0.0, 0.88);
                    } else if (style == 5 || style == 6) {
                        // Wavefront / Heatmap outer cage: whisper-clean meniscus frame so glowing voxels pop
                        alpha = max(max(outerCore * 0.42, meniscusArc * 0.62), max(outerBloom * 0.45, cornerBead * 0.55));
                        accentMix = clamp(meniscusArc * 0.35 + flowPulse * 0.40, 0.0, 1.0);
                        pearlMix = cornerBead * 0.40;
                    } else {
                        // Activity sub-box (style 7): smooth flowing organic energy aura around ticking blocks
                        float organicDash = smoothstep(0.22, 0.68, 0.5 + 0.5 * sin((bPos.x + bPos.y) * 2.8 - t * 1.6));
                        alpha = max(meniscusArc * 0.80, max(outerCore * organicDash * 0.82, outerBloom * 0.65));
                        accentMix = 0.55;
                        pearlMix = cornerBead * 0.50;
                    }

                    // Iridescent organic color blend: primary -> semantic accent -> pearlescent specular rim
                    float iridShift = clamp(accentMix + 0.16 * fresnel * (0.4 + 0.6 * caustic), 0.0, 1.0);
                    float breath = (flowSpeed > 0.01)
                            ? (0.93 + 0.07 * sin(t * max(0.45, flowSpeed * 0.42) + flowPhase * 0.7))
                            : 1.0;
                    vec3 baseTint = mix(primary, accent, iridShift);
                    vec3 rgb = mix(baseTint, vec3(0.98, 0.99, 1.00), pearlMix) * breath;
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
                        if (bytes.r == 0xf4) {
                            nucInfo = vec4(11.0, 0.0, 0.0, 0.0);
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
