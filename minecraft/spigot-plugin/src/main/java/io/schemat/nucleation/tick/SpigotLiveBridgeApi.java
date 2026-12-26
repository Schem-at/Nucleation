package io.schemat.nucleation.tick;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.JsonSyntaxException;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.reflect.Field;
import java.net.InetAddress;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;
import java.util.function.Supplier;
import org.bukkit.Bukkit;
import org.bukkit.World;
import org.bukkit.entity.Player;

/**
 * HTTP/JSON live server bridge &amp; Web Workbench mounted on {@link SpigotPackServer}
 * under {@code /}, {@code /workbench}, and {@code /api/v1/*} (including all 9
 * {@code /api/v1/core/*} endpoints), matching the Fabric mod schema 1:1.
 */
final class SpigotLiveBridgeApi {
    private static final Gson GSON = new GsonBuilder().create();
    private static final int MAX_BODY_BYTES = 65_536;
    private static final int MAX_UPLOAD_BYTES = 20 * 1024 * 1024;
    private static final String WORKBENCH_RESOURCE = "/nucleation/workbench/index.html";

    private SpigotLiveBridgeApi() {}

    static void register(HttpServer http, NucleationSpigotPlugin plugin, SpigotConfig cfg) {
        String enabledProp = System.getProperty("nucleation.api.enabled");
        boolean enabled = enabledProp != null ? !"false".equalsIgnoreCase(enabledProp) : cfg.apiEnabled;
        if (!enabled) {
            return;
        }
        String tokenProp = System.getProperty("nucleation.api.token");
        final String token = (tokenProp != null && !tokenProp.isBlank())
                ? tokenProp.trim()
                : (cfg.apiToken != null ? cfg.apiToken.trim() : "");
        String allowRemoteProp = System.getProperty("nucleation.api.allowRemote");
        final boolean allowRemote = allowRemoteProp != null
                ? "true".equalsIgnoreCase(allowRemoteProp)
                : cfg.apiAllowRemote;

        mountWorkbenchRoot(http, plugin);

        http.createContext("/api/v1/", exchange -> {
            try {
                addCorsHeaders(exchange);
                String method = exchange.getRequestMethod().toUpperCase(Locale.ROOT);
                if ("OPTIONS".equals(method)) {
                    exchange.sendResponseHeaders(204, -1);
                    return;
                }
                if (!isAuthorized(exchange, token, allowRemote)) {
                    sendJson(exchange, 403, errorObj("forbidden: configure api.token (Bearer) or connect from localhost"));
                    return;
                }

                String rawPath = exchange.getRequestURI().getRawPath();
                String sub = rawPath.startsWith("/api/v1/") ? rawPath.substring("/api/v1/".length()) : "";
                while (sub.endsWith("/")) {
                    sub = sub.substring(0, sub.length() - 1);
                }

                if (sub.startsWith("core/")) {
                    handleCoreEndpoint(exchange, plugin, method, sub.substring("core/".length()));
                    return;
                }

                if ("GET".equals(method) && "health".equals(sub)) {
                    JsonObject res = runOnMain(plugin, () -> {
                        JsonObject o = new JsonObject();
                        o.addProperty("ok", true);
                        o.addProperty("platform", "spigot");
                        o.addProperty("version", plugin.getDescription().getVersion());
                        o.addProperty("regions", SpigotRegionManager.all().size());
                        o.addProperty("packUrl", SpigotPackServer.getPackUrl());
                        o.addProperty("nativeLoaded", NativeTickBridge.isLoaded());
                        return o;
                    });
                    sendJson(exchange, 200, res);
                    return;
                }

                if ("GET".equals(method) && "regions".equals(sub)) {
                    JsonObject res = runOnMain(plugin, () -> {
                        JsonObject o = new JsonObject();
                        JsonArray arr = new JsonArray();
                        for (SpigotRegionEngine r : SpigotRegionManager.all()) {
                            arr.add(regionSummary(r));
                        }
                        o.add("regions", arr);
                        return o;
                    });
                    sendJson(exchange, 200, res);
                    return;
                }

                if (sub.startsWith("regions/")) {
                    String rest = sub.substring("regions/".length());
                    int slash = rest.indexOf('/');
                    String regionName = decodePart(slash >= 0 ? rest.substring(0, slash) : rest);
                    String tail = slash >= 0 ? rest.substring(slash + 1) : "";

                    if ("GET".equals(method) && tail.isEmpty()) {
                        JsonObject res = runOnMain(plugin, () -> {
                            SpigotRegionEngine r = SpigotRegionManager.get(regionName);
                            return r == null ? null : regionSummary(r);
                        });
                        if (res == null) {
                            sendJson(exchange, 404, errorObj("region not found: " + regionName));
                        } else {
                            sendJson(exchange, 200, res);
                        }
                        return;
                    }

                    if ("GET".equals(method) && "probes".equals(tail)) {
                        JsonObject res = runOnMain(plugin, () -> {
                            SpigotRegionEngine r = SpigotRegionManager.get(regionName);
                            return r == null ? null : probesJson(r);
                        });
                        if (res == null) {
                            sendJson(exchange, 404, errorObj("region not found: " + regionName));
                        } else {
                            sendJson(exchange, 200, res);
                        }
                        return;
                    }

                    if ("GET".equals(method) && "vcd".equals(tail)) {
                        String vcd = runOnMain(plugin, () -> {
                            SpigotRegionEngine r = SpigotRegionManager.get(regionName);
                            return r == null ? null : r.exportProbesVcdString();
                        });
                        if (vcd == null) {
                            sendJson(exchange, 404, errorObj("region not found: " + regionName));
                        } else {
                            sendText(exchange, 200, "text/plain; charset=utf-8", vcd);
                        }
                        return;
                    }

                    if ("POST".equals(method) && "visual".equals(tail)) {
                        String body = readBody(exchange);
                        JsonObject req = body.isBlank()
                                ? new JsonObject()
                                : JsonParser.parseString(body).getAsJsonObject();
                        JsonObject res = runOnMain(plugin, () -> executeVisual(plugin, regionName, req));
                        int code = res.has("statusCode") ? res.remove("statusCode").getAsInt() : 200;
                        sendJson(exchange, code, res);
                        return;
                    }

                    if ("POST".equals(method) && "action".equals(tail)) {
                        String body = readBody(exchange);
                        JsonObject req = body.isBlank()
                                ? new JsonObject()
                                : JsonParser.parseString(body).getAsJsonObject();
                        JsonObject res = runOnMain(plugin, () -> executeAction(plugin, regionName, req));
                        int code = res.has("statusCode") ? res.remove("statusCode").getAsInt() : 200;
                        sendJson(exchange, code, res);
                        return;
                    }
                }

                sendJson(exchange, 404, errorObj("unknown endpoint: " + method + " " + rawPath));
            } catch (Exception e) {
                try {
                    sendJson(exchange, 500, errorObj(e.getMessage() != null ? e.getMessage() : e.toString()));
                } catch (IOException ignored) {
                }
            } finally {
                exchange.close();
            }
        });
        plugin.getLogger().info("Live bridge API & Web Workbench mounted at /, /workbench, /api/v1/* (auth="
                + (token.isEmpty() ? (allowRemote ? "open" : "loopback-only") : "bearer-token") + ")");
    }

