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
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Map;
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
        FABRIC_SERVER("nucleation-tick-", "fabric.mod.json"),
        SPIGOT_PLUGIN("nucleation-tick-spigot-", "plugin.yml");

        public final String assetPrefix;
        public final String requiredDescriptor;

        Platform(String assetPrefix, String requiredDescriptor) {
            this.assetPrefix = assetPrefix;
            this.requiredDescriptor = requiredDescriptor;
        }

        /**
         * Returns {@code true} if {@code fileName} is a release/CI JAR targeting this platform.
         * Accepts both {@code nucleation-tick-<ver>.jar} and legacy {@code nucleation-tick-fabric-<ver>.jar}
         * for Fabric while rejecting Spigot, sources, dev, and javadoc JARs.
         */
        public boolean matchesAsset(String fileName) {
            if (fileName == null || !fileName.endsWith(".jar")) {
                return false;
            }
            String lower = fileName.toLowerCase(Locale.ROOT);
            if (lower.endsWith("-sources.jar") || lower.endsWith("-dev.jar") || lower.endsWith("-javadoc.jar")) {
                return false;
            }
            return switch (this) {
                case SPIGOT_PLUGIN -> lower.startsWith("nucleation-tick-spigot-");
                case FABRIC_SERVER -> lower.startsWith("nucleation-tick-")
                        && !lower.startsWith("nucleation-tick-spigot-");
            };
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
            boolean isZipBundle,
            String checksumsUrl
    ) {
        public UpdateInfo(
                String currentVersion,
                String latestVersion,
                boolean updateAvailable,
                String source,
                String assetName,
                String downloadUrl,
                String pageUrl,
                long sizeBytes,
                boolean isZipBundle
        ) {
            this(currentVersion, latestVersion, updateAvailable, source, assetName,
                    downloadUrl, pageUrl, sizeBytes, isZipBundle, null);
        }
    }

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
        return parseRelease(resp.body(), slug, currentVersion, platform);
    }

    /** Reads the GitHub "latest release" document. */
    static UpdateInfo parseRelease(String body, String slug, String currentVersion, Platform platform)
            throws IOException {
        Map<?, ?> release = parseObject(body);
        String tagName = string(release, "tag_name");
        if (tagName == null || tagName.isBlank()) {
            throw new IOException("GitHub release response missing tag_name");
        }
        Map<?, ?> jar = null;
        String checksumsUrl = null;
        for (Map<?, ?> asset : objects(release, "assets")) {
            String name = string(asset, "name");
            String url = string(asset, "browser_download_url");
            if (name == null || url == null) continue;
            if (jar == null && platform.matchesAsset(name)) jar = asset;
            if (name.equalsIgnoreCase("SHA256SUMS.txt")) checksumsUrl = url;
        }
        if (jar == null) {
            throw new IOException("Release " + tagName + " does not contain an asset matching '"
                    + platform.assetPrefix + "*.jar' (CI may still be building)");
        }
        String latestVer = stripLeadingV(tagName);
        String htmlUrl = string(release, "html_url");
        return new UpdateInfo(
                stripLeadingV(currentVersion),
                latestVer,
                isNewerVersion(currentVersion, latestVer),
                "release",
                string(jar, "name"),
                string(jar, "browser_download_url"),
                htmlUrl != null ? htmlUrl : ("https://github.com/" + slug + "/releases/tag/" + tagName),
                number(jar, "size"),
                false,
                checksumsUrl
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
        return parseCiArtifacts(resp.body(), slug, currentVersion);
    }

    /** Picks the newest unexpired mod bundle from the GitHub "list artifacts" document. */
    static UpdateInfo parseCiArtifacts(String body, String slug, String currentVersion) throws IOException {
        for (Map<?, ?> artifact : objects(parseObject(body), "artifacts")) {
            String name = string(artifact, "name");
            if (name == null || !name.startsWith("nucleation-minecraft-mods")
                    || Boolean.TRUE.equals(artifact.get("expired"))) {
                continue;
            }
            return new UpdateInfo(
                    stripLeadingV(currentVersion),
                    name.contains("-v") ? name.substring(name.indexOf("-v") + 2) : "ci-latest",
                    true,
                    "actions-artifact",
                    name + ".zip",
                    string(artifact, "archive_download_url"),
                    "https://github.com/" + slug + "/actions",
                    number(artifact, "size_in_bytes"),
                    true
            );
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
                finalJarName = extractJarFromArtifactZip(tmpDownload, tmpJar, platform);
            } else {
                Files.move(tmpDownload, tmpJar, StandardCopyOption.REPLACE_EXISTING);
                finalJarName = info.assetName();
            }

            // Verify SHA-256 against SHA256SUMS.txt when published alongside the release!
            // Older releases have no checksum file; one that exists must vouch for this JAR.
            boolean shaVerified = false;
            if (!info.isZipBundle() && info.checksumsUrl() != null && !info.checksumsUrl().isBlank()) {
                verifySha256FromChecksums(tmpJar, finalJarName, info.checksumsUrl(), info.currentVersion(), optionalToken);
                shaVerified = true;
            }

            // Validate integrity BEFORE touching existing jars!
            validatePluginJar(tmpJar, platform);
            String shaNote = shaVerified ? " (SHA-256 verified)" : "";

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
                        "Staged v" + info.latestVersion() + " in plugins/update/" + targetName + shaNote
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
                        "Installed " + finalJarName + " into mods/" + shaNote
                                + " — restart the server to activate v" + info.latestVersion() + "!"
                );
            }
        } finally {
            try { Files.deleteIfExists(tmpDownload); } catch (IOException ignored) {}
            try { Files.deleteIfExists(tmpJar); } catch (IOException ignored) {}
        }
    }

    private static String extractJarFromArtifactZip(Path zipPath, Path outJar, Platform platform) throws IOException {
        try (ZipInputStream zis = new ZipInputStream(Files.newInputStream(zipPath))) {
            ZipEntry entry;
            while ((entry = zis.getNextEntry()) != null) {
                String n = Path.of(entry.getName()).getFileName().toString();
                if (!entry.isDirectory() && platform.matchesAsset(n)) {
                    Files.copy(zis, outJar, StandardCopyOption.REPLACE_EXISTING);
                    return n;
                }
            }
        }
        throw new IOException("CI artifact ZIP did not contain a JAR matching '" + platform.assetPrefix + "*.jar'");
    }

    private static void verifySha256FromChecksums(
            Path jarPath,
            String assetName,
            String checksumsUrl,
            String currentVersion,
            String optionalToken
    ) throws IOException, InterruptedException {
        HttpRequest.Builder req = HttpRequest.newBuilder(URI.create(checksumsUrl))
                .timeout(Duration.ofSeconds(15))
                .header("User-Agent", "Nucleation-Updater/" + currentVersion);
        if (optionalToken != null && !optionalToken.isBlank()) {
            req.header("Authorization", "Bearer " + optionalToken.trim());
        }
        HttpResponse<String> resp = HTTP.send(req.build(), HttpResponse.BodyHandlers.ofString());
        if (resp.statusCode() < 200 || resp.statusCode() >= 300) {
            throw new IOException("Could not fetch SHA256SUMS.txt (HTTP " + resp.statusCode() + ")");
        }
        String expected = findChecksum(resp.body(), assetName);
        if (expected == null) {
            throw new IOException("SHA256SUMS.txt does not list " + assetName);
        }
        String actual = sha256Hex(jarPath);
        if (!expected.equals(actual)) {
            throw new IOException("SHA-256 verification failed for " + assetName
                    + " (expected " + expected + ", got " + actual + ")");
        }
    }

    /** The lower-case digest that {@code sha256sum} output lists for {@code assetName}, or null. */
    static String findChecksum(String sums, String assetName) {
        for (String rawLine : sums.split("\\R")) {
            String line = rawLine.trim();
            if (line.isEmpty() || line.startsWith("#")) continue;
            String[] parts = line.split("\\s+", 2);
            if (parts.length == 2 && parts[0].length() == 64) {
                String listedName = parts[1].trim();
                if (listedName.startsWith("*")) listedName = listedName.substring(1);
                if (listedName.equals(assetName) || Path.of(listedName).getFileName().toString().equals(assetName)) {
                    return parts[0].toLowerCase(Locale.ROOT);
                }
            }
        }
        return null;
    }

    private static String sha256Hex(Path file) throws IOException {
        MessageDigest md;
        try {
            md = MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException e) {
            throw new IOException("SHA-256 unavailable", e);
        }
        byte[] buf = new byte[16_384];
        try (InputStream in = Files.newInputStream(file)) {
            int n;
            while ((n = in.read(buf)) > 0) {
                md.update(buf, 0, n);
            }
        }
        byte[] digest = md.digest();
        StringBuilder sb = new StringBuilder(digest.length * 2);
        for (byte b : digest) {
            sb.append(Character.forDigit((b >>> 4) & 0xF, 16));
            sb.append(Character.forDigit(b & 0xF, 16));
        }
        return sb.toString();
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
        // 1.2.0 supersedes 1.2.0-rc1, never the other way round.
        return isPreRelease(current) && !isPreRelease(candidate);
    }

    private static boolean isPreRelease(String version) {
        return stripLeadingV(version).split("\\+", 2)[0].contains("-");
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

    private static Map<?, ?> parseObject(String json) throws IOException {
        try {
            if (NucleationCoreUi.parseJson(json) instanceof Map<?, ?> map) return map;
        } catch (IllegalArgumentException e) {
            throw new IOException("GitHub returned malformed JSON: " + e.getMessage(), e);
        }
        throw new IOException("GitHub returned an unexpected JSON document");
    }

    private static List<Map<?, ?>> objects(Map<?, ?> parent, String key) {
        List<Map<?, ?>> out = new ArrayList<>();
        if (parent.get(key) instanceof List<?> items) {
            for (Object item : items) {
                if (item instanceof Map<?, ?> map) out.add(map);
            }
        }
        return out;
    }

    private static String string(Map<?, ?> obj, String key) {
        return obj.get(key) instanceof String s ? s : null;
    }

    private static long number(Map<?, ?> obj, String key) {
        return obj.get(key) instanceof Number n ? n.longValue() : 0L;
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
