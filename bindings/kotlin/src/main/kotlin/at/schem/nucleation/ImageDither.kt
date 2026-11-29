package at.schem.nucleation

import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.Structure

internal interface ImageDitherLib: Library {
}
/** Dithering mode for [Palette::quantize_rgba_to_schematic].
*
*The "no dithering" variant is `Off` rather than `None`: `None` is a
*Python keyword, so a variant by that name cannot be spelled from Python
*and breaks the generated type stub.
*/
enum class ImageDither {
    Off,
    Bayer4,
    FloydSteinberg;

    fun toNative(): Int {
        return this.ordinal
    }


    companion object {
        internal val libClass: Class<ImageDitherLib> = ImageDitherLib::class.java
        internal val lib: ImageDitherLib = Native.load("nucleation", libClass)
        fun fromNative(native: Int): ImageDither {
            return ImageDither.entries[native]
        }

        fun default(): ImageDither {
            return Off
        }
    }
}
