package io.schemat.nucleation.tick;

import java.nio.ByteBuffer;

/** Zero-overhead in-process JNI implementation of {@link RegionBackend}. */
public final class LocalJniBackend implements RegionBackend {
    public static final LocalJniBackend INSTANCE = new LocalJniBackend();

    private LocalJniBackend() {}

    @Override
    public boolean isRemote() {
        return false;
    }

    @Override
    public String describe() {
        return "local";
    }

    @Override
    public long nativeCreate(
            int[] originSizeDv, String[] palette, int[] blocks, int[] blockEntities,
            int[] comparators, int[] containerHeaders, String[] containerNames,
            int[] containerSlots, String[] itemNames, int[] pendingTicks) {
        NativeTickBridge.ensureLoaded();
        return NativeTickBridge.nativeCreate(
                originSizeDv, palette, blocks, blockEntities, comparators,
                containerHeaders, containerNames, containerSlots, itemNames, pendingTicks);
    }

    @Override
    public long[] nativeCreateFromSnbt(String snbt, int ox, int oy, int oz) {
        NativeTickBridge.ensureLoaded();
        return NativeTickBridge.nativeCreateFromSnbt(snbt, ox, oy, oz);
    }

    @Override
    public String[] nativeFetchEntitySpecs(long handle) {
        return NativeTickBridge.nativeFetchEntitySpecs(handle);
    }

    @Override
    public int nativeAddConfinedMob(long handle, String kind, double x, double y, double z, int eggLayTime) {
        return NativeTickBridge.nativeAddConfinedMob(handle, kind, x, y, z, eggLayTime);
    }

    @Override
    public void nativeDestroy(long handle) {
        NativeTickBridge.nativeDestroy(handle);
    }

    @Override
    public int nativeStepIntoBuffer(
            long handle, long ticks, boolean stopOnQuiescent,
            boolean drainDeltas, boolean forceFullSync, ByteBuffer outDirectBuffer) {
        return NativeTickBridge.nativeStepIntoBuffer(
                handle, ticks, stopOnQuiescent, drainDeltas, forceFullSync, outDirectBuffer);
    }

    @Override
    public void nativeSetVisualSkipMask(long handle, int mask) {
        NativeTickBridge.nativeSetVisualSkipMask(handle, mask);
    }

    @Override
    public long[] nativeStep(long handle, long ticks, boolean stopOnQuiescent) {
        return NativeTickBridge.nativeStep(handle, ticks, stopOnQuiescent);
    }

    @Override
    public void nativeAddArrow(
            long handle, double x, double y, double z, double vx, double vy, double vz,
            boolean hasOwner, int u0, int u1, int u2, int u3, boolean inGround,
            String inBlockState, int life, int pickup, double damage, boolean leftOwner) {
        NativeTickBridge.nativeAddArrow(
                handle, x, y, z, vx, vy, vz, hasOwner, u0, u1, u2, u3,
                inGround, inBlockState, life, pickup, damage, leftOwner);
    }

    @Override
    public void nativeAddBody(
            long handle, String kind, double x, double y, double z,
            double vx, double vy, double vz, boolean leashed) {
        NativeTickBridge.nativeAddBody(handle, kind, x, y, z, vx, vy, vz, leashed);
    }

    @Override
    public int nativeAddTrackedBody(
            long handle, String kind, double x, double y, double z,
            double vx, double vy, double vz, boolean leashed) {
        return NativeTickBridge.nativeAddTrackedBody(handle, kind, x, y, z, vx, vy, vz, leashed);
    }

    @Override
    public int nativeAddMinecart(
            long handle, String kind, double x, double y, double z,
            double vx, double vy, double vz, double yaw, boolean noGravity, boolean onGround,
            int fuel, double pushX, double pushZ, int[] slotsCounts, String[] itemIds, String[] passengerKinds) {
        return NativeTickBridge.nativeAddMinecart(
                handle, kind, x, y, z, vx, vy, vz, yaw, noGravity, onGround,
                fuel, pushX, pushZ, slotsCounts, itemIds, passengerKinds);
    }

    @Override
    public double[] nativeFetchEntities(long handle) {
        return NativeTickBridge.nativeFetchEntities(handle);
    }

    @Override
    public int[] nativeFetchMovingBlocks(long handle) {
        return NativeTickBridge.nativeFetchMovingBlocks(handle);
    }

    @Override
    public void nativeSetRecordBlockEvents(long handle, boolean enabled) {
        NativeTickBridge.nativeSetRecordBlockEvents(handle, enabled);
    }

    @Override
    public int[] nativeDrainBlockEvents(long handle) {
        return NativeTickBridge.nativeDrainBlockEvents(handle);
    }

    @Override
    public void nativeAddBodyWithPassengers(
            long handle, String kind, double x, double y, double z,
            double vx, double vy, double vz, boolean leashed, String[] passengerKinds) {
        NativeTickBridge.nativeAddBodyWithPassengers(handle, kind, x, y, z, vx, vy, vz, leashed, passengerKinds);
    }

