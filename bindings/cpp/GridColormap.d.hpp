#ifndef GridColormap_D_HPP
#define GridColormap_D_HPP

#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <memory>
#include <functional>
#include <optional>
#include <cstdlib>
#include "diplomat_runtime.hpp"


namespace diplomat {
namespace capi {
    enum GridColormap {
      GridColormap_Grayscale = 0,
      GridColormap_Terrain = 1,
      GridColormap_Viridis = 2,
      GridColormap_Heatmap = 3,
    };

    typedef struct GridColormap_option {union { GridColormap ok; }; bool is_ok; } GridColormap_option;
} // namespace capi
} // namespace

/**
 * Built-in colormaps for converting a {@link Grid2D} to RGBA8 pixels.
 */
class GridColormap {
public:
    enum Value {
        Grayscale = 0,
        Terrain = 1,
        Viridis = 2,
        Heatmap = 3,
    };

    GridColormap(): value(Value::Grayscale) {}

    // Implicit conversions between enum and ::Value
    constexpr GridColormap(Value v) : value(v) {}
    constexpr operator Value() const { return value; }
    // Prevent usage as boolean value
    explicit operator bool() const = delete;

    inline diplomat::capi::GridColormap AsFFI() const;
    inline static GridColormap FromFFI(diplomat::capi::GridColormap c_enum);
private:
    Value value;
};


#endif // GridColormap_D_HPP
