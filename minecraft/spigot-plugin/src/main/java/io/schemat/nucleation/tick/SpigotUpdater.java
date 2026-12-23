package io.schemat.nucleation.tick;

import java.nio.file.Path;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.atomic.AtomicBoolean;
import net.md_5.bungee.api.ChatColor;
import net.md_5.bungee.api.chat.TextComponent;
import org.bukkit.Bukkit;
import org.bukkit.command.CommandSender;
import org.bukkit.entity.Player;

/**
 * Paper / Spigot admin auto-updater backed by {@link NucleationUpdater}.
 * Checks GitHub Releases (or GitHub Actions artifacts with a token) off-thread,
 * alerts {@code nucleation.admin} players on join, and stages verified JARs into
 * Paper's native {@code plugins/update/} hot-swap directory.
 */
public final class SpigotUpdater {
    private static volatile NucleationUpdater.UpdateInfo cachedLatest = null;
    private static final AtomicBoolean busy = new AtomicBoolean(false);

    private SpigotUpdater() {}

    public static String resolveToken(SpigotConfig cfg) {
        String env = System.getenv("NUCLEATION_GITHUB_TOKEN");
        if (env != null && !env.isBlank()) return env.trim();
        return (cfg != null && cfg.updateToken != null && !cfg.updateToken.isBlank())
                ? cfg.updateToken.trim() : null;
    }

    private static Path resolveCurrentJar(NucleationSpigotPlugin plugin) {
        try {
            return Path.of(plugin.getClass().getProtectionDomain().getCodeSource().getLocation().toURI());
        } catch (Exception e) {
            return null;
        }
    }

    public static void checkOnStartup(NucleationSpigotPlugin plugin) {
        SpigotConfig cfg = plugin.getPluginConfig();
        if (cfg == null || !cfg.autoUpdateCheck) return;
        String curVer = plugin.getDescription().getVersion();
        CompletableFuture.runAsync(() -> {
            try {
                NucleationUpdater.UpdateInfo info = NucleationUpdater.checkLatestRelease(
                        cfg.updateRepo, curVer, NucleationUpdater.Platform.SPIGOT_PLUGIN, resolveToken(cfg));
                cachedLatest = info;
                if (info.updateAvailable()) {
                    plugin.getLogger().info("Update available: v" + info.currentVersion()
                            + " -> v" + info.latestVersion() + " (" + info.assetName()
                            + "). Run '/nuc update apply' to stage in plugins/update/.");
                }
            } catch (Exception e) {
                plugin.getLogger().fine("Startup update check skipped: " + e.getMessage());
            }
        });
    }

    public static void onPlayerJoin(Player player) {
        if (player == null) return;
        if (!player.hasPermission(NucleationPermissions.ADMIN)
                && !player.hasPermission(NucleationPermissions.UPDATE)) {
            return;
        }
        NucleationUpdater.UpdateInfo info = cachedLatest;
        if (info == null || !info.updateAvailable()) return;
        TextComponent msg = new TextComponent(ChatColor.AQUA + "⚡ " + ChatColor.GRAY
                + "Nucleation update available: " + ChatColor.WHITE + "v" + info.currentVersion()
                + ChatColor.DARK_GRAY + " → " + ChatColor.GREEN + ChatColor.BOLD + "v" + info.latestVersion() + "  ");
        msg.addExtra(SpigotHudManager.actionPill(
                "⬇ Update Now",
                "/nuc update apply",
                "Download " + info.assetName() + " (" + NucleationUpdater.formatBytes(info.sizeBytes())
                        + ") into plugins/update/",
                ChatColor.GREEN));
        player.spigot().sendMessage(msg);
    }

