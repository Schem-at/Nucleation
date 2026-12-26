package io.schemat.nucleation.tick;

import org.bukkit.Location;
import org.bukkit.block.Block;

/** Immutable inclusive 3D integer bounding box. */
public record IntBox(int minX, int minY, int minZ, int maxX, int maxY, int maxZ) {
    public static IntBox fromCorners(int x1, int y1, int z1, int x2, int y2, int z2) {
        return new IntBox(
                Math.min(x1, x2), Math.min(y1, y2), Math.min(z1, z2),
                Math.max(x1, x2), Math.max(y1, y2), Math.max(z1, z2)
        );
    }

    public int spanX() { return maxX - minX + 1; }
    public int spanY() { return maxY - minY + 1; }
    public int spanZ() { return maxZ - minZ + 1; }

    /** Number of blocks, or {@link Long#MAX_VALUE} for boxes too large to count. */
    public long volume() {
        long x = (long) maxX - minX + 1;
        long y = (long) maxY - minY + 1;
        long z = (long) maxZ - minZ + 1;
        try {
            return Math.multiplyExact(Math.multiplyExact(x, y), z);
        } catch (ArithmeticException e) {
            return Long.MAX_VALUE;
        }
    }

    public boolean contains(int x, int y, int z) {
        return x >= minX && x <= maxX && y >= minY && y <= maxY && z >= minZ && z <= maxZ;
    }

    public boolean contains(Block b) {
        return contains(b.getX(), b.getY(), b.getZ());
    }

    public boolean contains(Location loc) {
        return contains(loc.getBlockX(), loc.getBlockY(), loc.getBlockZ());
    }

    public IntBox inflatedBy(int d) {
        return new IntBox(minX - d, minY - d, minZ - d, maxX + d, maxY + d, maxZ + d);
    }

    public boolean intersects(IntBox o) {
        return maxX >= o.minX && minX <= o.maxX
                && maxY >= o.minY && minY <= o.maxY
                && maxZ >= o.minZ && minZ <= o.maxZ;
    }
}
