package at.schem.nucleation;
import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.Structure

internal interface Grid2DLib: Library {
    fun Grid2D_destroy(handle: Pointer)
    fun Grid2D_create(width: FFIUint32, height: FFIUint32, fill: Float): ResultPointerInt
    fun Grid2D_from_slice(width: FFIUint32, height: FFIUint32, values: Slice): ResultPointerInt
    fun Grid2D_from_field(field: Pointer, minX: Float, minZ: Float, width: FFIUint32, height: FFIUint32, y: Float, step: Float): ResultPointerInt
    fun Grid2D_width(handle: Pointer): FFIUint32
    fun Grid2D_height(handle: Pointer): FFIUint32
    fun Grid2D_len(handle: Pointer): FFISizet
    fun Grid2D_get(handle: Pointer, x: FFIUint32, z: FFIUint32): Float
    fun Grid2D_set(handle: Pointer, x: FFIUint32, z: FFIUint32, value: Float): Byte
    fun Grid2D_min_val(handle: Pointer): Float
    fun Grid2D_max_val(handle: Pointer): Float
    fun Grid2D_copy_data_into(handle: Pointer, out: Slice): FFISizet
    fun Grid2D_copy_rgba_into(handle: Pointer, colormap: Int, out: Slice): FFISizet
    fun Grid2D_normalize(handle: Pointer): Pointer
    fun Grid2D_clamp(handle: Pointer, lo: Float, hi: Float): Pointer
    fun Grid2D_scale_offset(handle: Pointer, mul: Float, add: Float): Pointer
    fun Grid2D_terrace(handle: Pointer, steps: FFIUint32): Pointer
    fun Grid2D_add_grid(handle: Pointer, other: Pointer): ResultPointerInt
    fun Grid2D_sub_grid(handle: Pointer, other: Pointer): ResultPointerInt
    fun Grid2D_mul_grid(handle: Pointer, other: Pointer): ResultPointerInt
    fun Grid2D_min_grid(handle: Pointer, other: Pointer): ResultPointerInt
    fun Grid2D_max_grid(handle: Pointer, other: Pointer): ResultPointerInt
    fun Grid2D_lerp_grid(handle: Pointer, other: Pointer, t: Float): ResultPointerInt
    fun Grid2D_blur(handle: Pointer, radius: FFIUint32): Pointer
    fun Grid2D_erode(handle: Pointer, iterations: FFIUint32, talus: Float, rate: Float): Pointer
    fun Grid2D_to_schematic_heightmap(handle: Pointer, amplitude: Float, baseY: Int, waterY: Int, surfaceBlock: Slice, subsurfaceBlock: Slice, deepBlock: Slice, waterBlock: Slice): ResultPointerInt
    fun Grid2D_to_schematic_biomes(handle: Pointer, moisture: Pointer, amplitude: Float, baseY: Int, waterY: Int, waterBlock: Slice, biomesJson: Slice): ResultPointerInt
}
/** Vectorized Rust-backed 2D scalar heightmap/field buffer (`width × height`).
*/
class Grid2D internal constructor (
    internal val handle: Pointer,
    // These ensure that anything that is borrowed is kept alive and not cleaned
    // up by the garbage collector.
    internal val selfEdges: List<Any>,
    internal var owned: Boolean,
)  {

    init {
        if (this.owned) {
            this.registerCleaner()
        }
    }

    private class Grid2DCleaner(val handle: Pointer, val lib: Grid2DLib) : Runnable {
        override fun run() {
            lib.Grid2D_destroy(handle)
        }
    }
    private fun registerCleaner() {
        CLEANER.register(this, Grid2D.Grid2DCleaner(handle, Grid2D.lib));
    }

    companion object {
        internal val libClass: Class<Grid2DLib> = Grid2DLib::class.java
        internal val lib: Grid2DLib = Native.load("nucleation", libClass)
        @JvmStatic

        /** Create a `width × height` grid initialized to `fill`.
        */
        fun create(width: UInt, height: UInt, fill: Float): Result<Grid2D> {

            val returnVal = lib.Grid2D_create(FFIUint32(width), FFIUint32(height), fill);
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                val selfEdges: List<Any> = listOf()
                val handle = nativeOkVal
                val returnOpaque = Grid2D(handle, selfEdges, true)
                return returnOpaque.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        }
        @JvmStatic

        /** Create a `width × height` grid from flat row-major (`z * width + x`) `f32` values.
        */
        fun fromSlice(width: UInt, height: UInt, values: FloatArray): Result<Grid2D> {
            val valuesSliceMemory = PrimitiveArrayTools.borrow(values)

            val returnVal = lib.Grid2D_from_slice(FFIUint32(width), FFIUint32(height), valuesSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Grid2D(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                valuesSliceMemory.close()
            }
        }
        @JvmStatic

        /** Sample any Nucleation [Field] on a 2D `width × height` grid at elevation `y`.
        */
        fun fromField(field: Field, minX: Float, minZ: Float, width: UInt, height: UInt, y: Float, step: Float): Result<Grid2D> {

            val returnVal = lib.Grid2D_from_field(field.handle, minX, minZ, FFIUint32(width), FFIUint32(height), y, step);
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                val selfEdges: List<Any> = listOf()
                val handle = nativeOkVal
                val returnOpaque = Grid2D(handle, selfEdges, true)
                return returnOpaque.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        }
    }

    fun width(): UInt {

        val returnVal = lib.Grid2D_width(handle);
        return (returnVal.toUInt())
    }

    fun height(): UInt {

        val returnVal = lib.Grid2D_height(handle);
        return (returnVal.toUInt())
    }

    fun len(): ULong {

        val returnVal = lib.Grid2D_len(handle);
        return (returnVal.toULong())
    }

    fun get(x: UInt, z: UInt): Float {

        val returnVal = lib.Grid2D_get(handle, FFIUint32(x), FFIUint32(z));
        return (returnVal)
    }

    fun set(x: UInt, z: UInt, value: Float): Boolean {

        val returnVal = lib.Grid2D_set(handle, FFIUint32(x), FFIUint32(z), value);
        return (returnVal > 0)
    }

    fun minVal(): Float {

        val returnVal = lib.Grid2D_min_val(handle);
        return (returnVal)
    }

    fun maxVal(): Float {

        val returnVal = lib.Grid2D_max_val(handle);
        return (returnVal)
    }

    /** Copy the flat row-major `f32` samples into `out`, returning the number of floats written.
    */
    fun copyDataInto(out: FloatArray): ULong {
        val outSliceMemory = PrimitiveArrayTools.borrow(out)

        val returnVal = lib.Grid2D_copy_data_into(handle, outSliceMemory.slice);
        try {
            if (out.isNotEmpty()) PrimitiveArrayTools.getFloatArray(outSliceMemory.slice).copyInto(out)
            return (returnVal.toULong())
        } finally {
            outSliceMemory.close()
        }
    }

    /** Render the normalized grid as RGBA8 pixels into `out` (`width * height * 4` bytes).
    *Returns the number of bytes written.
    */
    fun copyRgbaInto(colormap: GridColormap, out: UByteArray): ULong {
        val outSliceMemory = PrimitiveArrayTools.borrow(out)

        val returnVal = lib.Grid2D_copy_rgba_into(handle, colormap.toNative(), outSliceMemory.slice);
        try {
            if (out.isNotEmpty()) PrimitiveArrayTools.getUByteArray(outSliceMemory.slice).copyInto(out)
            return (returnVal.toULong())
        } finally {
            outSliceMemory.close()
        }
    }

    fun normalize(): Grid2D {

        val returnVal = lib.Grid2D_normalize(handle);
        val selfEdges: List<Any> = listOf()
        val handle = returnVal
        val returnOpaque = Grid2D(handle, selfEdges, true)
        return returnOpaque
    }

    fun clamp(lo: Float, hi: Float): Grid2D {

        val returnVal = lib.Grid2D_clamp(handle, lo, hi);
        val selfEdges: List<Any> = listOf()
        val handle = returnVal
        val returnOpaque = Grid2D(handle, selfEdges, true)
        return returnOpaque
    }

    fun scaleOffset(mul: Float, add: Float): Grid2D {

        val returnVal = lib.Grid2D_scale_offset(handle, mul, add);
        val selfEdges: List<Any> = listOf()
        val handle = returnVal
        val returnOpaque = Grid2D(handle, selfEdges, true)
        return returnOpaque
    }

    fun terrace(steps: UInt): Grid2D {

        val returnVal = lib.Grid2D_terrace(handle, FFIUint32(steps));
        val selfEdges: List<Any> = listOf()
        val handle = returnVal
        val returnOpaque = Grid2D(handle, selfEdges, true)
        return returnOpaque
    }

    fun addGrid(other: Grid2D): Result<Grid2D> {

        val returnVal = lib.Grid2D_add_grid(handle, other.handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = Grid2D(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    fun subGrid(other: Grid2D): Result<Grid2D> {

        val returnVal = lib.Grid2D_sub_grid(handle, other.handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = Grid2D(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    fun mulGrid(other: Grid2D): Result<Grid2D> {

        val returnVal = lib.Grid2D_mul_grid(handle, other.handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = Grid2D(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    fun minGrid(other: Grid2D): Result<Grid2D> {

        val returnVal = lib.Grid2D_min_grid(handle, other.handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = Grid2D(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    fun maxGrid(other: Grid2D): Result<Grid2D> {

        val returnVal = lib.Grid2D_max_grid(handle, other.handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = Grid2D(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    fun lerpGrid(other: Grid2D, t: Float): Result<Grid2D> {

        val returnVal = lib.Grid2D_lerp_grid(handle, other.handle, t);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = Grid2D(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    fun blur(radius: UInt): Grid2D {

        val returnVal = lib.Grid2D_blur(handle, FFIUint32(radius));
        val selfEdges: List<Any> = listOf()
        val handle = returnVal
        val returnOpaque = Grid2D(handle, selfEdges, true)
        return returnOpaque
    }

    /** Fast 4-neighbour thermal erosion over the heightmap.
    */
    fun erode(iterations: UInt, talus: Float, rate: Float): Grid2D {

        val returnVal = lib.Grid2D_erode(handle, FFIUint32(iterations), talus, rate);
        val selfEdges: List<Any> = listOf()
        val handle = returnVal
        val returnOpaque = Grid2D(handle, selfEdges, true)
        return returnOpaque
    }

    /** Materialize a layered terrain [Schematic] directly from this heightmap.
    */
    fun toSchematicHeightmap(amplitude: Float, baseY: Int, waterY: Int, surfaceBlock: String, subsurfaceBlock: String, deepBlock: String, waterBlock: String): Result<Schematic> {
        val surfaceBlockSliceMemory = PrimitiveArrayTools.borrowUtf8(surfaceBlock)
        val subsurfaceBlockSliceMemory = PrimitiveArrayTools.borrowUtf8(subsurfaceBlock)
        val deepBlockSliceMemory = PrimitiveArrayTools.borrowUtf8(deepBlock)
        val waterBlockSliceMemory = PrimitiveArrayTools.borrowUtf8(waterBlock)

        val returnVal = lib.Grid2D_to_schematic_heightmap(handle, amplitude, baseY, waterY, surfaceBlockSliceMemory.slice, subsurfaceBlockSliceMemory.slice, deepBlockSliceMemory.slice, waterBlockSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                val selfEdges: List<Any> = listOf()
                val handle = nativeOkVal
                val returnOpaque = Schematic(handle, selfEdges, true)
                return returnOpaque.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            surfaceBlockSliceMemory.close()
            subsurfaceBlockSliceMemory.close()
            deepBlockSliceMemory.close()
            waterBlockSliceMemory.close()
        }
    }

    /** Materialize a multi-biome terrain [Schematic] using elevation (`self`),
    *`moisture`, and a JSON array of biome rules:
    *`[{"max_elev":0.35,"surface":"minecraft:sand","subsurface":"minecraft:sandstone"}, ...]`.
    */
    fun toSchematicBiomes(moisture: Grid2D, amplitude: Float, baseY: Int, waterY: Int, waterBlock: String, biomesJson: String): Result<Schematic> {
        val waterBlockSliceMemory = PrimitiveArrayTools.borrowUtf8(waterBlock)
        val biomesJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(biomesJson)

        val returnVal = lib.Grid2D_to_schematic_biomes(handle, moisture.handle, amplitude, baseY, waterY, waterBlockSliceMemory.slice, biomesJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                val selfEdges: List<Any> = listOf()
                val handle = nativeOkVal
                val returnOpaque = Schematic(handle, selfEdges, true)
                return returnOpaque.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            waterBlockSliceMemory.close()
            biomesJsonSliceMemory.close()
        }
    }

}
