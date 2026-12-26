package io.schemat.nucleation.tick;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.JsonPrimitive;
import com.google.gson.JsonSyntaxException;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;
import java.util.function.Supplier;
import net.minecraft.core.BlockPos;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.level.levelgen.structure.BoundingBox;

/**
 * Lightweight HTTP/JSON live server bridge &amp; self-contained Web Workbench
 * mounted on {@link NucleationPackServer} under {@code /}, {@code /workbench},
 * and {@code /api/v1/*}, allowing browsers, Nucleation Studio, and
 * {@code nucleation-mcp} to inspect bound regions, stream live 64-tick probe
 * waveforms, scrub tick history, run fuzz/evolve sweeps, export VCDs, and
 * dispatch region actions safely on the Minecraft server thread.
 */
final class LiveBridgeApi {
    private static final Gson GSON = new GsonBuilder().serializeNulls().create();
    private static final int MAX_BODY_BYTES = 65_536;
    private static final int MAX_VOXELIZE_BYTES = 20 * 1024 * 1024;
    private static final String WORKBENCH_RESOURCE = "/nucleation/workbench/index.html";

    private LiveBridgeApi() {}

    static void register(HttpServer http, MinecraftServer mcServer, NucleationConfig cfg) {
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

        final byte[] workbenchHtml = loadWorkbenchHtml();

        // Static Web Workbench UI at GET / and GET /workbench (no auth gate on the HTML
        // shell so browsers can load the page and enter a Bearer token in the UI; every
        // /api/v1/* endpoint remains strictly protected by isAuthorized).
        http.createContext("/", exchange -> {
            try {
                String method = exchange.getRequestMethod().toUpperCase(Locale.ROOT);
                String rawPath = exchange.getRequestURI().getRawPath();
                if ("/favicon.ico".equals(rawPath)) {
                    exchange.sendResponseHeaders(204, -1);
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
                try {
                    sendText(exchange, 500, "text/plain; charset=utf-8",
                            e.getMessage() != null ? e.getMessage() : e.toString());
                } catch (IOException ignored) {
                }
            } finally {
                exchange.close();
            }
        });

        http.createContext("/api/v1/", exchange -> {
            try {
                addCorsHeaders(exchange);
                String method = exchange.getRequestMethod().toUpperCase(Locale.ROOT);
                if ("OPTIONS".equals(method)) {
                    exchange.sendResponseHeaders(204, -1);
                    return;
                }
                if (!isAuthorized(exchange, token, allowRemote)) {
                    sendJson(exchange, 403, errorObj("forbidden: configure apiToken (Bearer) or connect from localhost"));
                    return;
                }

                String rawPath = exchange.getRequestURI().getRawPath();
                String sub = rawPath.startsWith("/api/v1/") ? rawPath.substring("/api/v1/".length()) : "";
                while (sub.endsWith("/")) {
                    sub = sub.substring(0, sub.length() - 1);
                }

                if (sub.startsWith("core/")) {
                    handleCoreRoute(exchange, mcServer, method, sub.substring("core/".length()));
                    return;
                }

                if ("GET".equals(method) && "health".equals(sub)) {
                    JsonObject res = runOnServer(mcServer, () -> {
                        JsonObject o = new JsonObject();
                        o.addProperty("ok", true);
                        o.addProperty("platform", "fabric");
                        o.addProperty("version", "0.25.0");
                        o.addProperty("regions", NucleationRegionManager.all().size());
                        o.addProperty("packUrl", NucleationPackServer.getPackUrl());
                        o.addProperty("nativeLoaded", NativeTickBridge.isLoaded());
                        return o;
                    });
                    sendJson(exchange, 200, res);
                    return;
                }

                if ("GET".equals(method) && "regions".equals(sub)) {
                    JsonObject res = runOnServer(mcServer, () -> {
                        JsonObject o = new JsonObject();
                        JsonArray arr = new JsonArray();
                        for (RegionEngine r : NucleationRegionManager.all()) {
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
                        JsonObject res = runOnServer(mcServer, () -> {
                            RegionEngine r = NucleationRegionManager.get(regionName);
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
                        JsonObject res = runOnServer(mcServer, () -> {
                            RegionEngine r = NucleationRegionManager.get(regionName);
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
                        String vcd = runOnServer(mcServer, () -> {
                            RegionEngine r = NucleationRegionManager.get(regionName);
                            return r == null ? null : r.exportProbesVcdString();
                        });
                        if (vcd == null) {
                            sendJson(exchange, 404, errorObj("region not found: " + regionName));
                        } else {
                            sendText(exchange, 200, "text/plain; charset=utf-8", vcd);
                        }
                        return;
                    }

                    if ("POST".equals(method) && "action".equals(tail)) {
                        JsonObject req = parseJsonBody(exchange);
                        JsonObject res = runOnServer(mcServer, () -> executeAction(mcServer, regionName, req));
                        sendWithStatus(exchange, res);
                        return;
                    }

                    if ("POST".equals(method) && "fuzz".equals(tail)) {
                        JsonObject req = parseJsonBody(exchange);
                        JsonObject res = runOnServer(mcServer, () -> startFuzz(mcServer, regionName, req));
                        sendWithStatus(exchange, res);
                        return;
                    }

                    if ("GET".equals(method) && "fuzz".equals(tail)) {
                        JsonObject res = runOnServer(mcServer, () -> {
                            RegionEngine r = NucleationRegionManager.get(regionName);
                            if (r == null) {
                                return null;
                            }
                            JsonObject o = new JsonObject();
                            o.addProperty("ok", true);
                            o.addProperty("region", r.getName());
                            o.addProperty("running", r.isFuzzRunning());
                            JsonObject rep = r.getLastFuzzReportJson();
                            o.add("report", rep != null ? rep.deepCopy() : JsonNull.INSTANCE);
                            return o;
                        });
                        if (res == null) {
                            sendJson(exchange, 404, errorObj("region not found: " + regionName));
                        } else {
                            sendJson(exchange, 200, res);
                        }
                        return;
                    }

                    if ("POST".equals(method) && "fuzz/replay".equals(tail)) {
                        JsonObject req = parseJsonBody(exchange);
                        JsonObject res = runOnServer(mcServer, () -> replayFuzz(mcServer, regionName, req));
                        sendWithStatus(exchange, res);
                        return;
                    }

                    if ("POST".equals(method) && "evolve".equals(tail)) {
                        JsonObject req = parseJsonBody(exchange);
                        JsonObject res = runOnServer(mcServer, () -> startEvolve(mcServer, regionName, req));
                        sendWithStatus(exchange, res);
                        return;
                    }

                    if ("GET".equals(method) && "evolve".equals(tail)) {
                        JsonObject res = runOnServer(mcServer, () -> {
                            RegionEngine r = NucleationRegionManager.get(regionName);
                            if (r == null) {
                                return null;
                            }
                            JsonObject o = new JsonObject();
                            o.addProperty("ok", true);
                            o.addProperty("region", r.getName());
                            o.addProperty("running", r.isEvolveRunning());
                            o.addProperty("pendingEdits", r.getPendingEvolveChangeCount());
                            JsonObject rep = r.getLastEvolveReportJson();
                            o.add("report", rep != null ? rep.deepCopy() : JsonNull.INSTANCE);
                            return o;
                        });
                        if (res == null) {
                            sendJson(exchange, 404, errorObj("region not found: " + regionName));
                        } else {
                            sendJson(exchange, 200, res);
                        }
                        return;
                    }

                    if ("POST".equals(method) && "evolve/apply".equals(tail)) {
                        JsonObject res = runOnServer(mcServer, () -> applyEvolve(mcServer, regionName));
                        sendWithStatus(exchange, res);
                        return;
                    }

                    if ("POST".equals(method) && "scrubber".equals(tail)) {
                        JsonObject req = parseJsonBody(exchange);
                        JsonObject res = runOnServer(mcServer, () -> executeScrubber(mcServer, regionName, req));
                        sendWithStatus(exchange, res);
                        return;
                    }

                    if ("POST".equals(method) && "shader".equals(tail)) {
                        JsonObject req = parseJsonBody(exchange);
                        JsonObject res = runOnServer(mcServer, () -> executeShader(mcServer, regionName, req));
                        sendWithStatus(exchange, res);
                        return;
                    }

                    if ("POST".equals(method) && "visual".equals(tail)) {
                        JsonObject req = parseJsonBody(exchange);
                        JsonObject res = runOnServer(mcServer, () -> executeVisual(mcServer, regionName, req));
                        sendWithStatus(exchange, res);
                        return;
                    }
                }

                sendJson(exchange, 404, errorObj("unknown endpoint: " + method + " " + rawPath));
            } catch (IllegalArgumentException | JsonSyntaxException e) {
                try {
                    sendJson(exchange, 400, errorObj(e.getMessage() != null ? e.getMessage() : "invalid request"));
                } catch (IOException ignored) {
                }
            } catch (Exception e) {
                try {
                    sendJson(exchange, 500, errorObj(e.getMessage() != null ? e.getMessage() : e.toString()));
                } catch (IOException ignored) {
                }
            } finally {
                exchange.close();
            }
        });
        NucleationTickMod.LOGGER.info(
                "[nucleation-tick] Live bridge API mounted at /api/v1/* and Web Workbench at / & /workbench (auth={})",
                token.isEmpty() ? (allowRemote ? "open" : "loopback-only") : "bearer-token"
        );
    }

    private static byte[] loadWorkbenchHtml() {
        try (InputStream in = LiveBridgeApi.class.getResourceAsStream(WORKBENCH_RESOURCE)) {
            return in != null ? in.readAllBytes() : null;
        } catch (IOException e) {
            NucleationTickMod.LOGGER.warn("[nucleation-tick] Failed to load workbench HTML: {}", e.getMessage());
            return null;
        }
    }

    private static void sendWithStatus(HttpExchange exchange, JsonObject res) throws IOException {
        int code = res.has("statusCode") ? res.remove("statusCode").getAsInt() : 200;
        sendJson(exchange, code, res);
    }

    private static JsonObject regionSummary(RegionEngine r) {
        BoundingBox b = r.getBox();
        RegionEngine.StepStats st = r.getLastStats();
        long[] hist = r.getHistoryInfo();
        JsonObject o = new JsonObject();
        o.addProperty("name", r.getName());
        o.addProperty("dimension", r.getDimension().identifier().toString());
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
        o.addProperty("volume", r.getVolume());
        o.addProperty("rate", r.getRate());
        o.addProperty("targetTps", r.getTargetTps());
        o.addProperty("actualTps", Math.round(r.getActualTps() * 10.0) / 10.0);
        o.addProperty("holdUpPct", Math.round(r.getHoldUpPct() * 10.0) / 10.0);
        o.addProperty("avgSimMs", Math.round(r.getAvgSimMs() * 100.0) / 100.0);
        o.addProperty("avgFlushMs", Math.round(r.getAvgFlushMs() * 100.0) / 100.0);
        o.addProperty("bottleneck", r.getBottleneckLabel());
        o.addProperty("overlappingMaps", r.getOverlappingMapCount());
        o.addProperty("lastMapPixelsUpdated", r.getLastMapPixelsUpdated());
        o.addProperty("paused", r.isPaused());
        o.addProperty("warping", r.isWarpActive());
        o.addProperty("jitEnabled", r.isJitEnabled());
        o.addProperty("tier", st != null ? st.technicalTierName() : "unknown");
        o.addProperty("tierCode", st != null ? st.tier() : 0);
        o.addProperty("mode", st != null ? st.modeName() : "unknown");
        o.addProperty("tickCount", st != null ? st.totalTicks() : 0L);
        o.addProperty("probeCount", r.getProbeCount());
        o.addProperty("scopeVisible", r.isScopeVisible());
        o.addProperty("visualMode", r.describeVisualModeFriendly());
        o.addProperty("visualModeKey", r.describeVisualMode());
        o.addProperty("shaderStyle", r.getShaderStyleName());
        o.addProperty("lastBlockDeltas", r.getLastBlockDeltas());
        o.addProperty("lastFlushUs", r.getLastFlushNs() / 1000L);
        o.addProperty("hasCheckpoint", r.hasCheckpoint());
        o.addProperty("checkpointTick", r.getCheckpointTick());
        o.addProperty("recording", hist[0] != 0L);
        o.addProperty("recordedTicks", hist[1]);
        o.addProperty("cursorTick", hist[2]);
        o.addProperty("firstSimTick", hist[3]);
        o.addProperty("lastSimTick", hist[4]);
        o.addProperty("fuzzRunning", r.isFuzzRunning());
        o.addProperty("evolveRunning", r.isEvolveRunning());
        o.addProperty("pendingEvolveEdits", r.getPendingEvolveChangeCount());
        String refusal = r.getRefusal();
        if (refusal != null && !refusal.isEmpty()) {
            o.addProperty("refusal", refusal);
        }
        return o;
    }

    private static JsonObject probesJson(RegionEngine r) {
        int[] packed = r.fetchProbesPacked();
        JsonObject o = new JsonObject();
        o.addProperty("region", r.getName());
        if (packed.length < ProbeScopeOverlay.PACKED_HEADER_LEN) {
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

        BoundingBox box = r.getBox();
        JsonArray channels = new JsonArray();
        for (int i = 0; i < count; i++) {
            int base = ProbeScopeOverlay.PACKED_HEADER_LEN + i * ProbeScopeOverlay.PACKED_CHANNEL_STRIDE;
            if (base + ProbeScopeOverlay.PACKED_CHANNEL_STRIDE > packed.length) {
                break;
            }
            int chId = packed[base];
            int wx = box.minX() + packed[base + 1];
            int wy = box.minY() + packed[base + 2];
            int wz = box.minZ() + packed[base + 3];
            int current = packed[base + 4];
            int minVal = packed[base + 5];
            int maxVal = packed[base + 6];
            int risingEdges = packed[base + 7];
            int periodTicks = packed[base + 8];
            int pulseTicks = packed[base + 9];
            double dutyPct = packed[base + 10] / 10.0;

            JsonArray samples = new JsonArray();
            int fallingEdges = 0;
            int prevSample = -1;
            for (int c = 0; c < NucleationPackServer.SCOPE_COLUMNS; c++) {
                int s = packed[base + ProbeScopeOverlay.PACKED_CHANNEL_META + c];
                samples.add(s);
                if (prevSample > 0 && s == 0) {
                    fallingEdges++;
                }
                prevSample = s;
            }

            JsonObject ch = new JsonObject();
            ch.addProperty("id", chId);
            ch.addProperty("channel", chId);
            ch.addProperty("label", r.getProbeLabel(chId));
            ch.addProperty("x", wx);
            ch.addProperty("y", wy);
            ch.addProperty("z", wz);
            JsonArray pos = new JsonArray();
            pos.add(wx);
            pos.add(wy);
            pos.add(wz);
            ch.add("pos", pos);
            ch.addProperty("colorHex", String.format(Locale.ROOT, "#%06X", ProbeScopeOverlay.channelColorRgb(chId)));
            ch.addProperty("current", current);
            ch.addProperty("min", minVal);
            ch.addProperty("max", maxVal);
            ch.addProperty("risingEdges", risingEdges);
            ch.addProperty("fallingEdges", fallingEdges);
            ch.addProperty("periodTicks", periodTicks);
            ch.addProperty("pulseTicks", pulseTicks);
            ch.addProperty("dutyPct", dutyPct);
            ch.add("samples", samples);
            channels.add(ch);
        }
        o.add("channels", channels);
        return o;
    }

    private static JsonObject startFuzz(MinecraftServer server, String regionName, JsonObject req) {
        RegionEngine r = NucleationRegionManager.get(regionName);
        if (r == null) {
            return statusError(404, "region not found: " + regionName);
        }
        ServerLevel level = server.getLevel(r.getDimension());
        if (level == null) {
            return statusError(500, "dimension not loaded: " + r.getDimension().identifier());
        }
        if (r.isFuzzRunning()) {
            JsonObject e = statusError(409, "fuzz sweep already running on: " + r.getName());
            e.addProperty("running", true);
            return e;
        }
        String rawPreset = req.has("preset") && !req.get("preset").isJsonNull()
                ? req.get("preset").getAsString().toLowerCase(Locale.ROOT)
                : "door";
        String cleanPreset = switch (rawPreset) {
            case "door", "shulker", "farm", "storage", "logic" -> rawPreset;
            default -> "door";
        };
        int seeds = req.has("seeds") && !req.get("seeds").isJsonNull()
                ? Math.max(1, Math.min(100_000, req.get("seeds").getAsInt()))
                : 64;
        long seedStart = req.has("seedStart") && !req.get("seedStart").isJsonNull()
                ? req.get("seedStart").getAsLong()
                : 0L;

        int ox = 1;
        int oy = 1;
        int oz = 1;
        if (req.has("originSpan") && !req.get("originSpan").isJsonNull()) {
            JsonElement spanEl = req.get("originSpan");
            if (spanEl.isJsonArray()) {
                JsonArray arr = spanEl.getAsJsonArray();
                if (arr.size() >= 3) {
                    ox = Math.max(1, Math.min(16, arr.get(0).getAsInt()));
                    oy = Math.max(1, Math.min(16, arr.get(1).getAsInt()));
                    oz = Math.max(1, Math.min(16, arr.get(2).getAsInt()));
                }
            } else if (spanEl.isJsonPrimitive()) {
                JsonPrimitive prim = spanEl.getAsJsonPrimitive();
                if (prim.isNumber()) {
                    int s = Math.max(1, Math.min(16, prim.getAsInt()));
                    ox = s;
                    oz = s;
                } else if (prim.isString()) {
                    String[] parts = prim.getAsString().toLowerCase(Locale.ROOT).trim().split("x");
                    if (parts.length == 3) {
                        ox = Math.max(1, Math.min(16, Integer.parseInt(parts[0].trim())));
                        oy = Math.max(1, Math.min(16, Integer.parseInt(parts[1].trim())));
                        oz = Math.max(1, Math.min(16, Integer.parseInt(parts[2].trim())));
                    } else if (parts.length == 1 && !parts[0].isEmpty()) {
                        int s = Math.max(1, Math.min(16, Integer.parseInt(parts[0].trim())));
                        ox = s;
                        oz = s;
                    }
                }
            }
        }

        int[] spamDelays = new int[0];
        if (req.has("spamDelays") && req.get("spamDelays").isJsonArray()) {
            JsonArray arr = req.getAsJsonArray("spamDelays");
            spamDelays = new int[arr.size()];
            for (int i = 0; i < arr.size(); i++) {
                spamDelays[i] = Math.max(1, arr.get(i).getAsInt());
            }
        }

        int defaultUses = ("storage".equals(cleanPreset) || "shulker".equals(cleanPreset) || "farm".equals(cleanPreset))
                ? 1 : 2;
        int uses = req.has("uses") && !req.get("uses").isJsonNull()
                ? Math.max(1, Math.min(16, req.get("uses").getAsInt()))
                : defaultUses;
        long dwell = req.has("dwell") && !req.get("dwell").isJsonNull()
                ? Math.max(1L, Math.min(1000L, req.get("dwell").getAsLong()))
                : 40L;
        long ticks = req.has("ticks") && !req.get("ticks").isJsonNull()
                ? Math.max(1L, Math.min(10_000L, req.get("ticks").getAsLong()))
                : 120L;
        boolean stopFirst = req.has("stopFirst") && !req.get("stopFirst").isJsonNull()
                && req.get("stopFirst").getAsBoolean();

        r.startAsyncFuzz(level, cleanPreset, seeds, seedStart, ox, oy, oz, spamDelays,
                null, uses, dwell, ticks, stopFirst, null, null);

        JsonObject out = new JsonObject();
        out.addProperty("ok", true);
        out.addProperty("running", true);
        out.addProperty("region", r.getName());
        out.addProperty("preset", cleanPreset);
        out.addProperty("seeds", seeds);
        out.addProperty("statusCode", 202);
        return out;
    }

    private static JsonObject replayFuzz(MinecraftServer server, String regionName, JsonObject req) {
        RegionEngine r = NucleationRegionManager.get(regionName);
        if (r == null) {
            return statusError(404, "region not found: " + regionName);
        }
        ServerLevel level = server.getLevel(r.getDimension());
        if (level == null) {
            return statusError(500, "dimension not loaded: " + r.getDimension().identifier());
        }
        if (!req.has("seed") || req.get("seed").isJsonNull()) {
            return statusError(400, "fuzz/replay requires integer `seed`");
        }
        long seed = req.get("seed").getAsLong();
        boolean triggerInput = !req.has("triggerInput") || req.get("triggerInput").isJsonNull()
                || req.get("triggerInput").getAsBoolean();
        BlockPos fired = r.replayFuzzSeed(level, seed, triggerInput);

        JsonObject out = new JsonObject();
        out.addProperty("ok", true);
        out.addProperty("region", r.getName());
        out.addProperty("seed", seed);
        if (fired != null) {
            JsonArray arr = new JsonArray();
            arr.add(fired.getX());
            arr.add(fired.getY());
            arr.add(fired.getZ());
            out.add("triggeredInput", arr);
        } else {
            out.add("triggeredInput", JsonNull.INSTANCE);
        }
        out.add("regionState", regionSummary(r));
        return out;
    }

    private static JsonObject startEvolve(MinecraftServer server, String regionName, JsonObject req) {
        RegionEngine r = NucleationRegionManager.get(regionName);
        if (r == null) {
            return statusError(404, "region not found: " + regionName);
        }
        ServerLevel level = server.getLevel(r.getDimension());
        if (level == null) {
            return statusError(500, "dimension not loaded: " + r.getDimension().identifier());
        }
        if (r.isEvolveRunning()) {
            JsonObject e = statusError(409, "evolution run already active on: " + r.getName());
            e.addProperty("running", true);
            return e;
        }
        String rawPreset = req.has("preset") && !req.get("preset").isJsonNull()
                ? req.get("preset").getAsString().toLowerCase(Locale.ROOT)
                : "fast";
        String cleanPreset = switch (rawPreset) {
            case "fast", "door", "storage", "shulker", "repair" -> rawPreset;
            default -> "fast";
        };
        int generations = req.has("generations") && !req.get("generations").isJsonNull()
                ? Math.max(1, Math.min(500, req.get("generations").getAsInt()))
                : 30;
        int population = req.has("population") && !req.get("population").isJsonNull()
                ? Math.max(4, Math.min(256, req.get("population").getAsInt()))
                : 32;
        long seed = req.has("seed") && !req.get("seed").isJsonNull()
                ? req.get("seed").getAsLong()
                : 0L;

        r.startAsyncEvolve(level, cleanPreset, generations, population, seed, null, null, null);

        JsonObject out = new JsonObject();
        out.addProperty("ok", true);
        out.addProperty("running", true);
        out.addProperty("region", r.getName());
        out.addProperty("preset", cleanPreset);
        out.addProperty("generations", generations);
        out.addProperty("population", population);
        out.addProperty("statusCode", 202);
        return out;
    }

    private static JsonObject applyEvolve(MinecraftServer server, String regionName) {
        RegionEngine r = NucleationRegionManager.get(regionName);
        if (r == null) {
            return statusError(404, "region not found: " + regionName);
        }
        ServerLevel level = server.getLevel(r.getDimension());
        if (level == null) {
            return statusError(500, "dimension not loaded: " + r.getDimension().identifier());
        }
        int applied = r.applyEvolveWinner(level);
        JsonObject out = new JsonObject();
        out.addProperty("ok", true);
        out.addProperty("region", r.getName());
        out.addProperty("applied", applied);
        out.addProperty("pendingEdits", r.getPendingEvolveChangeCount());
        out.add("regionState", regionSummary(r));
        return out;
    }

    private static JsonObject executeScrubber(MinecraftServer server, String regionName, JsonObject req) {
        RegionEngine r = NucleationRegionManager.get(regionName);
        if (r == null) {
            return statusError(404, "region not found: " + regionName);
        }
        ServerLevel level = server.getLevel(r.getDimension());
        if (level == null) {
            return statusError(500, "dimension not loaded: " + r.getDimension().identifier());
        }
        String action = req.has("action") && !req.get("action").isJsonNull()
                ? req.get("action").getAsString().toLowerCase(Locale.ROOT)
                : "";
        boolean ok = true;
        String errMsg = null;

        switch (action) {
            case "record" -> r.setHistoryRecording(true, RegionEngine.DEFAULT_HISTORY_CAPACITY);
            case "stop" -> r.setHistoryRecording(false, RegionEngine.DEFAULT_HISTORY_CAPACITY);
            case "clear" -> r.clearHistory();
            case "back" -> {
                long ticks = req.has("ticks") && !req.get("ticks").isJsonNull()
                        ? Math.max(1L, req.get("ticks").getAsLong()) : 1L;
                long restored = r.scrubHistory(level, -ticks, true);
                if (restored < 0L) {
                    ok = false;
                    errMsg = "cannot scrub back: no recorded history or at start of buffer";
                }
            }
            case "fwd" -> {
                long ticks = req.has("ticks") && !req.get("ticks").isJsonNull()
                        ? Math.max(1L, req.get("ticks").getAsLong()) : 1L;
                long restored = r.scrubHistory(level, ticks, true);
                if (restored < 0L) {
                    ok = false;
                    errMsg = "cannot scrub forward: no recorded history or at end of buffer";
                }
            }
            case "scrub" -> {
                long target = req.has("ticks") && !req.get("ticks").isJsonNull()
                        ? Math.max(0L, req.get("ticks").getAsLong())
                        : (req.has("frame") && !req.get("frame").isJsonNull()
                                ? Math.max(0L, req.get("frame").getAsLong())
                                : 0L);
                long restored = r.scrubHistory(level, target, false);
                if (restored < 0L) {
                    ok = false;
                    errMsg = "scrub frame out of range or no recorded history";
                }
            }
            case "checkpoint" -> r.saveCheckpoint();
            case "rewind" -> {
                if (!r.hasCheckpoint()) {
                    ok = false;
                    errMsg = "no checkpoint saved on region: " + r.getName();
                } else {
                    r.rewindCheckpoint(level);
                }
            }
            default -> {
                return statusError(400,
                        "unknown scrubber action `" + action
                                + "`; valid: record, stop, clear, back, fwd, scrub, rewind, checkpoint");
            }
        }

        long[] hist = r.getHistoryInfo();
        RegionEngine.StepStats st = r.getLastStats();
        JsonObject out = new JsonObject();
        out.addProperty("ok", ok);
        if (!ok) {
            out.addProperty("error", errMsg);
            out.addProperty("statusCode", 400);
        }
        out.addProperty("region", r.getName());
        out.addProperty("action", action);
        out.addProperty("recording", hist[0] != 0L);
        out.addProperty("recordedTicks", hist[1]);
        out.addProperty("cursorTick", hist[2]);
        out.addProperty("firstSimTick", hist[3]);
        out.addProperty("lastSimTick", hist[4]);
        out.addProperty("hasCheckpoint", r.hasCheckpoint());
        out.addProperty("checkpointTick", r.getCheckpointTick());
        out.addProperty("tickCount", st != null ? st.totalTicks() : 0L);
        out.addProperty("paused", r.isPaused());
        return out;
    }

    private static JsonObject executeShader(MinecraftServer server, String regionName, JsonObject req) {
        RegionEngine r = NucleationRegionManager.get(regionName);
        if (r == null) {
            return statusError(404, "region not found: " + regionName);
        }
        ServerLevel level = server.getLevel(r.getDimension());
        if (level == null) {
            return statusError(500, "dimension not loaded: " + r.getDimension().identifier());
        }
        String raw = req.has("style") && !req.get("style").isJsonNull()
                ? req.get("style").getAsString().toLowerCase(Locale.ROOT).trim()
                : "";
        int styleCode = switch (raw) {
            case "off" -> NucleationPackServer.STYLE_OFF;
            case "field", "pulse" -> NucleationPackServer.STYLE_FIELD;
            case "frame" -> NucleationPackServer.STYLE_FRAME;
            case "grid", "xray", "x-ray" -> NucleationPackServer.STYLE_GRID;
            case "corners" -> NucleationPackServer.STYLE_CORNERS;
            case "wavefront" -> NucleationPackServer.STYLE_WAVEFRONT;
            case "heatmap" -> NucleationPackServer.STYLE_HEATMAP;
            case "optics" -> NucleationPackServer.STYLE_OPTICS;
            case "plasma" -> NucleationPackServer.STYLE_PLASMA;
            case "crystal" -> NucleationPackServer.STYLE_CRYSTAL;
            case "singularity" -> NucleationPackServer.STYLE_SINGULARITY;
            case "mandelbulb" -> NucleationPackServer.STYLE_MANDELBULB;
            default -> -1;
        };
        if (styleCode < 0) {
            return statusError(400,
                    "unknown shader style `" + raw
                            + "`; valid: off, frame, field, grid, corners, wavefront, heatmap, xray, pulse, optics, plasma, crystal, singularity, mandelbulb");
        }
        r.setShaderStyle(level, styleCode);
        NucleationRegionManager.saveRegions(server);
        JsonObject out = new JsonObject();
        out.addProperty("ok", true);
        out.addProperty("region", r.getName());
        out.addProperty("style", r.getShaderStyleName());
        out.add("regionState", regionSummary(r));
        return out;
    }

    private static JsonObject executeVisual(MinecraftServer server, String regionName, JsonObject req) {
        RegionEngine r = NucleationRegionManager.get(regionName);
        if (r == null) {
            return statusError(404, "region not found: " + regionName);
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
            return statusError(400, "unknown visual mode `" + raw + "`; valid: all, nodust, display, map");
        }
        r.setVisualSkipMask(mask);
        NucleationRegionManager.saveRegions(server);
        JsonObject out = new JsonObject();
        out.addProperty("ok", true);
        out.addProperty("region", r.getName());
        out.addProperty("mode", r.describeVisualMode());
        out.addProperty("visualMode", r.describeVisualModeFriendly());
        out.add("regionState", regionSummary(r));
        return out;
    }

    private static JsonObject executeAction(MinecraftServer server, String regionName, JsonObject req) {
        RegionEngine r = NucleationRegionManager.get(regionName);
        if (r == null) {
            return statusError(404, "region not found: " + regionName);
        }
        ServerLevel level = server.getLevel(r.getDimension());
        if (level == null) {
            return statusError(500, "dimension not loaded: " + r.getDimension().identifier());
        }
        String action = req.has("action") ? req.get("action").getAsString().toLowerCase(Locale.ROOT) : "";
        JsonObject out = new JsonObject();
        out.addProperty("ok", true);
        out.addProperty("region", r.getName());
        out.addProperty("action", action);

        switch (action) {
            case "pause" -> {
                r.setPaused(true);
                NucleationRegionManager.saveRegions(server);
            }
            case "resume" -> {
                r.setPaused(false);
                NucleationRegionManager.saveRegions(server);
            }
            case "rate" -> {
                double rate = req.has("rate") ? req.get("rate").getAsDouble() : 1.0;
                r.setRate(Math.max(0.0, rate));
                NucleationRegionManager.saveRegions(server);
                out.addProperty("rate", r.getRate());
            }
            case "step" -> {
                long ticks = req.has("ticks") ? Math.max(1L, Math.min(100_000L, req.get("ticks").getAsLong())) : 1L;
                boolean stopQ = req.has("stopOnQuiescent") && req.get("stopOnQuiescent").getAsBoolean();
                RegionEngine.StepStats st = r.stepAndFlushInline(level, ticks, stopQ);
                out.addProperty("ticksExecuted", st.ticksRun());
                out.addProperty("simTick", st.totalTicks());
                out.addProperty("tier", st.technicalTierName());
                out.addProperty("stopReason", st.stopReasonName());
                out.addProperty("stepUs", st.elapsedNs() / 1000L);
            }
            case "warp" -> {
                long ticks = req.has("ticks") ? Math.max(1L, req.get("ticks").getAsLong()) : 1000L;
                boolean stopQ = !req.has("stopOnQuiescent") || req.get("stopOnQuiescent").getAsBoolean();
                r.startAsyncWarp(ticks, stopQ, null, null);
                out.addProperty("requestedTicks", ticks);
                out.addProperty("async", true);
            }
            case "checkpoint" -> {
                long tick = r.saveCheckpoint();
                out.addProperty("checkpointTick", tick);
            }
            case "rewind" -> {
                long tick = r.rewindCheckpoint(level);
                out.addProperty("rewoundToTick", tick);
            }
            case "sync" -> {
                int flushed = r.forceSync(level);
                out.addProperty("flushedBlocks", flushed);
            }
            case "use_block" -> {
                if (!req.has("pos") || !req.get("pos").isJsonArray() || req.getAsJsonArray("pos").size() != 3) {
                    return statusError(400, "use_block requires pos: [x, y, z]");
                }
                JsonArray p = req.getAsJsonArray("pos");
                BlockPos pos = new BlockPos(p.get(0).getAsInt(), p.get(1).getAsInt(), p.get(2).getAsInt());
                boolean handled = r.onPlayerUseBlock(level, pos, level.getBlockState(pos));
                out.addProperty("handled", handled);
            }
            case "add_probe" -> {
                if (!req.has("pos") || !req.get("pos").isJsonArray() || req.getAsJsonArray("pos").size() != 3) {
                    return statusError(400, "add_probe requires pos: [x, y, z]");
                }
                JsonArray p = req.getAsJsonArray("pos");
                BlockPos pos = new BlockPos(p.get(0).getAsInt(), p.get(1).getAsInt(), p.get(2).getAsInt());
                String label = req.has("label") ? req.get("label").getAsString() : "";
                int ch = r.addProbe(level, pos, label);
                NucleationRegionManager.saveRegions(server);
                out.addProperty("channel", ch);
            }
            case "remove_probe" -> {
                int ch = req.has("channel") ? req.get("channel").getAsInt() : 0;
                boolean removed = r.removeProbe(level, ch);
                NucleationRegionManager.saveRegions(server);
                out.addProperty("removed", removed);
            }
            case "rearm_trigger" -> r.rearmProbeTrigger(level);
            default -> {
                return statusError(400, "unknown action `" + action
                        + "`; valid: step, warp, pause, resume, rate, checkpoint, rewind, sync, use_block, add_probe, remove_probe, rearm_trigger");
            }
        }
        out.add("regionState", regionSummary(r));
        return out;
    }

    private static JsonObject statusError(int statusCode, String msg) {
        JsonObject e = errorObj(msg);
        e.addProperty("statusCode", statusCode);
        return e;
    }

    private static <T> T runOnServer(MinecraftServer server, Supplier<T> task) throws Exception {
        CompletableFuture<T> fut = new CompletableFuture<>();
        server.execute(() -> {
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

    // -------------------------------------------------------------------------
    // Core Studio Endpoints (/api/v1/core/*)
    // -------------------------------------------------------------------------

    private static void handleCoreRoute(
            HttpExchange exchange,
            MinecraftServer mcServer,
            String method,
            String coreSub
    ) throws Exception {
        if ("GET".equals(method) && "capabilities".equals(coreSub)) {
            sendText(exchange, 200, "application/json; charset=utf-8",
                    NucleationPresets.capabilitiesJson(NucleationCoreBridge.isAvailable()));
            return;
        }
        if (!NucleationCoreBridge.isAvailable()) {
            sendJson(exchange, 503, errorObj("Nucleation Core native library (libmc_tick_jni) is not loaded"));
            return;
        }

        if ("POST".equals(method) && "sdf".equals(coreSub)) {
            JsonObject req = parseJsonBody(exchange);
            String presetName = optStr(req, "preset", "");
            String expr = optStr(req, "expr", "");
            int radius = Math.max(2, Math.min(96, optInt(req, "radius", 16)));
            String matRaw = optStr(req, "material", "minecraft:stone");
            if (expr.isBlank() && !presetName.isBlank()) {
                var preset = NucleationPresets.findSdfPreset(presetName);
                if (preset.isEmpty()) {
                    sendJson(exchange, 400, errorObj("unknown SDF preset: " + presetName));
                    return;
                }
                expr = preset.get().expr();
                if (!req.has("material")) matRaw = preset.get().defaultMaterialJson();
                if (!req.has("radius")) radius = preset.get().defaultRadius();
            }
            if (expr.isBlank()) {
                sendJson(exchange, 400, errorObj("missing `expr` or `preset`"));
                return;
            }
            String materialJson = NucleationPresets.resolveMaterialJson(matRaw);
            String label = !presetName.isBlank() ? ("sdf_" + presetName.toLowerCase(Locale.ROOT)) : "sdf_custom";
            int[] bounds = { -radius, -radius, -radius, radius, radius, radius };
            byte[] gridBytes;
            try {
                gridBytes = NucleationCoreBridge.nativeGenerateSdf(expr, bounds, materialJson);
            } catch (RuntimeException e) {
                sendJson(exchange, 400, errorObj("invalid SDF expression or material: " + e.getMessage()));
                return;
            }
            NucleationBlockGrid grid = NucleationBlockGrid.decode(gridBytes);
            boolean ghostStarted = maybeStartGhost(mcServer, grid, label,
                    optStr(req, "player", ""), optBool(req, "ghost", true), null);
            sendJson(exchange, 200, gridResultJson(label, grid, ghostStarted, optStr(req, "player", "")));
            return;
        }

        if ("POST".equals(method) && "shape".equals(coreSub)) {
            JsonObject req = parseJsonBody(exchange);
            String shape = optStr(req, "shape", "sphere").toLowerCase(Locale.ROOT);
            if (!NucleationPresets.listShapeNames().contains(shape) && !"cuboid".equals(shape)) {
                sendJson(exchange, 400, errorObj("unknown shape '" + shape + "'; valid: "
                        + String.join(", ", NucleationPresets.listShapeNames())));
                return;
            }
            float radius = Math.max(1.0f, Math.min(96.0f, optFloat(req, "radius", 12.0f)));
            float height = optFloat(req, "height", -1.0f);
            boolean hollow = optBool(req, "hollow", false);
            String material = optStr(req, "material", "minecraft:stone");
            String specJson = NucleationCoreCommands.buildShapeSpecJson(shape, radius, height, hollow, material);
            byte[] gridBytes;
            try {
                gridBytes = NucleationCoreBridge.nativeGenerateShape(specJson);
            } catch (RuntimeException e) {
                sendJson(exchange, 400, errorObj("invalid shape parameters: " + e.getMessage()));
                return;
            }
            NucleationBlockGrid grid = NucleationBlockGrid.decode(gridBytes);
            String label = "shape_" + shape.toLowerCase(Locale.ROOT);
            boolean ghostStarted = maybeStartGhost(mcServer, grid, label,
                    optStr(req, "player", ""), optBool(req, "ghost", true), null);
            JsonObject out = gridResultJson(label, grid, ghostStarted, optStr(req, "player", ""));
            out.addProperty("shape", shape);
            sendJson(exchange, 200, out);
            return;
        }

        if ("POST".equals(method) && "voxelize".equals(coreSub)) {
            Map<String, String> qs = parseQuery(exchange.getRequestURI().getRawQuery());
            String ext = qs.getOrDefault("ext", "glb").toLowerCase(Locale.ROOT);
            if (!"glb".equals(ext) && !"gltf".equals(ext) && !"obj".equals(ext)) {
                sendJson(exchange, 400, errorObj("unsupported mesh format '" + ext + "'; valid: glb, gltf, obj"));
                return;
            }
            float size = parseFloatStrict(qs.get("size"), "size", 32.0f, 4.0f, 192.0f);
            String palette = qs.getOrDefault("palette", "solid");
            float shell = parseFloatStrict(qs.get("shell"), "shell", 0.0f, 0.0f, 16.0f);
            String playerName = qs.getOrDefault("player", "");
            byte[] meshBytes = readBinaryBodyLimited(exchange, MAX_VOXELIZE_BYTES);
            if (meshBytes == null) {
                sendJson(exchange, 413, errorObj("mesh upload exceeds 20 MB limit"));
                return;
            }
            if (meshBytes.length == 0) {
                sendJson(exchange, 400, errorObj("empty mesh upload body"));
                return;
            }
            byte[] gridBytes;
            try {
                gridBytes = NucleationCoreBridge.nativeVoxelizeMeshBytes(
                        meshBytes, ext, size, palette, "", shell);
            } catch (RuntimeException e) {
                sendJson(exchange, 400, errorObj("invalid mesh or voxelize params: " + e.getMessage()));
                return;
            }
            NucleationBlockGrid grid = NucleationBlockGrid.decode(gridBytes);
            String label = "vox_" + ext;
            boolean ghostStarted = maybeStartGhost(mcServer, grid, label, playerName, !playerName.isBlank(), null);
            JsonObject out = gridResultJson(label, grid, ghostStarted, playerName);
            out.addProperty("ext", ext);
            sendJson(exchange, 200, out);
            return;
        }

        if ("GET".equals(method) && "export".equals(coreSub)) {
            Map<String, String> qs = parseQuery(exchange.getRequestURI().getRawQuery());
            String regionName = qs.getOrDefault("region", "").trim();
            String fmt = qs.getOrDefault("format", "schem").trim().toLowerCase(Locale.ROOT);
            if (regionName.isEmpty()) {
                sendJson(exchange, 400, errorObj("missing `region` query parameter"));
                return;
            }
            NucleationBlockGrid grid = captureRegionOnServer(mcServer, regionName);
            if (grid == null) {
                sendJson(exchange, 404, errorObj("region not found: " + regionName));
                return;
            }
            byte[] gridBytes = grid.encode();
            byte[] payload;
            String contentType;
            if ("glb".equals(fmt) || "gltf".equals(fmt)) {
                fmt = "glb";
                payload = NucleationCoreBridge.nativeExportMeshBytes(gridBytes, "glb", "{}");
                contentType = "model/gltf-binary";
            } else if ("usdz".equals(fmt)) {
                payload = NucleationCoreBridge.nativeExportMeshBytes(gridBytes, "usdz", "{}");
                contentType = "model/vnd.usdz+zip";
            } else {
                payload = NucleationCoreBridge.nativeExportSchematicBytes(gridBytes, fmt);
                contentType = "application/octet-stream";
            }
            String safeName = regionName.replaceAll("[^a-zA-Z0-9._-]", "_") + "." + fmt;
            exchange.getResponseHeaders().set("Content-Type", contentType);
            exchange.getResponseHeaders().set("Content-Disposition", "attachment; filename=\"" + safeName + "\"");
            exchange.getResponseHeaders().set("Cache-Control", "no-store");
            exchange.sendResponseHeaders(200, payload.length);
            try (OutputStream os = exchange.getResponseBody()) {
                os.write(payload);
            }
            return;
        }

        if ("POST".equals(method) && "palette".equals(coreSub)) {
            JsonObject req = parseJsonBody(exchange);
            String from = optStr(req, "from", "#1a2a6c");
            String to = optStr(req, "to", "#26ebff");
            int steps = Math.max(2, Math.min(24, optInt(req, "steps", 7)));
            String palette = optStr(req, "palette", "solid");
            boolean distinct = optBool(req, "distinct", false);
            String json = NucleationCoreBridge.nativePaletteGradient(from, to, steps, palette, distinct);
            JsonObject obj = JsonParser.parseString(json).getAsJsonObject();
            obj.addProperty("ok", true);
            sendJson(exchange, 200, obj);
            return;
        }

        if ("POST".equals(method) && "autostack/detect".equals(coreSub)) {
            JsonObject req = parseJsonBody(exchange);
            String regionName = optStr(req, "region", "");
            if (regionName.isEmpty()) {
                sendJson(exchange, 400, errorObj("missing `region`"));
                return;
            }
            NucleationBlockGrid grid = captureRegionOnServer(mcServer, regionName);
            if (grid == null) {
                sendJson(exchange, 404, errorObj("region not found: " + regionName));
                return;
            }
            String json = NucleationCoreBridge.nativeDetectAutoStack(grid.encode());
            JsonObject obj = JsonParser.parseString(json).getAsJsonObject();
            obj.addProperty("ok", true);
            sendJson(exchange, 200, obj);
            return;
        }

        if ("POST".equals(method) && "autostack/resize".equals(coreSub)) {
            JsonObject req = parseJsonBody(exchange);
            String regionName = optStr(req, "region", "");
            if (regionName.isEmpty()) {
                sendJson(exchange, 400, errorObj("missing `region`"));
                return;
            }
            if (!req.has("units") || !req.get("units").isJsonArray() || req.getAsJsonArray("units").isEmpty()) {
                sendJson(exchange, 400, errorObj("missing non-empty `units` array"));
                return;
            }
            JsonArray unitsArr = req.getAsJsonArray("units");
            int[] units = new int[unitsArr.size()];
            for (int i = 0; i < units.length; i++) {
                units[i] = Math.max(1, unitsArr.get(i).getAsInt());
            }
            String structureJson = "";
            if (req.has("candidate") && req.get("candidate").isJsonObject()) {
                JsonObject cand = req.getAsJsonObject("candidate");
                if (cand.has("structureJson") && cand.get("structureJson").isJsonPrimitive()) {
                    structureJson = cand.get("structureJson").getAsString();
                } else {
                    structureJson = GSON.toJson(cand);
                }
            } else if (req.has("structureJson") && req.get("structureJson").isJsonPrimitive()) {
                structureJson = req.get("structureJson").getAsString();
            }
            NucleationBlockGrid grid = captureRegionOnServer(mcServer, regionName);
            if (grid == null) {
                sendJson(exchange, 404, errorObj("region not found: " + regionName));
                return;
            }
            byte[] outBytes = NucleationCoreBridge.nativeResizeAutoStack(grid.encode(), structureJson, units);
            NucleationBlockGrid outGrid = NucleationBlockGrid.decode(outBytes);
            String label = "stack_" + regionName;
            BlockPos pinnedOrigin = new BlockPos(outGrid.originX(), outGrid.originY(), outGrid.originZ());
            boolean ghostStarted = maybeStartGhost(mcServer, outGrid, label,
                    optStr(req, "player", ""), optBool(req, "ghost", true), pinnedOrigin);
            JsonObject out = gridResultJson(label, outGrid, ghostStarted, optStr(req, "player", ""));
            JsonArray outUnits = new JsonArray();
            for (int u : units) outUnits.add(u);
            out.add("units", outUnits);
            sendJson(exchange, 200, out);
            return;
        }

        if ("POST".equals(method) && "bus/config".equals(coreSub)) {
            JsonObject req = parseJsonBody(exchange);
            String playerName = optStr(req, "player", "");
            boolean routeNow = optBool(req, "routeNow", false);
            JsonObject result = runOnServer(mcServer, () -> {
                ServerPlayer sp = playerName.isEmpty()
                        ? mcServer.getPlayerList().getPlayers().stream().findFirst().orElse(null)
                        : mcServer.getPlayerList().getPlayerByName(playerName.trim());
                if (sp == null) {
                    return errorObj(playerName.isEmpty()
                            ? "no online player found — join the server or specify `player`"
                            : "player not online: " + playerName);
                }
                NucleationWandState.BusSettings cfg = AutoBusWandManager.getOrCreateSettings(sp.getUUID());
                if (req.has("supportBlock")) cfg.setOption("block", optStr(req, "supportBlock", cfg.supportBlock));
                if (req.has("equalize")) cfg.setOption("equalize", String.valueOf(optBool(req, "equalize", cfg.equalize)));
                if (req.has("paintFloor")) {
                    String pf = req.get("paintFloor").isJsonNull() ? "auto" : req.get("paintFloor").getAsString();
                    cfg.setOption("paintfloor", pf);
                }
                if (req.has("antiTwist")) cfg.setOption("antitwist", String.valueOf(optBool(req, "antiTwist", cfg.antiTwist)));
                if (req.has("analog")) cfg.setOption("analog", String.valueOf(optBool(req, "analog", cfg.analog)));
                if (req.has("bridge")) cfg.setOption("bridge", String.valueOf(optBool(req, "bridge", cfg.bridge)));
                if (req.has("margin")) cfg.setOption("margin", String.valueOf(optInt(req, "margin", cfg.margin)));
                if (req.has("refresh")) cfg.setOption("refresh", String.valueOf(optInt(req, "refresh", cfg.refresh)));
                if (req.has("stairCap")) cfg.setOption("staircap", String.valueOf(optInt(req, "stairCap", cfg.stairCap)));
                NucleationHudManager.refreshWandToolbar(sp);
                boolean routed = false;
                if (routeNow) {
                    routed = NucleationCoreCommands.triggerRouteFromWand(sp) > 0;
                }
                JsonObject out = new JsonObject();
                out.addProperty("ok", true);
                out.addProperty("player", sp.getName().getString());
                out.addProperty("routeTriggered", routed);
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
                pObj.addProperty("src", AutoBusWandManager.getSrcPins(sp.getUUID()).size());
                pObj.addProperty("wp", AutoBusWandManager.getWaypoints(sp.getUUID()).size());
                pObj.addProperty("dst", AutoBusWandManager.getDstPins(sp.getUUID()).size());
                out.add("pins", pObj);
                return out;
            });
            int status = result.has("ok") && result.get("ok").getAsBoolean() ? 200 : 404;
            sendJson(exchange, status, result);
            return;
        }

        if ("POST".equals(method) && "drc".equals(coreSub)) {
            JsonObject req = parseJsonBody(exchange);
            String regionName = optStr(req, "region", "");
            if (regionName.isEmpty()) {
                sendJson(exchange, 400, errorObj("missing `region`"));
                return;
            }
            NucleationBlockGrid grid = captureRegionOnServer(mcServer, regionName);
            if (grid == null) {
                sendJson(exchange, 404, errorObj("region not found: " + regionName));
                return;
            }
            String json = NucleationCoreBridge.nativeRunDrc(grid.encode());
            JsonObject obj = JsonParser.parseString(json).getAsJsonObject();
            obj.addProperty("ok", true);
            sendJson(exchange, 200, obj);
            return;
        }

        sendJson(exchange, 404, errorObj("unknown core endpoint: " + method + " /api/v1/core/" + coreSub));
    }

    private static NucleationBlockGrid captureRegionOnServer(MinecraftServer mcServer, String regionName)
            throws Exception {
        return runOnServer(mcServer, () -> {
            RegionEngine r = NucleationRegionManager.get(regionName);
            if (r == null) return null;
            ServerLevel level = mcServer.getLevel(r.getDimension());
            if (level == null) return null;
            return NucleationCoreCommands.captureBox(level, r.getBox());
        });
    }

    private static boolean maybeStartGhost(
            MinecraftServer mcServer,
            NucleationBlockGrid grid,
            String label,
            String playerName,
            boolean wantGhost,
            BlockPos fixedOrigin
    ) throws Exception {
        if (!wantGhost || playerName == null || playerName.isBlank() || grid.blockCount() <= 0) {
            return false;
        }
        return runOnServer(mcServer, () -> {
            ServerPlayer sp = mcServer.getPlayerList().getPlayerByName(playerName.trim());
            if (sp == null) return false;
            SchematicLoader.LoadedSchematic schem = SchematicLoader.fromCoreGrid(sp.level(), label, grid);
            if (fixedOrigin != null) {
                PlacementGhostManager.startGhostAt(sp, schem, label, fixedOrigin, false, false);
            } else {
                PlacementGhostManager.startGhost(sp, schem, label);
            }
            return true;
        });
    }

    private static JsonObject gridResultJson(
            String label,
            NucleationBlockGrid grid,
            boolean ghostStarted,
            String playerName
    ) {
        JsonObject out = new JsonObject();
        out.addProperty("ok", true);
        out.addProperty("label", label);
        out.addProperty("blocks", grid.blockCount());
        out.addProperty("paletteCount", grid.paletteSize());
        JsonArray size = new JsonArray();
        size.add(grid.sizeX());
        size.add(grid.sizeY());
        size.add(grid.sizeZ());
        out.add("size", size);
        try {
            JsonObject meta = JsonParser.parseString(grid.metaJson()).getAsJsonObject();
            if (meta.has("elapsedMs")) {
                out.add("elapsedMs", meta.get("elapsedMs"));
            }
            out.add("meta", meta);
        } catch (RuntimeException ignored) {}
        out.addProperty("ghostStarted", ghostStarted);
        if (playerName != null && !playerName.isBlank()) {
            out.addProperty("player", playerName.trim());
        }
        return out;
    }

    private static Map<String, String> parseQuery(String rawQuery) {
        Map<String, String> map = new HashMap<>();
        if (rawQuery == null || rawQuery.isBlank()) return map;
        for (String pair : rawQuery.split("&")) {
            int eq = pair.indexOf('=');
            if (eq > 0) {
                String k = URLDecoder.decode(pair.substring(0, eq), StandardCharsets.UTF_8);
                String v = URLDecoder.decode(pair.substring(eq + 1), StandardCharsets.UTF_8);
                map.put(k, v);
            } else if (!pair.isEmpty()) {
                map.put(URLDecoder.decode(pair, StandardCharsets.UTF_8), "");
            }
        }
        return map;
    }

    private static byte[] readBinaryBodyLimited(HttpExchange exchange, int maxBytes) throws IOException {
        try (InputStream in = exchange.getRequestBody()) {
            byte[] buf = in.readNBytes(maxBytes + 1);
            if (buf.length > maxBytes) {
                return null;
            }
            return buf;
        }
    }

    private static String optStr(JsonObject o, String key, String def) {
        return o.has(key) && !o.get(key).isJsonNull() ? o.get(key).getAsString().trim() : def;
    }

    private static int optInt(JsonObject o, String key, int def) {
        return o.has(key) && !o.get(key).isJsonNull() ? o.get(key).getAsInt() : def;
    }

    private static float optFloat(JsonObject o, String key, float def) {
        return o.has(key) && !o.get(key).isJsonNull() ? o.get(key).getAsFloat() : def;
    }

    private static boolean optBool(JsonObject o, String key, boolean def) {
        return o.has(key) && !o.get(key).isJsonNull() ? o.get(key).getAsBoolean() : def;
    }

    private static float parseFloatStrict(String s, String name, float def, float min, float max) {
        if (s == null || s.isBlank()) return def;
        final float v;
        try {
            v = Float.parseFloat(s.trim());
        } catch (NumberFormatException ignored) {
            throw new IllegalArgumentException("invalid '" + name + "' value: " + s);
        }
        if (!Float.isFinite(v) || v < min || v > max) {
            throw new IllegalArgumentException(String.format(
                    Locale.ROOT, "'%s' must be between %.0f and %.0f (got %s)", name, min, max, s));
        }
        return v;
    }

    private static void addCorsHeaders(HttpExchange exchange) {
        exchange.getResponseHeaders().set("Access-Control-Allow-Origin", "*");
        exchange.getResponseHeaders().set("Access-Control-Allow-Methods", "GET, POST, OPTIONS");
        exchange.getResponseHeaders().set("Access-Control-Allow-Headers", "Content-Type, Authorization, X-Nucleation-Token");
        exchange.getResponseHeaders().set("Access-Control-Expose-Headers", "Content-Disposition");
    }

    private static JsonObject parseJsonBody(HttpExchange exchange) throws IOException {
        String body = readBody(exchange);
        if (body.isBlank()) {
            return new JsonObject();
        }
        JsonElement el = JsonParser.parseString(body);
        if (!el.isJsonObject()) {
            throw new IllegalArgumentException("request body must be a JSON object");
        }
        return el.getAsJsonObject();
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
