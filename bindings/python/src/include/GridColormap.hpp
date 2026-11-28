#ifndef NUCLEATION_GridColormap_HPP
#define NUCLEATION_GridColormap_HPP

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


namespace nucleation {
namespace capi {

} // namespace capi
} // namespace

inline nucleation::capi::GridColormap nucleation::GridColormap::AsFFI() const {
    return static_cast<nucleation::capi::GridColormap>(value);
}

inline nucleation::GridColormap nucleation::GridColormap::FromFFI(nucleation::capi::GridColormap c_enum) {
    switch (c_enum) {
        case nucleation::capi::GridColormap_Grayscale:
        case nucleation::capi::GridColormap_Terrain:
        case nucleation::capi::GridColormap_Viridis:
        case nucleation::capi::GridColormap_Heatmap:
            return static_cast<nucleation::GridColormap::Value>(c_enum);
        default:
            std::abort();
    }
}
#endif // NUCLEATION_GridColormap_HPP
