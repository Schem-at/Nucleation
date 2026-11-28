#ifndef ImageDither_HPP
#define ImageDither_HPP

#include "ImageDither.d.hpp"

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

inline diplomat::capi::ImageDither ImageDither::AsFFI() const {
    return static_cast<diplomat::capi::ImageDither>(value);
}

inline ImageDither ImageDither::FromFFI(diplomat::capi::ImageDither c_enum) {
    switch (c_enum) {
        case diplomat::capi::ImageDither_None:
        case diplomat::capi::ImageDither_Bayer4:
        case diplomat::capi::ImageDither_FloydSteinberg:
            return static_cast<ImageDither::Value>(c_enum);
        default:
            std::abort();
    }
}
#endif // ImageDither_HPP
