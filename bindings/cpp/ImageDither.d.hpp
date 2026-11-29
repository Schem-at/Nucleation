#ifndef ImageDither_D_HPP
#define ImageDither_D_HPP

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
    enum ImageDither {
      ImageDither_Off = 0,
      ImageDither_Bayer4 = 1,
      ImageDither_FloydSteinberg = 2,
    };

    typedef struct ImageDither_option {union { ImageDither ok; }; bool is_ok; } ImageDither_option;
} // namespace capi
} // namespace

/**
 * Dithering mode for {@link Palette::quantize_rgba_to_schematic}.
 *
 * The "no dithering" variant is `Off` rather than `None`: `None` is a
 * Python keyword, so a variant by that name cannot be spelled from Python
 * and breaks the generated type stub.
 */
class ImageDither {
public:
    enum Value {
        Off = 0,
        Bayer4 = 1,
        FloydSteinberg = 2,
    };

    ImageDither(): value(Value::Off) {}

    // Implicit conversions between enum and ::Value
    constexpr ImageDither(Value v) : value(v) {}
    constexpr operator Value() const { return value; }
    // Prevent usage as boolean value
    explicit operator bool() const = delete;

    inline diplomat::capi::ImageDither AsFFI() const;
    inline static ImageDither FromFFI(diplomat::capi::ImageDither c_enum);
private:
    Value value;
};


#endif // ImageDither_D_HPP
