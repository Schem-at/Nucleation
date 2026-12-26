package io.schemat.nucleation.tick;

/** What the native engine can simulate. */
public final class EntityLimits {
    /**
     * Blocks per tick. The engine walks a projectile's path block by block, so an extreme
     * speed set by another plugin would freeze the server.
     */
    public static final double MAX_SPEED = 1_000_000;

    private EntityLimits() {}

    /** Throws {@link IllegalArgumentException} if an entity moves too fast, or not by a number. */
    public static void requireSpeed(double vx, double vy, double vz) {
        // Written so that NaN fails.
        if (!(Math.abs(vx) <= MAX_SPEED && Math.abs(vy) <= MAX_SPEED && Math.abs(vz) <= MAX_SPEED)) {
            throw new IllegalArgumentException(
                    "its speed of [" + vx + ", " + vy + ", " + vz + "] blocks per tick cannot be simulated");
        }
    }
}
