#ifndef ImageOrientation_HPP
#define ImageOrientation_HPP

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


namespace diplomat {
namespace capi {

} // namespace capi
} // namespace

inline diplomat::capi::ImageOrientation ImageOrientation::AsFFI() const {
    return static_cast<diplomat::capi::ImageOrientation>(value);
}

inline ImageOrientation ImageOrientation::FromFFI(diplomat::capi::ImageOrientation c_enum) {
    switch (c_enum) {
        case diplomat::capi::ImageOrientation_WallXy:
        case diplomat::capi::ImageOrientation_WallZy:
        case diplomat::capi::ImageOrientation_FloorXz:
            return static_cast<ImageOrientation::Value>(c_enum);
        default:
            std::abort();
    }
}
#endif // ImageOrientation_HPP