    /**
     * Mounts the shared Web Workbench HTML on {@code /}, {@code /workbench}, {@code /workbench/},
     * and {@code /index.html} while preserving shader pack {@code .zip} downloads served by
     * {@link SpigotPackServer}.
     */
    private static void mountWorkbenchRoot(HttpServer http, NucleationSpigotPlugin plugin) {
        final byte[] workbenchHtml = loadWorkbenchHtml();
        final byte[] shaderPackBytes = readPackBytesReflective();
        try {
            http.removeContext("/");
        } catch (IllegalArgumentException ignored) {
        }
        http.createContext("/", exchange -> {
            try {
                String method = exchange.getRequestMethod().toUpperCase(Locale.ROOT);
                String rawPath = exchange.getRequestURI().getRawPath();
                if ("/favicon.ico".equals(rawPath)) {
                    exchange.sendResponseHeaders(204, -1);
                    return;
                }
                if (rawPath != null && rawPath.endsWith(".zip") && shaderPackBytes != null) {
                    if (!"GET".equals(method) && !"HEAD".equals(method)) {
                        exchange.sendResponseHeaders(405, -1);
                        return;
                    }
                    exchange.getResponseHeaders().set("Content-Type", "application/zip");
                    exchange.getResponseHeaders().set("Cache-Control", "public, max-age=86400, immutable");
                    if ("HEAD".equals(method)) {
                        exchange.sendResponseHeaders(200, -1);
                    } else {
                        exchange.sendResponseHeaders(200, shaderPackBytes.length);
                        try (OutputStream os = exchange.getResponseBody()) {
                            os.write(shaderPackBytes);
                        }
                    }
                    return;
                }
                if (!"/".equals(rawPath)
                        && !"/workbench".equals(rawPath)
                        && !"/workbench/".equals(rawPath)
                        && !"/index.html".equals(rawPath)) {
                    sendText(exchange, 404, "text/plain; charset=utf-8", "Not found: " + rawPath);
                    return;
                }
                if (!"GET".equals(method) && !"HEAD".equals(method)) {
                    exchange.sendResponseHeaders(405, -1);
                    return;
                }
                byte[] html = workbenchHtml != null ? workbenchHtml : loadWorkbenchHtml();
                if (html == null) {
                    sendText(exchange, 500, "text/plain; charset=utf-8",
                            "Nucleation Web Workbench resource missing: " + WORKBENCH_RESOURCE);
                    return;
                }
                exchange.getResponseHeaders().set("Content-Type", "text/html; charset=utf-8");
                exchange.getResponseHeaders().set("Cache-Control", "no-store");
                if ("HEAD".equals(method)) {
                    exchange.sendResponseHeaders(200, -1);
                    return;
                }
                exchange.sendResponseHeaders(200, html.length);
                try (OutputStream os = exchange.getResponseBody()) {
                    os.write(html);
                }
            } catch (Exception e) {
                plugin.getLogger().warning("Workbench HTTP handler error: " + e.getMessage());
            } finally {
                exchange.close();
            }
        });
    }

    private static byte[] loadWorkbenchHtml() {
        try (InputStream is = SpigotLiveBridgeApi.class.getResourceAsStream(WORKBENCH_RESOURCE)) {
            return is != null ? is.readAllBytes() : null;
        } catch (IOException ignored) {
            return null;
        }
    }

    private static byte[] readPackBytesReflective() {
        try {
            Field f = SpigotPackServer.class.getDeclaredField("packBytes");
            f.setAccessible(true);
            Object v = f.get(null);
            return v instanceof byte[] b ? b : null;
        } catch (ReflectiveOperationException ignored) {
            return null;
        }
    }

    // -------------------------------------------------------------------------
    // /api/v1/core/* Endpoints (1:1 parity with Web Workbench index.html)
    // -------------------------------------------------------------------------

