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
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.logging.Logger;
import java.util.zip.Deflater;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;
import org.bukkit.Bukkit;
import org.bukkit.entity.Player;

/**
 * Self-contained server-side vanilla resource-pack generator &amp; HTTP server
 * delivering the shared MC 26.3 OIT GLSL containment-field shader, 3D breakpoint
 * reticles, and MC 1.21.4–1.21.11 compatibility overlay on Spigot/Paper. The same HTTP
 * server carries {@link SpigotLiveBridgeApi}.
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
    private static ExecutorService executor;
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
        start(plugin, cfg, Bukkit.getIp(), Bukkit.getPort(), plugin.getLogger());
    }

    /** Starts the HTTP server that the shader pack and the live bridge API share, if either is on. */
    static synchronized void start(
            NucleationSpigotPlugin plugin, SpigotConfig cfg, String bindIp, int mcPort, Logger log) {
        if (server != null) {
            return;
        }
        String enabledProp = System.getProperty("nucleation.pack.enabled");
        boolean packEnabled = enabledProp != null ? !"false".equalsIgnoreCase(enabledProp) : cfg.packEnabled;
        boolean apiEnabled = SpigotLiveBridgeApi.isEnabled(cfg);
        if (!packEnabled && !apiEnabled) {
            return;
        }
        try {
            int autoPort = mcPort > 1024 ? (mcPort - 1) : 25596;
            int cfgPort = cfg.packPort > 0 ? cfg.packPort : autoPort;
            int packPort = Integer.getInteger("nucleation.pack.port", cfgPort);

            if (bindIp == null || bindIp.isBlank()) {
                bindIp = "0.0.0.0";
            }
            InetSocketAddress bindAddr = "0.0.0.0".equals(bindIp)
                    ? new InetSocketAddress(packPort)
                    : new InetSocketAddress(InetAddress.getByName(bindIp), packPort);
            HttpServer srv = HttpServer.create(bindAddr, 16);
            // From here on the port is taken, and stop() gives it back.
            server = srv;
            if (packEnabled) {
                addPack(srv, cfg, bindIp, packPort);
            }
            SpigotLiveBridgeApi.register(srv, plugin, cfg, log);
            // Virtual threads: a few slow downloads must not block the API or other players.
            executor = Executors.newVirtualThreadPerTaskExecutor();
            srv.setExecutor(executor);
            srv.start();
            log.info("HTTP server listening on " + bindIp + ":" + packPort
                    + " (shader pack " + (packEnabled ? packUrl + ", " + packBytes.length + " bytes" : "off")
                    + ", API " + (apiEnabled ? "on" : "off") + ")");
        } catch (Exception e) {
            stop();
            log.warning("Shader pack and API HTTP server disabled (" + e.getMessage() + ")");
        }
    }

    private static void addPack(HttpServer srv, SpigotConfig cfg, String bindIp, int packPort) throws Exception {
        byte[] bytes = buildResourcePackZip();
        packBytes = bytes;
        packSha1Bytes = sha1Bytes(bytes);
        packSha1Hex = toHex(packSha1Bytes);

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
                    exchange.sendResponseHeaders(200, bytes.length);
                    try (OutputStream os = exchange.getResponseBody()) {
                        os.write(bytes);
                    }
                }
            } finally {
                exchange.close();
            }
        });
    }

    public static synchronized void stop() {
        PACK_LOADED_PLAYERS.clear();
        if (server != null) {
            server.stop(0);
            server = null;
        }
        if (executor != null) {
            executor.shutdownNow();
            executor = null;
        }
        // Or a reload that turns the pack off would leave the old one in place.
        packBytes = null;
        packSha1Bytes = null;
        packSha1Hex = null;
        packUrl = null;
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
        files.put("assets/minecraft/shaders/core/item.vsh",
                ensureItemVshVaryingsInitialized(patchedVsh).getBytes(StandardCharsets.UTF_8));
        files.put("assets/minecraft/shaders/core/item.fsh", patchedFsh.getBytes(StandardCharsets.UTF_8));
        files.put("mc121/assets/minecraft/shaders/core/entity.vsh",
                buildMc1216EntityVsh().getBytes(StandardCharsets.UTF_8));
        files.put("mc121/assets/minecraft/shaders/core/entity.fsh",
                buildMc1216EntityFsh().getBytes(StandardCharsets.UTF_8));
        files.put("mc121/assets/minecraft/shaders/core/rendertype_item_entity_translucent_cull.vsh",
                buildMc1216ItemTranslucentVsh().getBytes(StandardCharsets.UTF_8));
        files.put("mc121/assets/minecraft/shaders/core/rendertype_item_entity_translucent_cull.fsh",
                buildMc1216ItemTranslucentFsh().getBytes(StandardCharsets.UTF_8));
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
        HudSpriteAssets.addPackEntries(files);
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
     * Initializes every {@code out} varying at the entry of {@code main()} in {@code item.vsh}
     * so NVIDIA GLSL compilers do not emit {@code C7050} ("might be used before being initialized")
     * warnings around {@code nucVertex()}'s early return.
     */
    private static String ensureItemVshVaryingsInitialized(String vsh) {
        String marker = "void main() {\n    nucVertex();";
        String init = """
                void main() {
                    nucInfo = vec4(0.0);
                    nucMeta = vec3(8.0, 8.0, 0.0);
                    nucViewPos = vec3(0.0);
                    nucViewNormal = vec3(0.0, 1.0, 0.0);
                    nucObjNormal = vec3(0.0, 1.0, 0.0);
                    nucViewTangent = vec3(1.0, 0.0, 0.0);
                    nucDims = vec3(1.0);
                    #ifndef OIT_ALPHA_ONLY
                    sphericalVertexDistance = 0.0;
                    cylindricalVertexDistance = 0.0;
                    lightMapColor = vec4(1.0);
                    overlayColor = vec4(0.0);
                    #endif
                    vertexColor = vec4(1.0);
                    texCoord0 = UV0;
                    #ifdef GLINT
                    texCoordGlint = UV0;
                    #endif
                    nucVertex();""";
        if (vsh.contains(marker)) {
            return vsh.replace(marker, init);
        }
        return vsh.replace("void main() {", init.replace("\n    nucVertex();", ""));
    }

    /**
     * MC 1.21.6–1.21.11 ({@code pack_format 63..75}) compatible entity vertex shader using
     * UBO blocks ({@code DynamicTransforms}, {@code Projection}) and modern {@code fog.glsl}
     * ({@code fog_spherical_distance} / {@code fog_cylindrical_distance}).
     */
    private static String buildMc1216ItemTranslucentVsh() {
        return """
                #version 330
                #moj_import <minecraft:light.glsl>
                #moj_import <minecraft:fog.glsl>
                #moj_import <minecraft:dynamictransforms.glsl>
                #moj_import <minecraft:projection.glsl>

                in vec3 Position;
                in vec4 Color;
                in vec2 UV0;
                in vec2 UV1;
                in ivec2 UV2;
                in vec3 Normal;

                uniform sampler2D Sampler2;

                out float sphericalVertexDistance;
                out float cylindricalVertexDistance;
                out vec4 vertexColor;
                out vec2 texCoord0;
                out vec2 texCoord1;
                out vec2 texCoord2;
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
                        if (bytes.r == 0xf4 || (bytes.r & 0xf0) == 0xd0 || (bytes.r & 0xf0) == 0xb0) {
                            nucInfo = vec4(11.0, 0.0, 0.0, 0.0);
                        } else if ((bytes.r & 0xf0) == 0xc0 || (bytes.r & 0xf0) == 0xa0) {
                            int tag = (bytes.r << 16) | (bytes.g << 8) | bytes.b;
                            nucInfo = vec4(2.0, float((tag >> 15) & 7), 0.0, 0.0);
                            nucMeta = vec3(12.0, 12.0, 0.0);
                        } else if (bytes.r == 0xf7) {
                            nucInfo = vec4(10.0, float((bytes.g << 8) | bytes.b), 0.0, 0.0);
                        } else if (bytes.r == 0xf6) {
                            int pck = (bytes.g << 8) | bytes.b;
                            float xray = (((pck >> 4) & 3) >= 1) ? 1.0 : 0.0;
                            nucInfo = vec4(9.0, float(pck), xray, 0.0);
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

                    sphericalVertexDistance = fog_spherical_distance(Position);
                    cylindricalVertexDistance = fog_cylindrical_distance(Position);
                    vertexColor = nucInfo.x > 0.5
                        ? vec4(1.0)
                        : minecraft_mix_light(Light0_Direction, Light1_Direction, Normal, Color) * texelFetch(Sampler2, UV2 / 16, 0);
                    texCoord0 = UV0;
                    texCoord1 = UV1;
                    texCoord2 = vec2(UV2);
                }
                """;
    }

    private static String buildMc1216ItemTranslucentFsh() {
        String entityFsh = buildMc1216EntityFsh();
        // Reuse the exact same nucShadeField / nucShadePin / nucShadeScope shading core on the item translucent pipeline!
        int mainIdx = entityFsh.indexOf("void main() {");
        String prefix = entityFsh.substring(0, mainIdx)
                .replace("#ifdef DISSOLVE\nuniform sampler2D DissolveMaskSampler;\n#endif\n", "")
                .replace("#ifdef PER_FACE_LIGHTING\nin vec4 vertexPerFaceColorBack;\nin vec4 vertexPerFaceColorFront;\n#else\nin vec4 vertexColor;\n#endif\n", "in vec4 vertexColor;\n")
                .replace("#ifndef EMISSIVE\nin vec4 lightMapColor;\n#endif\n", "")
                .replace("#ifndef NO_OVERLAY\nin vec4 overlayColor;\n#endif\n", "in vec2 texCoord1;\n");
        return prefix + """
                void main() {
                    if (nucInfo.x > 0.5) {
                        fragColor = nucShadeField();
                        return;
                    }
                    vec4 color = texture(Sampler0, texCoord0) * vertexColor * ColorModulator;
                    if (color.a < 0.1) {
                        discard;
                    }
                    fragColor = apply_fog(color, sphericalVertexDistance, cylindricalVertexDistance, FogEnvironmentalStart, FogEnvironmentalEnd, FogRenderDistanceStart, FogRenderDistanceEnd, FogColor);
                }
                """;
    }

    private static String buildMc1216EntityVsh() {
        return """
                #version 330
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

                out float sphericalVertexDistance;
                out float cylindricalVertexDistance;
                #ifdef PER_FACE_LIGHTING
                out vec4 vertexPerFaceColorBack;
                out vec4 vertexPerFaceColorFront;
                #else
                out vec4 vertexColor;
                #endif
                #ifndef EMISSIVE
                out vec4 lightMapColor;
                #endif
                #ifndef NO_OVERLAY
                out vec4 overlayColor;
                #endif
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
                    sphericalVertexDistance = 0.0;
                    cylindricalVertexDistance = 0.0;
                    #ifdef PER_FACE_LIGHTING
                    vertexPerFaceColorBack = vec4(1.0);
                    vertexPerFaceColorFront = vec4(1.0);
                    #else
                    vertexColor = vec4(1.0);
                    #endif
                    #ifndef EMISSIVE
                    lightMapColor = vec4(1.0);
                    #endif
                    #ifndef NO_OVERLAY
                    overlayColor = vec4(0.0);
                    #endif
                    texCoord0 = UV0;
                    nucInfo = vec4(0.0);
                    nucMeta = vec3(8.0, 8.0, 0.0);

                    if (UV2.x == 240 && UV2.y == 208) {
                        ivec3 bytes = ivec3(round(Color.rgb * 255.0));
                        if (bytes.r == 0xf4) {
                            nucInfo = vec4(11.0, 0.0, 0.0, 0.0);
                        } else if ((bytes.r & 0xf0) == 0xd0 || (bytes.r & 0xf0) == 0xb0) {
                            nucInfo = vec4(11.0, 0.0, 0.0, 0.0);
                        } else if ((bytes.r & 0xf0) == 0xc0 || (bytes.r & 0xf0) == 0xa0) {
                            int tag = (bytes.r << 16) | (bytes.g << 8) | bytes.b;
                            nucInfo = vec4(2.0, float((tag >> 15) & 7), 0.0, 0.0);
                            nucMeta = vec3(12.0, 12.0, 0.0);
                        } else if (bytes.r == 0xf7) {
                            nucInfo = vec4(10.0, float((bytes.g << 8) | bytes.b), 0.0, 0.0);
                        } else if (bytes.r == 0xf6) {
                            int pck = (bytes.g << 8) | bytes.b;
                            float xray = (((pck >> 4) & 3) >= 1) ? 1.0 : 0.0;
                            nucInfo = vec4(9.0, float(pck), xray, 0.0);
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

                    sphericalVertexDistance = fog_spherical_distance(Position);
                    cylindricalVertexDistance = fog_cylindrical_distance(Position);
                    vec4 nucCol = nucInfo.x > 0.5 ? vec4(1.0) : Color;
                    #ifdef PER_FACE_LIGHTING
                    vec2 light = minecraft_compute_light(Light0_Direction, Light1_Direction, Normal);
                    vertexPerFaceColorBack = nucInfo.x > 0.5 ? vec4(1.0) : minecraft_mix_light_separate(-light, Color);
                    vertexPerFaceColorFront = nucInfo.x > 0.5 ? vec4(1.0) : minecraft_mix_light_separate(light, Color);
                    #elif defined(NO_CARDINAL_LIGHTING)
                    vertexColor = nucCol;
                    #else
                    vertexColor = minecraft_mix_light(Light0_Direction, Light1_Direction, Normal, nucCol);
                    #endif
                    #ifndef EMISSIVE
                    lightMapColor = texelFetch(Sampler2, UV2 / 16, 0);
                    #endif
                    #ifndef NO_OVERLAY
                    overlayColor = texelFetch(Sampler1, UV1, 0);
                    #endif
                    #ifdef APPLY_TEXTURE_MATRIX
                    texCoord0 = (TextureMat * vec4(UV0, 0.0, 1.0)).xy;
                    #else
                    texCoord0 = UV0;
                    #endif
                }
                """;
    }

    /**
     * MC 1.21.6–1.21.11 ({@code pack_format 63..75}) compatible entity fragment shader using
     * UBO blocks ({@code DynamicTransforms}, {@code Globals}) and {@code apply_fog(...)}.
     */
    private static String buildMc1216EntityFsh() {
        return """
                #version 330
                #moj_import <minecraft:fog.glsl>
                #moj_import <minecraft:dynamictransforms.glsl>
                #moj_import <minecraft:globals.glsl>

                uniform sampler2D Sampler0;
                #ifdef DISSOLVE
                uniform sampler2D DissolveMaskSampler;
                #endif

                in float sphericalVertexDistance;
                in float cylindricalVertexDistance;
                #ifdef PER_FACE_LIGHTING
                in vec4 vertexPerFaceColorBack;
                in vec4 vertexPerFaceColorFront;
                #else
                in vec4 vertexColor;
                #endif
                #ifndef EMISSIVE
                in vec4 lightMapColor;
                #endif
                #ifndef NO_OVERLAY
                in vec4 overlayColor;
                #endif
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

                vec4 nucShadePin(int pck, vec2 uv) {
                    int cid = (pck >> 8) & 15;
                    int pinState = (pck >> 4) & 3;
                    int sig = pck & 15;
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

                vec4 nucShadeScope(int pck, vec2 uv) {
                    int val = (pck >> 12) & 15;
                    int prev = (pck >> 8) & 15;
                    int cid = (pck >> 4) & 15;
                    vec3 chCol = nucChannelColor(cid);
                    float yNorm = 1.0 - uv.y;
                    float ySig = (yNorm - 0.08) / 0.84 * 15.0;
                    vec3 bg = vec3(0.05, 0.07, 0.11);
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
                    return vec4(mix(bg, mix(chCol, vec3(1.0), 0.30), trace), 0.94);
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
                    if (style == 10) return nucShadeScope(state, uv);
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
                    if (nucInfo.x > 0.5) {
                        vec4 nucColor = nucShadeField();
                        fragColor = apply_fog(nucColor, sphericalVertexDistance, cylindricalVertexDistance,
                                FogEnvironmentalStart, FogEnvironmentalEnd, FogRenderDistanceStart, FogRenderDistanceEnd, FogColor);
                        return;
                    }
                    vec4 color = texture(Sampler0, texCoord0);
                    #ifdef ALPHA_CUTOUT
                    if (color.a < ALPHA_CUTOUT) discard;
                    #endif
                    #ifdef PER_FACE_LIGHTING
                    vec4 faceVertexColor = gl_FrontFacing ? vertexPerFaceColorFront : vertexPerFaceColorBack;
                    #else
                    vec4 faceVertexColor = vertexColor;
                    #endif
                    #ifdef DISSOLVE
                    if (faceVertexColor.a < texture(DissolveMaskSampler, texCoord0).a) discard;
                    faceVertexColor.a = 1.0;
                    #endif
                    color *= faceVertexColor * ColorModulator;
                    #ifndef NO_OVERLAY
                    color.rgb = mix(overlayColor.rgb, color.rgb, overlayColor.a);
                    #endif
                    #ifndef EMISSIVE
                    color *= lightMapColor;
                    #endif
                    fragColor = apply_fog(color, sphericalVertexDistance, cylindricalVertexDistance,
                            FogEnvironmentalStart, FogEnvironmentalEnd, FogRenderDistanceStart, FogRenderDistanceEnd, FogColor);
                }
                """;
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
