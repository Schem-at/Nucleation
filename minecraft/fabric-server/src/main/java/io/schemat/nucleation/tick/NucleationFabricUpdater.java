package io.schemat.nucleation.tick;

import java.nio.file.Path;
import java.util.Optional;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.atomic.AtomicBoolean;
import net.fabricmc.loader.api.FabricLoader;
import net.fabricmc.loader.api.ModContainer;
import net.minecraft.ChatFormatting;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerPlayer;

/**
 * Fabric admin auto-update coordinator backed by {@link NucleationUpdater}.
 * Checks GitHub Releases (or GitHub Actions artifacts with a token) off-thread,
 * notifies OP players on join when a newer build exists, and safely replaces the
 * mod JAR in {@code mods/} on {@code /nuc update apply}.
 */
public final class NucleationFabricUpdater {
    private static volatile NucleationUpdater.UpdateInfo cachedLatest = null;
    private static volatile String lastError = null;
    private static final AtomicBoolean busy = new AtomicBoolean(false);

    private NucleationFabricUpdater() {}

    public static String getCurrentVersion() {
        return FabricLoader.getInstance()
                .getModContainer(NucleationTickMod.MOD_ID)
                .map(c -> c.getMetadata().getVersion().getFriendlyString())
                .orElse("0.24.0");
    }

    public static String resolveToken() {
        String env = System.getenv("NUCLEATION_GITHUB_TOKEN");
        if (env != null && !env.isBlank()) {
            return env.trim();
        }
        String cfg = NucleationConfig.get().updateToken;
        return (cfg != null && !cfg.isBlank()) ? cfg.trim() : null;
    }

    public static Path resolveCurrentJarPath() {
        Optional<ModContainer> mod = FabricLoader.getInstance().getModContainer(NucleationTickMod.MOD_ID);
        if (mod.isPresent()) {
            for (Path p : mod.get().getOrigin().getPaths()) {
                if (p.toString().endsWith(".jar")) {
                    return p;
                }
            }
        }
        return null;
    }

    /** Non-blocking startup update check (called on SERVER_STARTED). */
    public static void checkOnStartup(MinecraftServer server) {
        NucleationConfig cfg = NucleationConfig.get();
        if (!cfg.autoUpdateCheck) {
            return;
        }
        CompletableFuture.runAsync(() -> {
            try {
                NucleationUpdater.UpdateInfo info = NucleationUpdater.checkLatestRelease(
                        cfg.updateRepo, getCurrentVersion(), NucleationUpdater.Platform.FABRIC_SERVER, resolveToken());
                cachedLatest = info;
                lastError = null;
                if (info.updateAvailable()) {
                    NucleationTickMod.LOGGER.info(
                            "[nucleation-tick] Update available: v{} -> v{} ({}). Run '/nuc update apply' in-game or console.",
                            info.currentVersion(), info.latestVersion(), info.assetName());
                }
            } catch (Exception e) {
                lastError = e.getMessage();
                NucleationTickMod.LOGGER.debug("[nucleation-tick] Startup update check skipped: {}", e.getMessage());
            }
        });
    }

