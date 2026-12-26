package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.schemat.nucleation.tick.NucleationUpdater.Platform;
import java.io.IOException;
import org.junit.jupiter.api.Test;

class NucleationUpdaterTest {
    /** Field order and the nested {@code uploader} object follow the real GitHub response. */
    private static String asset(String name, int size) {
        return """
                {"url":"https://api.github.com/a/1","id":1,"name":"%s","label":"",
                 "uploader":{"login":"github-actions[bot]","id":41898282,"type":"Bot"},
                 "content_type":"application/java-archive","size":%d,
                 "browser_download_url":"https://github.com/dl/%s"}""".formatted(name, size, name);
    }

    private static String release(String tag, String... assets) {
        return """
                {"url":"https://api.github.com/r/1","html_url":"https://github.com/r/%s",
                 "author":{"login":"someone","html_url":"https://github.com/someone"},
                 "tag_name":"%s","assets":[%s],"body":"notes \\"quoted\\" {}"}"""
                .formatted(tag, tag, String.join(",", assets));
    }

    @Test
    void findsThePlatformJarAndChecksumsInAGitHubRelease() throws IOException {
        String json = release("v0.26.0",
                asset("nucleation-client-0.26.0.jar", 10),
                asset("nucleation-tick-spigot-0.26.0.jar", 20),
                asset("nucleation-tick-0.26.0.jar", 30),
                asset("SHA256SUMS.txt", 40));

        var fabric = NucleationUpdater.parseRelease(json, "o/r", "0.25.0", Platform.FABRIC_SERVER);
        assertEquals("nucleation-tick-0.26.0.jar", fabric.assetName());
        assertEquals("https://github.com/dl/nucleation-tick-0.26.0.jar", fabric.downloadUrl());
        assertEquals(30, fabric.sizeBytes());
        assertEquals("https://github.com/r/v0.26.0", fabric.pageUrl());
        assertEquals("https://github.com/dl/SHA256SUMS.txt", fabric.checksumsUrl());
        assertTrue(fabric.updateAvailable());

        var spigot = NucleationUpdater.parseRelease(json, "o/r", "0.26.0", Platform.SPIGOT_PLUGIN);
        assertEquals("nucleation-tick-spigot-0.26.0.jar", spigot.assetName());
        assertFalse(spigot.updateAvailable());
    }

    @Test
    void reportsUnusableReleases() {
        String noJar = release("v1.0.0", asset("SHA256SUMS.txt", 1));
        assertThrows(IOException.class,
                () -> NucleationUpdater.parseRelease(noJar, "o/r", "0.1.0", Platform.FABRIC_SERVER));
        assertThrows(IOException.class,
                () -> NucleationUpdater.parseRelease("<html>", "o/r", "0.1.0", Platform.FABRIC_SERVER));
    }

    @Test
    void skipsExpiredCiArtifacts() throws IOException {
        String json = """
                {"total_count":2,"artifacts":[
                 {"id":2,"name":"nucleation-minecraft-mods-v0.26.0","size_in_bytes":5,
                  "archive_download_url":"https://x/2","expired":true,"workflow_run":{"id":9}},
                 {"id":1,"name":"nucleation-minecraft-mods-v0.25.0","size_in_bytes":7,
                  "archive_download_url":"https://x/1","expired":false,"workflow_run":{"id":8}}]}""";
        var info = NucleationUpdater.parseCiArtifacts(json, "o/r", "0.24.0");
        assertEquals("0.25.0", info.latestVersion());
        assertEquals("https://x/1", info.downloadUrl());
        assertEquals(7, info.sizeBytes());
    }

    @Test
    void comparesVersions() {
        assertTrue(NucleationUpdater.isNewerVersion("0.9.9", "v0.10.0"));
        assertFalse(NucleationUpdater.isNewerVersion("1.0.0", "1.0.0"));
        assertFalse(NucleationUpdater.isNewerVersion("1.0.0", "0.9.9"));
        assertTrue(NucleationUpdater.isNewerVersion("1.0.0-rc1", "1.0.0"));
        assertFalse(NucleationUpdater.isNewerVersion("1.0.0", "1.0.0-rc1"));
        assertFalse(NucleationUpdater.isNewerVersion("1.0.0", "1.0.0+build-7"));
    }

    @Test
    void platformsDoNotAcceptEachOthersJars() {
        assertTrue(Platform.FABRIC_SERVER.matchesAsset("nucleation-tick-0.26.0.jar"));
        assertTrue(Platform.FABRIC_SERVER.matchesAsset("nucleation-tick-fabric-0.22.0.jar"));
        assertFalse(Platform.FABRIC_SERVER.matchesAsset("nucleation-tick-spigot-0.26.0.jar"));
        assertFalse(Platform.FABRIC_SERVER.matchesAsset("nucleation-tick-0.26.0-sources.jar"));
        assertFalse(Platform.SPIGOT_PLUGIN.matchesAsset("nucleation-tick-0.26.0.jar"));
    }

    @Test
    void readsSha256sumOutput() {
        String digest = "AB".repeat(32);
        String sums = "# comment\n" + "00".repeat(32) + "  other.jar\n" + digest + " *dist/mod.jar\n";
        assertEquals(digest.toLowerCase(), NucleationUpdater.findChecksum(sums, "mod.jar"));
        assertNull(NucleationUpdater.findChecksum(sums, "missing.jar"));
    }
}
