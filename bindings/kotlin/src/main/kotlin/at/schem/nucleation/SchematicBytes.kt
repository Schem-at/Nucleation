package at.schem.nucleation;
import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.Structure

internal interface SchematicBytesLib: Library {
    fun SchematicBytes_destroy(handle: Pointer)
    fun SchematicBytes_len(handle: Pointer): FFIUint32
    fun SchematicBytes_copy_into(handle: Pointer, offset: FFIUint32, out: Slice): FFIUint32
    fun SchematicBytes_clear(handle: Pointer): Unit
}
/** Owned binary byte buffer returned by zero-Base64 schematic export methods
*(e.g. [Schematic::to_schematic_bytes], [Schematic::to_litematic_bytes]).
*Query [Self::len] and copy straight into a caller-allocated `Uint8Array`
*via [Self::copy_into], then release with [Self::clear] if desired.
*/
class SchematicBytes internal constructor (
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

    private class SchematicBytesCleaner(val handle: Pointer, val lib: SchematicBytesLib) : Runnable {
        override fun run() {
            lib.SchematicBytes_destroy(handle)
        }
    }
    private fun registerCleaner() {
        CLEANER.register(this, SchematicBytes.SchematicBytesCleaner(handle, SchematicBytes.lib));
    }

    companion object {
        internal val libClass: Class<SchematicBytesLib> = SchematicBytesLib::class.java
        internal val lib: SchematicBytesLib = Native.load("nucleation", libClass)
    }

    /** Byte length of the encoded payload.
    */
    fun len(): UInt {

        val returnVal = lib.SchematicBytes_len(handle);
        return (returnVal.toUInt())
    }

    /** Copy up to `out.len()` bytes starting at `offset` into `out`.
    *Returns the number of bytes written.
    */
    fun copyInto(offset: UInt, out: UByteArray): UInt {
        val outSliceMemory = PrimitiveArrayTools.borrow(out)

        val returnVal = lib.SchematicBytes_copy_into(handle, FFIUint32(offset), outSliceMemory.slice);
        try {
            if (out.isNotEmpty()) PrimitiveArrayTools.getUByteArray(outSliceMemory.slice).copyInto(out)
            return (returnVal.toUInt())
        } finally {
            outSliceMemory.close()
        }
    }

    /** Release the backing byte buffer immediately instead of waiting for GC.
    */
    fun clear(): Unit {

        val returnVal = lib.SchematicBytes_clear(handle);

    }

}