    /** Notify OP admins on join when a newer release has been detected. */
    public static void onPlayerJoin(ServerPlayer player) {
        if (player == null || !player.level().getServer().getPlayerList().isOp(player.nameAndId())) {
            return;
        }
        NucleationUpdater.UpdateInfo info = cachedLatest;
        if (info == null || !info.updateAvailable()) {
            return;
        }
        MutableComponent msg = Component.literal("⚡ ").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                .append(Component.literal("Nucleation update available: ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal("v" + info.currentVersion()).withStyle(ChatFormatting.WHITE))
                .append(Component.literal(" → ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal("v" + info.latestVersion()).withStyle(ChatFormatting.GREEN, ChatFormatting.BOLD))
                .append(Component.literal("  "))
                .append(NucleationUi.primaryPill(
                        "⬇ Update Now",
                        "/nuc update apply",
                        "Download " + info.assetName() + " (" + NucleationUpdater.formatBytes(info.sizeBytes()) + ") into mods/",
                        ChatFormatting.GREEN));
        player.sendSystemMessage(msg);
    }

    /** Interactive `/nuc update [check|ci]` handler. */
    public static void checkAsync(CommandSourceStack src, boolean fromCiArtifact) {
        MinecraftServer server = src.getServer();
        NucleationConfig cfg = NucleationConfig.get();
        NucleationUi.ok(src, fromCiArtifact
                ? "Checking latest GitHub Actions CI artifact for " + cfg.updateRepo + "..."
                : "Checking GitHub Releases for " + cfg.updateRepo + "...");
        CompletableFuture.runAsync(() -> {
            try {
                NucleationUpdater.UpdateInfo info = fromCiArtifact
                        ? NucleationUpdater.checkLatestCiArtifact(
                                cfg.updateRepo, getCurrentVersion(), NucleationUpdater.Platform.FABRIC_SERVER, resolveToken())
                        : NucleationUpdater.checkLatestRelease(
                                cfg.updateRepo, getCurrentVersion(), NucleationUpdater.Platform.FABRIC_SERVER, resolveToken());
                cachedLatest = info;
                lastError = null;
                server.execute(() -> {
                    if (info.updateAvailable() || fromCiArtifact) {
                        MutableComponent line = Component.literal("⚡ ").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                                .append(Component.literal(fromCiArtifact ? "CI Artifact ready: " : "Update available: ")
                                        .withStyle(ChatFormatting.GRAY))
                                .append(Component.literal("v" + info.currentVersion() + " → v" + info.latestVersion())
                                        .withStyle(ChatFormatting.GREEN, ChatFormatting.BOLD))
                                .append(Component.literal(" (" + info.assetName() + ", "
                                        + NucleationUpdater.formatBytes(info.sizeBytes()) + ")  ")
                                        .withStyle(ChatFormatting.GRAY))
                                .append(NucleationUi.primaryPill(
                                        "⬇ Install",
                                        fromCiArtifact ? "/nuc update apply ci" : "/nuc update apply",
                                        "Download, verify, and install into mods/",
                                        ChatFormatting.GREEN));
                        src.sendSuccess(() -> line, false);
                    } else {
                        NucleationUi.ok(src, "Up to date (v" + info.currentVersion()
                                + " matches latest release v" + info.latestVersion() + ")");
                    }
                });
            } catch (Exception e) {
                lastError = e.getMessage();
                server.execute(() -> NucleationUi.fail(src, "Update check failed: " + e.getMessage()));
            }
        });
    }

    /** Interactive `/nuc update apply [ci]` handler (admin-only). */
    public static void applyAsync(CommandSourceStack src, boolean fromCiArtifact) {
        if (!busy.compareAndSet(false, true)) {
            NucleationUi.fail(src, "An update download is already in progress.");
            return;
        }
        MinecraftServer server = src.getServer();
        NucleationConfig cfg = NucleationConfig.get();
        NucleationUi.ok(src, "Downloading & verifying update from " + cfg.updateRepo + "...");
        CompletableFuture.runAsync(() -> {
            try {
                NucleationUpdater.UpdateInfo info = cachedLatest;
                if (info == null || (fromCiArtifact != info.isZipBundle())) {
                    info = fromCiArtifact
                            ? NucleationUpdater.checkLatestCiArtifact(
                                    cfg.updateRepo, getCurrentVersion(), NucleationUpdater.Platform.FABRIC_SERVER, resolveToken())
                            : NucleationUpdater.checkLatestRelease(
                                    cfg.updateRepo, getCurrentVersion(), NucleationUpdater.Platform.FABRIC_SERVER, resolveToken());
                    cachedLatest = info;
                }
                Path modsDir = FabricLoader.getInstance().getGameDir().resolve("mods");
                Path currentJar = resolveCurrentJarPath();
                NucleationUpdater.InstallResult res = NucleationUpdater.downloadAndInstall(
                        info,
                        NucleationUpdater.Platform.FABRIC_SERVER,
                        modsDir,
                        currentJar,
                        resolveToken()
                );
                server.execute(() -> NucleationUi.ok(src, res.message()));
            } catch (Exception e) {
                server.execute(() -> NucleationUi.fail(src, "Update install failed: " + e.getMessage()));
            } finally {
                busy.set(false);
            }
        });
    }
}