    private static void handleCoreEndpoint(HttpExchange exchange, NucleationSpigotPlugin plugin,
                                           String method, String corePath) throws Exception {
        if ("GET".equals(method) && "capabilities".equals(corePath)) {
            String json = NucleationPresets.capabilitiesJson(NucleationCoreBridge.isAvailable());
            sendText(exchange, 200, "application/json; charset=utf-8", json);
            return;
        }

        if (!NucleationCoreBridge.isAvailable()) {
            sendJson(exchange, 503, errorObj("Nucleation core native library is unavailable on this server"));
            return;
        }

        if ("POST".equals(method) && "sdf".equals(corePath)) {
            JsonObject req;
            try {
                req = parseJsonObject(readBody(exchange));
            } catch (IllegalArgumentException | JsonSyntaxException | IllegalStateException e) {
                sendJson(exchange, 400, errorObj("invalid JSON body: " + e.getMessage()));
                return;
            }
            String expr = strField(req, "expr", "");
            String presetName = strField(req, "preset", "");
            if (expr.isBlank() && !presetName.isBlank()) {
                var opt = NucleationPresets.findSdfPreset(presetName);
                if (opt.isEmpty()) {
                    sendJson(exchange, 400, errorObj("unknown SDF preset: " + presetName));
                    return;
                }
                expr = opt.get().expr();
            }
            if (expr.isBlank()) {
                sendJson(exchange, 400, errorObj("missing 'expr' or valid 'preset'"));
                return;
            }
            int radius = Math.max(2, Math.min(64, intField(req, "radius", 16)));
            String material = NucleationPresets.resolveMaterialJson(strField(req, "material", "minecraft:stone"));
            String playerName = strField(req, "player", "");
            boolean ghost = boolField(req, "ghost", true);
            String label = !presetName.isBlank() ? "sdf:" + presetName : "sdf:web";

            long t0 = System.nanoTime();
            byte[] out;
            try {
                out = NucleationCoreBridge.nativeGenerateSdf(
                        expr, new int[]{-radius, -radius, -radius, radius, radius, radius}, material);
            } catch (RuntimeException e) {
                sendJson(exchange, 400, errorObj("invalid SDF expression: " + (e.getMessage() != null ? e.getMessage() : e.toString())));
                return;
            }
            NucleationBlockGrid grid = NucleationBlockGrid.decode(out);
            long elapsedMs = (System.nanoTime() - t0) / 1_000_000L;
            boolean spawned = ghost && !playerName.isBlank() && trySpawnGhost(plugin, playerName, label, grid, false);
            sendJson(exchange, 200, gridSummaryJson(grid, label, spawned, elapsedMs));
            return;
        }

        if ("POST".equals(method) && "shape".equals(corePath)) {
            JsonObject req;
            try {
                req = parseJsonObject(readBody(exchange));
            } catch (IllegalArgumentException | JsonSyntaxException | IllegalStateException e) {
                sendJson(exchange, 400, errorObj("invalid JSON body: " + e.getMessage()));
                return;
            }
            String shape = strField(req, "shape", "sphere").toLowerCase(Locale.ROOT);
            if (!NucleationPresets.listShapeNames().contains(shape)) {
                String hint = NucleationPresets.findSdfPreset(shape).isPresent()
                        ? " (try /api/v1/core/sdf with preset '" + shape + "')"
                        : "";
                sendJson(exchange, 400, errorObj("unknown shape '" + shape + "'; valid: "
                        + String.join(", ", NucleationPresets.listShapeNames()) + hint));
                return;
            }
            double radius = Math.max(1.0, Math.min(64.0, doubleField(req, "radius", 12.0)));
            double height = req.has("height") && !req.get("height").isJsonNull()
                    ? Math.max(1.0, Math.min(128.0, doubleField(req, "height", -1.0)))
                    : -1.0;
            boolean hollow = boolField(req, "hollow", false);
            String material = strField(req, "material", "minecraft:stone");
            String playerName = strField(req, "player", "");
            boolean ghost = boolField(req, "ghost", true);
            String specJson = SpigotCoreCommands.buildShapeSpecJson(shape, radius, height, hollow, material);
            String label = "shape:" + shape;

            long t0 = System.nanoTime();
            byte[] out;
            try {
                out = NucleationCoreBridge.nativeGenerateShape(specJson);
            } catch (RuntimeException e) {
                sendJson(exchange, 400, errorObj("invalid shape parameters: " + (e.getMessage() != null ? e.getMessage() : e.toString())));
                return;
            }
            NucleationBlockGrid grid = NucleationBlockGrid.decode(out);
            long elapsedMs = (System.nanoTime() - t0) / 1_000_000L;
            boolean spawned = ghost && !playerName.isBlank() && trySpawnGhost(plugin, playerName, label, grid, false);
            sendJson(exchange, 200, gridSummaryJson(grid, label, spawned, elapsedMs));
            return;
        }

        if ("POST".equals(method) && "voxelize".equals(corePath)) {
            Map<String, String> qs = parseQuery(exchange.getRequestURI().getRawQuery());
            String ext = qs.getOrDefault("ext", "glb").trim().toLowerCase(Locale.ROOT);
            if (!"glb".equals(ext) && !"gltf".equals(ext) && !"obj".equals(ext)) {
                sendJson(exchange, 400, errorObj("unsupported mesh ext '" + ext + "'; valid: glb, gltf, obj"));
                return;
            }
            double rawSize;
            double rawShell;
            try {
                rawSize = parseDoubleStrict(qs.get("size"), 48.0, "size");
                rawShell = parseDoubleStrict(qs.get("shell"), 0.0, "shell");
            } catch (IllegalArgumentException e) {
                sendJson(exchange, 400, errorObj(e.getMessage()));
                return;
            }
            float size = (float) Math.max(4.0, Math.min(160.0, rawSize));
            String palette = qs.getOrDefault("palette", "solid");
            float shell = (float) Math.max(0.0, rawShell);
            String playerName = qs.getOrDefault("player", "").trim();

            byte[] meshBytes = readBodyLimited(exchange, MAX_UPLOAD_BYTES);
            if (meshBytes == null) {
                sendJson(exchange, 413, errorObj("upload exceeds 20 MB limit"));
                return;
            }
            if (meshBytes.length == 0) {
                sendJson(exchange, 400, errorObj("empty mesh upload"));
                return;
            }
            long t0 = System.nanoTime();
            byte[] out;
            try {
                out = NucleationCoreBridge.nativeVoxelizeMeshBytes(meshBytes, ext, size, palette, "", shell);
            } catch (RuntimeException e) {
                sendJson(exchange, 400, errorObj("voxelize failed: " + (e.getMessage() != null ? e.getMessage() : e.toString())));
                return;
            }
            NucleationBlockGrid grid = NucleationBlockGrid.decode(out);
            long elapsedMs = (System.nanoTime() - t0) / 1_000_000L;
            String label = "vox:upload." + ext;
            boolean spawned = !playerName.isBlank() && trySpawnGhost(plugin, playerName, label, grid, false);
            sendJson(exchange, 200, gridSummaryJson(grid, label, spawned, elapsedMs));
            return;
        }

        if ("GET".equals(method) && "export".equals(corePath)) {
            Map<String, String> qs = parseQuery(exchange.getRequestURI().getRawQuery());
            String regionName = qs.getOrDefault("region", "").trim();
            String format = qs.getOrDefault("format", "schem").trim().toLowerCase(Locale.ROOT);
            if (regionName.isEmpty()) {
                sendJson(exchange, 400, errorObj("missing query param 'region'"));
                return;
            }
            if (!NucleationPresets.listExportFormats().contains(format)) {
                sendJson(exchange, 400, errorObj("unsupported export format '" + format + "'"));
                return;
            }
            SpigotPlacementManager.CapturedGrid cap = runOnMain(plugin, () -> {
                SpigotRegionEngine r = SpigotRegionManager.get(regionName);
                return r == null ? null : SpigotPlacementManager.captureRegion(r);
            });
            if (cap == null) {
                sendJson(exchange, 404, errorObj("region not found: " + regionName));
                return;
            }
            byte[] gridBytes = cap.grid().encode();
            boolean isMesh = "glb".equals(format) || "usdz".equals(format);
            byte[] data = isMesh
                    ? NucleationCoreBridge.nativeExportMeshBytes(gridBytes, format, "{}")
                    : NucleationCoreBridge.nativeExportSchematicBytes(gridBytes, format);
            String contentType = switch (format) {
                case "glb" -> "model/gltf-binary";
                case "usdz" -> "model/vnd.usdz+zip";
                case "snbt" -> "text/plain; charset=utf-8";
                default -> "application/octet-stream";
            };
            String safeFile = regionName.replaceAll("[^a-zA-Z0-9._-]", "_") + "." + format;
            exchange.getResponseHeaders().set("Content-Type", contentType);
            exchange.getResponseHeaders().set("Content-Disposition", "attachment; filename=\"" + safeFile + "\"");
            exchange.getResponseHeaders().set("Cache-Control", "no-store");
            exchange.sendResponseHeaders(200, data.length);
            try (OutputStream os = exchange.getResponseBody()) {
                os.write(data);
            }
            return;
        }

        if ("POST".equals(method) && "palette".equals(corePath)) {
            JsonObject req;
            try {
                req = parseJsonObject(readBody(exchange));
            } catch (IllegalArgumentException | JsonSyntaxException | IllegalStateException e) {
                sendJson(exchange, 400, errorObj("invalid JSON body: " + e.getMessage()));
                return;
            }
            String from = strField(req, "from", "#1a2a6c");
            String to = strField(req, "to", "#26ebff");
            int steps = Math.max(2, Math.min(24, intField(req, "steps", 7)));
            String palette = strField(req, "palette", "solid");
            boolean distinct = boolField(req, "distinct", false);
            String json = NucleationCoreBridge.nativePaletteGradient(from, to, steps, palette, distinct);
            JsonObject obj = JsonParser.parseString(json).getAsJsonObject();
            obj.addProperty("ok", true);
            sendJson(exchange, 200, obj);
            return;
        }

        if ("POST".equals(method) && "autostack/detect".equals(corePath)) {
            JsonObject req = parseJsonObject(readBody(exchange));
            String regionName = strField(req, "region", "");
            SpigotPlacementManager.CapturedGrid cap = runOnMain(plugin, () -> {
                SpigotRegionEngine r = SpigotRegionManager.get(regionName);
                return r == null ? null : SpigotPlacementManager.captureRegion(r);
            });
            if (cap == null) {
                sendJson(exchange, 404, errorObj("region not found: " + regionName));
                return;
            }
            String json = NucleationCoreBridge.nativeDetectAutoStack(cap.grid().encode());
            sendText(exchange, 200, "application/json; charset=utf-8", json);
            return;
        }

        if ("POST".equals(method) && "autostack/resize".equals(corePath)) {
            JsonObject req = parseJsonObject(readBody(exchange));
            String regionName = strField(req, "region", "");
            String playerName = strField(req, "player", "");
            boolean ghost = boolField(req, "ghost", true);
            int[] units = parseUnitsArray(req);
            if (units.length == 0) {
                sendJson(exchange, 400, errorObj("missing positive 'units' array"));
                return;
            }
            String structureJson = extractStructureJson(req);
            SpigotPlacementManager.CapturedGrid cap = runOnMain(plugin, () -> {
                SpigotRegionEngine r = SpigotRegionManager.get(regionName);
                return r == null ? null : SpigotPlacementManager.captureRegion(r);
            });
            if (cap == null) {
                sendJson(exchange, 404, errorObj("region not found: " + regionName));
                return;
            }
            long t0 = System.nanoTime();
            byte[] out = NucleationCoreBridge.nativeResizeAutoStack(cap.grid().encode(), structureJson, units);
            NucleationBlockGrid grid = NucleationBlockGrid.decode(out);
            long elapsedMs = (System.nanoTime() - t0) / 1_000_000L;
            String label = "autostack:" + NucleationPresets.formatUnits(units) + "u";
            boolean spawned = ghost && !playerName.isBlank()
                    && trySpawnGhostAt(plugin, playerName, label, grid, cap.world());
            sendJson(exchange, 200, gridSummaryJson(grid, label, spawned, elapsedMs));
            return;
        }

        if ("POST".equals(method) && "bus/config".equals(corePath)) {
            JsonObject req = parseJsonObject(readBody(exchange));
            String playerName = strField(req, "player", "");
            boolean routeNow = boolField(req, "routeNow", false);
            JsonObject result = runOnMain(plugin, () -> {
                Player sp = playerName.isEmpty()
                        ? Bukkit.getOnlinePlayers().stream().findFirst().orElse(null)
                        : Bukkit.getPlayerExact(playerName.trim());
                if (sp == null || !sp.isOnline()) {
                    return errorObj(playerName.isEmpty()
                            ? "no online player found — join the server or specify `player`"
                            : "player not online: " + playerName);
                }
                NucleationWandState.BusSettings cfg = SpigotAutoBusWand.getOrCreateSettings(sp.getUniqueId());
                if (req.has("supportBlock")) cfg.setOption("block", strField(req, "supportBlock", cfg.supportBlock));
                if (req.has("equalize")) cfg.setOption("equalize", String.valueOf(boolField(req, "equalize", cfg.equalize)));
                if (req.has("paintFloor")) {
                    String pf = req.get("paintFloor").isJsonNull() ? "auto" : req.get("paintFloor").getAsString();
                    cfg.setOption("paintfloor", pf);
                }
                if (req.has("antiTwist")) cfg.setOption("antitwist", String.valueOf(boolField(req, "antiTwist", cfg.antiTwist)));
                if (req.has("analog")) cfg.setOption("analog", String.valueOf(boolField(req, "analog", cfg.analog)));
                if (req.has("bridge")) cfg.setOption("bridge", String.valueOf(boolField(req, "bridge", cfg.bridge)));
                if (req.has("margin")) cfg.setOption("margin", String.valueOf(intField(req, "margin", cfg.margin)));
                if (req.has("refresh")) cfg.setOption("refresh", String.valueOf(intField(req, "refresh", cfg.refresh)));
                if (req.has("stairCap")) cfg.setOption("staircap", String.valueOf(intField(req, "stairCap", cfg.stairCap)));
                if (routeNow) {
                    SpigotAutoBusWand.cmdGo(sp, -1, null);
                }
                int[] counts = SpigotAutoBusWand.getPinCounts(sp.getUniqueId());
                JsonObject out = new JsonObject();
                out.addProperty("ok", true);
                out.addProperty("player", sp.getName());
                out.addProperty("routeTriggered", routeNow);
                JsonObject sObj = new JsonObject();
                sObj.addProperty("supportBlock", cfg.supportBlock);
                sObj.addProperty("equalize", cfg.equalize);
                sObj.addProperty("paintFloor", cfg.paintFloor == null ? "auto" : String.valueOf(cfg.paintFloor));
                sObj.addProperty("antiTwist", cfg.antiTwist);
                sObj.addProperty("analog", cfg.analog);
                sObj.addProperty("bridge", cfg.bridge);
                sObj.addProperty("margin", cfg.margin);
                sObj.addProperty("refresh", cfg.refresh);
                sObj.addProperty("stairCap", cfg.stairCap);
                out.add("settings", sObj);
                JsonObject pObj = new JsonObject();
                pObj.addProperty("src", counts[0]);
                pObj.addProperty("wp", counts[1]);
                pObj.addProperty("dst", counts[2]);
                out.add("pins", pObj);
                return out;
            });
            int status = result.has("ok") && result.get("ok").getAsBoolean() ? 200 : 404;
            sendJson(exchange, status, result);
            return;
        }

        if ("POST".equals(method) && "drc".equals(corePath)) {
            JsonObject req = parseJsonObject(readBody(exchange));
            String regionName = strField(req, "region", "");
            SpigotPlacementManager.CapturedGrid cap = runOnMain(plugin, () -> {
                SpigotRegionEngine r = SpigotRegionManager.get(regionName);
                return r == null ? null : SpigotPlacementManager.captureRegion(r);
            });
            if (cap == null) {
                sendJson(exchange, 404, errorObj("region not found: " + regionName));
                return;
            }
            String json = NucleationCoreBridge.nativeRunDrc(cap.grid().encode());
            sendText(exchange, 200, "application/json; charset=utf-8", json);
            return;
        }

        sendJson(exchange, 404, errorObj("unknown core endpoint: " + method + " /api/v1/core/" + corePath));
    }

