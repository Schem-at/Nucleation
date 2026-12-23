package io.schemat.nucleation.client;

import net.minecraft.core.BlockPos;
import net.minecraft.util.Util;

/**
 * Independent local tick clock for one Nucleation region on the client.
 *
 * <p>Mirrors G4mespeed's {@code GSServerTickTimer} phase-locking math so each
 * slow-mo / normal / paused region renders silky-smooth 60–240 FPS piston &amp;
 * entity animations while leaving the global Minecraft/G4mespeed clock at pure
 * 20 TPS for everything outside the region.
 */
public final class ClientRegionClock {
    private static final float SYNC_AGGRESSION = 0.05f;
    private static final float MIN_SYNC_DELAY_MS = 10.0f;
    private static final float EXTRA_SYNC_DELAY_MS = 5.0f;
    private static final float SYNC_DELAY_EASING = 0.25f;

    private final int id;
    private String name;
    private int minX, minY, minZ;
    private int maxX, maxY, maxZ;
    private float targetTps;
    private boolean paused;
    private boolean activeWarp;

    // Local DeltaTracker state
    private long lastMs;
    private float partialTick;
    private int ticksDue;
    private int pendingStepTicks;

    // Server beat phase-lock state (mirrors GSServerTickTimer)
    private boolean beatReceived;
    private long beatPrevMs;
    private float serverPhase;
    private int ticksSinceBeat;
    private float syncDelayMs = MIN_SYNC_DELAY_MS;

    public ClientRegionClock(NucleationClientMod.RegionEntry entry) {
        this.id = entry.id();
        long now = Util.getMillis();
        this.lastMs = now;
        this.beatPrevMs = now;
        updateFromEntry(entry);
    }

    public void updateFromEntry(NucleationClientMod.RegionEntry entry) {
        this.name = entry.name();
        this.minX = entry.minX();
        this.minY = entry.minY();
        this.minZ = entry.minZ();
        this.maxX = entry.maxX();
        this.maxY = entry.maxY();
        this.maxZ = entry.maxZ();
        boolean wasPaused = this.paused;
        float prevTps = this.targetTps;
        this.targetTps = Math.max(0.05f, entry.targetTps());
        this.paused = entry.paused();
        this.activeWarp = entry.activeWarp();
        if (wasPaused != this.paused || Math.abs(prevTps - this.targetTps) > 0.05f) {
            this.lastMs = Util.getMillis();
            this.beatPrevMs = this.lastMs;
            this.beatReceived = false;
            this.ticksDue = 0;
            if (!this.paused) {
                this.pendingStepTicks = 0;
            }
        }
    }

    public int getId() {
        return id;
    }

    public String getName() {
        return name;
    }

    public float getTargetTps() {
        return targetTps;
    }

    public boolean isPaused() {
        return paused;
    }

    public boolean isActiveWarp() {
        return activeWarp;
    }

    /**
     * Returns {@code true} when this region's tick rate differs from vanilla
     * 20 TPS (or is paused) and is in smooth real-time range ({@code <= 40 TPS}).
     * Regions running at normal 20 TPS or high-speed warp pass straight through
     * to the untouched global 20 TPS client clock with zero overhead.
     */
    public boolean controlsVisualTiming() {
        if (activeWarp) {
            return false;
        }
        return paused || (targetTps <= 40.0f && Math.abs(targetTps - 20.0f) > 0.05f);
    }

    public boolean containsBlock(BlockPos pos) {
        int x = pos.getX();
        int y = pos.getY();
        int z = pos.getZ();
        return x >= minX && x <= maxX
                && y >= minY && y <= maxY
                && z >= minZ && z <= maxZ;
    }

    public boolean containsPoint(double x, double y, double z) {
        return x >= minX && x < (maxX + 1)
                && y >= minY && y < (maxY + 1)
                && z >= minZ && z < (maxZ + 1);
    }

    public float getPartialTick() {
        return partialTick;
    }

    public int consumeTicksDue() {
        int n = ticksDue;
        ticksDue = 0;
        return n;
    }

    public void onServerBeat(int ticksAdvanced, boolean steppedWhilePaused) {
        long now = Util.getMillis();
        if (steppedWhilePaused) {
            this.pendingStepTicks = Math.min(20, this.pendingStepTicks + Math.max(1, ticksAdvanced));
            this.partialTick = 0.0f;
            return;
        }
        this.beatReceived = true;
        this.beatPrevMs = now;
        this.serverPhase = 0.0f;
        this.ticksSinceBeat = 0;
    }

    public void update(long nowMs) {
        long dtMs = Math.max(0L, Math.min(250L, nowMs - lastMs));
        lastMs = nowMs;

        if (!controlsVisualTiming()) {
            ticksDue = 0;
            return;
        }

        if (paused) {
            if (pendingStepTicks > 0) {
                ticksDue = pendingStepTicks;
                pendingStepTicks = 0;
            } else {
                ticksDue = 0;
            }
            return;
        }

        float msPerTick = 1000.0f / Math.max(0.05f, targetTps);
        float deltaTicks = dtMs / msPerTick;

        partialTick += deltaTicks;
        int count = (int) partialTick;
        partialTick -= count;
        if (count > 4) {
            count = 4;
        }

        // Smooth phase-locking to server region_beat pulses (matches G4mespeed GSServerTickTimer).
        if (beatReceived) {
            long beatDt = Math.max(0L, Math.min(250L, nowMs - beatPrevMs));
            beatPrevMs = nowMs;
            float beatDelta = beatDt / msPerTick;
            serverPhase += beatDelta;
            int sTicks = (int) serverPhase;
            serverPhase -= sTicks;
            ticksSinceBeat += sTicks;
            if (ticksSinceBeat >= 4) {
                beatReceived = false;
            } else {
                float targetDelay = Math.max(MIN_SYNC_DELAY_MS, beatDt + EXTRA_SYNC_DELAY_MS);
                syncDelayMs += (targetDelay - syncDelayMs) * SYNC_DELAY_EASING;

                float desiredPhase = (serverPhase + syncDelayMs / msPerTick) % 1.0f;
                if (desiredPhase < 0.0f) {
                    desiredPhase += 1.0f;
                }
                float diff = desiredPhase - partialTick;
                if (diff < -0.5f) {
                    diff += 1.0f;
                } else if (diff > 0.5f) {
                    diff -= 1.0f;
                }
                partialTick += diff * SYNC_AGGRESSION;
                if (partialTick < 0.0f) {
                    if (count > 0) {
                        count--;
                        partialTick += 1.0f;
                    } else {
                        partialTick = 0.0f;
                    }
                } else if (partialTick >= 1.0f) {
                    count++;
                    partialTick -= 1.0f;
                }
            }
        }

        ticksDue = count;
    }
}