    @Override
    public void nativeAddWindCharge(
            long handle, String kind, double x, double y, double z,
            double vx, double vy, double vz, double accel,
            boolean hasOwner, int u0, int u1, int u2, int u3) {
        NativeTickBridge.nativeAddWindCharge(handle, kind, x, y, z, vx, vy, vz, accel, hasOwner, u0, u1, u2, u3);
    }

    @Override
    public void nativeAddItem(
            long handle, String itemId, int count, double x, double y, double z,
            double vx, double vy, double vz, int pickupDelay, int age, boolean onGround) {
        NativeTickBridge.nativeAddItem(handle, itemId, count, x, y, z, vx, vy, vz, pickupDelay, age, onGround);
    }

    @Override
    public void nativeSyncContainer(
            long handle, int lx, int ly, int lz, String blockName,
            int blockedSlots, int[] slotsCounts, String[] itemIds) {
        NativeTickBridge.nativeSyncContainer(handle, lx, ly, lz, blockName, blockedSlots, slotsCounts, itemIds);
    }

    @Override
    public int[] nativeExportPendingTicks(long handle) {
        return NativeTickBridge.nativeExportPendingTicks(handle);
    }

    @Override
    public String[] nativeFetchPaletteSince(long handle, int fromIndex) {
        return NativeTickBridge.nativeFetchPaletteSince(handle, fromIndex);
    }

    @Override
    public String[] nativeFetchItemPaletteSince(long handle, int fromIndex) {
        return NativeTickBridge.nativeFetchItemPaletteSince(handle, fromIndex);
    }

    @Override
    public String nativeGetRefusal(long handle) {
        return NativeTickBridge.nativeGetRefusal(handle);
    }

    @Override
    public void nativeUseBlock(long handle, int lx, int ly, int lz) {
        NativeTickBridge.nativeUseBlock(handle, lx, ly, lz);
    }

    @Override
    public void nativeSetBlock(long handle, int lx, int ly, int lz, String descriptor) {
        NativeTickBridge.nativeSetBlock(handle, lx, ly, lz, descriptor);
    }

    @Override
    public void nativeSetBlocksBatch(long handle, int[] coords, String[] descriptors) {
        NativeTickBridge.nativeSetBlocksBatch(handle, coords, descriptors);
    }

    @Override
    public void nativeSetPlayer(
            long handle, int u0, int u1, int u2, int u3,
            double x, double y, double z, float yaw, float pitch) {
        NativeTickBridge.nativeSetPlayer(handle, u0, u1, u2, u3, x, y, z, yaw, pitch);
    }

    @Override
    public void nativeSetPlayerLook(long handle, int u0, int u1, int u2, int u3, float yaw, float pitch) {
        NativeTickBridge.nativeSetPlayerLook(handle, u0, u1, u2, u3, yaw, pitch);
    }

    @Override
    public void nativeSetJitEnabled(long handle, boolean enabled) {
        NativeTickBridge.nativeSetJitEnabled(handle, enabled);
    }

    @Override
    public void nativeSetFastWire(long handle, boolean enabled) {
        NativeTickBridge.nativeSetFastWire(handle, enabled);
    }

    @Override
    public void nativeSetAutocompile(long handle, boolean enabled) {
        NativeTickBridge.nativeSetAutocompile(handle, enabled);
    }

    @Override
    public long nativeSaveCheckpoint(long handle) {
        return NativeTickBridge.nativeSaveCheckpoint(handle);
    }

    @Override
    public long nativeRestoreCheckpoint(long handle) {
        return NativeTickBridge.nativeRestoreCheckpoint(handle);
    }

    @Override
    public int nativeAddProbe(long handle, int lx, int ly, int lz) {
        return NativeTickBridge.nativeAddProbe(handle, lx, ly, lz);
    }

    @Override
    public boolean nativeRemoveProbe(long handle, int channelId) {
        return NativeTickBridge.nativeRemoveProbe(handle, channelId);
    }

    @Override
    public void nativeClearProbes(long handle) {
        NativeTickBridge.nativeClearProbes(handle);
    }

    @Override
    public void nativeSetProbeTrigger(long handle, int channelId, boolean singleShot) {
        NativeTickBridge.nativeSetProbeTrigger(handle, channelId, singleShot);
    }

    @Override
    public void nativeRearmProbeTrigger(long handle) {
        NativeTickBridge.nativeRearmProbeTrigger(handle);
    }

    @Override
    public int[] nativeFetchProbes(long handle) {
        return NativeTickBridge.nativeFetchProbes(handle);
    }

    @Override
    public void nativeSetProbeTriggerEx(
            long handle, int channelId, int mode, int threshold, boolean singleShot) {
        NativeTickBridge.nativeSetProbeTriggerEx(handle, channelId, mode, threshold, singleShot);
    }