    private static boolean trySpawnGhost(NucleationSpigotPlugin plugin, String playerName,
                                         String label, NucleationBlockGrid grid, boolean overlay) {
        try {
            return runOnMain(plugin, () -> {
                Player p = Bukkit.getPlayerExact(playerName);
                if (p == null || !p.isOnline()) return false;
                SpigotPlacementManager.startGhost(p, label, grid);
                return true;
            });
        } catch (Exception ignored) {
            return false;
        }
    }

    private static boolean trySpawnGhostAt(NucleationSpigotPlugin plugin, String playerName,
                                           String label, NucleationBlockGrid grid, World world) {
        try {
            return runOnMain(plugin, () -> {
                Player p = Bukkit.getPlayerExact(playerName);
                if (p == null || !p.isOnline()) return false;
                SpigotPlacementManager.startGhostAt(
                        p, label, grid, world, grid.originX(), grid.originY(), grid.originZ(), false);
                SpigotPlacementManager.sendConfirmBar(
                        p, "§b⚡ " + label + " (" + grid.blockCount() + " blks)", false);
                return true;
            });
        } catch (Exception ignored) {
            return false;
        }
    }

    private static JsonObject gridSummaryJson(NucleationBlockGrid grid, String label,
                                              boolean ghostSpawned, long elapsedMs) {
        JsonObject o = new JsonObject();
        o.addProperty("ok", true);
        o.addProperty("label", label);
        o.addProperty("blocks", grid.blockCount());
        o.addProperty("paletteCount", grid.paletteSize());
        JsonArray size = new JsonArray();
        size.add(grid.sizeX());
        size.add(grid.sizeY());
        size.add(grid.sizeZ());
        o.add("size", size);
        o.addProperty("ghostStarted", ghostSpawned);
        o.addProperty("ghostSpawned", ghostSpawned);
        o.addProperty("elapsedMs", elapsedMs);
        return o;
    }

