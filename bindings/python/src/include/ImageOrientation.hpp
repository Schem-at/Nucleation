#ifndef NUCLEATION_ImageOrientation_HPP
#define NUCLEATION_ImageOrientation_HPP

#include "ImageOrientation.d.hpp"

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

inline nucleation::capi::ImageOrientation nucleation::ImageOrientation::AsFFI() const {
    return static_cast<nucleation::capi::ImageOrientation>(value);
}

inline nucleation::ImageOrientation nucleation::ImageOrientation::FromFFI(nucleation::capi::ImageOrientation c_enum) {
    switch (c_enum) {
        case nucleation::capi::ImageOrientation_WallXy:
        case nucleation::capi::ImageOrientation_WallZy:
        case nucleation::capi::ImageOrientation_FloorXz:
            return static_cast<nucleation::ImageOrientation::Value>(c_enum);
        default:
            std::abort();
    }
}
#endif // NUCLEATION_ImageOrientation_HPP