    @Override
    public String nativeExportProbesVcd(long handle, String regionName, String[] labels) {
        return NativeTickBridge.nativeExportProbesVcd(handle, regionName, labels);
    }

    @Override
    public void nativeSetRngSeed(long handle, long seed) {
        NativeTickBridge.nativeSetRngSeed(handle, seed);
    }

    @Override
    public long nativeExportFuzzSnapshot(long handle) {
        return NativeTickBridge.nativeExportFuzzSnapshot(handle);
    }

    @Override
    public void nativeFreeFuzzSnapshot(long snapHandle) {
        NativeTickBridge.nativeFreeFuzzSnapshot(snapHandle);
    }

    @Override
    public String nativeRunFuzzSnapshot(
            long snapHandle, String preset, int seeds, long seedStart,
            int oxSpan, int oySpan, int ozSpan, int[] spamDelays,
            boolean hasInput, int inX, int inY, int inZ,
            int uses, long dwell, long ticks, boolean stopFirst) {
        return NativeTickBridge.nativeRunFuzzSnapshot(
                snapHandle, preset, seeds, seedStart, oxSpan, oySpan, ozSpan, spamDelays,
                hasInput, inX, inY, inZ, uses, dwell, ticks, stopFirst);
    }

    @Override
    public long nativeExportEvolveSnapshot(long handle) {
        return NativeTickBridge.nativeExportEvolveSnapshot(handle);
    }

    @Override
    public void nativeFreeEvolveSnapshot(long snapHandle) {
        NativeTickBridge.nativeFreeEvolveSnapshot(snapHandle);
    }

    @Override
    public String nativeRunEvolveSnapshot(
            long snapHandle, String preset, int generations, int population,
            long seed, boolean hasInput, int inX, int inY, int inZ) {
        return NativeTickBridge.nativeRunEvolveSnapshot(
                snapHandle, preset, generations, population, seed, hasInput, inX, inY, inZ);
    }

    @Override
    public int nativeApplyBlocksBatch(long handle, int[] coords, String[] descriptors) {
        return NativeTickBridge.nativeApplyBlocksBatch(handle, coords, descriptors);
    }

    @Override
    public void nativeSetPulseStretch(long handle, boolean enabled) {
        NativeTickBridge.nativeSetPulseStretch(handle, enabled);
    }

    @Override
    public String[] nativeDrainExitedItems(long handle) {
        return NativeTickBridge.nativeDrainExitedItems(handle);
    }

    @Override
    public String[] nativeExportAllItems(long handle) {
        return NativeTickBridge.nativeExportAllItems(handle);
    }

    @Override
    public String[] nativeDrainExitedMinecarts(long handle) {
        return NativeTickBridge.nativeDrainExitedMinecarts(handle);
    }

    @Override
    public String[] nativeDrainExitedArrows(long handle) {
        return NativeTickBridge.nativeDrainExitedArrows(handle);
    }

    @Override
    public void nativeSetHistoryRecording(long handle, boolean enabled, int capacity) {
        NativeTickBridge.nativeSetHistoryRecording(handle, enabled, capacity);
    }

    @Override
    public void nativeClearHistory(long handle) {
        NativeTickBridge.nativeClearHistory(handle);
    }

    @Override
    public long[] nativeGetHistoryInfo(long handle) {
        return NativeTickBridge.nativeGetHistoryInfo(handle);
    }

    @Override
    public long nativeScrubHistory(long handle, long target, boolean relative) {
        return NativeTickBridge.nativeScrubHistory(handle, target, relative);
    }

    @Override
    public void nativeSetActivityTracking(long handle, boolean enabled) {
        NativeTickBridge.nativeSetActivityTracking(handle, enabled);
    }

    @Override
    public int[] nativeFetchActivityVoxels(long handle, int mode, int maxVoxels) {
        return NativeTickBridge.nativeFetchActivityVoxels(handle, mode, maxVoxels);
    }

    @Override
    public boolean nativeSetSimBounds(
            long handle, int minLx, int minLy, int minLz, int maxLx, int maxLy, int maxLz) {
        return NativeTickBridge.nativeSetSimBounds(handle, minLx, minLy, minLz, maxLx, maxLy, maxLz);
    }

    @Override
    public void nativeIngestHostBlockQuiet(long handle, int lx, int ly, int lz, String descriptor) {
        NativeTickBridge.nativeIngestHostBlockQuiet(handle, lx, ly, lz, descriptor);
    }

    @Override
    public int[] nativeGetActivityBounds(long handle) {
        return NativeTickBridge.nativeGetActivityBounds(handle);
    }

    @Override
    public boolean nativeIsBoxEmpty(
            long handle, int minLx, int minLy, int minLz, int maxLx, int maxLy, int maxLz) {
        return NativeTickBridge.nativeIsBoxEmpty(handle, minLx, minLy, minLz, maxLx, maxLy, maxLz);
    }
}
