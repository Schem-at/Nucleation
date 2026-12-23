package io.schemat.nucleation.tick;

import java.io.IOException;
import java.io.InputStream;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.time.Duration;
import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;
import java.util.zip.ZipInputStream;

/**
 * Zero-dependency GitHub Releases &amp; GitHub Actions artifact update checker
 * and safe atomic self-updater shared by both Fabric and Paper/Spigot.
 */
public final class NucleationUpdater {
    public static final String DEFAULT_REPO = "Schem-at/Nucleation";

    public enum Platform {
        FABRIC_SERVER("nucleation-tick-fabric-", "fabric.mod.json"),
        SPIGOT_PLUGIN("nucleation-tick-spigot-", "plugin.yml");

        public final String assetPrefix;
        public final String requiredDescriptor;

        Platform(String assetPrefix, String requiredDescriptor) {
            this.assetPrefix = assetPrefix;
            this.requiredDescriptor = requiredDescriptor;
        }
    }

    public record UpdateInfo(
            String currentVersion,
            String latestVersion,
            boolean updateAvailable,
            String source,          // "release" or "actions-artifact"
            String assetName,
            String downloadUrl,
            String pageUrl,
            long sizeBytes,
            boolean isZipBundle
    ) {}

    public record InstallResult(
            String installedVersion,
            Path stagedPath,
            boolean usedPaperUpdateFolder,
            String message
    ) {}

    private static final HttpClient HTTP = HttpClient.newBuilder()
            .connectTimeout(Duration.ofSeconds(10))
            .followRedirects(HttpClient.Redirect.NORMAL)
            .build();

    private static final Pattern JSON_STRING = Pattern.compile("\"([a-zA-Z0-9_]+)\"\\s*:\\s*\"((?:\\\\.|[^\"])*)\"");

    private NucleationUpdater() {}

    /**
     * Checks GitHub Releases (published directly by GitHub Actions CI/CD) for the latest
     * matching platform JAR. Works with zero authentication for public repositories.
     */
    public static UpdateInfo checkLatestRelease(
            String repo,
            String currentVersion,
            Platform platform,
            String optionalToken
    ) throws IOException, InterruptedException {
        String slug = (repo == null || repo.isBlank()) ? DEFAULT_REPO : repo.trim();
        URI uri = URI.create("https://api.github.com/repos/" + slug + "/releases/latest");
        HttpRequest.Builder req = HttpRequest.newBuilder(uri)
                .timeout(Duration.ofSeconds(15))
                .header("Accept", "application/vnd.github+json")
                .header("User-Agent", "Nucleation-Updater/" + currentVersion);
        if (optionalToken != null && !optionalToken.isBlank()) {
            req.header("Authorization", "Bearer " + optionalToken.trim());
        }
        HttpResponse<String> resp = HTTP.send(req.build(), HttpResponse.BodyHandlers.ofString());
        if (resp.statusCode() == 404) {
            throw new IOException("No published GitHub release found for " + slug);
        }
        if (resp.statusCode() < 200 || resp.statusCode() >= 300) {
            throw new IOException("GitHub API returned HTTP " + resp.statusCode());
        }
        String body = resp.body();
        String tagName = extractTopLevelString(body, "tag_name");
        String htmlUrl = extractTopLevelString(body, "html_url");
        if (tagName == null || tagName.isBlank()) {
            throw new IOException("GitHub release response missing tag_name");
        }
        String latestVer = stripLeadingV(tagName);

        // Locate the exact matching asset in the "assets" array
        AssetMatch match = findReleaseAsset(body, platform.assetPrefix);
        if (match == null) {
            throw new IOException("Release " + tagName + " does not contain an asset matching '"
                    + platform.assetPrefix + "*.jar' (CI may still be building)");
        }
        boolean newer = isNewerVersion(currentVersion, latestVer);
        return new UpdateInfo(
                stripLeadingV(currentVersion),
                latestVer,
                newer,
                "release",
                match.name,
                match.downloadUrl,
                htmlUrl != null ? htmlUrl : ("https://github.com/" + slug + "/releases/tag/" + tagName),
                match.sizeBytes,
                false
        );
    }

