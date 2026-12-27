package io.schemat.nucleation.tick;

import java.util.Locale;
import org.bukkit.configuration.file.FileConfiguration;

/** Typed plugin configuration backed by {@code plugins/NucleationTick/config.yml}. */
public final class SpigotConfig {
    public final long maxRegionVolume;
    public final long maxWarpTicks;
    public final int defaultFlushBudgetMs;
    public final String defaultVisualMode;
    public final String defaultShaderStyle;
    public final int historyMaxFrames;
    public final int historyMaxMemoryMb;
    public final boolean packEnabled;
    public final int packPort;
    public final String packPublicHost;
    public final String packUrl;
    public final boolean apiEnabled;
    public final String apiToken;
    public final boolean apiAllowRemote;
    public final boolean autoUpdateCheck;
    public final String updateRepo;
    public final String updateToken;
    public final boolean plotSquaredEnabled;
    public final boolean plotEnforceBounds;
    public final boolean plotAllowMembers;
    public final boolean plotAutoBindCurrent;
    public final boolean plotAutoUnbindOnClear;
    public final int defaultMaxRegions;
    public final double defaultMaxTps;
    public final long defaultMaxVolume;
    public final long defaultMaxWarp;

    public SpigotConfig(FileConfiguration cfg) {
        long rawVol = cfg.getLong("max-region-volume", 128_000_000L);
        this.maxRegionVolume = (rawVol < 1024L || rawVol > 256_000_000L) ? 128_000_000L : rawVol;
        long rawWarp = cfg.getLong("max-warp-ticks", 10_000_000L);
        this.maxWarpTicks = (rawWarp < 100L || rawWarp > 100_000_000L) ? 10_000_000L : rawWarp;
        this.defaultFlushBudgetMs = Math.max(0, cfg.getInt("default-flush-budget-ms", 12));
        this.defaultVisualMode = cfg.getString("default-visual-mode", "all");
        this.defaultShaderStyle = cfg.getString("default-shader-style", "frame");
        this.historyMaxFrames = Math.max(0, cfg.getInt("history.max-frames", HistoryLimits.DEFAULT_MAX_FRAMES));
        this.historyMaxMemoryMb = Math.max(0, cfg.getInt("history.max-memory-mb", HistoryLimits.DEFAULT_MAX_MEMORY_MB));
        this.packEnabled = cfg.getBoolean("shader-pack.enabled", true);
        this.packPort = cfg.getInt("shader-pack.port", 0);
        this.packPublicHost = cfg.getString("shader-pack.public-host", "");
        this.packUrl = cfg.getString("shader-pack.url", "");
        this.apiEnabled = cfg.getBoolean("api.enabled", true);
        this.apiToken = cfg.getString("api.token", "");
        this.apiAllowRemote = cfg.getBoolean("api.allow-remote", false);
        this.autoUpdateCheck = cfg.getBoolean("updates.auto-check", true);
        String repo = cfg.getString("updates.repo", NucleationUpdater.DEFAULT_REPO);
        this.updateRepo = (repo == null || repo.isBlank()) ? NucleationUpdater.DEFAULT_REPO : repo;
        this.updateToken = cfg.getString("updates.token", "");
        this.plotSquaredEnabled = cfg.getBoolean("plotsquared.enabled", true);
        this.plotEnforceBounds = cfg.getBoolean("plotsquared.enforce-plot-bounds", true);
        this.plotAllowMembers = cfg.getBoolean("plotsquared.allow-members", true);
        this.plotAutoBindCurrent = cfg.getBoolean("plotsquared.auto-bind-current-plot", true);
        this.plotAutoUnbindOnClear = cfg.getBoolean("plotsquared.auto-unbind-on-clear", true);
        this.defaultMaxRegions = Math.max(1, cfg.getInt("limits.default-max-regions", 2));
        this.defaultMaxTps = Math.max(20.0, cfg.getDouble("limits.default-max-tps", 200.0));
        this.defaultMaxVolume = Math.max(1024L, cfg.getLong("limits.default-max-volume", 131_072L));
        this.defaultMaxWarp = Math.max(100L, cfg.getLong("limits.default-max-warp", 100_000L));
    }

    public int defaultVisualSkipMask() {
        return switch (defaultVisualMode == null ? "all" : defaultVisualMode.toLowerCase(Locale.ROOT)) {
            case "nodust" -> NativeTickBridge.VISUAL_PRESET_NODUST;
            case "display", "displays" -> NativeTickBridge.VISUAL_PRESET_DISPLAY;
            case "map", "maps" -> NativeTickBridge.VISUAL_PRESET_MAP;
            default -> NativeTickBridge.VISUAL_PRESET_ALL;
        };
    }

    public int defaultShaderStyleCode() {
        return switch (defaultShaderStyle == null ? "frame" : defaultShaderStyle.toLowerCase(Locale.ROOT)) {
            case "field" -> SpigotPackServer.STYLE_FIELD;
            case "grid" -> SpigotPackServer.STYLE_GRID;
            case "corners" -> SpigotPackServer.STYLE_CORNERS;
            case "off" -> SpigotPackServer.STYLE_OFF;
            default -> SpigotPackServer.STYLE_FRAME;
        };
    }
}
