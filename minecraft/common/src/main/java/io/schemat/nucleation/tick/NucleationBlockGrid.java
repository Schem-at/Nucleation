package io.schemat.nucleation.tick;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Objects;

/**
 * Compact little-endian binary wire representation ({@code NBG1}) for transferring
 * block grids across JNI at high throughput without per-block JSON or String allocations.
 *
 * <p>Layout (all multi-byte integers little-endian):
 * <ul>
 *   <li>4 bytes magic: {@code "NBG1"}</li>
 *   <li>{@code originX, originY, originZ}: 3 x {@code i32}</li>
 *   <li>{@code sizeX, sizeY, sizeZ}: 3 x {@code i32}</li>
 *   <li>{@code paletteLen}: {@code u32}, followed by {@code paletteLen} entries of
 *       ({@code u16} byte length + UTF-8 blockstate string)</li>
 *   <li>{@code blockCount}: {@code u32}, followed by {@code blockCount} blocks of
 *       ({@code dx: i32, dy: i32, dz: i32, palIdx: u32}) = 16 bytes/block</li>
 *   <li>{@code metaJsonLen}: {@code u32} + UTF-8 JSON metadata string</li>
 * </ul>
 */
public final class NucleationBlockGrid {
    public static final byte[] MAGIC = new byte[]{'N', 'B', 'G', '1'};
    private static final int HEADER_BYTES = 4 + 6 * 4 + 4;

    private final int originX;
    private final int originY;
    private final int originZ;
    private final int sizeX;
    private final int sizeY;
    private final int sizeZ;
    private final String[] palette;
    private final int[] blocks;
    private final String metaJson;

    public NucleationBlockGrid(
            int originX,
            int originY,
            int originZ,
            int sizeX,
            int sizeY,
            int sizeZ,
            String[] palette,
            int[] blocks,
            String metaJson
    ) {
        Objects.requireNonNull(palette, "palette");
        Objects.requireNonNull(blocks, "blocks");
        if (blocks.length % 4 != 0) {
            throw new IllegalArgumentException("blocks array length must be a multiple of 4, got " + blocks.length);
        }
        String[] palCopy = palette.clone();
        for (int i = 0; i < palCopy.length; i++) {
            if (palCopy[i] == null) {
                throw new IllegalArgumentException("palette entry " + i + " is null");
            }
        }
        int[] blkCopy = blocks.clone();
        for (int i = 3; i < blkCopy.length; i += 4) {
            int palIdx = blkCopy[i];
            if (palIdx < 0 || palIdx >= palCopy.length) {
                throw new IllegalArgumentException(
                        "block palette index " + palIdx + " out of bounds for palette length " + palCopy.length
                );
            }
        }
        this.originX = originX;
        this.originY = originY;
        this.originZ = originZ;
        this.sizeX = sizeX;
        this.sizeY = sizeY;
        this.sizeZ = sizeZ;
        this.palette = palCopy;
        this.blocks = blkCopy;
        this.metaJson = metaJson == null || metaJson.isEmpty() ? "{}" : metaJson;
    }

    public static NucleationBlockGrid fromBlocks(
            int ox,
            int oy,
            int oz,
            int sx,
            int sy,
            int sz,
            String[] palette,
            int[] blocks,
            String metaJson
    ) {
        return new NucleationBlockGrid(ox, oy, oz, sx, sy, sz, palette, blocks, metaJson);
    }

    public int originX() {
        return originX;
    }

    public int originY() {
        return originY;
    }

    public int originZ() {
        return originZ;
    }

    public int sizeX() {
        return sizeX;
    }

    public int sizeY() {
        return sizeY;
    }

    public int sizeZ() {
        return sizeZ;
    }

    public String[] palette() {
        return palette.clone();
    }

    public int paletteSize() {
        return palette.length;
    }

    public String paletteEntry(int index) {
        return palette[index];
    }

    public int[] blocks() {
        return blocks.clone();
    }

    public int blockCount() {
        return blocks.length / 4;
    }

    public int dxAt(int i) {
        return blocks[i * 4];
    }

    public int dyAt(int i) {
        return blocks[i * 4 + 1];
    }

    public int dzAt(int i) {
        return blocks[i * 4 + 2];
    }

    public int worldXAt(int i) {
        return originX + blocks[i * 4];
    }

    public int worldYAt(int i) {
        return originY + blocks[i * 4 + 1];
    }

    public int worldZAt(int i) {
        return originZ + blocks[i * 4 + 2];
    }

    public int paletteIndexAt(int i) {
        return blocks[i * 4 + 3];
    }

    public String blockStateAtIndex(int i) {
        return palette[blocks[i * 4 + 3]];
    }

    public String metaJson() {
        return metaJson;
    }