    /**
     * Checks the latest successful GitHub Actions {@code nucleation-minecraft-mods-*} artifact.
     * Requires a GitHub personal access token with {@code actions:read} (GitHub API requirement).
     */
    public static UpdateInfo checkLatestCiArtifact(
            String repo,
            String currentVersion,
            Platform platform,
            String token
    ) throws IOException, InterruptedException {
        if (token == null || token.isBlank()) {
            throw new IOException("GitHub Actions artifact downloads require a GitHub token "
                    + "(set updateToken in config or NUCLEATION_GITHUB_TOKEN, or use /nuc update for public GitHub Releases)");
        }
        String slug = (repo == null || repo.isBlank()) ? DEFAULT_REPO : repo.trim();
        URI uri = URI.create("https://api.github.com/repos/" + slug + "/actions/artifacts?per_page=30");
        HttpRequest req = HttpRequest.newBuilder(uri)
                .timeout(Duration.ofSeconds(15))
                .header("Accept", "application/vnd.github+json")
                .header("Authorization", "Bearer " + token.trim())
                .header("User-Agent", "Nucleation-Updater/" + currentVersion)
                .build();
        HttpResponse<String> resp = HTTP.send(req, HttpResponse.BodyHandlers.ofString());
        if (resp.statusCode() < 200 || resp.statusCode() >= 300) {
            throw new IOException("GitHub Actions API returned HTTP " + resp.statusCode());
        }
        String body = resp.body();
        // Find first non-expired artifact named "nucleation-minecraft-mods-*"
        int idx = 0;
        while (idx < body.length()) {
            int objStart = body.indexOf("{\"id\":", idx);
            if (objStart < 0) break;
            int objEnd = body.indexOf("\"workflow_run\":", objStart);
            if (objEnd < 0) objEnd = Math.min(body.length(), objStart + 1200);
            String chunk = body.substring(objStart, objEnd);
            String name = extractString(chunk, "name");
            boolean expired = chunk.contains("\"expired\":true") || chunk.contains("\"expired\": true");
            if (!expired && name != null && name.startsWith("nucleation-minecraft-mods")) {
                String dlUrl = extractString(chunk, "archive_download_url");
                long size = extractLong(chunk, "size_in_bytes");
                String ver = name.contains("-v") ? name.substring(name.indexOf("-v") + 2) : "ci-latest";
                return new UpdateInfo(
                        stripLeadingV(currentVersion),
                        ver,
                        true,
                        "actions-artifact",
                        name + ".zip",
                        dlUrl,
                        "https://github.com/" + slug + "/actions",
                        size,
                        true
                );
            }
            idx = objStart + 6;
        }
        throw new IOException("No active 'nucleation-minecraft-mods-*' GitHub Actions artifact found");
    }

