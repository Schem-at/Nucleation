package io.schemat.nucleation.tick;

import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Locale;
import net.fabricmc.loader.api.FabricLoader;

/**
 * JNI bridge to Rust {@code libmc_tick_jni.{so,dylib,dll}} exposing
 * {@code mc-tick} ({@code live-wire-plans} hybrid compiled engine) and
 * {@code mc-tick-jit} (Cranelift native machine-code JIT).
 *
 * <p>Hot per-tick transfers go through a single zero-copy
 * {@link #nativeStepIntoBuffer} call backed by a reusable {@code DirectByteBuffer}.
 */
public final class NativeTickBridge {
    /** Fixed 96-byte response header (12 little-endian / native-order i64s). */
    public static final int BUFFER_HEADER_BYTES = 12 * 8;

    /** Visual filter bitflags (simulation remains 100% vanilla tick-exact). */
    public static final int VISUAL_SKIP_WIRE = 1 << 0;
    public static final int VISUAL_SKIP_DIODES = 1 << 1;
    public static final int VISUAL_SKIP_TORCHES = 1 << 2;
    public static final int VISUAL_SKIP_INTERNAL = 1 << 3;
    public static final int VISUAL_MAP_ONLY = 1 << 4;
    public static final int VISUAL_PRESET_ALL = 0;
    public static final int VISUAL_PRESET_NODUST = VISUAL_SKIP_WIRE;
    public static final int VISUAL_PRESET_DISPLAY =
            VISUAL_SKIP_WIRE | VISUAL_SKIP_DIODES | VISUAL_SKIP_TORCHES | VISUAL_SKIP_INTERNAL;
    public static final int VISUAL_PRESET_MAP = VISUAL_MAP_ONLY;

    private static volatile boolean loaded = false;
    private static volatile String loadError = null;
    private static volatile String loadedFrom = null;

    private NativeTickBridge() {}

    public static synchronized void ensureLoaded() {
        if (loaded) {
            return;
        }
        try {
            loadNative();
        } catch (UnsatisfiedLinkError e) {
            // An Error would escape the callers' error reporting and take the server down with it.
            loadError = e.getMessage();
            throw new IllegalStateException("Cannot load the native engine: " + loadError, e);
        }
    }

    private static void loadNative() {
        String libName = platformLibFileName();
        String explicit = System.getProperty("nucleation.native.path");
        if (explicit != null && !explicit.isBlank()) {
            Path p = Path.of(explicit);
            if (Files.isRegularFile(p)) {
                System.load(p.toAbsolutePath().toString());
                loaded = true;
                loadedFrom = p.toAbsolutePath().toString();
                loadError = null;
                return;
            }
        }

        // Standard server drop-in: <server>/config/nucleation/libmc_tick_jni.{so,dylib,dll}
        Path configCandidate = FabricLoader.getInstance()
                .getConfigDir()
                .resolve("nucleation")
                .resolve(libName);
        if (Files.isRegularFile(configCandidate)) {
            System.load(configCandidate.toAbsolutePath().toString());
            loaded = true;
            loadedFrom = configCandidate.toAbsolutePath().toString();
            loadError = null;
            return;
        }

        // Embedded resource: /natives/<os>-<arch>/libmc_tick_jni.{so,dylib,dll}
        String resourcePath = "/natives/" + platformTriple() + "/" + libName;
        try (InputStream in = NativeTickBridge.class.getResourceAsStream(resourcePath)) {
            if (in != null) {
                Path tmp = Files.createTempFile("mc_tick_jni-", "-" + libName);
                tmp.toFile().deleteOnExit();
                Files.copy(in, tmp, StandardCopyOption.REPLACE_EXISTING);
                System.load(tmp.toAbsolutePath().toString());
                loaded = true;
                loadedFrom = "jar:" + resourcePath;
                loadError = null;
                return;
            }
        } catch (IOException | UnsatisfiedLinkError e) {
            loadError = e.getMessage();
        }

        // Fallback: java.library.path
        try {
            System.loadLibrary("mc_tick_jni");
            loaded = true;
            loadedFrom = "java.library.path";
            loadError = null;
        } catch (UnsatisfiedLinkError e) {
            loadError = "Native library " + libName + " not found. Place it at "
                    + configCandidate.toAbsolutePath()
                    + " or pass -Dnucleation.native.path=/path/to/" + libName
                    + " (" + e.getMessage() + ")";
            throw new IllegalStateException(loadError, e);
        }
    }

    public static boolean isLoaded() {
        return loaded;
    }

