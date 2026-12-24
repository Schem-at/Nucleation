package io.schemat.nucleation.tick;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import java.io.IOException;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;
import java.util.function.Supplier;
import org.bukkit.Bukkit;
import org.bukkit.World;

/**
 * HTTP/JSON live server bridge mounted on {@link SpigotPackServer} under
 * {@code /api/v1/*}, matching the Fabric mod schema 1:1 for Nucleation Studio
 * and {@code nucleation-mcp}.
 */
final class SpigotLiveBridgeApi {
    private static final Gson GSON = new GsonBuilder().create();
    private static final int MAX_BODY_BYTES = 65_536;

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
        plugin.getLogger().info("Live bridge API mounted at /api/v1/* (auth="
                + (token.isEmpty() ? (allowRemote ? "open" : "loopback-only") : "bearer-token") + ")");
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
