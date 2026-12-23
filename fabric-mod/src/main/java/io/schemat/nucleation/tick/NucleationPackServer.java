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

    /**
     * Encode one 64-column oscilloscope tick slice into a 24-bit RGB tint:
     * {@code R=0xF7, G=(val<<4)|prevVal, B=(colorId<<4)|flags}.
     * Flags: bit 0 = trigger hairline, bit 1 = major 4-tick grid, bit 2 = frozen capture.
     */
    public static int encodeScopeSlice(int val, int prevVal, int colorId, int flags) {
        int v = Math.max(0, Math.min(15, val));
        int pv = Math.max(0, Math.min(15, prevVal));
        int c = colorId & 15;
        int f = flags & 15;
        return SCOPE_MAGIC_PREFIX | (v << 12) | (pv << 8) | (c << 4) | f;
    }

    /** Encode a 3D glowing block probe pin (`R=0xF6, G=colorId 0..15, B=signal 0..15`). */
    public static int encodeProbePin(int colorId, int signal) {
        int c = colorId & 15;
        int s = Math.max(0, Math.min(15, signal));
        return PIN_MAGIC_PREFIX | (c << 8) | s;
    }

    /** Encode a 3D activity/wavefront voxel (`R=0xF5, G=mode 0..1, B=intensity 0..255`). */
    public static int encodeActivityVoxel(int mode, int intensity) {
        int m = mode & 0xFF;
        int v = Math.max(0, Math.min(255, intensity));
        return VOXEL_MAGIC_PREFIX | (m << 8) | v;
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
            LiveBridgeApi.register(http, mcServer, cfg);
            http.setExecutor(Executors.newFixedThreadPool(2, r -> {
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
        files.put("assets/nucleation/models/scope_lane.json", buildScopeLaneModelJson().getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/items/scope_lane.json", buildScopeLaneItemJson().getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/textures/item/region_field.png", buildSolidWhitePng16());
        NucleationHudAssets.addPackEntries(files);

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

    /** 64-column double-sided oscilloscope ribbon (each vertical slice has its own tintindex 0..63). */
    private static String buildScopeLaneModelJson() {
        StringBuilder sb = new StringBuilder(8192);
        sb.append("{\n  \"ambientocclusion\": false,\n");
        sb.append("  \"textures\": {\"face\": \"nucleation:item/region_field\", \"particle\": \"nucleation:item/region_field\"},\n");
        sb.append("  \"elements\": [\n");
        for (int i = 0; i < SCOPE_COLUMNS; i++) {
            double x0 = i * (16.0 / SCOPE_COLUMNS);
            double x1 = (i + 1) * (16.0 / SCOPE_COLUMNS);
            sb.append(String.format(java.util.Locale.ROOT,
                    "    {\"from\":[%.4f,0,8],\"to\":[%.4f,16,8],\"shade\":false,\"faces\":{"
                            + "\"south\":{\"uv\":[0,0,16,16],\"texture\":\"#face\",\"tintindex\":%d},"
                            + "\"north\":{\"uv\":[0,0,16,16],\"texture\":\"#face\",\"tintindex\":%d}}}%s\n",
                    x0, x1, i, i, (i + 1 < SCOPE_COLUMNS) ? "," : ""));
        }
        sb.append("  ]\n}\n");
        return sb.toString();
    }

    private static String buildScopeLaneItemJson() {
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
                    int corner = gl_VertexIndex & 3;
                    vec2 uv = vec2(float(corner >= 2), float(corner == 1 || corner == 2));
                    if (bytes.r == 0xf7) {
                        // 64-column oscilloscope lane slice: packed 16-bit (val, prev, colorId, flags)
                        int packed = (bytes.g << 8) | bytes.b;
                        nucInfo = vec4(10.0, float(packed), uv);
                        nucPos = vec4(Position, 0.0);
                        return;
                    }
                    if (bytes.r == 0xf6) {
                        // 16-color glowing 3D probe pin on a probed block
                        int packed = (bytes.g << 8) | bytes.b;
                        nucInfo = vec4(9.0, float(packed), uv);
                        nucPos = vec4(Position, 0.0);
                        return;
                    }
                    if (bytes.r == 0xf5) {
                        // 3D wavefront / heatmap activity voxel: G=mode (0=wavefront, 1=heatmap), B=intensity (0..255)
                        int packed = (bytes.g << 8) | bytes.b;
                        nucInfo = vec4(8.0, float(packed), uv);
                        nucPos = vec4(Position, 0.0);
                        return;
                    }
                    int tag = (bytes.r << 16) | (bytes.g << 8) | bytes.b;
                    if ((tag & 0xff8000) != 0xf88000) return;
                    int style = (tag >> 11) & 7;
                    int state = (tag >> 7) & 7;
                    float boost = float((tag >> 3) & 15) / 15.0;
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
                    // uv.y == 0 at top of baked quad, 1 at bottom -> invert so 15 is at top!
                    float yNorm = 1.0 - uv.y;
                    // Pad top/bottom slightly (6%..94%) so 0 and 15 traces never clip the frame.
                    float ySig = (yNorm - 0.08) / 0.84 * 15.0;

                    // Dark Tektronix-style oscilloscope screen background
                    vec3 bg = vec3(0.05, 0.07, 0.11);
                    // Subtle top/bottom lane separator border (warm amber tint when frozen on trigger!)
                    float laneBorder = step(yNorm, 0.035) + step(0.965, yNorm);
                    vec3 borderCol = ((flags & 4) != 0) ? vec3(0.85, 0.65, 0.22) : vec3(0.18, 0.24, 0.34);
                    bg = mix(bg, borderCol, clamp(laneBorder, 0.0, 1.0));

                    // Faint horizontal graticules at 0, 8, and 15
                    float hGrid = step(abs(ySig - 0.0), 0.25) * 0.16
                                + step(abs(ySig - 8.0), 0.22) * 0.10
                                + step(abs(ySig - 15.0), 0.25) * 0.16;
                    // Vertical 4-tick gridline on major columns
                    float vGrid = ((flags & 2) != 0 && uv.x < 0.14) ? 0.14 : 0.0;
                    vec3 col = bg + vec3(0.35, 0.48, 0.65) * max(hGrid, vGrid);

                    // Soft phosphor under-fill beneath the active signal level
                    if (val > 0 && ySig >= 0.0 && ySig <= float(val)) {
                        float fillGrad = mix(0.18, 0.42, clamp(ySig / 15.0, 0.0, 1.0));
                        col = mix(col, chCol, fillGrad);
                    }

                    // Crisp horizontal waveform trace at y == val
                    float hTrace = 1.0 - smoothstep(0.38, 0.85, abs(ySig - float(val)));

                    // Connected vertical step edge along left edge of column when prev != val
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

                    // Trigger hairline marker (vertical bright coral-white line at exact trigger tick)
                    if ((flags & 1) != 0 && uv.x < 0.24) {
                        col = mix(col, vec3(1.0, 0.32, 0.38), 0.85);
                    }

                    return vec4(col, 1.0);
                }

                vec4 nucShadePin(int packed, vec2 uv) {
                    int cid = (packed >> 8) & 15;
                    int sig = packed & 15;
                    vec2 edge = min(uv, 1.0 - uv);
                    float minE = min(edge.x, edge.y);
                    float maxE = max(edge.x, edge.y);
                    float bracket = (1.0 - smoothstep(0.05, 0.11, minE)) * step(maxE, 0.32);
                    float hairline = (1.0 - smoothstep(0.02, 0.05, minE)) * 0.55;
                    float mask = max(bracket, hairline);
                    if (mask < 0.25) {
                        discard;
                    }
                    vec3 chCol = nucChannelColor(cid);
                    float level = 0.42 + 0.58 * (float(sig) / 15.0);
                    vec3 rgb = mix(chCol * level, vec3(1.0), (float(sig) / 15.0) * bracket * 0.35);
                    return vec4(rgb, 1.0);
                }

                vec3 nucWavefrontColor(float v) {
                    vec3 c0 = vec3(0.95, 0.42, 0.10); // deep amber trailing wake
                    vec3 c1 = vec3(1.00, 0.76, 0.18); // warm gold wake
                    vec3 c2 = vec3(0.18, 0.52, 1.00); // electric blue mid-wave
                    vec3 c3 = vec3(0.12, 0.96, 1.00); // crisp cyan
                    vec3 c4 = vec3(0.94, 1.00, 1.00); // white-hot leading edge
                    if (v < 0.25) return mix(c0, c1, v / 0.25);
                    if (v < 0.55) return mix(c1, c2, (v - 0.25) / 0.30);
                    if (v < 0.85) return mix(c2, c3, (v - 0.55) / 0.30);
                    return mix(c3, c4, (v - 0.85) / 0.15);
                }

                vec3 nucHeatmapColor(float v) {
                    vec3 c0 = vec3(0.12, 0.38, 1.00); // thermal blue
                    vec3 c1 = vec3(0.14, 0.92, 0.48); // emerald
                    vec3 c2 = vec3(1.00, 0.90, 0.14); // yellow
                    vec3 c3 = vec3(1.00, 0.16, 0.18); // hot crimson
                    if (v < 0.33) return mix(c0, c1, v / 0.33);
                    if (v < 0.66) return mix(c1, c2, (v - 0.33) / 0.33);
                    return mix(c2, c3, (v - 0.66) / 0.34);
                }

                vec4 nucShadeVoxel(int packed, vec2 uv) {
                    int mode = (packed >> 8) & 255;
                    float lvl = clamp(float(packed & 255) / 255.0, 0.0, 1.0);
                    if (lvl < 0.01) {
                        discard;
                    }
                    vec2 edge = min(uv, 1.0 - uv);
                    float minE = min(edge.x, edge.y);
                    float maxE = max(edge.x, edge.y);
                    float t = GameTime * 1200.0;

                    float edgeW = 0.045 + 0.055 * lvl;
                    float border = 1.0 - smoothstep(edgeW * 0.45, edgeW, minE);
                    float bracket = (1.0 - smoothstep(0.06, 0.12 + 0.04 * lvl, minE)) * step(maxE, 0.34);

                    float band = (mode == 0)
                            ? fract((uv.x + uv.y) * 5.0 - t * 0.45)
                            : fract((uv.x - uv.y) * 4.0 + t * 0.18);
                    float bandWidth = 0.08 + 0.34 * lvl * lvl;
                    float holoFill = step(band, bandWidth) * smoothstep(0.18, 0.85, lvl) * 0.68;

                    vec2 c = abs(uv - 0.5);
                    float core = (1.0 - smoothstep(0.06, 0.14, c.x + c.y)) * smoothstep(0.72, 0.96, lvl) * 0.75;

                    float mask = max(max(border, bracket), max(holoFill, core));
                    if (mask < 0.28) {
                        discard;
                    }

                    vec3 baseRgb = (mode == 0) ? nucWavefrontColor(lvl) : nucHeatmapColor(lvl);
                    float shimmer = (mode == 0)
                            ? (0.90 + 0.10 * sin(t * 2.2 + (uv.x + uv.y) * 6.28318))
                            : (0.92 + 0.08 * sin(t * 1.4 + (uv.x - uv.y) * 6.28318));
                    float hotWhite = clamp(bracket * 0.25 + core * 0.45 + smoothstep(0.82, 1.0, lvl) * 0.28, 0.0, 0.65);
                    vec3 rgb = mix(baseRgb, vec3(1.0), hotWhite) * shimmer * (0.65 + 0.35 * lvl);
                    return vec4(rgb, 1.0);
                }

                vec4 nucShadeField() {
                    int style = int(nucInfo.x + 0.5);
                    int state = int(nucInfo.y + 0.5);
                    vec2 uv = nucInfo.zw;
                    if (style == 10) {
                        return nucShadeScope(state, uv);
                    }
                    if (style == 9) {
                        return nucShadePin(state, uv);
                    }
                    if (style == 8) {
                        return nucShadeVoxel(state, uv);
                    }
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

                    // Edit-ack shimmer (gentle, brief corner/edge accent — never strobes while pistons run)
                    float effSpeed = speed;

                    // 1. Sleek hairline physical-scale border (0.065 blocks) + delicate corner L-brackets
                    float borderW = 0.065 + boost * 0.025;
                    float border = 1.0 - smoothstep(0.028, borderW, minEdge);
                    float bracketLen = min(1.0, min(faceBlocks.x, faceBlocks.y) * 0.30);
                    float bracket = (1.0 - smoothstep(0.065, 0.12 + boost * 0.03, minEdge)) * step(maxEdge, bracketLen);
                    float frameMask = max(border, bracket);

                    // 2. Subtle slow edge glint (no bright white bars crossing the interior)
                    float scanPhase = fract((bPos.x * 0.09 + bPos.y * 0.14) - t * effSpeed * 0.05);
                    float scanWave = smoothstep(0.955, 0.99, scanPhase)
                            * (1.0 - smoothstep(0.99, 1.0, scanPhase));

                    // 3. Style-specific pattern (discard interior pixels so redstone/pistons stay 100% clear)
                    float pattern = 0.0;
                    if (style == 1) {
                        // Field: delicate hex accent tucked tightly near the corners only
                        float cornerBand = 1.0 - smoothstep(0.4, 1.8, cornerDist);
                        float hexEdge = 1.0 - smoothstep(0.022, 0.055, nucHexGrid(bPos * 1.25));
                        pattern = hexEdge * cornerBand * 0.55 + scanWave * frameMask * 0.45;
                    } else if (style == 2) {
                        // Frame (default): sleek hairline glowing wireframe only — zero interior clutter
                        pattern = scanWave * frameMask * 0.35;
                    } else if (style == 3) {
                        // Grid: crisp 1-block & 4-block blueprint grid across the face
                        vec2 g1 = abs(fract(bPos + 0.5) - 0.5);
                        float fine = 1.0 - smoothstep(0.018, 0.04, min(g1.x, g1.y));
                        vec2 g4 = abs(fract(bPos * 0.25 + 0.5) - 0.5);
                        float major = 1.0 - smoothstep(0.012, 0.028, min(g4.x, g4.y));
                        pattern = max(fine * 0.38, major * 0.72);
                    } else if (style == 4) {
                        // Corners: ultra-clean L-brackets at the 8 corners only
                        frameMask = bracket;
                        pattern = scanWave * bracket * 0.35;
                    } else if (style == 5 || style == 6) {
                        // Wavefront / Heatmap outer frame: subtle hairline + corner brackets so interior voxels stand out
                        frameMask = max(border * 0.68, bracket * 0.90);
                        pattern = 0.0;
                    } else {
                        // Activity (style 7, opt-in): subtle thin dashed outline around actively ticking blocks
                        float dash = step(0.45, fract((bPos.x + bPos.y) * 0.65 - t * 0.25));
                        float thinEdge = (1.0 - smoothstep(0.025, 0.065, minEdge)) * dash;
                        frameMask = max(bracket * 0.75, thinEdge);
                        pattern = 0.0;
                    }

                    float mask = clamp(max(frameMask, pattern), 0.0, 1.0);
                    if (mask < 0.28) {
                        discard;
                    }

                    float pulse = 0.90 + 0.10 * sin(t * max(0.35, effSpeed * 0.5) + (bPos.x + bPos.y) * 0.25);
                    vec3 highlight = mix(accent, vec3(1.0), boost * 0.35);
                    vec3 rgb = mix(primary, highlight, clamp(bracket * 0.40 + scanWave * 0.50 + boost * 0.35, 0.0, 1.0)) * pulse;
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