    public static String getLoadedFrom() {
        return loadedFrom;
    }

    public static String getLoadError() {
        return loadError;
    }

    private static String platformLibFileName() {
        String os = System.getProperty("os.name", "").toLowerCase(Locale.ROOT);
        if (os.contains("mac") || os.contains("darwin")) {
            return "libmc_tick_jni.dylib";
        }
        if (os.contains("win")) {
            return "mc_tick_jni.dll";
        }
        return "libmc_tick_jni.so";
    }

    private static String platformTriple() {
        String os = System.getProperty("os.name", "").toLowerCase(Locale.ROOT);
        String arch = System.getProperty("os.arch", "").toLowerCase(Locale.ROOT);
        String osPart = os.contains("mac") || os.contains("darwin") ? "macos"
                : os.contains("win") ? "windows" : "linux";
        String archPart = (arch.equals("aarch64") || arch.equals("arm64")) ? "arm64" : "x86_64";
        return osPart + "-" + archPart;
    }

    public static native long nativeCreate(
            int[] originSizeDv,
            String[] palette,
            int[] blocks,
            int[] blockEntities,
            int[] comparators,
            int[] containerHeaders,
            String[] containerNames,
            int[] containerSlots,
            String[] itemNames,
            int[] pendingTicks
    );

    /**
     * Create a lossless engine directly from a Vanilla Structure {@code .snbt} string,
     * preserving original DataVersion, NaN minecarts, EggLayTime, creaking hearts, and ticker order.
     * Returns {@code long[5]}: {@code [handle, sizeX, sizeY, sizeZ, dataVersion]}.
     */
    public static native long[] nativeCreateFromSnbt(String snbt, int ox, int oy, int oz);

    /** Topological entity spawn specs {@code "id|kind|lx|ly|lz|yaw|vehicleId"} for mirror spawning. */
    public static native String[] nativeFetchEntitySpecs(long handle);

    /** Spawn a confined cauldron/hopper mob ({@code minecraft:chicken} or {@code minecraft:armadillo}). */
    public static native int nativeAddConfinedMob(
            long handle, String kind, double x, double y, double z, int eggLayTime);

    public static native void nativeDestroy(long handle);

    /**
     * Single-call zero-copy step + net-delta drain into {@code outDirectBuffer}.
     *
     * @return {@code 0} on success, or {@code > 0} required byte capacity (deltas remain
     *         staged in-engine so the caller can grow the buffer and retry with {@code ticks = 0}).
     */
    public static native int nativeStepIntoBuffer(
            long handle,
            long ticks,
            boolean stopOnQuiescent,
            boolean drainDeltas,
            boolean forceFullSync,
            ByteBuffer outDirectBuffer
    );

    public static native void nativeSetVisualSkipMask(long handle, int mask);

    /**
     * Step-only call for background worker slices (no delta draining).
     * Returns {@code long[7]}:
     * {@code [ticksRun, stopReason, tier, compiledCompiles, jitCodeBytes, elapsedNs, totalTicks]}.
     */
    public static native long[] nativeStep(long handle, long ticks, boolean stopOnQuiescent);

    public static native void nativeAddArrow(
            long handle,
            double x, double y, double z,
            double vx, double vy, double vz,
            boolean hasOwner, int u0, int u1, int u2, int u3,
            boolean inGround, String inBlockState,
            int life, int pickup, double damage, boolean leftOwner
    );

    public static native void nativeAddBody(
            long handle,
            String kind,
            double x, double y, double z,
            double vx, double vy, double vz,
            boolean leashed
    );

    public static native int nativeAddTrackedBody(
            long handle,
            String kind,
            double x, double y, double z,
            double vx, double vy, double vz,
            boolean leashed
    );

    public static native int nativeAddMinecart(
            long handle,
            String kind,
            double x, double y, double z,
            double vx, double vy, double vz,
            double yaw,
            boolean noGravity, boolean onGround,
            int fuel, double pushX, double pushZ,
            int[] slotsCounts, String[] itemIds,
            String[] passengerKinds
    );

    /** Packed 7-tuples {@code [id, lx, ly, lz, vx, vy, vz, ...]}. */
    public static native double[] nativeFetchEntities(long handle);

    /**
     * Export active in-flight piston moves as packed 8-tuples:
     * {@code [lx, ly, lz, moved_state_id, facing_3d_id, extending_01, source_piston_01, progress_milli]}.
     */
    public static native int[] nativeFetchMovingBlocks(long handle);

    /** Enable/disable recording of executed block events for smooth client piston animations. */
    public static native void nativeSetRecordBlockEvents(long handle, boolean enabled);

