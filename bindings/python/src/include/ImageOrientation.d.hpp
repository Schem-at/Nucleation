#ifndef NUCLEATION_ImageOrientation_D_HPP
#define NUCLEATION_ImageOrientation_D_HPP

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
    enum ImageOrientation {
      ImageOrientation_WallXy = 0,
      ImageOrientation_WallZy = 1,
      ImageOrientation_FloorXz = 2,
    };

    typedef struct ImageOrientation_option {union { ImageOrientation ok; }; bool is_ok; } ImageOrientation_option;
} // namespace capi
} // namespace

namespace nucleation {
/**
 * Spatial orientation for {@link Palette::quantize_rgba_to_schematic}.
 */
class ImageOrientation {
public:
    enum Value {
        WallXy = 0,
        WallZy = 1,
        FloorXz = 2,
    };

    ImageOrientation(): value(Value::WallXy) {}

    // Implicit conversions between enum and ::Value
    constexpr ImageOrientation(Value v) : value(v) {}
    constexpr operator Value() const { return value; }
    // Prevent usage as boolean value
    explicit operator bool() const = delete;

    inline nucleation::capi::ImageOrientation AsFFI() const;
    inline static nucleation::ImageOrientation FromFFI(nucleation::capi::ImageOrientation c_enum);
private:
    Value value;
};

} // namespace
#endif // NUCLEATION_ImageOrientation_D_HPP
