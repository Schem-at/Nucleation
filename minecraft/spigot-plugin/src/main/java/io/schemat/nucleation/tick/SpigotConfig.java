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

    public SpigotConfig(FileConfiguration cfg) {
        this.maxRegionVolume = Math.max(1L, cfg.getLong("max-region-volume", 16_777_216L));
        this.maxWarpTicks = Math.max(1L, cfg.getLong("max-warp-ticks", 10_000_000L));
        this.defaultFlushBudgetMs = Math.max(0, cfg.getInt("default-flush-budget-ms", 12));
        this.defaultVisualMode = cfg.getString("default-visual-mode", "all");
        this.defaultShaderStyle = cfg.getString("default-shader-style", "frame");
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
    }

    public int defaultVisualSkipMask() {
        return switch (defaultVisualMode == null ? "all" : defaultVisualMode.toLowerCase(Locale.ROOT)) {
            case "nodust" -> NativeTickBridge.VISUAL_PRESET_NODUST;
            case "display" -> NativeTickBridge.VISUAL_PRESET_DISPLAY;
            case "map" -> NativeTickBridge.VISUAL_PRESET_MAP;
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
