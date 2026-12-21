package io.schemat.nucleation.tick;

import com.sun.net.httpserver.HttpServer;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;
import java.util.concurrent.Executors;
import java.util.zip.CRC32;
import java.util.zip.Deflater;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;
import net.minecraft.network.chat.Component;
import net.minecraft.network.protocol.common.ClientboundResourcePackPushPacket;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerPlayer;

/**
 * Self-contained server-side vanilla resource-pack generator &amp; HTTP server
 * that delivers the custom MC 26.3 GLSL Nucleation containment-field shader
 * directly to vanilla clients (no client mod required).
 */
public final class NucleationPackServer {
    public static final int MAGIC_MASK = 0xFF8000;
    public static final int MAGIC_PREFIX = 0xF88000;

    public static final int STYLE_OFF = 0;
    public static final int STYLE_FIELD = 1;
    public static final int STYLE_FRAME = 2;
    public static final int STYLE_GRID = 3;
    public static final int STYLE_CORNERS = 4;
    /** Internal style for the live ticking-activity highlight box inside a region. */
    public static final int STYLE_ACTIVITY = 5;

    public static final int STATE_DYNAMIC = 0;
    public static final int STATE_LIVE_COMPILED = 1;
    public static final int STATE_CRANELIFT_JIT = 2;
    public static final int STATE_WARPING = 3;
    public static final int STATE_PAUSED = 4;

    public static final UUID PACK_UUID = UUID.nameUUIDFromBytes("nucleation-region-shader-v1".getBytes(StandardCharsets.UTF_8));
    private static final java.util.Set<UUID> PACK_LOADED_PLAYERS = java.util.concurrent.ConcurrentHashMap.newKeySet();

    private static HttpServer server;
    private static byte[] packBytes;
    private static String packSha1;
    private static String packUrl;
    private static int packPort;

    private NucleationPackServer() {}

    /** Encode `(style 1..7, state 0..7, intensity 0..15)` into a 24-bit RGB CustomModelData tint. */
    public static int encodeColor(int style, int state, int intensity) {
        int s = Math.max(0, Math.min(7, style));
        int st = Math.max(0, Math.min(7, state));
        int lvl = Math.max(0, Math.min(15, intensity));
        return MAGIC_PREFIX | (s << 11) | (st << 7) | (lvl << 3);
    }

    public static synchronized boolean isReady() {
        return server != null && packBytes != null && packUrl != null;
    }

    public static synchronized String getPackUrl() {
        return packUrl;
    }