    public static void checkAsync(NucleationSpigotPlugin plugin, CommandSender sender, boolean fromCiArtifact) {
        SpigotConfig cfg = plugin.getPluginConfig();
        String curVer = plugin.getDescription().getVersion();
        sender.sendMessage(ChatColor.AQUA + "⚡ " + ChatColor.GRAY
                + (fromCiArtifact ? "Checking GitHub Actions CI artifact for " : "Checking GitHub Releases for ")
                + cfg.updateRepo + "...");
        CompletableFuture.runAsync(() -> {
            try {
                NucleationUpdater.UpdateInfo info = fromCiArtifact
                        ? NucleationUpdater.checkLatestCiArtifact(
                                cfg.updateRepo, curVer, NucleationUpdater.Platform.SPIGOT_PLUGIN, resolveToken(cfg))
                        : NucleationUpdater.checkLatestRelease(
                                cfg.updateRepo, curVer, NucleationUpdater.Platform.SPIGOT_PLUGIN, resolveToken(cfg));
                cachedLatest = info;
                Bukkit.getScheduler().runTask(plugin, () -> {
                    if (info.updateAvailable() || fromCiArtifact) {
                        if (sender instanceof Player p) {
                            TextComponent msg = new TextComponent(ChatColor.AQUA + "⚡ "
                                    + ChatColor.GRAY + (fromCiArtifact ? "CI Artifact ready: " : "Update available: ")
                                    + ChatColor.GREEN + ChatColor.BOLD + "v" + info.currentVersion() + " → v" + info.latestVersion()
                                    + ChatColor.GRAY + " (" + info.assetName() + ", "
                                    + NucleationUpdater.formatBytes(info.sizeBytes()) + ")  ");
                            msg.addExtra(SpigotHudManager.actionPill(
                                    "⬇ Install",
                                    fromCiArtifact ? "/nuc update apply ci" : "/nuc update apply",
                                    "Download, verify, and stage into plugins/update/",
                                    ChatColor.GREEN));
                            p.spigot().sendMessage(msg);
                        } else {
                            sender.sendMessage(ChatColor.GREEN + "Update available: v" + info.currentVersion()
                                    + " -> v" + info.latestVersion() + ". Run /nuc update apply"
                                    + (fromCiArtifact ? " ci" : ""));
                        }
                    } else {
                        sender.sendMessage(ChatColor.GREEN + "⚡ Up to date (v" + info.currentVersion()
                                + " matches latest release v" + info.latestVersion() + ")");
                    }
                });
            } catch (Exception e) {
                Bukkit.getScheduler().runTask(plugin, () ->
                        sender.sendMessage(ChatColor.RED + "✖ Update check failed: " + e.getMessage()));
            }
        });
    }

    public static void applyAsync(NucleationSpigotPlugin plugin, CommandSender sender, boolean fromCiArtifact) {
        if (!busy.compareAndSet(false, true)) {
            sender.sendMessage(ChatColor.RED + "✖ An update download is already in progress.");
            return;
        }
        SpigotConfig cfg = plugin.getPluginConfig();
        String curVer = plugin.getDescription().getVersion();
        sender.sendMessage(ChatColor.AQUA + "⚡ " + ChatColor.GRAY + "Downloading & verifying update from " + cfg.updateRepo + "...");
        CompletableFuture.runAsync(() -> {
            try {
                NucleationUpdater.UpdateInfo info = cachedLatest;
                if (info == null || (fromCiArtifact != info.isZipBundle())) {
                    info = fromCiArtifact
                            ? NucleationUpdater.checkLatestCiArtifact(
                                    cfg.updateRepo, curVer, NucleationUpdater.Platform.SPIGOT_PLUGIN, resolveToken(cfg))
                            : NucleationUpdater.checkLatestRelease(
                                    cfg.updateRepo, curVer, NucleationUpdater.Platform.SPIGOT_PLUGIN, resolveToken(cfg));
                    cachedLatest = info;
                }
                Path pluginsDir = plugin.getDataFolder().toPath().getParent();
                Path currentJar = resolveCurrentJar(plugin);
                NucleationUpdater.InstallResult res = NucleationUpdater.downloadAndInstall(
                        info,
                        NucleationUpdater.Platform.SPIGOT_PLUGIN,
                        pluginsDir,
                        currentJar,
                        resolveToken(cfg));
                Bukkit.getScheduler().runTask(plugin, () ->
                        sender.sendMessage(ChatColor.GREEN + "⚡ " + res.message()));
            } catch (Exception e) {
                Bukkit.getScheduler().runTask(plugin, () ->
                        sender.sendMessage(ChatColor.RED + "✖ Update install failed: " + e.getMessage()));
            } finally {
                busy.set(false);
            }
        });
    }
}