    private static JsonObject parseJsonObject(String body) {
        if (body == null || body.isBlank()) return new JsonObject();
        JsonElement el = JsonParser.parseString(body);
        return el.isJsonObject() ? el.getAsJsonObject() : new JsonObject();
    }

    private static String strField(JsonObject obj, String key, String def) {
        return obj.has(key) && !obj.get(key).isJsonNull() ? obj.get(key).getAsString() : def;
    }

    private static int intField(JsonObject obj, String key, int def) {
        if (!obj.has(key) || obj.get(key).isJsonNull()) return def;
        try { return obj.get(key).getAsInt(); } catch (RuntimeException e) { return def; }
    }

    private static double doubleField(JsonObject obj, String key, double def) {
        if (!obj.has(key) || obj.get(key).isJsonNull()) return def;
        try { return obj.get(key).getAsDouble(); } catch (RuntimeException e) { return def; }
    }

    private static boolean boolField(JsonObject obj, String key, boolean def) {
        if (!obj.has(key) || obj.get(key).isJsonNull()) return def;
        try { return obj.get(key).getAsBoolean(); } catch (RuntimeException e) { return def; }
    }

    private static double parseDoubleStrict(String raw, double def, String field) {
        if (raw == null || raw.isBlank()) return def;
        try {
            double v = Double.parseDouble(raw.trim());
            if (!Double.isFinite(v)) {
                throw new IllegalArgumentException("invalid numeric query param '" + field + "'");
            }
            return v;
        } catch (NumberFormatException e) {
            throw new IllegalArgumentException("invalid numeric query param '" + field + "': " + raw);
        }
    }

