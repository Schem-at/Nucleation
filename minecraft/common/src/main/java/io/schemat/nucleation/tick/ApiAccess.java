package io.schemat.nucleation.tick;

import com.sun.net.httpserver.Headers;
import com.sun.net.httpserver.HttpExchange;
import java.net.InetAddress;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.Locale;

/** Decides who may call the {@code /api/v1/*} bridge. Shared by Fabric and Spigot. */
public final class ApiAccess {
    private ApiAccess() {}

    /**
     * With a token configured, the token decides. Without one, only programs on this machine are
     * let in, unless {@code allowRemote} is set.
     */
    public static boolean isAuthorized(HttpExchange exchange, String token, boolean allowRemote) {
        Headers headers = exchange.getRequestHeaders();
        if (token != null && !token.isEmpty()) {
            return sameToken("Bearer " + token, headers.getFirst("Authorization"))
                    || sameToken(token, headers.getFirst("X-Nucleation-Token"));
        }
        if (allowRemote) {
            return true;
        }
        InetAddress peer = exchange.getRemoteAddress() == null ? null : exchange.getRemoteAddress().getAddress();
        boolean forwarded = headers.containsKey("X-Forwarded-For")
                || headers.containsKey("X-Real-IP")
                || headers.containsKey("Forwarded");
        return isLocalRequest(peer, headers.getFirst("Host"), headers.getFirst("Origin"), forwarded);
    }

    /**
     * A loopback peer address is not enough: a reverse proxy on this machine makes every visitor
     * look local, and so does any web page open in a browser here. Both give themselves away in
     * the headers.
     */
    static boolean isLocalRequest(InetAddress peer, String host, String origin, boolean forwarded) {
        if (peer == null || !peer.isLoopbackAddress() || forwarded) {
            return false;
        }
        if (host != null && !isLoopbackName(hostName("http://" + host))) {
            return false;
        }
        return origin == null || isLoopbackName(hostName(origin));
    }

    private static String hostName(String url) {
        try {
            return URI.create(url).getHost();
        } catch (IllegalArgumentException e) {
            return null;
        }
    }

    private static boolean isLoopbackName(String host) {
        if (host == null) {
            return false;
        }
        String h = host.toLowerCase(Locale.ROOT);
        return h.equals("localhost") || h.equals("[::1]") || h.matches("127(\\.\\d{1,3}){3}");
    }

    private static boolean sameToken(String expected, String given) {
        return given != null && MessageDigest.isEqual(
                expected.getBytes(StandardCharsets.UTF_8), given.getBytes(StandardCharsets.UTF_8));
    }
}
