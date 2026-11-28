#ifndef GridColormap_HPP
#define GridColormap_HPP

#include "GridColormap.d.hpp"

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

} // namespace capi
} // namespace

inline diplomat::capi::GridColormap GridColormap::AsFFI() const {
    return static_cast<diplomat::capi::GridColormap>(value);
}

inline GridColormap GridColormap::FromFFI(diplomat::capi::GridColormap c_enum) {
    switch (c_enum) {
        case diplomat::capi::GridColormap_Grayscale:
        case diplomat::capi::GridColormap_Terrain:
        case diplomat::capi::GridColormap_Viridis:
        case diplomat::capi::GridColormap_Heatmap:
            return static_cast<GridColormap::Value>(c_enum);
        default:
            std::abort();
    }
}
#endif // GridColormap_HPP