    private static int[] parseUnitsArray(JsonObject req) {
        if (!req.has("units") || !req.get("units").isJsonArray()) return new int[0];
        JsonArray arr = req.getAsJsonArray("units");
        int[] out = new int[arr.size()];
        for (int i = 0; i < arr.size(); i++) {
            int v = arr.get(i).getAsInt();
            if (v <= 0) return new int[0];
            out[i] = v;
        }
        return out;
    }

    private static String extractStructureJson(JsonObject req) {
        if (req.has("candidate") && req.get("candidate").isJsonObject()) {
            JsonObject cand = req.getAsJsonObject("candidate");
            if (cand.has("structureJson") && cand.get("structureJson").isJsonPrimitive()) {
                return cand.get("structureJson").getAsString();
            }
            return GSON.toJson(cand);
        }
        if (req.has("structureJson") && req.get("structureJson").isJsonPrimitive()) {
            return req.get("structureJson").getAsString();
        }
        return "";
    }

    private static Map<String, String> parseQuery(String rawQuery) {
        Map<String, String> map = new HashMap<>();
        if (rawQuery == null || rawQuery.isBlank()) return map;
        for (String pair : rawQuery.split("&")) {
            int eq = pair.indexOf('=');
            if (eq > 0) {
                String k = decodePart(pair.substring(0, eq));
                String v = decodePart(pair.substring(eq + 1));
                map.put(k, v);
            } else if (!pair.isEmpty()) {
                map.put(decodePart(pair), "");
            }
        }
        return map;
    }

    private static byte[] readBodyLimited(HttpExchange exchange, int maxBytes) throws IOException {
        byte[] raw = exchange.getRequestBody().readNBytes(maxBytes + 1);
        return raw.length > maxBytes ? null : raw;
    }

    private static JsonObject regionSummary(SpigotRegionEngine r) {
        IntBox b = r.getBox();
        SpigotRegionEngine.StepStats st = r.getLastStats();
        JsonObject o = new JsonObject();
        o.addProperty("name", r.getName());
        o.addProperty("dimension", r.getWorldName());
        JsonArray min = new JsonArray();
        min.add(b.minX());
        min.add(b.minY());
        min.add(b.minZ());
        JsonArray max = new JsonArray();
        max.add(b.maxX());
        max.add(b.maxY());
        max.add(b.maxZ());
        o.add("min", min);
        o.add("max", max);
        o.addProperty("volume", b.volume());
        o.addProperty("rate", r.getRate());
        o.addProperty("targetTps", r.getTargetTps());
        o.addProperty("actualTps", Math.round(r.getActualTps() * 10.0) / 10.0);
        o.addProperty("holdUpPct", Math.round(r.getHoldUpPct() * 10.0) / 10.0);
        o.addProperty("avgSimMs", Math.round(r.getAvgSimMs() * 100.0) / 100.0);
        o.addProperty("avgFlushMs", Math.round(r.getAvgFlushMs() * 100.0) / 100.0);
        o.addProperty("bottleneck", r.getBottleneckLabel());
        o.addProperty("overlappingMaps", r.getOverlappingMapCount());
        JsonArray mapIds = new JsonArray();
        for (int mid : r.getOverlappingMapIds()) {
            mapIds.add(mid);
        }
        o.add("overlappingMapIds", mapIds);
        o.addProperty("lastMapPixelsUpdated", r.getLastMapPixelsUpdated());
        o.addProperty("lastMapSyncUs", r.getLastMapSyncNs() / 1000L);
        o.addProperty("paused", r.isPaused());
        o.addProperty("warping", r.isWarpActive());
        o.addProperty("jitEnabled", r.isJitEnabled());
        o.addProperty("tier", st != null ? st.technicalTierName() : "unknown");
        o.addProperty("mode", st != null ? st.modeName() : "unknown");
        o.addProperty("tickCount", st != null ? st.totalTicks() : 0L);
        o.addProperty("probeCount", r.getProbeCount());
        o.addProperty("scopeVisible", r.isScopeVisible());
        o.addProperty("visualMode", r.describeVisualModeFriendly());
        o.addProperty("shaderStyle", r.getShaderStyleName());
        o.addProperty("lastBlockDeltas", r.getLastBlockDeltas());
        o.addProperty("lastFlushUs", r.getLastFlushNs() / 1000L);
        o.addProperty("hasCheckpoint", r.hasCheckpoint());
        o.addProperty("checkpointTick", r.getCheckpointTick());
        String refusal = r.getRefusal();
        if (refusal != null && !refusal.isEmpty()) {
            o.addProperty("refusal", refusal);
        }
        return o;
    }

