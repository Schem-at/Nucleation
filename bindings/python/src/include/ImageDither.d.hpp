#ifndef NUCLEATION_ImageDither_D_HPP
#define NUCLEATION_ImageDither_D_HPP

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
    enum ImageDither {
      ImageDither_None = 0,
      ImageDither_Bayer4 = 1,
      ImageDither_FloydSteinberg = 2,
    };

    typedef struct ImageDither_option {union { ImageDither ok; }; bool is_ok; } ImageDither_option;
} // namespace capi
} // namespace

namespace nucleation {
/**
 * Dithering mode for {@link Palette::quantize_rgba_to_schematic}.
 */
class ImageDither {
public:
    enum Value {
        None = 0,
        Bayer4 = 1,
        FloydSteinberg = 2,
    };

    ImageDither(): value(Value::None) {}

    // Implicit conversions between enum and ::Value
    constexpr ImageDither(Value v) : value(v) {}
    constexpr operator Value() const { return value; }
    // Prevent usage as boolean value
    explicit operator bool() const = delete;

    inline nucleation::capi::ImageDither AsFFI() const;
    inline static nucleation::ImageDither FromFFI(nucleation::capi::ImageDither c_enum);
private:
    Value value;
};

} // namespace
#endif // NUCLEATION_ImageDither_D_HPP
