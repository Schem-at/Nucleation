package io.schemat.nucleation.tick;

import java.io.IOException;

/**
 * Manages the active remote {@code nucleation-worker} target for off-machine
 * simulation offloading (`/nuc worker connect <host[:port]> [token]`).
 */
public final class NucleationWorkerManager {
    public static final int DEFAULT_PORT = 25595;

    private static volatile String remoteHost = null;
    private static volatile int remotePort = DEFAULT_PORT;
    private static volatile String remoteToken = null;
    private static volatile boolean defaultToRemote = false;

    private NucleationWorkerManager() {}

    public static synchronized RemoteWorkerBackend.PingResult connect(String hostPort, String token) throws IOException {
        String host = hostPort.trim();
        int port = DEFAULT_PORT;
        int colon = host.lastIndexOf(':');
        if (colon > 0 && colon < host.length() - 1) {
            port = Integer.parseInt(host.substring(colon + 1));
            host = host.substring(0, colon);
        }
        RemoteWorkerBackend.PingResult ping = RemoteWorkerBackend.ping(host, port, token);
        remoteHost = host;
        remotePort = port;
        remoteToken = (token != null && !token.isEmpty()) ? token : null;
        defaultToRemote = true;
        return ping;
    }

    public static synchronized void useLocalDefault() {
        defaultToRemote = false;
    }

    public static synchronized void disconnect() {
        defaultToRemote = false;
        remoteHost = null;
        remoteToken = null;
    }

    public static boolean isConfigured() {
        return remoteHost != null && !remoteHost.isEmpty();
    }

    public static boolean isDefaultRemote() {
        return defaultToRemote && isConfigured();
    }

    public static String getEndpointLabel() {
        return isConfigured() ? (remoteHost + ":" + remotePort) : "none";
    }

    public static RemoteWorkerBackend.WorkerStats fetchStats() throws IOException {
        if (!isConfigured()) {
            throw new IllegalStateException("No remote worker connected; run /nuc worker connect <host:port>");
        }
        return RemoteWorkerBackend.fetchStats(remoteHost, remotePort, remoteToken);
    }

    public static RegionBackend openDefaultBackend() {
        if (isDefaultRemote()) {
            try {
                return openRemoteBackend();
            } catch (IOException e) {
                NucleationTickMod.LOGGER.warn(
                        "[nucleation-tick] Remote worker {}:{} unavailable ({}); falling back to local JNI.",
                        remoteHost, remotePort, e.getMessage());
            }
        }
        return LocalJniBackend.INSTANCE;
    }

    public static RemoteWorkerBackend openRemoteBackend() throws IOException {
        if (!isConfigured()) {
            throw new IOException("No remote worker configured (run /nuc worker connect <host:port>)");
        }
        return new RemoteWorkerBackend(remoteHost, remotePort, remoteToken);
    }
}
