package io.schemat.nucleation.tick;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;

/**
 * High-throughput binary TCP client for an off-machine Rust {@code nucleation-worker}
 * compute daemon. Implements the exact {@link RegionBackend} contract using
 * persistent {@code TCP_NODELAY} sockets and direct little-endian framing.
 */
public final class RemoteWorkerBackend implements RegionBackend {
    private static final int CONNECT_TIMEOUT_MS = 5000;
    private static final int READ_TIMEOUT_MS = 60_000;
    /** How long a connection may be silent before a heartbeat checks it. */
    static final int HEARTBEAT_INTERVAL_MS = 15_000;
    /** A heartbeat costs the worker nothing, so an answer this late means it is gone. */
    private static final int HEARTBEAT_TIMEOUT_MS = 10_000;

    private static final int MAX_RESPONSE_BYTES = 1 << 30;
    private static final System.Logger LOG = System.getLogger("nucleation-worker");

    private static final byte STATUS_OK = 0;

    private static final byte OP_PING = 0x01;
    private static final byte OP_AUTH = 0x02;
    private static final byte OP_STATS = 0x03;
    private static final byte OP_KEEPALIVE = 0x04;

    private static final byte OP_CREATE = 0x10;
    private static final byte OP_CREATE_FROM_SNBT = 0x11;
    private static final byte OP_DESTROY = 0x12;

    private static final byte OP_STEP_INTO_BUFFER = 0x20;
    private static final byte OP_STEP = 0x21;
    private static final byte OP_SET_VISUAL_SKIP_MASK = 0x22;

    private static final byte OP_USE_BLOCK = 0x30;
    private static final byte OP_SET_BLOCK = 0x31;
    private static final byte OP_SET_BLOCKS_BATCH = 0x32;
    private static final byte OP_APPLY_BLOCKS_BATCH = 0x33;
    private static final byte OP_SYNC_CONTAINER = 0x34;
    private static final byte OP_SET_PLAYER = 0x35;
    private static final byte OP_SET_PLAYER_LOOK = 0x36;

    private static final byte OP_FETCH_PALETTE_SINCE = 0x40;
    private static final byte OP_FETCH_ITEM_PALETTE_SINCE = 0x41;
    private static final byte OP_GET_REFUSAL = 0x42;
    private static final byte OP_EXPORT_PENDING_TICKS = 0x43;
    private static final byte OP_FETCH_ENTITY_SPECS = 0x44;
    private static final byte OP_FETCH_ENTITIES = 0x45;
    private static final byte OP_FETCH_MOVING_BLOCKS = 0x46;
    private static final byte OP_SET_RECORD_BLOCK_EVENTS = 0x47;
    private static final byte OP_DRAIN_BLOCK_EVENTS = 0x48;

    private static final byte OP_ADD_CONFINED_MOB = 0x50;
    private static final byte OP_ADD_ARROW = 0x51;
    private static final byte OP_ADD_BODY = 0x52;
    private static final byte OP_ADD_TRACKED_BODY = 0x53;
    private static final byte OP_ADD_MINECART = 0x54;
    private static final byte OP_ADD_BODY_WITH_PASSENGERS = 0x55;
    private static final byte OP_ADD_WIND_CHARGE = 0x56;
    private static final byte OP_ADD_ITEM = 0x57;
    private static final byte OP_DRAIN_EXITED_ITEMS = 0x58;
    private static final byte OP_EXPORT_ALL_ITEMS = 0x59;
    private static final byte OP_DRAIN_EXITED_MINECARTS = 0x5A;
    private static final byte OP_DRAIN_EXITED_ARROWS = 0x5B;

    private static final byte OP_SET_JIT_ENABLED = 0x60;
    private static final byte OP_SET_FAST_WIRE = 0x61;
    private static final byte OP_SET_AUTOCOMPILE = 0x62;
    private static final byte OP_SET_PULSE_STRETCH = 0x63;
    private static final byte OP_SET_RNG_SEED = 0x64;

    private static final byte OP_SAVE_CHECKPOINT = 0x70;
    private static final byte OP_RESTORE_CHECKPOINT = 0x71;
    private static final byte OP_SET_HISTORY_RECORDING = 0x72;
    private static final byte OP_CLEAR_HISTORY = 0x73;
    private static final byte OP_GET_HISTORY_INFO = 0x74;
    private static final byte OP_SCRUB_HISTORY = 0x75;

    private static final byte OP_ADD_PROBE = (byte) 0x80;
    private static final byte OP_REMOVE_PROBE = (byte) 0x81;
    private static final byte OP_CLEAR_PROBES = (byte) 0x82;
    private static final byte OP_SET_PROBE_TRIGGER = (byte) 0x83;
    private static final byte OP_SET_PROBE_TRIGGER_EX = (byte) 0x84;
    private static final byte OP_REARM_PROBE_TRIGGER = (byte) 0x85;
    private static final byte OP_FETCH_PROBES = (byte) 0x86;
    private static final byte OP_EXPORT_PROBES_VCD = (byte) 0x87;

    private static final byte OP_SET_ACTIVITY_TRACKING = (byte) 0x90;
    private static final byte OP_FETCH_ACTIVITY_VOXELS = (byte) 0x91;
    private static final byte OP_SET_SIM_BOUNDS = (byte) 0x92;
    private static final byte OP_INGEST_HOST_BLOCK_QUIET = (byte) 0x93;
    private static final byte OP_GET_ACTIVITY_BOUNDS = (byte) 0x94;
    private static final byte OP_IS_BOX_EMPTY = (byte) 0x95;

