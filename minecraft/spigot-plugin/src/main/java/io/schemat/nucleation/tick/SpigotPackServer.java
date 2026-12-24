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
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.Executors;
import java.util.zip.Deflater;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;
import org.bukkit.Bukkit;
import org.bukkit.entity.Player;

/**
 * Self-contained server-side vanilla resource-pack generator &amp; HTTP server
 * delivering the shared MC 26.3 OIT GLSL containment-field shader, 3D breakpoint
 * reticles, and MC 1.21.4–1.21.11 compatibility overlay on Spigot/Paper.
 */
public final class SpigotPackServer {
    public static final int MAGIC_PREFIX = NucleationShaderSource.MAGIC_PREFIX;
    public static final int SCOPE_MAGIC_PREFIX = NucleationShaderSource.SCOPE_MAGIC_PREFIX;
    public static final int PIN_MAGIC_PREFIX = NucleationShaderSource.PIN_MAGIC_PREFIX;
    public static final int VOXEL_MAGIC_PREFIX = NucleationShaderSource.VOXEL_MAGIC_PREFIX;
    public static final int SCOPE_COLUMNS = NucleationShaderSource.SCOPE_COLUMNS;

    public static final int VOXEL_MODE_WAVEFRONT = NucleationShaderSource.VOXEL_MODE_WAVEFRONT;
    public static final int VOXEL_MODE_HEATMAP = NucleationShaderSource.VOXEL_MODE_HEATMAP;

    public static final int STYLE_OFF = NucleationShaderSource.STYLE_OFF;
    public static final int STYLE_FIELD = NucleationShaderSource.STYLE_FIELD;
    public static final int STYLE_FRAME = NucleationShaderSource.STYLE_FRAME;
    public static final int STYLE_GRID = NucleationShaderSource.STYLE_GRID;
    public static final int STYLE_CORNERS = NucleationShaderSource.STYLE_CORNERS;
    public static final int STYLE_WAVEFRONT = NucleationShaderSource.STYLE_WAVEFRONT;
    public static final int STYLE_HEATMAP = NucleationShaderSource.STYLE_HEATMAP;
    public static final int STYLE_ACTIVITY = NucleationShaderSource.STYLE_ACTIVITY;
    public static final int STYLE_OPTICS = NucleationShaderSource.STYLE_OPTICS;
    public static final int STYLE_PLASMA = NucleationShaderSource.STYLE_PLASMA;
    public static final int STYLE_CRYSTAL = NucleationShaderSource.STYLE_CRYSTAL;
    public static final int STYLE_SINGULARITY = NucleationShaderSource.STYLE_SINGULARITY;
    public static final int STYLE_MANDELBULB = NucleationShaderSource.STYLE_MANDELBULB;

    public static final int STATE_DYNAMIC = NucleationShaderSource.STATE_DYNAMIC;
    public static final int STATE_LIVE_COMPILED = NucleationShaderSource.STATE_LIVE_COMPILED;
    public static final int STATE_CRANELIFT_JIT = NucleationShaderSource.STATE_CRANELIFT_JIT;
    public static final int STATE_WARPING = NucleationShaderSource.STATE_WARPING;
    public static final int STATE_PAUSED = NucleationShaderSource.STATE_PAUSED;
    public static final int STATE_SLOWMO = NucleationShaderSource.STATE_SLOWMO;
    public static final int STATE_BREAKPOINT_HIT = NucleationShaderSource.STATE_BREAKPOINT_HIT;

    public static final UUID PACK_UUID =
            UUID.nameUUIDFromBytes("nucleation-region-shader-v1".getBytes(StandardCharsets.UTF_8));
    private static final Set<UUID> PACK_LOADED_PLAYERS = ConcurrentHashMap.newKeySet();

    private static HttpServer server;
    private static byte[] packBytes;
    private static byte[] packSha1Bytes;
    private static String packSha1Hex;
    private static String packUrl;

    private SpigotPackServer() {}

    public static int encodeColor(int style, int state, int intensity) {
        return NucleationShaderSource.encodeColor(style, state, intensity);
    }

    public static int encodeScopeSlice(int val, int prevVal, int colorId, int flags) {
        return NucleationShaderSource.encodeScopeSlice(val, prevVal, colorId, flags);
    }

    public static int encodeProbePin(int colorId, int signal) {
        return NucleationShaderSource.encodeProbePin(colorId, signal);
    }

    public static int encodeProbePin(int colorId, int signal, int pinState) {
        return NucleationShaderSource.encodeProbePin(colorId, signal, pinState);
    }

    public static int encodeActivityVoxel(int mode, int intensity) {
        return NucleationShaderSource.encodeActivityVoxel(mode, intensity);
    }

    public static synchronized boolean isReady() {
        return server != null && packBytes != null && packUrl != null;
    }

    public static synchronized String getPackUrl() {
        return packUrl;
    }

