package io.schemat.nucleation.tick;

import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Locale;
import net.fabricmc.loader.api.FabricLoader;

/**
 * JNI bridge to Rust {@code libmc_tick_jni.{so,dylib,dll}} exposing
 * {@code mc-tick} ({@code live-wire-plans} hybrid compiled engine) and
 * {@code mc-tick-jit} (Cranelift native machine-code JIT).
 */
public final class NativeTickBridge {
    private static volatile boolean loaded = false;
    private static volatile String loadError = null;
    private static volatile String loadedFrom = null;

    private NativeTickBridge() {}

    public static synchronized void ensureLoaded() {
        if (loaded) {
            return;
        }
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

    public static native void nativeDestroy(long handle);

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

    /**
     * Returns {@code long[7]}:
     * {@code [ticksRun, stopReason, tier, compiledCompiles, jitCodeBytes, elapsedNs, totalTicks]}.
     */
    public static native long[] nativeStep(long handle, long ticks, boolean stopOnQuiescent);

    /** Packed {@code [lx, ly, lz, stateIdRaw, ...]}. */
    public static native int[] nativeDrainBlockDeltas(long handle);

    /** Packed {@code [lx, ly, lz, signal, ...]}. */
    public static native int[] nativeDrainComparatorDeltas(long handle);

    /** Packed {@code [lx, ly, lz, remainingDelay, ...]}. */
    public static native int[] nativeExportPendingTicks(long handle);

    /** Lines formatted {@code "lx,ly,lz,slot,count,item_id"}. */
    public static native String[] nativeDrainInventoryDeltas(long handle);

    /** Newly interned palette descriptors starting at {@code fromIndex}. */
    public static native String[] nativeFetchPaletteSince(long handle, int fromIndex);

    public static native String nativeGetRefusal(long handle);

    public static native void nativeUseBlock(long handle, int lx, int ly, int lz);

    public static native void nativeSetBlock(long handle, int lx, int ly, int lz, String descriptor);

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
}
