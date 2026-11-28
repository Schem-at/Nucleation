package at.schem.nucleation

import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.Structure

internal interface ImageOrientationLib: Library {
}
/** Spatial orientation for [Palette::quantize_rgba_to_schematic].
*/
enum class ImageOrientation {
    WallXy,
    WallZy,
    FloorXz;

    fun toNative(): Int {
        return this.ordinal
    }


    companion object {
        internal val libClass: Class<ImageOrientationLib> = ImageOrientationLib::class.java
        internal val lib: ImageOrientationLib = Native.load("nucleation", libClass)
        fun fromNative(native: Int): ImageOrientation {
            return ImageOrientation.entries[native]
        }

        fun default(): ImageOrientation {
            return WallXy
        }
    }
}
