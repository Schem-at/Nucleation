package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.net.InetAddress;
import java.net.UnknownHostException;
import org.junit.jupiter.api.Test;

class ApiAccessTest {
    private final InetAddress local = InetAddress.getLoopbackAddress();

    @Test
    void acceptsProgramsAndPagesOnThisMachine() {
        assertTrue(ApiAccess.isLocalRequest(local, "127.0.0.1:25564", null, false));
        assertTrue(ApiAccess.isLocalRequest(local, "localhost:25564", "http://localhost:25564", false));
        assertTrue(ApiAccess.isLocalRequest(local, "[::1]:25564", "http://[::1]:25564", false));
        assertTrue(ApiAccess.isLocalRequest(local, null, null, false));
    }

    @Test
    void refusesProxiedAndCrossSiteRequestsThatOnlyLookLocal() throws UnknownHostException {
        assertFalse(ApiAccess.isLocalRequest(InetAddress.getByName("203.0.113.9"), "localhost", null, false));
        assertFalse(ApiAccess.isLocalRequest(local, "localhost", null, true));
        assertFalse(ApiAccess.isLocalRequest(local, "play.example.com", null, false));
        assertFalse(ApiAccess.isLocalRequest(local, "localhost:25564", "https://evil.example", false));
        assertFalse(ApiAccess.isLocalRequest(local, "localhost:25564", "https://localhost.evil.example", false));
        assertFalse(ApiAccess.isLocalRequest(local, "localhost:25564", "null", false));
    }
}
