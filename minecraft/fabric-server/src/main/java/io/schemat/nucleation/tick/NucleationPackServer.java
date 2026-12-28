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
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.zip.Deflater;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;
import net.minecraft.network.chat.Component;
import net.minecraft.network.protocol.common.ClientboundResourcePackPushPacket;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerPlayer;

/**
 * Self-contained server-side vanilla resource-pack generator &amp; HTTP server
 * that delivers the shared MC 26.3 OIT GLSL Nucleation containment-field shader
 * and 3D holographic breakpoint reticles directly to vanilla clients.
 */
public final class NucleationPackServer {
    public static final int MAGIC_MASK = NucleationShaderSource.MAGIC_MASK;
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

    public static final UUID PACK_UUID = UUID.nameUUIDFromBytes("nucleation-region-shader-v1".getBytes(StandardCharsets.UTF_8));
    private static final java.util.Set<UUID> PACK_LOADED_PLAYERS = java.util.concurrent.ConcurrentHashMap.newKeySet();

    private static HttpServer server;
    private static ExecutorService executor;
    private static byte[] packBytes;
    private static String packSha1;
    private static String packUrl;
    private static int packPort;

    private NucleationPackServer() {}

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

    public static synchronized void start(MinecraftServer mcServer) {
        if (server != null) {
            return;
        }
        NucleationConfig cfg = NucleationConfig.get();
        String enabledProp = System.getProperty("nucleation.pack.enabled");
        boolean packEnabled = enabledProp != null ? !"false".equalsIgnoreCase(enabledProp) : cfg.packEnabled;
        boolean apiEnabled = LiveBridgeApi.isEnabled(cfg);
        if (!packEnabled && !apiEnabled) {
            return;
        }
        try {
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

            HttpServer http = HttpServer.create(bindAddr, 0);
            // From here on the port is taken, and stop() gives it back.
            server = http;
            if (packEnabled) {
                addPack(http, cfg, bindIp);
            }
            LiveBridgeApi.register(http, mcServer, cfg);
            // Virtual threads: a few slow downloads must not block the API or other players.
            executor = Executors.newVirtualThreadPerTaskExecutor();
            http.setExecutor(executor);
            http.start();
            NucleationTickMod.LOGGER.info(
                    "[nucleation-tick] HTTP server listening on {}:{} (shader pack {}, API {})",
                    bindIp, packPort,
                    packEnabled ? packUrl + ", " + packBytes.length + " bytes" : "off",
                    apiEnabled ? "on" : "off"
            );
        } catch (Exception e) {
            NucleationTickMod.LOGGER.warn(
                    "[nucleation-tick] Could not start the shader pack and API HTTP server: {}", e.getMessage());
            stop();
        }
    }

    private static void addPack(HttpServer http, NucleationConfig cfg, String bindIp) throws Exception {
        final byte[] bytes = buildResourcePackZip();
        packBytes = bytes;
        packSha1 = sha1Hex(bytes);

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
    }

    public static synchronized void stop() {
        if (server != null) {
            server.stop(0);
            server = null;
        }
        if (executor != null) {
            executor.shutdownNow();
            executor = null;
        }
        packBytes = null;
        packSha1 = null;
        packUrl = null;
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
                "Nucleation Region Shader — renders glowing holographic containment fields & 3D debugger reticles."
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
        String patchedVsh = ensureVaryingsInitialized(NucleationShaderSource.patchVertexShader(baseVsh));
        String patchedFsh = NucleationShaderSource.patchFragmentShader(baseFsh);

        Map<String, byte[]> files = new LinkedHashMap<>();
        files.put("pack.mcmeta", ("""
                {
                  "pack": {
                    "pack_format": 104,
                    "min_format": 46,
                    "max_format": 104,
                    "supported_formats": {"min_inclusive": 46, "max_inclusive": 104},
                    "description": "Nucleation Region & Debugger Shader (MC 1.21.4 - 26.x)"
                  },
                  "overlays": {
                    "entries": [
                      {
                        "directory": "mc121",
                        "formats": {"min_inclusive": 46, "max_inclusive": 75},
                        "min_format": 46,
                        "max_format": 75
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
        NucleationHudAssets.addPackEntries(files);
        WandItemAssets.addPackEntries(files);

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

    /**
     * Explicitly initializes all custom Nucleation vertex-shader {@code out} varyings at
     * the very start of {@code main()} before any helper call or branch so NVIDIA GLSL
     * linkers never emit {@code warning C7050: "_interface_variable_07.xz" might be used
     * before being initialized}.
     */
    private static String ensureVaryingsInitialized(String patchedVsh) {
        String init = """
                void main() {
                    nucInfo = vec4(0.0);
                    nucMeta = vec3(8.0, 8.0, 0.0);
                    nucViewPos = vec3(0.0);
                    nucViewNormal = vec3(0.0, 1.0, 0.0);
                    nucObjNormal = vec3(0.0, 1.0, 0.0);
                    nucViewTangent = vec3(1.0, 0.0, 0.0);
                    nucDims = vec3(1.0);""";
        int idx = patchedVsh.indexOf("void main() {");
        if (idx >= 0) {
            return patchedVsh.substring(0, idx) + init + patchedVsh.substring(idx + "void main() {".length());
        }
        return patchedVsh;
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
}