    /**
     * Downloads, validates (ZIP structure + platform descriptor + Nucleation classes),
     * and atomically installs/stages the update JAR.
     */
    public static InstallResult downloadAndInstall(
            UpdateInfo info,
            Platform platform,
            Path targetDir,
            Path currentJarPath,
            String optionalToken
    ) throws IOException, InterruptedException {
        if (info == null || info.downloadUrl() == null || info.downloadUrl().isBlank()) {
            throw new IOException("Missing download URL in UpdateInfo");
        }
        Files.createDirectories(targetDir);
        Path tmpDownload = targetDir.resolve(".nucleation-download-" + System.nanoTime() + ".tmp");
        Path tmpJar = targetDir.resolve(".nucleation-verified-" + System.nanoTime() + ".jar.tmp");
        try {
            HttpRequest.Builder req = HttpRequest.newBuilder(URI.create(info.downloadUrl()))
                    .timeout(Duration.ofSeconds(90))
                    .header("User-Agent", "Nucleation-Updater/" + info.currentVersion());
            if (optionalToken != null && !optionalToken.isBlank()) {
                req.header("Authorization", "Bearer " + optionalToken.trim());
            }
            HttpResponse<Path> resp = HTTP.send(req.build(), HttpResponse.BodyHandlers.ofFile(tmpDownload));
            if (resp.statusCode() < 200 || resp.statusCode() >= 300) {
                throw new IOException("Download failed with HTTP " + resp.statusCode());
            }

            String finalJarName;
            if (info.isZipBundle()) {
                finalJarName = extractJarFromArtifactZip(tmpDownload, tmpJar, platform.assetPrefix);
            } else {
                Files.move(tmpDownload, tmpJar, StandardCopyOption.REPLACE_EXISTING);
                finalJarName = info.assetName();
            }

            // Validate integrity BEFORE touching existing jars!
            validatePluginJar(tmpJar, platform);

            if (platform == Platform.SPIGOT_PLUGIN) {
                // Paper/Spigot natively hot-swaps any JAR in plugins/update/<sameName> on restart!
                Path updateDir = targetDir.resolve("update");
                Files.createDirectories(updateDir);
                String targetName = (currentJarPath != null && currentJarPath.getFileName() != null)
                        ? currentJarPath.getFileName().toString()
                        : finalJarName;
                Path staged = updateDir.resolve(targetName);
                Files.move(tmpJar, staged, StandardCopyOption.REPLACE_EXISTING);
                return new InstallResult(
                        info.latestVersion(),
                        staged,
                        true,
                        "Staged v" + info.latestVersion() + " in plugins/update/" + targetName
                                + " — restart the server to apply!"
                );
            } else {
                // Fabric: write new versioned JAR into mods/ and remove the previous JAR cleanly
                Path dest = targetDir.resolve(finalJarName);
                Files.move(tmpJar, dest, StandardCopyOption.REPLACE_EXISTING);
                if (currentJarPath != null
                        && Files.isRegularFile(currentJarPath)
                        && !currentJarPath.toAbsolutePath().normalize().equals(dest.toAbsolutePath().normalize())) {
                    try {
                        Files.deleteIfExists(currentJarPath);
                    } catch (IOException winLock) {
                        currentJarPath.toFile().deleteOnExit();
                    }
                }
                return new InstallResult(
                        info.latestVersion(),
                        dest,
                        false,
                        "Installed " + finalJarName + " into mods/ — restart the server to activate v"
                                + info.latestVersion() + "!"
                );
            }
        } finally {
            try { Files.deleteIfExists(tmpDownload); } catch (IOException ignored) {}
            try { Files.deleteIfExists(tmpJar); } catch (IOException ignored) {}
        }
    }

    private static String extractJarFromArtifactZip(Path zipPath, Path outJar, String prefix) throws IOException {
        try (ZipInputStream zis = new ZipInputStream(Files.newInputStream(zipPath))) {
            ZipEntry entry;
            while ((entry = zis.getNextEntry()) != null) {
                String n = Path.of(entry.getName()).getFileName().toString();
                if (!entry.isDirectory() && n.startsWith(prefix) && n.endsWith(".jar")) {
                    Files.copy(zis, outJar, StandardCopyOption.REPLACE_EXISTING);
                    return n;
                }
            }
        }
        throw new IOException("CI artifact ZIP did not contain a JAR starting with '" + prefix + "'");
    }

    private static void validatePluginJar(Path jarPath, Platform platform) throws IOException {
        long size = Files.size(jarPath);
        if (size < 16_384L) {
            throw new IOException("Downloaded JAR is suspiciously small (" + size + " bytes)");
        }
        try (ZipFile zf = new ZipFile(jarPath.toFile())) {
            if (zf.getEntry(platform.requiredDescriptor) == null) {
                throw new IOException("Downloaded JAR is missing " + platform.requiredDescriptor);
            }
            boolean hasCoreClass = zf.getEntry("io/schemat/nucleation/tick/RegionBackend.class") != null
                    || zf.getEntry("io/schemat/nucleation/tick/NucleationTickMod.class") != null
                    || zf.getEntry("io/schemat/nucleation/tick/NucleationSpigotPlugin.class") != null;
            if (!hasCoreClass) {
                throw new IOException("Downloaded JAR does not appear to be a Nucleation build");
            }
            // Verify readability of descriptor
            try (InputStream is = zf.getInputStream(zf.getEntry(platform.requiredDescriptor))) {
                if (is.readAllBytes().length == 0) {
                    throw new IOException("Empty " + platform.requiredDescriptor + " in downloaded JAR");
                }
            }
        }
    }