    private static final byte OP_EXPORT_FUZZ_SNAPSHOT = (byte) 0xA0;
    private static final byte OP_FREE_FUZZ_SNAPSHOT = (byte) 0xA1;
    private static final byte OP_RUN_FUZZ_SNAPSHOT = (byte) 0xA2;
    private static final byte OP_EXPORT_EVOLVE_SNAPSHOT = (byte) 0xA3;
    private static final byte OP_FREE_EVOLVE_SNAPSHOT = (byte) 0xA4;
    private static final byte OP_RUN_EVOLVE_SNAPSHOT = (byte) 0xA5;

    public record PingResult(int protocolVersion, int cores, int regions, String platform, double rttMs) {}
    public record WorkerStats(int regions, long totalSteps, long totalSimTicks, int cores, String platform, double rttMs) {}

    private final String host;
    private final int port;
    private final String token;
    private final Socket socket;
    private final DataInputStream in;
    private final BufferedOutputStream out;
    private final ByteArrayOutputStream reqBuf = new ByteArrayOutputStream(4096);
    private byte[] pendingStepBytes = null;
    private volatile long lastRttMicros = 0L;
    private final int heartbeatIntervalMs;
    private volatile long lastAnswerNs;
    private volatile Thread heartbeat;
    /** Guarded by {@code this}. False once a worker from before OP_KEEPALIVE has refused it. */
    private boolean workerKnowsKeepalive = true;

    public RemoteWorkerBackend(String host, int port, String token) throws IOException {
        this(host, port, token, HEARTBEAT_INTERVAL_MS);
    }

    RemoteWorkerBackend(String host, int port, String token, int heartbeatIntervalMs) throws IOException {
        this.heartbeatIntervalMs = heartbeatIntervalMs;
        this.host = host;
        this.port = port;
        this.token = token;
        this.socket = new Socket();
        try {
            this.socket.connect(new InetSocketAddress(host, port), CONNECT_TIMEOUT_MS);
            this.socket.setTcpNoDelay(true);
            this.socket.setKeepAlive(true);
            this.socket.setSoTimeout(READ_TIMEOUT_MS);
            this.in = new DataInputStream(new BufferedInputStream(socket.getInputStream(), 64 * 1024));
            this.out = new BufferedOutputStream(socket.getOutputStream(), 64 * 1024);
            if (token != null && !token.isEmpty()) {
                authenticate(token);
            }
        } catch (IOException | RuntimeException e) {
            close();
            throw e;
        }
        lastAnswerNs = System.nanoTime();
        heartbeat = new Thread(this::heartbeatLoop, "nucleation-heartbeat-" + host + ":" + port);
        heartbeat.setDaemon(true);
        heartbeat.start();
    }

    /**
     * A paused region sends nothing, so a NAT or firewall on the way may drop its connection, and
     * a worker that vanished would go unnoticed until a player next touches the region. The worker
     * in turn frees the regions of a client whose heartbeats stop.
     */
    private void heartbeatLoop() {
        long interval = heartbeatIntervalMs * 1_000_000L;
        long wait = interval;
        boolean announced = false;
        while (true) {
            try {
                Thread.sleep(wait / 1_000_000L + 1L);
            } catch (InterruptedException e) {
                return; // Closed.
            }
            wait = lastAnswerNs + interval - System.nanoTime();
            // The first one also tells the worker to expect more, so even a busy connection sends it.
            if (!announced || wait <= 0L) {
                if (!sendHeartbeat()) {
                    return;
                }
                announced = true;
                wait = interval;
            }
        }
    }

