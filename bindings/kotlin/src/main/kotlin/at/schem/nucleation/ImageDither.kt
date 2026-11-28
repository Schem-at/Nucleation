package at.schem.nucleation

import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.Structure

internal interface ImageDitherLib: Library {
}
/** Dithering mode for [Palette::quantize_rgba_to_schematic].
*/
enum class ImageDither {
    None,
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
            return None
        }
    }
}