    // ---- Semver & lightweight JSON helpers (zero external dependencies) ----

    public static String stripLeadingV(String v) {
        if (v == null) return "0.0.0";
        String s = v.trim();
        return (s.startsWith("v") || s.startsWith("V")) ? s.substring(1) : s;
    }

    public static boolean isNewerVersion(String current, String candidate) {
        int[] a = parseSemver(current);
        int[] b = parseSemver(candidate);
        for (int i = 0; i < 3; i++) {
            if (b[i] != a[i]) {
                return b[i] > a[i];
            }
        }
        return false;
    }

    private static int[] parseSemver(String raw) {
        String s = stripLeadingV(raw);
        int dash = s.indexOf('-');
        if (dash > 0) s = s.substring(0, dash);
        int plus = s.indexOf('+');
        if (plus > 0) s = s.substring(0, plus);
        String[] parts = s.split("\\.");
        int[] out = new int[3];
        for (int i = 0; i < Math.min(3, parts.length); i++) {
            try {
                out[i] = Integer.parseInt(parts[i].replaceAll("[^0-9]", ""));
            } catch (NumberFormatException ignored) {
                out[i] = 0;
            }
        }
        return out;
    }

    private record AssetMatch(String name, String downloadUrl, long sizeBytes) {}

    private static AssetMatch findReleaseAsset(String json, String prefix) {
        int assetsPos = json.indexOf("\"assets\"");
        if (assetsPos < 0) return null;
        String sub = json.substring(assetsPos);
        int idx = 0;
        while (idx < sub.length()) {
            int dlPos = sub.indexOf("\"browser_download_url\"", idx);
            if (dlPos < 0) break;
            int blockStart = Math.max(0, sub.lastIndexOf('{', dlPos));
            int blockEnd = sub.indexOf('}', dlPos);
            if (blockEnd < 0) blockEnd = Math.min(sub.length(), dlPos + 400);
            String block = sub.substring(blockStart, blockEnd);
            String name = extractString(block, "name");
            String url = extractString(block, "browser_download_url");
            long size = extractLong(block, "size");
            if (name != null && url != null && name.startsWith(prefix) && name.endsWith(".jar")) {
                return new AssetMatch(name, url, size);
            }
            idx = dlPos + 22;
        }
        return null;
    }

    private static String extractTopLevelString(String json, String key) {
        int assetsPos = json.indexOf("\"assets\"");
        String head = assetsPos > 0 ? json.substring(0, assetsPos) : json;
        return extractString(head, key);
    }

    private static String extractString(String json, String key) {
        Matcher m = JSON_STRING.matcher(json);
        while (m.find()) {
            if (key.equals(m.group(1))) {
                return m.group(2).replace("\\/", "/").replace("\\\"", "\"");
            }
        }
        return null;
    }

    private static long extractLong(String json, String key) {
        Pattern p = Pattern.compile("\"" + Pattern.quote(key) + "\"\\s*:\\s*([0-9]+)");
        Matcher m = p.matcher(json);
        return m.find() ? Long.parseLong(m.group(1)) : 0L;
    }

    public static String formatBytes(long bytes) {
        if (bytes >= 1024L * 1024L) {
            return String.format(Locale.ROOT, "%.1f MB", bytes / (1024.0 * 1024.0));
        }
        if (bytes >= 1024L) {
            return String.format(Locale.ROOT, "%.0f KB", bytes / 1024.0);
        }
        return bytes + " B";
    }
}
