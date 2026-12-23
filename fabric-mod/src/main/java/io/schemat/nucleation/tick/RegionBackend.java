package io.schemat.nucleation.tick;

import java.nio.ByteBuffer;

/**
 * Pluggable compute backend for a {@link RegionEngine}: either in-process JNI
 * ({@link LocalJniBackend}) or an off-machine Rust {@code nucleation-worker}
 * compute daemon over binary TCP ({@link RemoteWorkerBackend}).
 */
public interface RegionBackend extends AutoCloseable {
    boolean isRemote();

    String describe();

    default long getLastRttMicros() {
        return 0L;
    }

    @Override
    default void close() {}

    long nativeCreate(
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

    long[] nativeCreateFromSnbt(String snbt, int ox, int oy, int oz);

    String[] nativeFetchEntitySpecs(long handle);

    int nativeAddConfinedMob(long handle, String kind, double x, double y, double z, int eggLayTime);

    void nativeDestroy(long handle);

    int nativeStepIntoBuffer(
            long handle,
            long ticks,
            boolean stopOnQuiescent,
            boolean drainDeltas,
            boolean forceFullSync,
            ByteBuffer outDirectBuffer
    );

    void nativeSetVisualSkipMask(long handle, int mask);

    long[] nativeStep(long handle, long ticks, boolean stopOnQuiescent);

    void nativeAddArrow(
            long handle,
            double x, double y, double z,
            double vx, double vy, double vz,
            boolean hasOwner, int u0, int u1, int u2, int u3,
            boolean inGround, String inBlockState,
            int life, int pickup, double damage, boolean leftOwner
    );

    void nativeAddBody(
            long handle,
            String kind,
            double x, double y, double z,
            double vx, double vy, double vz,
            boolean leashed
    );

    int nativeAddTrackedBody(
            long handle,
            String kind,
            double x, double y, double z,
            double vx, double vy, double vz,
            boolean leashed
    );

    int nativeAddMinecart(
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

    double[] nativeFetchEntities(long handle);

    int[] nativeFetchMovingBlocks(long handle);

    void nativeSetRecordBlockEvents(long handle, boolean enabled);

    int[] nativeDrainBlockEvents(long handle);

    void nativeAddBodyWithPassengers(
            long handle,
            String kind,
            double x, double y, double z,
            double vx, double vy, double vz,
            boolean leashed,
            String[] passengerKinds
    );

    void nativeAddWindCharge(
            long handle,
            String kind,
            double x, double y, double z,
            double vx, double vy, double vz,
            double accel,
            boolean hasOwner, int u0, int u1, int u2, int u3
    );

    void nativeAddItem(
            long handle,
            String itemId, int count,
            double x, double y, double z,
            double vx, double vy, double vz,
            int pickupDelay, int age, boolean onGround
    );

    void nativeSyncContainer(
            long handle,
            int lx, int ly, int lz,
            String blockName,
            int blockedSlots,
            int[] slotsCounts,
            String[] itemIds
    );

    int[] nativeExportPendingTicks(long handle);

    String[] nativeFetchPaletteSince(long handle, int fromIndex);

    String[] nativeFetchItemPaletteSince(long handle, int fromIndex);

    String nativeGetRefusal(long handle);

    void nativeUseBlock(long handle, int lx, int ly, int lz);

    void nativeSetBlock(long handle, int lx, int ly, int lz, String descriptor);

    void nativeSetBlocksBatch(long handle, int[] coords, String[] descriptors);

    void nativeSetPlayer(
            long handle,
            int u0, int u1, int u2, int u3,
            double x, double y, double z,
            float yaw, float pitch
    );

    void nativeSetPlayerLook(
            long handle,
            int u0, int u1, int u2, int u3,
            float yaw, float pitch
    );

    void nativeSetJitEnabled(long handle, boolean enabled);

    void nativeSetFastWire(long handle, boolean enabled);

    void nativeSetAutocompile(long handle, boolean enabled);

    long nativeSaveCheckpoint(long handle);

    long nativeRestoreCheckpoint(long handle);

    int nativeAddProbe(long handle, int lx, int ly, int lz);

    boolean nativeRemoveProbe(long handle, int channelId);

    void nativeClearProbes(long handle);

    void nativeSetProbeTrigger(long handle, int channelId, boolean singleShot);

    void nativeRearmProbeTrigger(long handle);

    int[] nativeFetchProbes(long handle);

    void nativeSetProbeTriggerEx(
            long handle, int channelId, int mode, int threshold, boolean singleShot);

    String nativeExportProbesVcd(long handle, String regionName, String[] labels);

    void nativeSetRngSeed(long handle, long seed);

    long nativeExportFuzzSnapshot(long handle);

    void nativeFreeFuzzSnapshot(long snapHandle);

    String nativeRunFuzzSnapshot(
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

    long nativeExportEvolveSnapshot(long handle);

    void nativeFreeEvolveSnapshot(long snapHandle);

    String nativeRunEvolveSnapshot(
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

    int nativeApplyBlocksBatch(long handle, int[] coords, String[] descriptors);

    void nativeSetPulseStretch(long handle, boolean enabled);

    String[] nativeDrainExitedItems(long handle);

    String[] nativeExportAllItems(long handle);

    String[] nativeDrainExitedMinecarts(long handle);

    String[] nativeDrainExitedArrows(long handle);

    void nativeSetHistoryRecording(long handle, boolean enabled, int capacity);

    void nativeClearHistory(long handle);

    long[] nativeGetHistoryInfo(long handle);

    long nativeScrubHistory(long handle, long target, boolean relative);

    void nativeSetActivityTracking(long handle, boolean enabled);

    int[] nativeFetchActivityVoxels(long handle, int mode, int maxVoxels);

    boolean nativeSetSimBounds(
            long handle,
            int minLx, int minLy, int minLz,
            int maxLx, int maxLy, int maxLz
    );

    void nativeIngestHostBlockQuiet(long handle, int lx, int ly, int lz, String descriptor);

    int[] nativeGetActivityBounds(long handle);

    boolean nativeIsBoxEmpty(
            long handle,
            int minLx, int minLy, int minLz,
            int maxLx, int maxLy, int maxLz
    );
}