    public static synchronized void start(MinecraftServer mcServer) {
        if (server != null) {
            return;
        }
        NucleationConfig cfg = NucleationConfig.get();
        String enabledProp = System.getProperty("nucleation.pack.enabled");
        boolean enabled = enabledProp != null ? !"false".equalsIgnoreCase(enabledProp) : cfg.packEnabled;
        if (!enabled) {
            return;
        }
        try {
            packBytes = buildResourcePackZip();
            packSha1 = sha1Hex(packBytes);

            int mcPort = mcServer.getPort();
            int autoPort = mcPort > 1024 ? (mcPort - 1) : 25596;
            int cfgPort = cfg.packPort > 0 ? cfg.packPort : autoPort;
            packPort = Integer.getInteger("nucleation.pack.port", cfgPort);

            String bindIp = mcServer.getLocalIp();
            if (bindIp == null || bindIp.isBlank()) {
                bindIp = "0.0.0.0";
            }
            InetSocketAddress bindAddr = "0.0.0.0".equals(bindIp)
                    ? new InetSocketAddress(packPort)
                    : new InetSocketAddress(InetAddress.getByName(bindIp), packPort);

            String publicHost = System.getProperty("nucleation.pack.host");
            if (publicHost == null || publicHost.isBlank()) {
                publicHost = cfg.packPublicHost;
            }
            if (publicHost == null || publicHost.isBlank()) {
                publicHost = "0.0.0.0".equals(bindIp) ? "127.0.0.1" : bindIp;
            }
            String path = "/nucleation-shader-" + packSha1.substring(0, 12) + ".zip";
            String explicitUrl = System.getProperty("nucleation.pack.url");
            if (explicitUrl == null || explicitUrl.isBlank()) {
                explicitUrl = cfg.packUrl;
            }
            packUrl = (explicitUrl != null && !explicitUrl.isBlank())
                    ? explicitUrl
                    : "http://" + publicHost + ":" + packPort + path;

            HttpServer http = HttpServer.create(bindAddr, 0);
            final byte[] bytes = packBytes;
            http.createContext(path, exchange -> {
                if (!"GET".equalsIgnoreCase(exchange.getRequestMethod())
                        && !"HEAD".equalsIgnoreCase(exchange.getRequestMethod())) {
                    exchange.sendResponseHeaders(405, -1);
                    exchange.close();
                    return;
                }
                exchange.getResponseHeaders().set("Content-Type", "application/zip");
                exchange.getResponseHeaders().set("Cache-Control", "public, max-age=86400, immutable");
                if ("HEAD".equalsIgnoreCase(exchange.getRequestMethod())) {
                    exchange.sendResponseHeaders(200, -1);
                    exchange.close();
                    return;
                }
                exchange.sendResponseHeaders(200, bytes.length);
                try (OutputStream os = exchange.getResponseBody()) {
                    os.write(bytes);
                }
            });
            http.setExecutor(Executors.newSingleThreadExecutor(r -> {
                Thread t = new Thread(r, "nucleation-pack-http");
                t.setDaemon(true);
                return t;
            }));
            http.start();
            server = http;
            NucleationTickMod.LOGGER.info(
                    "[nucleation-tick] Shader resource pack server listening on {}:{} ({}, {} bytes)",
                    bindIp, packPort, packUrl, bytes.length
            );
        } catch (Exception e) {
            NucleationTickMod.LOGGER.warn(
                    "[nucleation-tick] Could not start shader resource pack server: {}", e.getMessage());
            stop();
        }
    }

    public static synchronized void stop() {
        if (server != null) {
            server.stop(0);
            server = null;
        }
        PACK_LOADED_PLAYERS.clear();
    }

    public static void markPackLoaded(UUID playerId, boolean loaded) {
        if (loaded) {
            PACK_LOADED_PLAYERS.add(playerId);
        } else {
            PACK_LOADED_PLAYERS.remove(playerId);
        }
    }

    public static boolean hasPackLoaded(UUID playerId) {
        return PACK_LOADED_PLAYERS.contains(playerId);
    }

    public static void clearPlayer(UUID playerId) {
        PACK_LOADED_PLAYERS.remove(playerId);
    }

    public static void pushToPlayer(ServerPlayer player) {
        String url;
        String hash;
        synchronized (NucleationPackServer.class) {
            if (server == null || packUrl == null || packSha1 == null) {
                return;
            }
            url = packUrl;
            hash = packSha1;
        }
        Component prompt = Component.literal(
                "Nucleation Region Shader — renders glowing holographic containment fields around accelerated redstone regions."
        );
        player.connection.send(new ClientboundResourcePackPushPacket(
                PACK_UUID,
                url,
                hash,
                false,
                Optional.of(prompt)
        ));
    }