    private static JsonObject probesJson(SpigotRegionEngine r) {
        int[] packed = r.fetchProbesPacked();
        JsonObject o = new JsonObject();
        o.addProperty("region", r.getName());
        if (packed.length < SpigotProbeScopeOverlay.PACKED_HEADER_LEN) {
            o.addProperty("count", 0);
            o.add("channels", new JsonArray());
            return o;
        }
        int count = packed[0];
        int trigCh = packed[1];
        int trigCol = packed[2];
        int flags = packed[3];
        long simTick = (Integer.toUnsignedLong(packed[5]) << 32) | Integer.toUnsignedLong(packed[4]);
        o.addProperty("count", count);
        o.addProperty("triggerChannel", trigCh);
        o.addProperty("triggerCol", trigCol);
        o.addProperty("armed", (flags & 1) != 0);
        o.addProperty("singleShot", (flags & 2) != 0);
        o.addProperty("frozen", (flags & 4) != 0);
        o.addProperty("simTick", simTick);

        IntBox box = r.getBox();
        JsonArray channels = new JsonArray();
        for (int i = 0; i < count; i++) {
            int base = SpigotProbeScopeOverlay.PACKED_HEADER_LEN + i * SpigotProbeScopeOverlay.PACKED_CHANNEL_STRIDE;
            if (base + SpigotProbeScopeOverlay.PACKED_CHANNEL_STRIDE > packed.length) {
                break;
            }
            int chId = packed[base];
            JsonObject ch = new JsonObject();
            ch.addProperty("channel", chId);
            ch.addProperty("label", r.getProbeLabel(chId));
            JsonArray pos = new JsonArray();
            pos.add(box.minX() + packed[base + 1]);
            pos.add(box.minY() + packed[base + 2]);
            pos.add(box.minZ() + packed[base + 3]);
            ch.add("pos", pos);
            ch.addProperty("current", packed[base + 4]);
            ch.addProperty("min", packed[base + 5]);
            ch.addProperty("max", packed[base + 6]);
            ch.addProperty("risingEdges", packed[base + 7]);
            ch.addProperty("dutyPct", packed[base + 8] / 10.0);
            JsonArray samples = new JsonArray();
            for (int c = 0; c < SpigotPackServer.SCOPE_COLUMNS; c++) {
                samples.add(packed[base + 11 + c]);
            }
            ch.add("samples", samples);
            channels.add(ch);
        }
        o.add("channels", channels);
        return o;
    }

    private static JsonObject executeVisual(NucleationSpigotPlugin plugin, String regionName, JsonObject req) {
        SpigotRegionEngine r = SpigotRegionManager.get(regionName);
        if (r == null) {
            JsonObject e = errorObj("region not found: " + regionName);
            e.addProperty("statusCode", 404);
            return e;
        }
        String raw = req.has("mode") && !req.get("mode").isJsonNull()
                ? req.get("mode").getAsString().toLowerCase(Locale.ROOT).trim()
                : "";
        int mask = switch (raw) {
            case "all" -> NativeTickBridge.VISUAL_PRESET_ALL;
            case "nodust" -> NativeTickBridge.VISUAL_PRESET_NODUST;
            case "display", "displays" -> NativeTickBridge.VISUAL_PRESET_DISPLAY;
            case "map", "maps" -> NativeTickBridge.VISUAL_PRESET_MAP;
            default -> -1;
        };
        if (mask < 0) {
            JsonObject e = errorObj("unknown visual mode `" + raw + "`; valid: all, nodust, display, map");
            e.addProperty("statusCode", 400);
            return e;
        }
        r.setVisualSkipMask(mask);
        SpigotRegionManager.saveRegions(plugin);
        JsonObject out = new JsonObject();
        out.addProperty("ok", true);
        out.addProperty("region", r.getName());
        out.addProperty("mode", r.describeVisualMode());
        out.addProperty("visualMode", r.describeVisualModeFriendly());
        out.add("regionState", regionSummary(r));
        return out;
    }

