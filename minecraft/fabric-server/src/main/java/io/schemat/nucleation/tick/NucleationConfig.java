package io.schemat.nucleation.tick;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import java.io.IOException;
import java.io.Reader;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Locale;
import net.fabricmc.loader.api.FabricLoader;

/**
 * Persistent server configuration stored at {@code config/nucleation-tick.json}.
 * Auto-created on startup with sane defaults; explicit JVM {@code -Dnucleation.*}
 * properties take precedence when provided.
 */
public final class NucleationConfig {
    private static final Gson GSON = new GsonBuilder().setPrettyPrinting().create();
    private static volatile NucleationConfig instance = new NucleationConfig();

    public boolean packEnabled = true;
    /** 0 = auto (serverPort - 1). */
    public int packPort = 0;
    /** Empty = auto (server-ip, falling back to 127.0.0.1). */
    public String packPublicHost = "";
    /** Empty = auto (http://<host>:<port>/nucleation-shader-<hash>.zip). */
    public String packUrl = "";
    /** Default shader style for newly bound regions: frame, corners, field, grid, off. */
    public String defaultShaderStyle = "frame";
    /** Default visual filter for newly bound regions: all, nodust, display, map. */
    public String defaultVisualMode = "all";
    /** Max ms spent flushing visual block changes per server tick (0 = unlimited). */
    public int defaultFlushBudgetMs = 12;
    /** Maximum single-region volume in blocks. */
    public long maxRegionVolume = 128_000_000L;
    /** Maximum ticks accepted by /nuc warp. */
    public long maxWarpTicks = 10_000_000L;
    /** Most ticks one region's recorded history may hold (0 = the engine's limit of 4096). */
    public int historyMaxFrames = HistoryLimits.DEFAULT_MAX_FRAMES;
    /** Most memory one region's recorded history may use, in megabytes (0 = no limit). */
    public int historyMaxMemoryMb = HistoryLimits.DEFAULT_MAX_MEMORY_MB;
    /** Enable the /api/v1/* JSON bridge for Nucleation Studio & MCP (loopback-only unless apiToken is set). */
    public boolean apiEnabled = true;
    /** Optional Bearer token for /api/v1/* remote access. */
    public String apiToken = "";
    /** Allow unauthenticated non-loopback requests to /api/v1/* (default false). */
    public boolean apiAllowRemote = false;
    /** Optional remote nucleation-worker host:port (empty = local JNI only, the default). */
    public String workerEndpoint = "";
    /** Optional bearer token for the remote nucleation-worker. */
    public String workerToken = "";
    /** Whether newly bound regions default to the remote worker when workerEndpoint is set. */
    public boolean workerDefault = false;
    /** Check GitHub Releases on server startup and notify admins on join if an update exists. */
    public boolean autoUpdateCheck = true;
    /** GitHub repository slug used for /nuc update checks. */
    public String updateRepo = NucleationUpdater.DEFAULT_REPO;
    /** Optional GitHub token (only needed for /nuc update ci actions artifacts or private repos). */
    public String updateToken = "";
    /** Default per-player rank limits when LuckPerms grants non-OP permissions (overridden via LuckPerms meta). */
    public int defaultMaxRegions = 2;
    public double defaultMaxTps = 200.0;
    public long defaultMaxVolume = 131_072L;
    public long defaultMaxWarp = 100_000L;

    public static NucleationConfig get() {
        return instance;
    }

    public static synchronized NucleationConfig load() {
        Path path = FabricLoader.getInstance().getConfigDir().resolve("nucleation-tick.json");
        NucleationConfig cfg = new NucleationConfig();
        boolean readable = true;
        if (Files.isRegularFile(path)) {
            try (Reader reader = Files.newBufferedReader(path)) {
                NucleationConfig parsed = GSON.fromJson(reader, NucleationConfig.class);
                if (parsed != null) {
                    cfg = parsed;
                }
            } catch (Exception e) {
                readable = false;
                NucleationTickMod.LOGGER.error(
                        "[nucleation-tick] Failed to parse {} ({}); using defaults until it is fixed.",
                        path, e.getMessage());
            }
        }
        cfg.sanitize();
        // Saving adds options new in this version. After a typo it would erase every setting.
        if (readable) {
            save(path, cfg);
        }
        instance = cfg;
        return cfg;
    }

    private void sanitize() {
        if (packPort < 0 || packPort > 65535) packPort = 0;
        if (packPublicHost == null) packPublicHost = "";
        if (packUrl == null) packUrl = "";
        if (defaultShaderStyle == null || defaultShaderStyle.isBlank()) defaultShaderStyle = "frame";
        if (defaultVisualMode == null || defaultVisualMode.isBlank()) defaultVisualMode = "all";
        if (defaultFlushBudgetMs < 0) defaultFlushBudgetMs = 12;
        if (maxRegionVolume < 1024L || maxRegionVolume > 256_000_000L) maxRegionVolume = 128_000_000L;
        if (maxWarpTicks < 100L || maxWarpTicks > 100_000_000L) maxWarpTicks = 10_000_000L;
        if (historyMaxFrames < 0) historyMaxFrames = HistoryLimits.DEFAULT_MAX_FRAMES;
        if (historyMaxMemoryMb < 0) historyMaxMemoryMb = HistoryLimits.DEFAULT_MAX_MEMORY_MB;
        if (apiToken == null) apiToken = "";
        if (workerEndpoint == null) workerEndpoint = "";
        if (workerToken == null) workerToken = "";
        if (updateRepo == null || updateRepo.isBlank()) updateRepo = NucleationUpdater.DEFAULT_REPO;
        if (updateToken == null) updateToken = "";
        if (defaultMaxRegions < 1) defaultMaxRegions = 2;
        if (defaultMaxTps < 20.0) defaultMaxTps = 200.0;
        if (defaultMaxVolume < 1024L) defaultMaxVolume = 131_072L;
        if (defaultMaxWarp < 100L) defaultMaxWarp = 100_000L;
    }

    private static void save(Path path, NucleationConfig cfg) {
        try {
            AtomicFiles.writeString(path, GSON.toJson(cfg));
        } catch (IOException e) {
            NucleationTickMod.LOGGER.warn(
                    "[nucleation-tick] Could not write config {}: {}", path, e.getMessage());
        }
    }

    public int defaultShaderStyleCode() {
        return switch (defaultShaderStyle.toLowerCase(Locale.ROOT)) {
            case "field" -> NucleationPackServer.STYLE_FIELD;
            case "grid" -> NucleationPackServer.STYLE_GRID;
            case "corners" -> NucleationPackServer.STYLE_CORNERS;
            case "off" -> NucleationPackServer.STYLE_OFF;
            default -> NucleationPackServer.STYLE_FRAME;
        };
    }

    public int defaultVisualSkipMask() {
        return switch (defaultVisualMode.toLowerCase(Locale.ROOT)) {
            case "nodust" -> NativeTickBridge.VISUAL_PRESET_NODUST;
            case "display" -> NativeTickBridge.VISUAL_PRESET_DISPLAY;
            case "map" -> NativeTickBridge.VISUAL_PRESET_MAP;
            default -> NativeTickBridge.VISUAL_PRESET_ALL;
        };
    }
}
