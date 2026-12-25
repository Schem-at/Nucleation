package io.schemat.nucleation.tick;

/**
 * Shared JNI bridge exposing all 6 pillars of the Rust {@code nucleation} core library
 * to both Fabric and Spigot/Paper servers.
 *
 * <p>The native library ({@code libmc_tick_jni}) is loaded by the platform's
 * {@code NativeTickBridge}. Call {@link #isAvailable()} before invoking native methods
 * to degrade gracefully when the native library is absent.
 */
public final class NucleationCoreBridge {
    private NucleationCoreBridge() {
    }

    /** Returns {@code true} when {@code libmc_tick_jni} is loaded with core symbols available. */
    public static boolean isAvailable() {
        try {
            return nativePing() == 1;
        } catch (UnsatisfiedLinkError ignored) {
            return false;
        }
    }

    // ------------------------------------------------------------------------
    // 0. Ping / capabilities
    // ------------------------------------------------------------------------
    public static native int nativePing();

    // ------------------------------------------------------------------------
    // 1. Universal schematic I/O & normalization
    // ------------------------------------------------------------------------
    public static native byte[] nativeLoadSchematic(String path);

    public static native byte[] nativeLoadSchematicBytes(byte[] rawBytes, String filename);

    public static native String nativeSaveSchematic(byte[] gridBytes, String path, String format);

    public static native byte[] nativeExportSchematicBytes(byte[] gridBytes, String format);

    public static native byte[] nativeNormalizeGrid(byte[] gridBytes, String preset);

    // ------------------------------------------------------------------------
    // 2. SDF, math fields, curves & procedural shapes
    // ------------------------------------------------------------------------
    public static native byte[] nativeGenerateSdf(String expr, int[] boundsMinMax, String materialJson);

    public static native byte[] nativeGenerateShape(String specJson);

    // ------------------------------------------------------------------------
    // 3. 3D mesh voxelizer & GLB/USDZ export
    // ------------------------------------------------------------------------
    public static native byte[] nativeVoxelizeMesh(
            String path, float size, String palette, String solidOverride, float shell);

    public static native byte[] nativeVoxelizeMeshBytes(
            byte[] meshBytes, String ext, float size, String palette, String solidOverride, float shell);

    public static native byte[] nativeExportMeshBytes(byte[] gridBytes, String format, String optsJson);

    // ------------------------------------------------------------------------
    // 4. Blockpedia, OKLab palettes, gradients & selection recoloring
    // ------------------------------------------------------------------------
    public static native String nativeBlockInfo(String blockId);

    public static native String nativePaletteGradient(
            String fromSpec, String toSpec, int steps, String paletteName, boolean distinctRamp);

    public static native byte[] nativeRecolorGrid(byte[] gridBytes, String targetPalette, String mode);

    // ------------------------------------------------------------------------
    // 5. Auto-Stack, diff & structural analysis
    // ------------------------------------------------------------------------
    public static native String nativeDetectAutoStack(byte[] gridBytes);

    public static native byte[] nativeResizeAutoStack(byte[] gridBytes, String structureJson, int[] units);

    public static native byte[] nativeDiffGrids(
            byte[] gridABytes, byte[] gridBBytes, String preset, boolean identity);

    public static native String nativeInspectGrid(byte[] gridBytes);

    // ------------------------------------------------------------------------
    // 6. Auto-Bus & redstone auto-router + DRC
    // ------------------------------------------------------------------------
    public static native byte[] nativeRouteNet(
            byte[] obstaclesGrid, int[] src, int[] dst, String label, String optsJson);

    public static native byte[] nativeRouteBus(
            byte[] obstaclesGrid, int[] srcPins, int[] dstPins, String optsJson);

    public static native String nativeRunDrc(byte[] gridBytes);
}
