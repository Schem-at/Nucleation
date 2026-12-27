package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.DataInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;

@Timeout(20)
class RemoteWorkerBackendTest {
    private interface Script {
        void run(DataInputStream in, OutputStream out) throws IOException;
    }

    /** A one-connection worker; {@code closed} completes when the client hangs up. */
    private static final class FakeWorker implements AutoCloseable {
        final ServerSocket server = new ServerSocket(0, 1, InetAddress.getLoopbackAddress());
        final CompletableFuture<Boolean> closed = new CompletableFuture<>();

        FakeWorker(Script script) throws IOException {
            Thread t = new Thread(() -> {
                try (Socket s = server.accept()) {
                    DataInputStream in = new DataInputStream(s.getInputStream());
                    script.run(in, s.getOutputStream());
                    closed.complete(in.read() == -1);
                } catch (IOException e) {
                    closed.complete(true);
                }
            });
            t.setDaemon(true);
            t.start();
        }

        RemoteWorkerBackend connect(String token) throws IOException {
            return new RemoteWorkerBackend("127.0.0.1", server.getLocalPort(), token);
        }

        @Override
        public void close() throws IOException {
            server.close();
        }
    }

    private static byte readRequest(DataInputStream in) throws IOException {
        return in.readNBytes(Integer.reverseBytes(in.readInt()))[0];
    }

    private static void reply(OutputStream out, int status, byte[] body) throws IOException {
        out.write(ByteBuffer.allocate(5 + body.length).order(ByteOrder.LITTLE_ENDIAN)
                .putInt(1 + body.length).put((byte) status).put(body).array());
        out.flush();
    }

    private static byte[] message(String text) {
        byte[] utf8 = text.getBytes(StandardCharsets.UTF_8);
        return ByteBuffer.allocate(4 + utf8.length).order(ByteOrder.LITTLE_ENDIAN)
                .putInt(utf8.length).put(utf8).array();
    }

    @Test
    void aRefusedClickDoesNotShiftLaterAnswers() throws Exception {
        try (FakeWorker worker = new FakeWorker((in, out) -> {
            for (int i = 0; i < 3; i++) readRequest(in);
            reply(out, 1, message("nothing to use there"));
            reply(out, 0, new byte[0]);
            reply(out, 0, new byte[StepFrames.HEADER_BYTES]);
            readRequest(in);
            reply(out, 0, ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).putLong(42).array());
        }); RemoteWorkerBackend backend = worker.connect(null)) {
            ByteBuffer buf = ByteBuffer.allocateDirect(1024).order(ByteOrder.LITTLE_ENDIAN);
            int need = backend.nativeUseAndStepIntoBuffer(
                    7L, List.of(new int[] {0, 0, 0}, new int[] {1, 0, 0}), 1, false, true, false, buf);
            assertEquals(0, need);
            assertEquals(42L, backend.nativeSaveCheckpoint(7L));
        }
    }

    @Test
    void aBrokenStreamClosesTheConnection() throws Exception {
        try (FakeWorker worker = new FakeWorker((in, out) -> {
            readRequest(in);
            out.write("HTTP/1.1 400 Bad Request\r\n\r\n".getBytes(StandardCharsets.US_ASCII));
            out.flush();
        })) {
            RemoteWorkerBackend backend = worker.connect(null);
            assertThrows(RuntimeException.class, () -> backend.nativeSaveCheckpoint(1L));
            assertTrue(worker.closed.get(5, TimeUnit.SECONDS));
        }
    }

    @Test
    void aRejectedTokenClosesTheConnection() throws Exception {
        try (FakeWorker worker = new FakeWorker((in, out) -> {
            readRequest(in);
            reply(out, 1, message("invalid worker auth token"));
        })) {
            RuntimeException e = assertThrows(RuntimeException.class, () -> worker.connect("wrong"));
            assertTrue(e.getMessage().contains("invalid worker auth token"));
            assertTrue(worker.closed.get(5, TimeUnit.SECONDS));
        }
    }

    @Test
    void anIdleConnectionSendsHeartbeats() throws Exception {
        CompletableFuture<Integer> interval = new CompletableFuture<>();
        try (FakeWorker worker = new FakeWorker((in, out) -> {
            for (int i = 0; i < 3; i++) {
                byte[] frame = in.readNBytes(Integer.reverseBytes(in.readInt()));
                assertEquals(0x04, frame[0]);
                reply(out, 0, new byte[0]);
                if (i == 2) {
                    interval.complete(ByteBuffer.wrap(frame, 9, 4).order(ByteOrder.LITTLE_ENDIAN).getInt());
                }
            }
            assertEquals(0x70, readRequest(in));
            reply(out, 0, ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).putLong(42).array());
        }); RemoteWorkerBackend backend = new RemoteWorkerBackend("127.0.0.1", worker.server.getLocalPort(), null, 300)) {
            assertEquals(300, interval.get(5, TimeUnit.SECONDS));
            assertEquals(42L, backend.nativeSaveCheckpoint(7L), "heartbeats leave the stream in step");
        }
    }

    @Test
    void anOlderWorkerIsPingedInstead() throws Exception {
        CompletableFuture<Void> pingedTwice = new CompletableFuture<>();
        try (FakeWorker worker = new FakeWorker((in, out) -> {
            assertEquals(0x04, readRequest(in));
            reply(out, 1, message("unknown opcode 0x04"));
            for (int i = 0; i < 2; i++) {
                assertEquals(0x01, readRequest(in));
                reply(out, 0, new byte[0]);
            }
            pingedTwice.complete(null);
        }); RemoteWorkerBackend backend = new RemoteWorkerBackend("127.0.0.1", worker.server.getLocalPort(), null, 50)) {
            pingedTwice.get(5, TimeUnit.SECONDS);
            assertTrue(backend.isRemote());
        }
    }
}