    /** Returns false once the connection is gone. */
    private synchronized boolean sendHeartbeat() {
        if (socket.isClosed()) {
            return false;
        }
        try {
            socket.setSoTimeout(HEARTBEAT_TIMEOUT_MS);
            if (workerKnowsKeepalive) {
                try {
                    call(OP_KEEPALIVE, 0L, ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN)
                            .putInt(heartbeatIntervalMs).array());
                } catch (RefusedException e) {
                    workerKnowsKeepalive = false;
                }
            }
            if (!workerKnowsKeepalive) {
                call(OP_PING, 0L, null);
            }
            socket.setSoTimeout(READ_TIMEOUT_MS);
            return true;
        } catch (IOException | RuntimeException e) {
            close();
            LOG.log(System.Logger.Level.WARNING,
                    "Lost remote worker " + host + ":" + port + ": " + e.getMessage());
            return false;
        }
    }

    public static PingResult ping(String host, int port, String token) throws IOException {
        try (RemoteWorkerBackend tmp = new RemoteWorkerBackend(host, port, token)) {
            long t0 = System.nanoTime();
            byte[] resp = tmp.call(OP_PING, 0L, null);
            double rttMs = (System.nanoTime() - t0) / 1e6;
            ByteBuffer bb = le(resp);
            int ver = bb.getInt();
            int cores = bb.getInt();
            int regions = bb.getInt();
            String platform = readStr(bb);
            return new PingResult(ver, cores, regions, platform, rttMs);
        }
    }

    public static WorkerStats fetchStats(String host, int port, String token) throws IOException {
        try (RemoteWorkerBackend tmp = new RemoteWorkerBackend(host, port, token)) {
            long t0 = System.nanoTime();
            byte[] resp = tmp.call(OP_STATS, 0L, null);
            double rttMs = (System.nanoTime() - t0) / 1e6;
            ByteBuffer bb = le(resp);
            int regions = bb.getInt();
            long steps = bb.getLong();
            long simTicks = bb.getLong();
            int cores = bb.getInt();
            String platform = readStr(bb);
            return new WorkerStats(regions, steps, simTicks, cores, platform, rttMs);
        }
    }

    private void authenticate(String tok) {
        synchronized (this) {
            reqBuf.reset();
            writeStr(reqBuf, tok);
            call(OP_AUTH, 0L, reqBuf.toByteArray());
        }
    }

    @Override
    public boolean isRemote() {
        return true;
    }

    @Override
    public String describe() {
        return host + ":" + port;
    }

    @Override
    public long getLastRttMicros() {
        return lastRttMicros;
    }

    @Override
    public synchronized void close() {
        try {
            socket.close();
        } catch (IOException ignored) {
        }
        if (heartbeat != null) {
            heartbeat.interrupt();
        }
    }

    /** Creates an auxiliary socket to the same worker (used for off-thread fuzz/evolve snapshots). */
    public RemoteWorkerBackend duplicateConnection() {
        try {
            return new RemoteWorkerBackend(host, port, token);
        } catch (IOException e) {
            throw new RuntimeException("Failed to open worker connection to " + host + ":" + port + ": " + e.getMessage(), e);
        }
    }

    private void writeFrame(byte opcode, long handle, byte[] body) throws IOException {
        int bodyLen = body == null ? 0 : body.length;
        int frameLen = 9 + bodyLen;
        byte[] hdr = new byte[13];
        ByteBuffer.wrap(hdr).order(ByteOrder.LITTLE_ENDIAN)
                .putInt(frameLen)
                .put(opcode)
                .putLong(handle);
        out.write(hdr);
        if (bodyLen > 0) {
            out.write(body);
        }
    }

    private byte[] readFrame() throws IOException {
        byte[] lenBytes = new byte[4];
        in.readFully(lenBytes);
        int respLen = ByteBuffer.wrap(lenBytes).order(ByteOrder.LITTLE_ENDIAN).getInt();
        if (respLen < 1 || respLen > MAX_RESPONSE_BYTES) {
            // Out of step, or not a worker at all: "HTTP" reads as a 1.3 GB frame.
            throw new IOException("Invalid worker response length " + respLen);
        }
        byte status = in.readByte();
        byte[] payload = new byte[respLen - 1];
        if (payload.length > 0) {
            in.readFully(payload);
        }
        if (status != STATUS_OK) {
            String msg = payload.length >= 4 ? readStr(le(payload)) : ("worker error status=" + status);
            throw new RefusedException("Remote worker (" + host + ":" + port + "): " + msg);
        }
        return payload;
    }

    /**
     * After a timeout or a short read the next bytes may belong to the previous request, so the
     * connection cannot be reused: later calls would silently return each other's answers.
     */
    private RuntimeException connectionLost(IOException e) {
        close();
        return new RuntimeException(
                "Remote worker I/O error (" + host + ":" + port + "): " + e.getMessage(), e);
    }

    /** The worker answered, and the answer was an error. The connection is still good. */
    private static final class RefusedException extends RuntimeException {
        RefusedException(String message) {
            super(message);
        }
    }

    private synchronized byte[] call(byte opcode, long handle, byte[] body) {
        try {
            long t0 = System.nanoTime();
            writeFrame(opcode, handle, body);
            out.flush();
            byte[] payload = readFrame();
            lastAnswerNs = System.nanoTime();
            lastRttMicros = (lastAnswerNs - t0) / 1000L;
            return payload;
        } catch (IOException e) {
            throw connectionLost(e);
        }
    }

    /**
     * Pipelined single-RTT batch: writes all queued player block interactions
     * ({@code OP_USE_BLOCK}) and the subsequent {@code OP_STEP_INTO_BUFFER} in one
     * TCP flush, cutting lever-click-to-update latency over WAN links from 5-6 RTTs
     * down to 1 single RTT.
     */
    public synchronized int nativeUseAndStepIntoBuffer(
            long handle,
            java.util.List<int[]> uses,
            long ticks, boolean stopOnQuiescent,
            boolean drainDeltas, boolean forceFullSync,
            ByteBuffer outDirectBuffer) {
        if (uses == null || uses.isEmpty()) {
            return nativeStepIntoBuffer(handle, ticks, stopOnQuiescent, drainDeltas, forceFullSync, outDirectBuffer);
        }
        try {
            long t0 = System.nanoTime();
            pendingStepBytes = null;
            for (int[] u : uses) {
                reqBuf.reset();
                writeInt(reqBuf, u[0]);
                writeInt(reqBuf, u[1]);
                writeInt(reqBuf, u[2]);
                writeFrame(OP_USE_BLOCK, handle, reqBuf.toByteArray());
            }
            reqBuf.reset();
            writeLong(reqBuf, ticks);
            writeBool(reqBuf, stopOnQuiescent);
            writeBool(reqBuf, drainDeltas);
            writeBool(reqBuf, forceFullSync);
            writeFrame(OP_STEP_INTO_BUFFER, handle, reqBuf.toByteArray());
            out.flush();

            for (int i = 0; i < uses.size(); i++) {
                try {
                    readFrame();
                } catch (RefusedException refused) {
                    // Every queued answer must be read, and the step that follows has already
                    // drained its deltas, so one refused click must not abort the batch.
                    LOG.log(System.Logger.Level.WARNING, refused.getMessage());
                }
            }
            byte[] frame = readFrame();
            lastAnswerNs = System.nanoTime();
            lastRttMicros = (lastAnswerNs - t0) / 1000L;
            if (outDirectBuffer.capacity() < frame.length) {
                pendingStepBytes = frame;
                return frame.length;
            }
            outDirectBuffer.clear();
            outDirectBuffer.put(frame);
            outDirectBuffer.flip();
            return 0;
        } catch (IOException e) {
            throw connectionLost(e);
        }
    }

    // -------------------------------------------------------------------------
    // RegionBackend Implementation
    // -------------------------------------------------------------------------

    @Override
    public synchronized long nativeCreate(
            int[] originSizeDv, String[] palette, int[] blocks, int[] blockEntities,
            int[] comparators, int[] containerHeaders, String[] containerNames,
            int[] containerSlots, String[] itemNames, int[] pendingTicks) {
        reqBuf.reset();
        writeIntArr(reqBuf, originSizeDv);
        writeStrArr(reqBuf, palette);
        writeIntArr(reqBuf, blocks);
        writeIntArr(reqBuf, blockEntities);
        writeIntArr(reqBuf, comparators);
        writeIntArr(reqBuf, containerHeaders);
        writeStrArr(reqBuf, containerNames);
        writeIntArr(reqBuf, containerSlots);
        writeStrArr(reqBuf, itemNames);
        writeIntArr(reqBuf, pendingTicks);
        byte[] resp = call(OP_CREATE, 0L, reqBuf.toByteArray());
        return le(resp).getLong();
    }

    @Override
    public synchronized long[] nativeCreateFromSnbt(String snbt, int ox, int oy, int oz) {
        reqBuf.reset();
        writeStr(reqBuf, snbt);
        writeInt(reqBuf, ox);
        writeInt(reqBuf, oy);
        writeInt(reqBuf, oz);
        byte[] resp = call(OP_CREATE_FROM_SNBT, 0L, reqBuf.toByteArray());
        return readLongArr(le(resp));
    }

    @Override
    public synchronized String[] nativeFetchEntitySpecs(long handle) {
        return readStrArr(le(call(OP_FETCH_ENTITY_SPECS, handle, null)));
    }

    @Override
    public synchronized int nativeAddConfinedMob(
            long handle, String kind, double x, double y, double z, int eggLayTime) {
        reqBuf.reset();
        writeStr(reqBuf, kind);
        writeDouble(reqBuf, x);
        writeDouble(reqBuf, y);
        writeDouble(reqBuf, z);
        writeInt(reqBuf, eggLayTime);
        return le(call(OP_ADD_CONFINED_MOB, handle, reqBuf.toByteArray())).getInt();
    }

    @Override
    public synchronized void nativeDestroy(long handle) {
        try {
            call(OP_DESTROY, handle, null);
        } finally {
            close();
        }
    }

    @Override
    public synchronized int nativeStepIntoBuffer(
            long handle, long ticks, boolean stopOnQuiescent,
            boolean drainDeltas, boolean forceFullSync, ByteBuffer outDirectBuffer) {
        byte[] frame;
        if (pendingStepBytes != null && ticks == 0L) {
            frame = pendingStepBytes;
            pendingStepBytes = null;
        } else {
            pendingStepBytes = null;
            reqBuf.reset();
            writeLong(reqBuf, ticks);
            writeBool(reqBuf, stopOnQuiescent);
            writeBool(reqBuf, drainDeltas);
            writeBool(reqBuf, forceFullSync);
            frame = call(OP_STEP_INTO_BUFFER, handle, reqBuf.toByteArray());
        }
        if (outDirectBuffer.capacity() < frame.length) {
            // Cache frame locally so RegionEngine's immediate retry costs 0 network RTT!
            pendingStepBytes = frame;
            return frame.length;
        }
        outDirectBuffer.clear();
        outDirectBuffer.put(frame);
        outDirectBuffer.flip();
        return 0;
    }

    @Override
    public synchronized void nativeSetVisualSkipMask(long handle, int mask) {
        reqBuf.reset();
        writeInt(reqBuf, mask);
        call(OP_SET_VISUAL_SKIP_MASK, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized long[] nativeStep(long handle, long ticks, boolean stopOnQuiescent) {
        reqBuf.reset();
        writeLong(reqBuf, ticks);
        writeBool(reqBuf, stopOnQuiescent);
        return readLongArr(le(call(OP_STEP, handle, reqBuf.toByteArray())));
    }

    @Override
    public synchronized void nativeAddArrow(
            long handle, double x, double y, double z, double vx, double vy, double vz,
            boolean hasOwner, int u0, int u1, int u2, int u3, boolean inGround,
            String inBlockState, int life, int pickup, double damage, boolean leftOwner) {
        reqBuf.reset();
        writeDouble(reqBuf, x); writeDouble(reqBuf, y); writeDouble(reqBuf, z);
        writeDouble(reqBuf, vx); writeDouble(reqBuf, vy); writeDouble(reqBuf, vz);
        writeBool(reqBuf, hasOwner);
        writeInt(reqBuf, u0); writeInt(reqBuf, u1); writeInt(reqBuf, u2); writeInt(reqBuf, u3);
        writeBool(reqBuf, inGround);
        writeStr(reqBuf, inBlockState == null ? "" : inBlockState);
        writeInt(reqBuf, life);
        writeInt(reqBuf, pickup);
        writeDouble(reqBuf, damage);
        writeBool(reqBuf, leftOwner);
        call(OP_ADD_ARROW, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeAddBody(
            long handle, String kind, double x, double y, double z,
            double vx, double vy, double vz, boolean leashed) {
        reqBuf.reset();
        writeStr(reqBuf, kind);
        writeDouble(reqBuf, x); writeDouble(reqBuf, y); writeDouble(reqBuf, z);
        writeDouble(reqBuf, vx); writeDouble(reqBuf, vy); writeDouble(reqBuf, vz);
        writeBool(reqBuf, leashed);
        call(OP_ADD_BODY, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized int nativeAddTrackedBody(
            long handle, String kind, double x, double y, double z,
            double vx, double vy, double vz, boolean leashed) {
        reqBuf.reset();
        writeStr(reqBuf, kind);
        writeDouble(reqBuf, x); writeDouble(reqBuf, y); writeDouble(reqBuf, z);
        writeDouble(reqBuf, vx); writeDouble(reqBuf, vy); writeDouble(reqBuf, vz);
        writeBool(reqBuf, leashed);
        return le(call(OP_ADD_TRACKED_BODY, handle, reqBuf.toByteArray())).getInt();
    }

    @Override
    public synchronized int nativeAddMinecart(
            long handle, String kind, double x, double y, double z,
            double vx, double vy, double vz, double yaw, boolean noGravity, boolean onGround,
            int fuel, double pushX, double pushZ, int[] slotsCounts, String[] itemIds, String[] passengerKinds) {
        reqBuf.reset();
        writeStr(reqBuf, kind);
        writeDouble(reqBuf, x); writeDouble(reqBuf, y); writeDouble(reqBuf, z);
        writeDouble(reqBuf, vx); writeDouble(reqBuf, vy); writeDouble(reqBuf, vz);
        writeDouble(reqBuf, yaw);
        writeBool(reqBuf, noGravity);
        writeBool(reqBuf, onGround);
        writeInt(reqBuf, fuel);
        writeDouble(reqBuf, pushX);
        writeDouble(reqBuf, pushZ);
        writeIntArr(reqBuf, slotsCounts);
        writeStrArr(reqBuf, itemIds);
        writeStrArr(reqBuf, passengerKinds);
        return le(call(OP_ADD_MINECART, handle, reqBuf.toByteArray())).getInt();
    }

    @Override
    public synchronized double[] nativeFetchEntities(long handle) {
        return readDoubleArr(le(call(OP_FETCH_ENTITIES, handle, null)));
    }

    @Override
    public synchronized int[] nativeFetchMovingBlocks(long handle) {
        return readIntArr(le(call(OP_FETCH_MOVING_BLOCKS, handle, null)));
    }

    @Override
    public synchronized void nativeSetRecordBlockEvents(long handle, boolean enabled) {
        reqBuf.reset();
        writeBool(reqBuf, enabled);
        call(OP_SET_RECORD_BLOCK_EVENTS, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized int[] nativeDrainBlockEvents(long handle) {
        return readIntArr(le(call(OP_DRAIN_BLOCK_EVENTS, handle, null)));
    }

    @Override
    public synchronized void nativeAddBodyWithPassengers(
            long handle, String kind, double x, double y, double z,
            double vx, double vy, double vz, boolean leashed, String[] passengerKinds) {
        reqBuf.reset();
        writeStr(reqBuf, kind);
        writeDouble(reqBuf, x); writeDouble(reqBuf, y); writeDouble(reqBuf, z);
        writeDouble(reqBuf, vx); writeDouble(reqBuf, vy); writeDouble(reqBuf, vz);
        writeBool(reqBuf, leashed);
        writeStrArr(reqBuf, passengerKinds);
        call(OP_ADD_BODY_WITH_PASSENGERS, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeAddWindCharge(
            long handle, String kind, double x, double y, double z,
            double vx, double vy, double vz, double accel,
            boolean hasOwner, int u0, int u1, int u2, int u3) {
        reqBuf.reset();
        writeStr(reqBuf, kind);
        writeDouble(reqBuf, x); writeDouble(reqBuf, y); writeDouble(reqBuf, z);
        writeDouble(reqBuf, vx); writeDouble(reqBuf, vy); writeDouble(reqBuf, vz);
        writeDouble(reqBuf, accel);
        writeBool(reqBuf, hasOwner);
        writeInt(reqBuf, u0); writeInt(reqBuf, u1); writeInt(reqBuf, u2); writeInt(reqBuf, u3);
        call(OP_ADD_WIND_CHARGE, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeAddItem(
            long handle, String itemId, int count, double x, double y, double z,
            double vx, double vy, double vz, int pickupDelay, int age, boolean onGround) {
        reqBuf.reset();
        writeStr(reqBuf, itemId);
        writeInt(reqBuf, count);
        writeDouble(reqBuf, x); writeDouble(reqBuf, y); writeDouble(reqBuf, z);
        writeDouble(reqBuf, vx); writeDouble(reqBuf, vy); writeDouble(reqBuf, vz);
        writeInt(reqBuf, pickupDelay);
        writeInt(reqBuf, age);
        writeBool(reqBuf, onGround);
        call(OP_ADD_ITEM, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeSyncContainer(
            long handle, int lx, int ly, int lz, String blockName,
            int blockedSlots, int[] slotsCounts, String[] itemIds) {
        reqBuf.reset();
        writeInt(reqBuf, lx); writeInt(reqBuf, ly); writeInt(reqBuf, lz);
        writeStr(reqBuf, blockName);
        writeInt(reqBuf, blockedSlots);
        writeIntArr(reqBuf, slotsCounts);
        writeStrArr(reqBuf, itemIds);
        call(OP_SYNC_CONTAINER, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized int[] nativeExportPendingTicks(long handle) {
        return readIntArr(le(call(OP_EXPORT_PENDING_TICKS, handle, null)));
    }

    @Override
    public synchronized String[] nativeFetchPaletteSince(long handle, int fromIndex) {
        reqBuf.reset();
        writeInt(reqBuf, fromIndex);
        return readStrArr(le(call(OP_FETCH_PALETTE_SINCE, handle, reqBuf.toByteArray())));
    }

    @Override
    public synchronized String[] nativeFetchItemPaletteSince(long handle, int fromIndex) {
        reqBuf.reset();
        writeInt(reqBuf, fromIndex);
        return readStrArr(le(call(OP_FETCH_ITEM_PALETTE_SINCE, handle, reqBuf.toByteArray())));
    }

    @Override
    public synchronized String nativeGetRefusal(long handle) {
        ByteBuffer bb = le(call(OP_GET_REFUSAL, handle, null));
        return bb.get() != 0 ? readStr(bb) : null;
    }

    @Override
    public synchronized void nativeUseBlock(long handle, int lx, int ly, int lz) {
        reqBuf.reset();
        writeInt(reqBuf, lx); writeInt(reqBuf, ly); writeInt(reqBuf, lz);
        call(OP_USE_BLOCK, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeSetBlock(long handle, int lx, int ly, int lz, String descriptor) {
        reqBuf.reset();
        writeInt(reqBuf, lx); writeInt(reqBuf, ly); writeInt(reqBuf, lz);
        writeStr(reqBuf, descriptor);
        call(OP_SET_BLOCK, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeSetBlocksBatch(long handle, int[] coords, String[] descriptors) {
        reqBuf.reset();
        writeIntArr(reqBuf, coords);
        writeStrArr(reqBuf, descriptors);
        call(OP_SET_BLOCKS_BATCH, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeSetPlayer(
            long handle, int u0, int u1, int u2, int u3,
            double x, double y, double z, float yaw, float pitch) {
        reqBuf.reset();
        writeInt(reqBuf, u0); writeInt(reqBuf, u1); writeInt(reqBuf, u2); writeInt(reqBuf, u3);
        writeDouble(reqBuf, x); writeDouble(reqBuf, y); writeDouble(reqBuf, z);
        writeFloat(reqBuf, yaw); writeFloat(reqBuf, pitch);
        call(OP_SET_PLAYER, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeSetPlayerLook(
            long handle, int u0, int u1, int u2, int u3, float yaw, float pitch) {
        reqBuf.reset();
        writeInt(reqBuf, u0); writeInt(reqBuf, u1); writeInt(reqBuf, u2); writeInt(reqBuf, u3);
        writeFloat(reqBuf, yaw); writeFloat(reqBuf, pitch);
        call(OP_SET_PLAYER_LOOK, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeSetJitEnabled(long handle, boolean enabled) {
        reqBuf.reset(); writeBool(reqBuf, enabled);
        call(OP_SET_JIT_ENABLED, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeSetFastWire(long handle, boolean enabled) {
        reqBuf.reset(); writeBool(reqBuf, enabled);
        call(OP_SET_FAST_WIRE, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeSetAutocompile(long handle, boolean enabled) {
        reqBuf.reset(); writeBool(reqBuf, enabled);
        call(OP_SET_AUTOCOMPILE, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized long nativeSaveCheckpoint(long handle) {
        return le(call(OP_SAVE_CHECKPOINT, handle, null)).getLong();
    }

    @Override
    public synchronized long nativeRestoreCheckpoint(long handle) {
        return le(call(OP_RESTORE_CHECKPOINT, handle, null)).getLong();
    }

    @Override
    public synchronized int nativeAddProbe(long handle, int lx, int ly, int lz) {
        reqBuf.reset();
        writeInt(reqBuf, lx); writeInt(reqBuf, ly); writeInt(reqBuf, lz);
        return le(call(OP_ADD_PROBE, handle, reqBuf.toByteArray())).getInt();
    }

    @Override
    public synchronized boolean nativeRemoveProbe(long handle, int channelId) {
        reqBuf.reset(); writeInt(reqBuf, channelId);
        return le(call(OP_REMOVE_PROBE, handle, reqBuf.toByteArray())).get() != 0;
    }

    @Override
    public synchronized void nativeClearProbes(long handle) {
        call(OP_CLEAR_PROBES, handle, null);
    }

    @Override
    public synchronized void nativeSetProbeTrigger(long handle, int channelId, boolean singleShot) {
        reqBuf.reset(); writeInt(reqBuf, channelId); writeBool(reqBuf, singleShot);
        call(OP_SET_PROBE_TRIGGER, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeRearmProbeTrigger(long handle) {
        call(OP_REARM_PROBE_TRIGGER, handle, null);
    }

    @Override
    public synchronized int[] nativeFetchProbes(long handle) {
        return readIntArr(le(call(OP_FETCH_PROBES, handle, null)));
    }

    @Override
    public synchronized void nativeSetProbeTriggerEx(
            long handle, int channelId, int mode, int threshold, boolean singleShot) {
        reqBuf.reset();
        writeInt(reqBuf, channelId); writeInt(reqBuf, mode);
        writeInt(reqBuf, threshold); writeBool(reqBuf, singleShot);
        call(OP_SET_PROBE_TRIGGER_EX, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized String nativeExportProbesVcd(long handle, String regionName, String[] labels) {
        reqBuf.reset();
        writeStr(reqBuf, regionName);
        writeStrArr(reqBuf, labels);
        return readStr(le(call(OP_EXPORT_PROBES_VCD, handle, reqBuf.toByteArray())));
    }

    @Override
    public synchronized void nativeSetRngSeed(long handle, long seed) {
        reqBuf.reset(); writeLong(reqBuf, seed);
        call(OP_SET_RNG_SEED, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized long nativeExportFuzzSnapshot(long handle) {
        return le(call(OP_EXPORT_FUZZ_SNAPSHOT, handle, null)).getLong();
    }

    @Override
    public void nativeFreeFuzzSnapshot(long snapHandle) {
        // Use a dedicated short-lived connection so off-thread fuzz never blocks live stepping!
        try (RemoteWorkerBackend aux = duplicateConnection()) {
            aux.call(OP_FREE_FUZZ_SNAPSHOT, snapHandle, null);
        }
    }

    @Override
    public String nativeRunFuzzSnapshot(
            long snapHandle, String preset, int seeds, long seedStart,
            int oxSpan, int oySpan, int ozSpan, int[] spamDelays,
            boolean hasInput, int inX, int inY, int inZ,
            int uses, long dwell, long ticks, boolean stopFirst) {
        try (RemoteWorkerBackend aux = duplicateConnection()) {
            ByteArrayOutputStream b = new ByteArrayOutputStream(256);
            writeStr(b, preset);
            writeInt(b, seeds); writeLong(b, seedStart);
            writeInt(b, oxSpan); writeInt(b, oySpan); writeInt(b, ozSpan);
            writeIntArr(b, spamDelays);
            writeBool(b, hasInput);
            writeInt(b, inX); writeInt(b, inY); writeInt(b, inZ);
            writeInt(b, uses); writeLong(b, dwell); writeLong(b, ticks);
            writeBool(b, stopFirst);
            return readStr(le(aux.call(OP_RUN_FUZZ_SNAPSHOT, snapHandle, b.toByteArray())));
        }
    }

    @Override
    public synchronized long nativeExportEvolveSnapshot(long handle) {
        return le(call(OP_EXPORT_EVOLVE_SNAPSHOT, handle, null)).getLong();
    }

    @Override
    public void nativeFreeEvolveSnapshot(long snapHandle) {
        try (RemoteWorkerBackend aux = duplicateConnection()) {
            aux.call(OP_FREE_EVOLVE_SNAPSHOT, snapHandle, null);
        }
    }

    @Override
    public String nativeRunEvolveSnapshot(
            long snapHandle, String preset, int generations, int population,
            long seed, boolean hasInput, int inX, int inY, int inZ) {
        try (RemoteWorkerBackend aux = duplicateConnection()) {
            ByteArrayOutputStream b = new ByteArrayOutputStream(128);
            writeStr(b, preset);
            writeInt(b, generations); writeInt(b, population); writeLong(b, seed);
            writeBool(b, hasInput);
            writeInt(b, inX); writeInt(b, inY); writeInt(b, inZ);
            return readStr(le(aux.call(OP_RUN_EVOLVE_SNAPSHOT, snapHandle, b.toByteArray())));
        }
    }

    @Override
    public synchronized int nativeApplyBlocksBatch(long handle, int[] coords, String[] descriptors) {
        reqBuf.reset();
        writeIntArr(reqBuf, coords);
        writeStrArr(reqBuf, descriptors);
        return le(call(OP_APPLY_BLOCKS_BATCH, handle, reqBuf.toByteArray())).getInt();
    }

    @Override
    public synchronized void nativeSetPulseStretch(long handle, boolean enabled) {
        reqBuf.reset(); writeBool(reqBuf, enabled);
        call(OP_SET_PULSE_STRETCH, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized String[] nativeDrainExitedItems(long handle) {
        return readStrArr(le(call(OP_DRAIN_EXITED_ITEMS, handle, null)));
    }

    @Override
    public synchronized String[] nativeExportAllItems(long handle) {
        return readStrArr(le(call(OP_EXPORT_ALL_ITEMS, handle, null)));
    }

    @Override
    public synchronized String[] nativeDrainExitedMinecarts(long handle) {
        return readStrArr(le(call(OP_DRAIN_EXITED_MINECARTS, handle, null)));
    }

    @Override
    public synchronized String[] nativeDrainExitedArrows(long handle) {
        return readStrArr(le(call(OP_DRAIN_EXITED_ARROWS, handle, null)));
    }

    @Override
    public synchronized void nativeSetHistoryRecording(long handle, boolean enabled, int capacity) {
        reqBuf.reset(); writeBool(reqBuf, enabled); writeInt(reqBuf, capacity);
        call(OP_SET_HISTORY_RECORDING, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized void nativeClearHistory(long handle) {
        call(OP_CLEAR_HISTORY, handle, null);
    }

    @Override
    public synchronized long[] nativeGetHistoryInfo(long handle) {
        return readLongArr(le(call(OP_GET_HISTORY_INFO, handle, null)));
    }

    @Override
    public synchronized long nativeScrubHistory(long handle, long target, boolean relative) {
        reqBuf.reset(); writeLong(reqBuf, target); writeBool(reqBuf, relative);
        return le(call(OP_SCRUB_HISTORY, handle, reqBuf.toByteArray())).getLong();
    }

    @Override
    public synchronized void nativeSetActivityTracking(long handle, boolean enabled) {
        reqBuf.reset(); writeBool(reqBuf, enabled);
        call(OP_SET_ACTIVITY_TRACKING, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized int[] nativeFetchActivityVoxels(long handle, int mode, int maxVoxels) {
        reqBuf.reset(); writeInt(reqBuf, mode); writeInt(reqBuf, maxVoxels);
        return readIntArr(le(call(OP_FETCH_ACTIVITY_VOXELS, handle, reqBuf.toByteArray())));
    }

    @Override
    public synchronized boolean nativeSetSimBounds(
            long handle, int minLx, int minLy, int minLz, int maxLx, int maxLy, int maxLz) {
        reqBuf.reset();
        writeInt(reqBuf, minLx); writeInt(reqBuf, minLy); writeInt(reqBuf, minLz);
        writeInt(reqBuf, maxLx); writeInt(reqBuf, maxLy); writeInt(reqBuf, maxLz);
        return le(call(OP_SET_SIM_BOUNDS, handle, reqBuf.toByteArray())).get() != 0;
    }

    @Override
    public synchronized void nativeIngestHostBlockQuiet(
            long handle, int lx, int ly, int lz, String descriptor) {
        reqBuf.reset();
        writeInt(reqBuf, lx); writeInt(reqBuf, ly); writeInt(reqBuf, lz);
        writeStr(reqBuf, descriptor);
        call(OP_INGEST_HOST_BLOCK_QUIET, handle, reqBuf.toByteArray());
    }

    @Override
    public synchronized int[] nativeGetActivityBounds(long handle) {
        ByteBuffer bb = le(call(OP_GET_ACTIVITY_BOUNDS, handle, null));
        return bb.get() != 0 ? readIntArr(bb) : null;
    }

    @Override
    public synchronized boolean nativeIsBoxEmpty(
            long handle, int minLx, int minLy, int minLz, int maxLx, int maxLy, int maxLz) {
        reqBuf.reset();
        writeInt(reqBuf, minLx); writeInt(reqBuf, minLy); writeInt(reqBuf, minLz);
        writeInt(reqBuf, maxLx); writeInt(reqBuf, maxLy); writeInt(reqBuf, maxLz);
        return le(call(OP_IS_BOX_EMPTY, handle, reqBuf.toByteArray())).get() != 0;
    }

    // -------------------------------------------------------------------------
    // Little-Endian Encoding Helpers
    // -------------------------------------------------------------------------

    private static ByteBuffer le(byte[] data) {
        return ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN);
    }

    private static void writeBool(ByteArrayOutputStream out, boolean v) {
        out.write(v ? 1 : 0);
    }

    private static void writeInt(ByteArrayOutputStream out, int v) {
        out.write(v & 0xFF);
        out.write((v >>> 8) & 0xFF);
        out.write((v >>> 16) & 0xFF);
        out.write((v >>> 24) & 0xFF);
    }

    private static void writeLong(ByteArrayOutputStream out, long v) {
        for (int i = 0; i < 8; i++) {
            out.write((int) ((v >>> (i * 8)) & 0xFFL));
        }
    }

    private static void writeFloat(ByteArrayOutputStream out, float v) {
        writeInt(out, Float.floatToRawIntBits(v));
    }

    private static void writeDouble(ByteArrayOutputStream out, double v) {
        writeLong(out, Double.doubleToRawLongBits(v));
    }

    private static void writeStr(ByteArrayOutputStream out, String s) {
        byte[] b = (s == null ? "" : s).getBytes(StandardCharsets.UTF_8);
        writeInt(out, b.length);
        out.write(b, 0, b.length);
    }

    private static void writeIntArr(ByteArrayOutputStream out, int[] arr) {
        int n = arr == null ? 0 : arr.length;
        writeInt(out, n);
        for (int i = 0; i < n; i++) {
            writeInt(out, arr[i]);
        }
    }

    private static void writeStrArr(ByteArrayOutputStream out, String[] arr) {
        int n = arr == null ? 0 : arr.length;
        writeInt(out, n);
        for (int i = 0; i < n; i++) {
            writeStr(out, arr[i]);
        }
    }

    private static String readStr(ByteBuffer bb) {
        int len = bb.getInt();
        byte[] b = new byte[len];
        bb.get(b);
        return new String(b, StandardCharsets.UTF_8);
    }

    private static int[] readIntArr(ByteBuffer bb) {
        int n = bb.getInt();
        int[] out = new int[n];
        for (int i = 0; i < n; i++) {
            out[i] = bb.getInt();
        }
        return out;
    }

    private static long[] readLongArr(ByteBuffer bb) {
        int n = bb.getInt();
        long[] out = new long[n];
        for (int i = 0; i < n; i++) {
            out[i] = bb.getLong();
        }
        return out;
    }

    private static double[] readDoubleArr(ByteBuffer bb) {
        int n = bb.getInt();
        double[] out = new double[n];
        for (int i = 0; i < n; i++) {
            out[i] = bb.getDouble();
        }
        return out;
    }

    private static String[] readStrArr(ByteBuffer bb) {
        int n = bb.getInt();
        String[] out = new String[n];
        for (int i = 0; i < n; i++) {
            out[i] = readStr(bb);
        }
        return out;
    }
}
