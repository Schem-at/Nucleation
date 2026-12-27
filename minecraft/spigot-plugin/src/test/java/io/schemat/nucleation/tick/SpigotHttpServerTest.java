package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.net.ConnectException;
import java.net.ServerSocket;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.time.Duration;
import java.util.logging.Logger;
import org.bukkit.configuration.file.YamlConfiguration;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;

class SpigotHttpServerTest {
    private int port;

    @AfterEach
    void stop() {
        SpigotPackServer.stop();
    }

    private void start(boolean pack, boolean api) throws IOException {
        try (ServerSocket s = new ServerSocket(0)) {
            port = s.getLocalPort();
        }
        YamlConfiguration yml = new YamlConfiguration();
        yml.set("shader-pack.enabled", pack);
        yml.set("shader-pack.port", port);
        yml.set("api.enabled", api);
        SpigotPackServer.start(null, new SpigotConfig(yml), "127.0.0.1", 25565, Logger.getAnonymousLogger());
    }

    private HttpResponse<byte[]> get(String url) throws Exception {
        URI uri = URI.create(url.startsWith("http") ? url : "http://127.0.0.1:" + port + url);
        try (HttpClient c = HttpClient.newHttpClient()) {
            return c.send(HttpRequest.newBuilder(uri).timeout(Duration.ofSeconds(20)).build(), HttpResponse.BodyHandlers.ofByteArray());
        }
    }

    @Test
    void theApiRunsWithoutTheShaderPack() throws Exception {
        start(false, true);
        assertEquals(200, get("/api/v1/core/capabilities").statusCode());
        assertEquals(200, get("/workbench").statusCode());
        assertEquals(404, get("/nucleation-shader-0123456789ab.zip").statusCode());
        assertFalse(SpigotPackServer.isReady(), "no pack to push to players");
        assertNull(SpigotPackServer.getPackUrl());
    }

    @Test
    void thePackRunsWithoutTheApi() throws Exception {
        start(true, false);
        assertTrue(SpigotPackServer.isReady());
        byte[] zip = get(SpigotPackServer.getPackUrl()).body();
        assertArrayEquals(new byte[] {'P', 'K', 3, 4}, java.util.Arrays.copyOf(zip, 4));
        byte[] other = get("/api/v1/core/capabilities").body();
        assertArrayEquals(zip, other, "only the pack is served");
    }

    @Test
    void bothShareOnePort() throws Exception {
        start(true, true);
        assertEquals(200, get(SpigotPackServer.getPackUrl()).statusCode());
        assertEquals(200, get("/api/v1/core/capabilities").statusCode());
    }

    @Test
    void turningThePackOffForgetsIt() throws Exception {
        start(true, true);
        SpigotPackServer.stop();
        start(false, true);
        assertFalse(SpigotPackServer.isReady());
        assertNull(SpigotPackServer.getPackUrl());
    }

    @Test
    void nothingListensWithBothOff() throws Exception {
        start(false, false);
        assertThrows(ConnectException.class, () -> get("/"));
    }
}