    private static JsonObject executeAction(NucleationSpigotPlugin plugin, String regionName, JsonObject req) {
        SpigotRegionEngine r = SpigotRegionManager.get(regionName);
        if (r == null) {
            JsonObject e = errorObj("region not found: " + regionName);
            e.addProperty("statusCode", 404);
            return e;
        }
        World world = r.getWorld();
        if (world == null) {
            JsonObject e = errorObj("world not loaded: " + r.getWorldName());
            e.addProperty("statusCode", 500);
            return e;
        }
        String action = req.has("action") ? req.get("action").getAsString().toLowerCase(Locale.ROOT) : "";
        JsonObject out = new JsonObject();
        out.addProperty("ok", true);
        out.addProperty("region", r.getName());
        out.addProperty("action", action);

        switch (action) {
            case "pause" -> {
                r.setPaused(true);
                SpigotRegionManager.saveRegions(plugin);
            }
            case "resume" -> {
                r.setPaused(false);
                SpigotRegionManager.saveRegions(plugin);
            }
            case "rate" -> {
                double rate = req.has("rate") ? req.get("rate").getAsDouble() : 1.0;
                r.setRate(Math.max(0.0, rate));
                SpigotRegionManager.saveRegions(plugin);
                out.addProperty("rate", r.getRate());
            }
            case "step" -> {
                long ticks = req.has("ticks") ? Math.max(1L, Math.min(100_000L, req.get("ticks").getAsLong())) : 1L;
                boolean stopQ = req.has("stopOnQuiescent") && req.get("stopOnQuiescent").getAsBoolean();
                SpigotRegionEngine.StepStats st = r.stepAndFlushInline(world, ticks, stopQ);
                out.addProperty("ticksExecuted", st.ticksRun());
                out.addProperty("simTick", st.totalTicks());
                out.addProperty("tier", st.technicalTierName());
                out.addProperty("stepUs", st.elapsedNs() / 1000L);
            }
            case "warp" -> {
                long ticks = req.has("ticks") ? Math.max(1L, req.get("ticks").getAsLong()) : 1000L;
                boolean stopQ = !req.has("stopOnQuiescent") || req.get("stopOnQuiescent").getAsBoolean();
                r.startAsyncWarp(ticks, stopQ, null);
                out.addProperty("requestedTicks", ticks);
                out.addProperty("async", true);
            }
            case "checkpoint" -> {
                long tick = r.saveCheckpoint();
                out.addProperty("checkpointTick", tick);
            }
            case "rewind" -> {
                long tick = r.rewindCheckpoint();
                out.addProperty("rewoundToTick", tick);
            }
            case "sync" -> {
                int flushed = r.forceSync();
                out.addProperty("flushedBlocks", flushed);
            }
            case "use_block" -> {
                if (!req.has("pos") || !req.get("pos").isJsonArray() || req.getAsJsonArray("pos").size() != 3) {
                    JsonObject e = errorObj("use_block requires pos: [x, y, z]");
                    e.addProperty("statusCode", 400);
                    return e;
                }
                JsonArray p = req.getAsJsonArray("pos");
                boolean handled = r.onPlayerUseBlock(
                        world, world.getBlockAt(p.get(0).getAsInt(), p.get(1).getAsInt(), p.get(2).getAsInt()));
                out.addProperty("handled", handled);
            }
            case "add_probe" -> {
                if (!req.has("pos") || !req.get("pos").isJsonArray() || req.getAsJsonArray("pos").size() != 3) {
                    JsonObject e = errorObj("add_probe requires pos: [x, y, z]");
                    e.addProperty("statusCode", 400);
                    return e;
                }
                JsonArray p = req.getAsJsonArray("pos");
                String label = req.has("label") ? req.get("label").getAsString() : "";
                int ch = r.addProbe(world, p.get(0).getAsInt(), p.get(1).getAsInt(), p.get(2).getAsInt(), label);
                SpigotRegionManager.saveRegions(plugin);
                out.addProperty("channel", ch);
            }
            case "remove_probe" -> {
                int ch = req.has("channel") ? req.get("channel").getAsInt() : 0;
                boolean removed = r.removeProbe(world, ch);
                SpigotRegionManager.saveRegions(plugin);
                out.addProperty("removed", removed);
            }
            case "rearm_trigger" -> r.rearmProbeTrigger(world);
            default -> {
                JsonObject e = errorObj("unknown action `" + action
                        + "`; valid: step, warp, pause, resume, rate, checkpoint, rewind, sync, use_block, add_probe, remove_probe, rearm_trigger");
                e.addProperty("statusCode", 400);
                return e;
            }
        }
        out.add("regionState", regionSummary(r));
        return out;
    }

    private static <T> T runOnMain(NucleationSpigotPlugin plugin, Supplier<T> task) throws Exception {
        if (Bukkit.isPrimaryThread()) {
            return task.get();
        }
        CompletableFuture<T> fut = new CompletableFuture<>();
        Bukkit.getScheduler().runTask(plugin, () -> {
            try {
                fut.complete(task.get());
            } catch (Throwable t) {
                fut.completeExceptionally(t);
            }
        });
        return fut.get(15, TimeUnit.SECONDS);
    }

    private static boolean isAuthorized(HttpExchange exchange, String token, boolean allowRemote) {
        if (!token.isEmpty()) {
            String auth = exchange.getRequestHeaders().getFirst("Authorization");
            if (auth != null && auth.equals("Bearer " + token)) {
                return true;
            }
            String xTok = exchange.getRequestHeaders().getFirst("X-Nucleation-Token");
            return token.equals(xTok);
        }
        if (allowRemote) {
            return true;
        }
        InetAddress addr = exchange.getRemoteAddress() != null ? exchange.getRemoteAddress().getAddress() : null;
        return addr != null && addr.isLoopbackAddress();
    }

    private static void addCorsHeaders(HttpExchange exchange) {
        exchange.getResponseHeaders().set("Access-Control-Allow-Origin", "*");
        exchange.getResponseHeaders().set("Access-Control-Allow-Methods", "GET, POST, OPTIONS");
        exchange.getResponseHeaders().set("Access-Control-Allow-Headers", "Content-Type, Authorization, X-Nucleation-Token");
    }

    private static String readBody(HttpExchange exchange) throws IOException {
        byte[] raw = exchange.getRequestBody().readNBytes(MAX_BODY_BYTES);
        return new String(raw, StandardCharsets.UTF_8);
    }

    private static String decodePart(String raw) {
        return URLDecoder.decode(raw, StandardCharsets.UTF_8);
    }

    private static JsonObject errorObj(String msg) {
        JsonObject o = new JsonObject();
        o.addProperty("ok", false);
        o.addProperty("error", msg);
        return o;
    }

    private static void sendJson(HttpExchange exchange, int status, JsonObject obj) throws IOException {
        sendText(exchange, status, "application/json; charset=utf-8", GSON.toJson(obj));
    }

    private static void sendText(HttpExchange exchange, int status, String contentType, String text) throws IOException {
        byte[] bytes = text.getBytes(StandardCharsets.UTF_8);
        exchange.getResponseHeaders().set("Content-Type", contentType);
        exchange.getResponseHeaders().set("Cache-Control", "no-store");
        exchange.sendResponseHeaders(status, bytes.length);
        try (OutputStream os = exchange.getResponseBody()) {
            os.write(bytes);
        }
    }
}