    public static synchronized void start(NucleationSpigotPlugin plugin, SpigotConfig cfg) {
        if (server != null) {
            return;
        }
        String enabledProp = System.getProperty("nucleation.pack.enabled");
        boolean enabled = enabledProp != null ? !"false".equalsIgnoreCase(enabledProp) : cfg.packEnabled;
        if (!enabled) {
            return;
        }
        try {
            packBytes = buildResourcePackZip();
            packSha1Bytes = sha1Bytes(packBytes);
            packSha1Hex = toHex(packSha1Bytes);

            int mcPort = Bukkit.getPort();
            int autoPort = mcPort > 1024 ? (mcPort - 1) : 25596;
            int cfgPort = cfg.packPort > 0 ? cfg.packPort : autoPort;
            int packPort = Integer.getInteger("nucleation.pack.port", cfgPort);

            String bindIp = Bukkit.getIp();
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
            String path = "/nucleation-shader-" + packSha1Hex.substring(0, 12) + ".zip";
            String explicitUrl = System.getProperty("nucleation.pack.url");
            if (explicitUrl == null || explicitUrl.isBlank()) {
                explicitUrl = cfg.packUrl;
            }
            packUrl = (explicitUrl != null && !explicitUrl.isBlank())
                    ? explicitUrl
                    : "http://" + publicHost + ":" + packPort + path;

            HttpServer srv = HttpServer.create(bindAddr, 16);
            srv.createContext("/", exchange -> {
                try {
                    String method = exchange.getRequestMethod();
                    if (!"GET".equalsIgnoreCase(method) && !"HEAD".equalsIgnoreCase(method)) {
                        exchange.sendResponseHeaders(405, -1);
                        return;
                    }
                    exchange.getResponseHeaders().set("Content-Type", "application/zip");
                    exchange.getResponseHeaders().set("Cache-Control", "public, max-age=86400");
                    if ("HEAD".equalsIgnoreCase(method)) {
                        exchange.sendResponseHeaders(200, -1);
                    } else {
                        exchange.sendResponseHeaders(200, packBytes.length);
                        try (OutputStream os = exchange.getResponseBody()) {
                            os.write(packBytes);
                        }
                    }
                } finally {
                    exchange.close();
                }
            });
            SpigotLiveBridgeApi.register(srv, plugin, cfg);
            srv.setExecutor(Executors.newFixedThreadPool(2, r -> {
                Thread t = new Thread(r, "nucleation-pack-http");
                t.setDaemon(true);
                return t;
            }));
            srv.start();
            server = srv;
            plugin.getLogger().info("Shader resource pack server listening on "
                    + bindIp + ":" + packPort + " (" + packUrl + ", " + packBytes.length + " bytes)");
        } catch (Exception e) {
            plugin.getLogger().warning("Shader pack HTTP server disabled (" + e.getMessage() + ")");
        }
    }

    public static synchronized void stop() {
        PACK_LOADED_PLAYERS.clear();
        if (server != null) {
            server.stop(0);
            server = null;
        }
    }

    public static void pushToPlayer(Player player) {
        if (!isReady() || player == null) {
            return;
        }
        player.setResourcePack(
                PACK_UUID,
                packUrl,
                packSha1Bytes,
                "Nucleation region containment & 3D debugger shader (optional)",
                false
        );
    }

    public static void markPackLoaded(UUID playerUuid, boolean loaded) {
        if (loaded) {
            PACK_LOADED_PLAYERS.add(playerUuid);
        } else {
            PACK_LOADED_PLAYERS.remove(playerUuid);
        }
    }

    public static boolean hasPackLoaded(UUID playerUuid) {
        return PACK_LOADED_PLAYERS.contains(playerUuid);
    }

    public static void onPlayerDisconnect(UUID playerUuid) {
        PACK_LOADED_PLAYERS.remove(playerUuid);
    }

    private static byte[] buildResourcePackZip() throws IOException {
        String baseVsh = readResource("/nucleation/base_shaders/item.vsh");
        String baseFsh = readResource("/nucleation/base_shaders/item.fsh");
        String patchedVsh = NucleationShaderSource.patchVertexShader(baseVsh);
        String patchedFsh = NucleationShaderSource.patchFragmentShader(baseFsh);

        Map<String, byte[]> files = new LinkedHashMap<>();
        files.put("pack.mcmeta", ("""
                {
                  "pack": {
                    "pack_format": 97,
                    "min_format": 46,
                    "max_format": 97,
                    "supported_formats": {"min_inclusive": 46, "max_inclusive": 97},
                    "description": "Nucleation Region & Debugger Shader (MC 1.21.4 - 26.x)"
                  },
                  "overlays": {
                    "entries": [
                      {
                        "directory": "mc121",
                        "formats": {"min_inclusive": 46, "max_inclusive": 75}
                      }
                    ]
                  }
                }
                """).getBytes(StandardCharsets.UTF_8));
        files.put("assets/minecraft/shaders/core/item.vsh", patchedVsh.getBytes(StandardCharsets.UTF_8));
        files.put("assets/minecraft/shaders/core/item.fsh", patchedFsh.getBytes(StandardCharsets.UTF_8));
        files.put("mc121/assets/minecraft/shaders/core/entity.vsh",
                NucleationShaderSource.buildMc121EntityVsh().getBytes(StandardCharsets.UTF_8));
        files.put("mc121/assets/minecraft/shaders/core/entity.fsh",
                NucleationShaderSource.buildMc121EntityFsh().getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/models/region_field.json",
                NucleationShaderSource.buildRegionModelJson().getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/items/region_field.json",
                NucleationShaderSource.buildRegionItemJson().getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/models/scope_lane.json",
                NucleationShaderSource.buildScopeLaneModelJson().getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/items/scope_lane.json",
                NucleationShaderSource.buildScopeLaneItemJson().getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/textures/item/region_field.png",
                NucleationShaderSource.buildTranslucentWhitePng16());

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

    private static String readResource(String path) throws IOException {
        try (InputStream is = SpigotPackServer.class.getResourceAsStream(path)) {
            if (is == null) {
                throw new IOException("Missing bundled base shader resource: " + path);
            }
            return new String(is.readAllBytes(), StandardCharsets.UTF_8);
        }
    }

    private static byte[] sha1Bytes(byte[] data) {
        try {
            return MessageDigest.getInstance("SHA-1").digest(data);
        } catch (Exception e) {
            throw new RuntimeException(e);
        }
    }

    private static String toHex(byte[] bytes) {
        StringBuilder sb = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) {
            sb.append(String.format("%02x", b));
        }
        return sb.toString();
    }
}