    /**
     * Drain recorded executed block events as packed 6-tuples:
     * {@code [lx, ly, lz, block_state_id, event_id, param]}.
     */
    public static native int[] nativeDrainBlockEvents(long handle);

    public static native void nativeAddBodyWithPassengers(
            long handle,
            String kind,
            double x, double y, double z,
            double vx, double vy, double vz,
            boolean leashed,
            String[] passengerKinds
    );

    public static native void nativeAddWindCharge(
            long handle,
            String kind,
            double x, double y, double z,
            double vx, double vy, double vz,
            double accel,
            boolean hasOwner, int u0, int u1, int u2, int u3
    );

    public static native void nativeAddItem(
            long handle,
            String itemId, int count,
            double x, double y, double z,
            double vx, double vy, double vz,
            int pickupDelay, int age, boolean onGround
    );

    public static native void nativeSyncContainer(
            long handle,
            int lx, int ly, int lz,
            String blockName,
            int blockedSlots,
            int[] slotsCounts,
            String[] itemIds
    );

    /** Packed {@code [lx, ly, lz, remainingDelay, ...]}. */
    public static native int[] nativeExportPendingTicks(long handle);

    /** Newly interned block-state palette descriptors starting at {@code fromIndex}. */
    public static native String[] nativeFetchPaletteSince(long handle, int fromIndex);

    /** Newly interned item IDs starting at {@code fromIndex}. */
    public static native String[] nativeFetchItemPaletteSince(long handle, int fromIndex);

    public static native String nativeGetRefusal(long handle);

    public static native void nativeUseBlock(long handle, int lx, int ly, int lz);

    /** Accepts interior coordinates {@code 0..size} and 1-block halo {@code -1..=size}. */
    public static native void nativeSetBlock(long handle, int lx, int ly, int lz, String descriptor);

    /** Batch-apply external block edits (rebuilds behaviours/physics at most once). */
    public static native void nativeSetBlocksBatch(long handle, int[] coords, String[] descriptors);

    public static native void nativeSetPlayer(
            long handle,
            int u0, int u1, int u2, int u3,
            double x, double y, double z,
            float yaw, float pitch
    );

    public static native void nativeSetPlayerLook(
            long handle,
            int u0, int u1, int u2, int u3,
            float yaw, float pitch
    );

    public static native void nativeSetJitEnabled(long handle, boolean enabled);

    public static native void nativeSetFastWire(long handle, boolean enabled);

    public static native void nativeSetAutocompile(long handle, boolean enabled);

    /** Save an in-memory checkpoint; returns saved simulation tick. */
    public static native long nativeSaveCheckpoint(long handle);

    /** Restore last saved checkpoint; returns restored simulation tick (throws if none). */
    public static native long nativeRestoreCheckpoint(long handle);

    /** Attach a multimeter / logic-analyzer probe at `(lx, ly, lz)`; returns 1-based channel ID. */
    public static native int nativeAddProbe(long handle, int lx, int ly, int lz);

    /** Remove a probe by channel ID. */
    public static native boolean nativeRemoveProbe(long handle, int channelId);

    /** Remove all probes on this region. */
    public static native void nativeClearProbes(long handle);

    /** Set rising-edge trigger (`channelId == 0` for free-run). */
    public static native void nativeSetProbeTrigger(long handle, int channelId, boolean singleShot);

    /** Re-arm a frozen trigger capture. */
    public static native void nativeRearmProbeTrigger(long handle);

    /** Fetch packed probe telemetry + 64-tick waveforms for all channels. */
    public static native int[] nativeFetchProbes(long handle);

    /** Trigger modes: 0=Rising, 1=Falling, 2=Gt (>threshold), 3=Lt (<threshold), 4=Eq (==threshold). */
    public static native void nativeSetProbeTriggerEx(
            long handle, int channelId, int mode, int threshold, boolean singleShot);

    /** Export current/frozen 64-tick waveforms as standard IEEE 1364 .vcd text. */
    public static native String nativeExportProbesVcd(long handle, String regionName, String[] labels);

    /** Set deterministic simulation RNG seed on a live region (for replaying failing fuzz seeds). */
    public static native void nativeSetRngSeed(long handle, long seed);

    /** Clone a lock-free FuzzSnapshot handle for off-thread multi-core mc-lab fuzzing. */
    public static native long nativeExportFuzzSnapshot(long handle);

    /** Free a previously exported FuzzSnapshot handle. */
    public static native void nativeFreeFuzzSnapshot(long snapHandle);