    private static byte[] buildResourcePackZip() throws IOException {
        String baseVsh = readResource("/nucleation/base_shaders/item.vsh");
        String baseFsh = readResource("/nucleation/base_shaders/item.fsh");
        String patchedVsh = patchVertexShader(baseVsh);
        String patchedFsh = patchFragmentShader(baseFsh);

        Map<String, byte[]> files = new LinkedHashMap<>();
        files.put("pack.mcmeta", ("""
                {
                  "pack": {
                    "pack_format": 97,
                    "min_format": 1,
                    "max_format": 97,
                    "supported_formats": {"min_inclusive": 1, "max_inclusive": 97},
                    "description": "Nucleation Region Containment Shader"
                  }
                }
                """).getBytes(StandardCharsets.UTF_8));
        files.put("assets/minecraft/shaders/core/item.vsh", patchedVsh.getBytes(StandardCharsets.UTF_8));
        files.put("assets/minecraft/shaders/core/item.fsh", patchedFsh.getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/models/region_field.json", buildRegionModelJson().getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/items/region_field.json", ("""
                {
                  "model": {
                    "type": "minecraft:model",
                    "model": "nucleation:region_field",
                    "tints": [
                      {
                        "type": "minecraft:custom_model_data",
                        "index": 0,
                        "default": -1
                      }
                    ]
                  }
                }
                """).getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/textures/item/region_field.png", buildSolidWhitePng16());

        ByteArrayOutputStream baos = new ByteArrayOutputStream(8192);
        try (ZipOutputStream zos = new ZipOutputStream(baos)) {
            zos.setLevel(Deflater.BEST_COMPRESSION);
            for (Map.Entry<String, byte[]> entry : files.entrySet()) {
                ZipEntry ze = new ZipEntry(entry.getKey());
                ze.setTime(0L);
                zos.putNextEntry(ze);
                zos.write(entry.getValue());
                zos.closeEntry();
            }
        }
        return baos.toByteArray();
    }

    /** Double-sided 1x1x1 cube model (6 outward faces + 6 inward faces so the field is visible from inside too). */
    private static String buildRegionModelJson() {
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
                        "down":  {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0},
                        "up":    {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0},
                        "north": {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0},
                        "south": {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0},
                        "west":  {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0},
                        "east":  {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0}
                      }
                    },
                    {
                      "from": [0, 0, 0], "to": [16, 0, 16], "shade": false,
                      "faces": {"up": {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0}}
                    },
                    {
                      "from": [0, 16, 0], "to": [16, 16, 16], "shade": false,
                      "faces": {"down": {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0}}
                    },
                    {
                      "from": [0, 0, 0], "to": [16, 16, 0], "shade": false,
                      "faces": {"south": {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0}}
                    },
                    {
                      "from": [0, 0, 16], "to": [16, 16, 16], "shade": false,
                      "faces": {"north": {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0}}
                    },
                    {
                      "from": [0, 0, 0], "to": [0, 16, 16], "shade": false,
                      "faces": {"east": {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0}}
                    },
                    {
                      "from": [16, 0, 0], "to": [16, 16, 16], "shade": false,
                      "faces": {"west": {"uv": [0, 0, 16, 16], "texture": "#face", "tintindex": 0}}
                    }
                  ]
                }
                """;
    }

    private static String patchVertexShader(String base) {
        String header = """
                #include <minecraft:globals.glsl>
                layout(location = 7) out vec4 nucInfo;
                layout(location = 8) out vec4 nucPos;

                void nucVertex() {
                    nucInfo = vec4(0.0);
                    nucPos = vec4(Position, 0.0);
                    if (UV2.x != 240 || UV2.y != 208) return;
                    ivec3 bytes = ivec3(round(Color.rgb * 255.0));
                    int tag = (bytes.r << 16) | (bytes.g << 8) | bytes.b;
                    if ((tag & 0xff8000) != 0xf88000) return;
                    int style = (tag >> 11) & 7;
                    int state = (tag >> 7) & 7;
                    float boost = float((tag >> 3) & 15) / 15.0;
                    int corner = gl_VertexIndex & 3;
                    vec2 uv = vec2(float(corner >= 2), float(corner == 1 || corner == 2));
                    nucInfo = vec4(float(style), float(state), uv);
                    nucPos = vec4(Position, boost);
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

    private static String patchFragmentShader(String base) {
        String header = """
                #ifndef GLINT
                #include <minecraft:globals.glsl>
                #endif
                layout(location = 7) in vec4 nucInfo;
                layout(location = 8) in vec4 nucPos;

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

                vec4 nucShadeField() {
                    int style = int(nucInfo.x + 0.5);
                    int state = int(nucInfo.y + 0.5);
                    vec2 uv = nucInfo.zw;
                    float boost = clamp(nucPos.w, 0.0, 1.0);

                    // Reconstruct physical Minecraft block dimensions of this face via derivatives.
                    vec2 duvX = dFdx(uv);
                    vec2 duvY = dFdy(uv);
                    vec3 dpX = dFdx(nucPos.xyz);
                    vec3 dpY = dFdy(nucPos.xyz);
                    float det = duvX.x * duvY.y - duvX.y * duvY.x;
                    vec2 faceBlocks = vec2(8.0);
                    if (abs(det) > 1e-10) {
                        vec3 dPdu = (dpX * duvY.y - dpY * duvX.y) / det;
                        vec3 dPdv = (dpY * duvX.x - dpX * duvY.x) / det;
                        faceBlocks = clamp(vec2(length(dPdu), length(dPdv)), vec2(1.0), vec2(512.0));
                    }

                    vec2 bPos = uv * faceBlocks;
                    vec2 bEdge = min(bPos, faceBlocks - bPos);
                    float minEdge = min(bEdge.x, bEdge.y);
                    float maxEdge = max(bEdge.x, bEdge.y);
                    float cornerDist = length(bEdge);

                    float t = GameTime * 1200.0;
                    // Mode palette (Live=amber, Fast=violet, Turbo=cyan, Warping=emerald, Paused=crimson)
                    vec3 primary = vec3(1.00, 0.67, 0.14);
                    vec3 accent  = vec3(1.00, 0.90, 0.45);
                    float speed = 1.4;
                    if (state == 1) {
                        primary = vec3(0.73, 0.33, 1.00);
                        accent  = vec3(0.35, 0.85, 1.00);
                        speed = 2.4;
                    } else if (state == 2) {
                        primary = vec3(0.12, 0.92, 1.00);
                        accent  = vec3(0.75, 0.98, 1.00);
                        speed = 3.4;
                    } else if (state == 3) {
                        primary = vec3(0.18, 1.00, 0.65);
                        accent  = vec3(0.70, 1.00, 0.95);
                        speed = 7.2;
                    } else if (state == 4) {
                        primary = vec3(1.00, 0.28, 0.35);
                        accent  = vec3(1.00, 0.62, 0.65);
                        speed = 0.0;
                    }

                    // Edit-ripple / activity boost temporarily accelerates scanline & brightens accents.
                    float effSpeed = speed + boost * 4.5;

                    // 1. Crisp physical-scale neon border + corner L-brackets
                    float borderW = 0.13 + boost * 0.05;
                    float border = 1.0 - smoothstep(0.05, borderW, minEdge);
                    float bracketLen = min(1.8, min(faceBlocks.x, faceBlocks.y) * 0.45);
                    float bracket = (1.0 - smoothstep(0.12, 0.24 + boost * 0.06, minEdge)) * step(maxEdge, bracketLen);
                    float frameMask = max(border, bracket);

                    // 2. Animated diagonal energy scanline sweep
                    float scanPhase = fract((bPos.x * 0.14 + bPos.y * 0.22) - t * effSpeed * 0.09);
                    float scanWave = smoothstep(0.91 - boost * 0.05, 0.985, scanPhase)
                            * (1.0 - smoothstep(0.985, 1.0, scanPhase));

                    // 3. Style-specific pattern (discard interior pixels so redstone stays 100% clear)
                    float pattern = 0.0;
                    if (style == 1) {
                        // Field: hex lattice softly tapering 2.4 blocks from edges + scanline ripple
                        float edgeBand = 1.0 - smoothstep(0.4, 2.5 + boost * 1.4, minEdge);
                        float hexEdge = 1.0 - smoothstep(0.03, 0.08, nucHexGrid(bPos * 1.15));
                        float cornerGlow = (1.0 - smoothstep(0.0, 2.2, cornerDist)) * hexEdge;
                        pattern = max(hexEdge * edgeBand * (0.68 + 0.32 * boost), cornerGlow)
                                + scanWave * (0.30 + 0.70 * max(edgeBand, boost));
                    } else if (style == 2) {
                        // Frame: minimal glowing boundary edges only
                        pattern = scanWave * max(frameMask * 0.6, boost * 0.85);
                    } else if (style == 3) {
                        // Grid: crisp 1-block & 4-block blueprint grid across the entire face
                        vec2 g1 = abs(fract(bPos + 0.5) - 0.5);
                        float fine = 1.0 - smoothstep(0.025, 0.055, min(g1.x, g1.y));
                        vec2 g4 = abs(fract(bPos * 0.25 + 0.5) - 0.5);
                        float major = 1.0 - smoothstep(0.015, 0.035, min(g4.x, g4.y));
                        pattern = max(fine * 0.45, major * 0.85) + scanWave * (0.45 + 0.4 * boost);
                    } else if (style == 4) {
                        // Corners: ultra-clean glowing L-brackets at the 8 corners only
                        frameMask = bracket;
                        pattern = scanWave * bracket * (0.5 + 0.5 * boost);
                    } else {
                        // Activity (style 5): pulsing dashed wireframe around currently ticking sub-region
                        float dash = step(0.35, fract((bPos.x + bPos.y) * 0.65 - t * 0.45));
                        float thinEdge = (1.0 - smoothstep(0.04, 0.11, minEdge)) * dash;
                        float tickCross = (1.0 - smoothstep(0.02, 0.05, min(abs(fract(bPos.x * 0.5 + 0.5) - 0.5), abs(fract(bPos.y * 0.5 + 0.5) - 0.5)))) * 0.35 * boost;
                        frameMask = max(bracket * 0.9, thinEdge);
                        pattern = tickCross + scanWave * 0.65;
                    }

                    float mask = clamp(max(frameMask, pattern), 0.0, 1.0);
                    if (mask < 0.22) {
                        discard;
                    }

                    float pulse = 0.85 + 0.15 * sin(t * max(0.5, effSpeed) + (bPos.x + bPos.y) * 0.45);
                    vec3 highlight = mix(accent, vec3(1.0), boost * 0.55);
                    vec3 rgb = mix(primary, highlight, clamp(frameMask * 0.50 + scanWave * 0.85 + boost * 0.45, 0.0, 1.0)) * pulse;
                    return vec4(rgb, 1.0);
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

    private static String readResource(String path) throws IOException {
        try (InputStream is = NucleationPackServer.class.getResourceAsStream(path)) {
            if (is == null) {
                throw new IOException("Missing bundled base shader resource: " + path);
            }
            return new String(is.readAllBytes(), StandardCharsets.UTF_8);
        }
    }

    private static String sha1Hex(byte[] data) {
        try {
            MessageDigest md = MessageDigest.getInstance("SHA-1");
            byte[] digest = md.digest(data);
            StringBuilder sb = new StringBuilder(digest.length * 2);
            for (byte b : digest) {
                sb.append(String.format("%02x", b));
            }
            return sb.toString();
        } catch (Exception e) {
            throw new RuntimeException(e);
        }
    }

    /** Generates a minimal valid 16x16 opaque white RGBA PNG (no AWT dependency for headless servers). */
    private static byte[] buildSolidWhitePng16() throws IOException {
        int w = 16;
        int h = 16;
        byte[] raw = new byte[(1 + w * 4) * h];
        for (int y = 0; y < h; y++) {
            int row = y * (1 + w * 4);
            raw[row] = 0; // filter None
            for (int x = 0; x < w * 4; x++) {
                raw[row + 1 + x] = (byte) 0xFF;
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
        ihdr[8] = 8; // bit depth
        ihdr[9] = 6; // RGBA
        writePngChunk(png, "IHDR", ihdr);
        writePngChunk(png, "IDAT", compressed.toByteArray());
        writePngChunk(png, "IEND", new byte[0]);
        return png.toByteArray();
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
