#ifndef NUCLEATION_ImageDither_HPP
#define NUCLEATION_ImageDither_HPP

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


namespace nucleation {
namespace capi {

} // namespace capi
} // namespace

inline nucleation::capi::ImageDither nucleation::ImageDither::AsFFI() const {
    return static_cast<nucleation::capi::ImageDither>(value);
}

inline nucleation::ImageDither nucleation::ImageDither::FromFFI(nucleation::capi::ImageDither c_enum) {
    switch (c_enum) {
        case nucleation::capi::ImageDither_None:
        case nucleation::capi::ImageDither_Bayer4:
        case nucleation::capi::ImageDither_FloydSteinberg:
            return static_cast<nucleation::ImageDither::Value>(c_enum);
        default:
            std::abort();
    }
}
#endif // NUCLEATION_ImageDither_HPP
