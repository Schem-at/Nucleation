package at.schem.nucleation;
import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.Structure

internal interface RendererLib: Library {
    fun Renderer_destroy(handle: Pointer)
    fun Renderer_last_error_detail(write: Pointer): Unit
    fun Renderer_render_pixels_b64(schematic: Pointer, packZip: Slice, config: Pointer, write: Pointer): ResultUnitInt
    fun Renderer_render_png_b64(schematic: Pointer, packZip: Slice, config: Pointer, write: Pointer): ResultUnitInt
    fun Renderer_render_ticks_to_file(schematic: Pointer, packZip: Slice, config: Pointer, planJson: Slice, playbackJson: Slice, path: Slice, write: Pointer): ResultUnitInt
    fun Renderer_render_to_file(schematic: Pointer, packZip: Slice, config: Pointer, path: Slice): ResultUnitInt
    fun Renderer_render_to_file_with_pack(schematic: Pointer, pack: Pointer, config: Pointer, path: Slice): ResultUnitInt
    fun Renderer_render_pixels_b64_with_pack(schematic: Pointer, pack: Pointer, config: Pointer, write: Pointer): ResultUnitInt
    fun Renderer_render_png_b64_with_pack(schematic: Pointer, pack: Pointer, config: Pointer, write: Pointer): ResultUnitInt
}
/** Namespace type for the render entry points (PORTING rule 12).
*/
class Renderer internal constructor (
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

    private class RendererCleaner(val handle: Pointer, val lib: RendererLib) : Runnable {
        override fun run() {
            lib.Renderer_destroy(handle)
        }
    }
    private fun registerCleaner() {
        CLEANER.register(this, Renderer.RendererCleaner(handle, Renderer.lib));
    }

    companion object {
        internal val libClass: Class<RendererLib> = RendererLib::class.java
        internal val lib: RendererLib = Native.load("nucleation", libClass)
        @JvmStatic

        /** Why the last render on this thread failed, in words; empty after
        *a successful render. A render that is refused because a resource
        *limit is too small for the software Vulkan driver says which limit
        *and how much it needs.
        */
        fun lastErrorDetail(): String {
            val write = DW.lib.diplomat_buffer_write_create(0)
            val returnVal = lib.Renderer_last_error_detail(write);

            val returnString = DW.writeToString(write)
            return returnString
        }
        @JvmStatic

        /** Render a schematic to raw RGBA pixel bytes, written as base64
        *(PORTING rule 6). `pack_zip` is a resource-pack zip in memory.
        */
        fun renderPixelsB64(schematic: Schematic, packZip: UByteArray, config: RenderConfig): Result<String> {
            val packZipSliceMemory = PrimitiveArrayTools.borrow(packZip)
            val write = DW.lib.diplomat_buffer_write_create(0)
            val returnVal = lib.Renderer_render_pixels_b64(schematic.handle, packZipSliceMemory.slice, config.handle, write);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {

                    val returnString = DW.writeToString(write)
                    return returnString.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                packZipSliceMemory.close()
            }
        }
        @JvmStatic

        /** Render a schematic to PNG bytes, written as base64 (PORTING rule 6).
        *`pack_zip` is a resource-pack zip in memory.
        */
        fun renderPngB64(schematic: Schematic, packZip: UByteArray, config: RenderConfig): Result<String> {
            val packZipSliceMemory = PrimitiveArrayTools.borrow(packZip)
            val write = DW.lib.diplomat_buffer_write_create(0)
            val returnVal = lib.Renderer_render_png_b64(schematic.handle, packZipSliceMemory.slice, config.handle, write);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {

                    val returnString = DW.writeToString(write)
                    return returnString.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                packZipSliceMemory.close()
            }
        }
        @JvmStatic

        /** Run a tick plan and stream a movie (.mp4, .webm, .mov), GIF
        *or PNG poster. Empty pack bytes select the procedural materials.
        *Both JSON objects accept {} for defaults. Returns the recording
        *report including frame count, world origin and optional clearance.
        */
        fun renderTicksToFile(schematic: Schematic, packZip: UByteArray, config: RenderConfig, planJson: String, playbackJson: String, path: String): Result<String> {
            val packZipSliceMemory = PrimitiveArrayTools.borrow(packZip)
            val planJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(planJson)
            val playbackJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(playbackJson)
            val pathSliceMemory = PrimitiveArrayTools.borrowUtf8(path)
            val write = DW.lib.diplomat_buffer_write_create(0)
            val returnVal = lib.Renderer_render_ticks_to_file(schematic.handle, packZipSliceMemory.slice, config.handle, planJsonSliceMemory.slice, playbackJsonSliceMemory.slice, pathSliceMemory.slice, write);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {

                    val returnString = DW.writeToString(write)
                    return returnString.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                packZipSliceMemory.close()
                planJsonSliceMemory.close()
                playbackJsonSliceMemory.close()
                pathSliceMemory.close()
            }
        }
        @JvmStatic

        /** Render a schematic to a PNG file at `path`.
        */
        fun renderToFile(schematic: Schematic, packZip: UByteArray, config: RenderConfig, path: String): Result<Unit> {
            val packZipSliceMemory = PrimitiveArrayTools.borrow(packZip)
            val pathSliceMemory = PrimitiveArrayTools.borrowUtf8(path)

            val returnVal = lib.Renderer_render_to_file(schematic.handle, packZipSliceMemory.slice, config.handle, pathSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    return Unit.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                packZipSliceMemory.close()
                pathSliceMemory.close()
            }
        }
        @JvmStatic

        /** Render with an already parsed resource pack, avoiding repeated ZIP parsing.
        */
        fun renderToFileWithPack(schematic: Schematic, pack: ResourcePack, config: RenderConfig, path: String): Result<Unit> {
            val pathSliceMemory = PrimitiveArrayTools.borrowUtf8(path)

            val returnVal = lib.Renderer_render_to_file_with_pack(schematic.handle, pack.handle, config.handle, pathSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    return Unit.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                pathSliceMemory.close()
            }
        }
        @JvmStatic

        /** Render raw RGBA pixels with an already parsed resource pack.
        */
        fun renderPixelsB64WithPack(schematic: Schematic, pack: ResourcePack, config: RenderConfig): Result<String> {
            val write = DW.lib.diplomat_buffer_write_create(0)
            val returnVal = lib.Renderer_render_pixels_b64_with_pack(schematic.handle, pack.handle, config.handle, write);
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        }
        @JvmStatic

        /** Render PNG bytes with an already parsed resource pack.
        */
        fun renderPngB64WithPack(schematic: Schematic, pack: ResourcePack, config: RenderConfig): Result<String> {
            val write = DW.lib.diplomat_buffer_write_create(0)
            val returnVal = lib.Renderer_render_png_b64_with_pack(schematic.handle, pack.handle, config.handle, write);
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        }
    }

}