    public byte[] encode() {
        byte[][] palBytes = new byte[palette.length][];
        long palTotal = 0;
        for (int i = 0; i < palette.length; i++) {
            byte[] encoded = palette[i].getBytes(StandardCharsets.UTF_8);
            if (encoded.length > 0xFFFF) {
                throw new IllegalArgumentException("NBG1 palette entry exceeds 65535 bytes: " + encoded.length);
            }
            palBytes[i] = encoded;
            palTotal += 2L + encoded.length;
        }
        byte[] metaBytes = metaJson.getBytes(StandardCharsets.UTF_8);
        long totalLong = HEADER_BYTES + palTotal + 4L + (long) blocks.length * 4L + 4L + metaBytes.length;
        if (totalLong > Integer.MAX_VALUE) {
            throw new IllegalArgumentException("NBG1 payload exceeds maximum byte array size");
        }

        byte[] out = new byte[(int) totalLong];
        ByteBuffer buf = ByteBuffer.wrap(out).order(ByteOrder.LITTLE_ENDIAN);
        buf.put(MAGIC);
        buf.putInt(originX);
        buf.putInt(originY);
        buf.putInt(originZ);
        buf.putInt(sizeX);
        buf.putInt(sizeY);
        buf.putInt(sizeZ);
        buf.putInt(palette.length);
        for (byte[] entry : palBytes) {
            buf.putShort((short) entry.length);
            buf.put(entry);
        }
        buf.putInt(blocks.length / 4);
        for (int v : blocks) {
            buf.putInt(v);
        }
        buf.putInt(metaBytes.length);
        buf.put(metaBytes);
        return out;
    }

    public static NucleationBlockGrid decode(byte[] data) {
        Objects.requireNonNull(data, "data");
        if (data.length < HEADER_BYTES) {
            throw new IllegalArgumentException("NBG1 payload too short: " + data.length + " bytes");
        }
        if (data[0] != MAGIC[0] || data[1] != MAGIC[1] || data[2] != MAGIC[2] || data[3] != MAGIC[3]) {
            throw new IllegalArgumentException("Invalid NBG1 magic header");
        }
        ByteBuffer buf = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN);
        buf.position(4);
        int ox = buf.getInt();
        int oy = buf.getInt();
        int oz = buf.getInt();
        int sx = buf.getInt();
        int sy = buf.getInt();
        int sz = buf.getInt();

        long palLenUnsigned = Integer.toUnsignedLong(buf.getInt());
        if (palLenUnsigned * 2 > buf.remaining()) { // an entry takes at least its length field
            throw new IllegalArgumentException("NBG1 palette length too large: " + palLenUnsigned);
        }
        int palLen = (int) palLenUnsigned;
        String[] palette = new String[palLen];
        for (int i = 0; i < palLen; i++) {
            if (buf.remaining() < 2) {
                throw new IllegalArgumentException("NBG1 truncated while reading palette length at " + i);
            }
            int entryLen = Short.toUnsignedInt(buf.getShort());
            if (buf.remaining() < entryLen) {
                throw new IllegalArgumentException("NBG1 truncated while reading palette entry at " + i);
            }
            int pos = buf.position();
            palette[i] = new String(data, pos, entryLen, StandardCharsets.UTF_8);
            buf.position(pos + entryLen);
        }

        if (buf.remaining() < 4) {
            throw new IllegalArgumentException("NBG1 truncated while reading blockCount");
        }
        long blockCountUnsigned = Integer.toUnsignedLong(buf.getInt());
        long blockBytes = blockCountUnsigned * 16L;
        if (blockCountUnsigned > Integer.MAX_VALUE / 4L || blockBytes > buf.remaining()) {
            throw new IllegalArgumentException("NBG1 invalid blockCount: " + blockCountUnsigned);
        }
        int blockCount = (int) blockCountUnsigned;
        int[] blocks = new int[blockCount * 4];
        for (int i = 0; i < blocks.length; i += 4) {
            blocks[i] = buf.getInt();
            blocks[i + 1] = buf.getInt();
            blocks[i + 2] = buf.getInt();
            int palIdx = buf.getInt();
            if (palIdx < 0 || palIdx >= palLen) {
                throw new IllegalArgumentException("NBG1 palette index out of range: " + palIdx);
            }
            blocks[i + 3] = palIdx;
        }

        if (buf.remaining() < 4) {
            throw new IllegalArgumentException("NBG1 truncated while reading metaJsonLen");
        }
        long metaLenUnsigned = Integer.toUnsignedLong(buf.getInt());
        if (metaLenUnsigned > buf.remaining()) {
            throw new IllegalArgumentException("NBG1 truncated inside metaJson: " + metaLenUnsigned);
        }
        int metaLen = (int) metaLenUnsigned;
        String metaJson = new String(data, buf.position(), metaLen, StandardCharsets.UTF_8);
        return new NucleationBlockGrid(ox, oy, oz, sx, sy, sz, palette, blocks, metaJson);
    }

    @Override
    public boolean equals(Object o) {
        if (this == o) return true;
        if (!(o instanceof NucleationBlockGrid that)) return false;
        return originX == that.originX
                && originY == that.originY
                && originZ == that.originZ
                && sizeX == that.sizeX
                && sizeY == that.sizeY
                && sizeZ == that.sizeZ
                && Arrays.equals(palette, that.palette)
                && Arrays.equals(blocks, that.blocks)
                && metaJson.equals(that.metaJson);
    }

    @Override
    public int hashCode() {
        int result = Objects.hash(originX, originY, originZ, sizeX, sizeY, sizeZ, metaJson);
        result = 31 * result + Arrays.hashCode(palette);
        result = 31 * result + Arrays.hashCode(blocks);
        return result;
    }

    @Override
    public String toString() {
        return "NucleationBlockGrid{origin=(" + originX + "," + originY + "," + originZ
                + "), size=(" + sizeX + "," + sizeY + "," + sizeZ
                + "), palette=" + palette.length
                + ", blocks=" + blockCount() + "}";
    }
}