    /** Run multi-core mc-lab fuzzing sweep on a FuzzSnapshot (safe off-thread); returns JSON report. */
    public static native String nativeRunFuzzSnapshot(
            long snapHandle,
            String preset,
            int seeds,
            long seedStart,
            int oxSpan,
            int oySpan,
            int ozSpan,
            int[] spamDelays,
            boolean hasInput,
            int inX,
            int inY,
            int inZ,
            int uses,
            long dwell,
            long ticks,
            boolean stopFirst
    );

    /** Clone a lock-free EvolveSnapshot handle for off-thread genetic circuit optimization. */
    public static native long nativeExportEvolveSnapshot(long handle);

    /** Free a previously exported EvolveSnapshot handle. */
    public static native void nativeFreeEvolveSnapshot(long snapHandle);

    /** Run multi-core genetic optimization on an EvolveSnapshot (safe off-thread); returns JSON report. */
    public static native String nativeRunEvolveSnapshot(
            long snapHandle,
            String preset,
            int generations,
            int population,
            long seed,
            boolean hasInput,
            int inX,
            int inY,
            int inZ
    );

    /** Apply engine-originated block mutations (e.g. from /nuc evolve apply) and mark for ServerLevel flush. */
    public static native int nativeApplyBlocksBatch(long handle, int[] coords, String[] descriptors);

    /** Enable/disable outgoing boundary pulse stretching for fast (>20 TPS) regions. */
    public static native void nativeSetPulseStretch(long handle, boolean enabled);

    /** Drain item entities that exited the region bounds ("itemId|count|lx|ly|lz|vx|vy|vz|age|pickupDelay"). */
    public static native String[] nativeDrainExitedItems(long handle);

    /** Export all live native item entities (for unbind handoff back to vanilla). */
    public static native String[] nativeExportAllItems(long handle);

    /** Drain minecarts that rolled outside the region bounds ("id|lx|ly|lz|vx|vy|vz|yaw|slot:count:itemId,..."). */
    public static native String[] nativeDrainExitedMinecarts(long handle);

    /** Drain airborne arrows that exited the region bounds ("id|lx|ly|lz|vx|vy|vz|pickup|damage|hasOwner|u0|u1|u2|u3"). */
    public static native String[] nativeDrainExitedArrows(long handle);

    /** Enable/disable per-region tick history recording (capacity 0 = default 512, max 4096). */
    public static native void nativeSetHistoryRecording(long handle, boolean enabled, int capacity);

    /** Clear all recorded tick history frames on this region. */
    public static native void nativeClearHistory(long handle);

    /**
     * Return tick history metadata as {@code long[5]}:
     * {@code [recording?1:0, frameCount, cursorIdx, firstSimTick, lastSimTick]}.
     */
    public static native long[] nativeGetHistoryInfo(long handle);

    /**
     * Scrub tick history to {@code target} (relative offset if {@code relative}, else 0-based frame index).
     * Returns restored {@code simTick}, or {@code -1} if unavailable or out of range.
     */
    public static native long nativeScrubHistory(long handle, long target, boolean relative);

    /** Enable or disable opt-in 3D activity heatmap / signal wavefront tracking. */
    public static native void nativeSetActivityTracking(long handle, boolean enabled);

    /** Fetch packed activity voxels {@code [lx, ly, lz, intensity_0_to_255, ...]} (mode: 0=wavefront, 1=heatmap). */
    public static native int[] nativeFetchActivityVoxels(long handle, int mode, int maxVoxels);

    /** Update dynamic local simulation bounds {@code [min..=max]} for auto-following/sliding regions. */
    public static native boolean nativeSetSimBounds(
            long handle,
            int minLx,
            int minLy,
            int minLz,
            int maxLx,
            int maxLy,
            int maxLz
    );

    /** Silently ingest a host-world block inside a newly annexed leading-edge strip. */
    public static native void nativeIngestHostBlockQuiet(
            long handle,
            int lx,
            int ly,
            int lz,
            String descriptor
    );

    /** Return {@code [minLx, minLy, minLz, maxLx, maxLy, maxLz]} of active non-fluid non-air changes & moves, or null. */
    public static native int[] nativeGetActivityBounds(long handle);

    /** Return true iff local box {@code [min..=max]} has zero non-fluid non-air blocks, moves, or entities. */
    public static native boolean nativeIsBoxEmpty(
            long handle,
            int minLx,
            int minLy,
            int minLz,
            int maxLx,
            int maxLy,
            int maxLz
    );
}
