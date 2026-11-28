package at.schem.nucleation

import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.Structure

internal interface GridColormapLib: Library {
}
/** Built-in colormaps for converting a [Grid2D] to RGBA8 pixels.
*/
enum class GridColormap {
    Grayscale,
    Terrain,
    Viridis,
    Heatmap;

    fun toNative(): Int {
        return this.ordinal
    }


    companion object {
        internal val libClass: Class<GridColormapLib> = GridColormapLib::class.java
        internal val lib: GridColormapLib = Native.load("nucleation", libClass)
        fun fromNative(native: Int): GridColormap {
            return GridColormap.entries[native]
        }

        fun default(): GridColormap {
            return Grayscale
        }
    }
}
