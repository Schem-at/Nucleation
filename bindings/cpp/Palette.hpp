#ifndef Palette_HPP
#define Palette_HPP

#include "Palette.d.hpp"

#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <memory>
#include <functional>
#include <optional>
#include <cstdlib>
#include "ImageDither.hpp"
#include "ImageOrientation.hpp"
#include "NucleationError.hpp"
#include "Schematic.hpp"
#include "diplomat_runtime.hpp"


namespace diplomat {
namespace capi {
    extern "C" {

    diplomat::capi::Palette* Palette_materials(void);

    diplomat::capi::Palette* Palette_for_material(const diplomat::capi::Palette* self, bool translucent);

    diplomat::capi::Palette* Palette_all(void);

    diplomat::capi::Palette* Palette_solid(void);

    diplomat::capi::Palette* Palette_structural(void);

    diplomat::capi::Palette* Palette_decorative(void);

    diplomat::capi::Palette* Palette_concrete(void);

    diplomat::capi::Palette* Palette_wool(void);

    diplomat::capi::Palette* Palette_terracotta(void);

    diplomat::capi::Palette* Palette_grayscale(void);

    diplomat::capi::Palette* Palette_wood(void);

    diplomat::capi::Palette* Palette_dithered(const diplomat::capi::Palette* self);

    diplomat::capi::Palette* Palette_sorted_by_lightness(const diplomat::capi::Palette* self);

    typedef struct Palette_ramp_ids_json_result {union { diplomat::capi::NucleationError err;}; bool is_ok;} Palette_ramp_ids_json_result;
    Palette_ramp_ids_json_result Palette_ramp_ids_json(const diplomat::capi::Palette* self, uint8_t r1, uint8_t g1, uint8_t b1, uint8_t r2, uint8_t g2, uint8_t b2, uint32_t steps, diplomat::capi::DiplomatWrite* write);

    typedef struct Palette_gradient_ids_json_result {union { diplomat::capi::NucleationError err;}; bool is_ok;} Palette_gradient_ids_json_result;
    Palette_gradient_ids_json_result Palette_gradient_ids_json(const diplomat::capi::Palette* self, uint8_t r1, uint8_t g1, uint8_t b1, uint8_t r2, uint8_t g2, uint8_t b2, uint32_t steps, diplomat::capi::DiplomatWrite* write);

    typedef struct Palette_gradient_ids_between_blocks_json_result {union { diplomat::capi::NucleationError err;}; bool is_ok;} Palette_gradient_ids_between_blocks_json_result;
    Palette_gradient_ids_between_blocks_json_result Palette_gradient_ids_between_blocks_json(const diplomat::capi::Palette* self, diplomat::capi::DiplomatStringView start_block, diplomat::capi::DiplomatStringView end_block, uint32_t steps, diplomat::capi::DiplomatWrite* write);

    typedef struct Palette_from_block_ids_result {union {diplomat::capi::Palette* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Palette_from_block_ids_result;
    Palette_from_block_ids_result Palette_from_block_ids(diplomat::capi::DiplomatStringView ids_json);

    size_t Palette_len(const diplomat::capi::Palette* self);

    void Palette_block_ids_json(const diplomat::capi::Palette* self, diplomat::capi::DiplomatWrite* write);

    typedef struct Palette_closest_block_dithered_result {union { diplomat::capi::NucleationError err;}; bool is_ok;} Palette_closest_block_dithered_result;
    Palette_closest_block_dithered_result Palette_closest_block_dithered(const diplomat::capi::Palette* self, uint8_t r, uint8_t g, uint8_t b, int32_t x, int32_t y, int32_t z, diplomat::capi::DiplomatWrite* write);

    typedef struct Palette_closest_block_result {union { diplomat::capi::NucleationError err;}; bool is_ok;} Palette_closest_block_result;
    Palette_closest_block_result Palette_closest_block(const diplomat::capi::Palette* self, uint8_t r, uint8_t g, uint8_t b, diplomat::capi::DiplomatWrite* write);

    typedef struct Palette_quantize_rgba_to_schematic_result {union {diplomat::capi::Schematic* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Palette_quantize_rgba_to_schematic_result;
    Palette_quantize_rgba_to_schematic_result Palette_quantize_rgba_to_schematic(const diplomat::capi::Palette* self, diplomat::capi::DiplomatU8View rgba, uint32_t width, uint32_t height, diplomat::capi::ImageOrientation orientation, diplomat::capi::ImageDither dither, uint8_t alpha_threshold);

    void Palette_destroy(Palette* self);

    } // extern "C"
} // namespace capi
} // namespace

inline std::unique_ptr<Palette> Palette::materials() {
    auto result = diplomat::capi::Palette_materials();
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::for_material(bool translucent) const {
    auto result = diplomat::capi::Palette_for_material(this->AsFFI(),
        translucent);
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::all() {
    auto result = diplomat::capi::Palette_all();
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::solid() {
    auto result = diplomat::capi::Palette_solid();
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::structural() {
    auto result = diplomat::capi::Palette_structural();
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::decorative() {
    auto result = diplomat::capi::Palette_decorative();
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::concrete() {
    auto result = diplomat::capi::Palette_concrete();
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::wool() {
    auto result = diplomat::capi::Palette_wool();
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::terracotta() {
    auto result = diplomat::capi::Palette_terracotta();
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::grayscale() {
    auto result = diplomat::capi::Palette_grayscale();
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::wood() {
    auto result = diplomat::capi::Palette_wood();
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::dithered() const {
    auto result = diplomat::capi::Palette_dithered(this->AsFFI());
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline std::unique_ptr<Palette> Palette::sorted_by_lightness() const {
    auto result = diplomat::capi::Palette_sorted_by_lightness(this->AsFFI());
    return std::unique_ptr<Palette>(Palette::FromFFI(result));
}

inline diplomat::result<std::string, NucleationError> Palette::ramp_ids_json(uint8_t r1, uint8_t g1, uint8_t b1, uint8_t r2, uint8_t g2, uint8_t b2, uint32_t steps) const {
    std::string output;
    diplomat::capi::DiplomatWrite write = diplomat::WriteFromString(output);
    auto result = diplomat::capi::Palette_ramp_ids_json(this->AsFFI(),
        r1,
        g1,
        b1,
        r2,
        g2,
        b2,
        steps,
        &write);
    return result.is_ok ? diplomat::result<std::string, NucleationError>(diplomat::Ok<std::string>(std::move(output))) : diplomat::result<std::string, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}
template<typename W>
inline diplomat::result<std::monostate, NucleationError> Palette::ramp_ids_json_write(uint8_t r1, uint8_t g1, uint8_t b1, uint8_t r2, uint8_t g2, uint8_t b2, uint32_t steps, W& writeable) const {
    diplomat::capi::DiplomatWrite write = diplomat::WriteTrait<W>::Construct(writeable);
    auto result = diplomat::capi::Palette_ramp_ids_json(this->AsFFI(),
        r1,
        g1,
        b1,
        r2,
        g2,
        b2,
        steps,
        &write);
    return result.is_ok ? diplomat::result<std::monostate, NucleationError>(diplomat::Ok<std::monostate>()) : diplomat::result<std::monostate, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::string, NucleationError> Palette::gradient_ids_json(uint8_t r1, uint8_t g1, uint8_t b1, uint8_t r2, uint8_t g2, uint8_t b2, uint32_t steps) const {
    std::string output;
    diplomat::capi::DiplomatWrite write = diplomat::WriteFromString(output);
    auto result = diplomat::capi::Palette_gradient_ids_json(this->AsFFI(),
        r1,
        g1,
        b1,
        r2,
        g2,
        b2,
        steps,
        &write);
    return result.is_ok ? diplomat::result<std::string, NucleationError>(diplomat::Ok<std::string>(std::move(output))) : diplomat::result<std::string, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}
template<typename W>
inline diplomat::result<std::monostate, NucleationError> Palette::gradient_ids_json_write(uint8_t r1, uint8_t g1, uint8_t b1, uint8_t r2, uint8_t g2, uint8_t b2, uint32_t steps, W& writeable) const {
    diplomat::capi::DiplomatWrite write = diplomat::WriteTrait<W>::Construct(writeable);
    auto result = diplomat::capi::Palette_gradient_ids_json(this->AsFFI(),
        r1,
        g1,
        b1,
        r2,
        g2,
        b2,
        steps,
        &write);
    return result.is_ok ? diplomat::result<std::monostate, NucleationError>(diplomat::Ok<std::monostate>()) : diplomat::result<std::monostate, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::string, NucleationError> Palette::gradient_ids_between_blocks_json(std::string_view start_block, std::string_view end_block, uint32_t steps) const {
    std::string output;
    diplomat::capi::DiplomatWrite write = diplomat::WriteFromString(output);
    auto result = diplomat::capi::Palette_gradient_ids_between_blocks_json(this->AsFFI(),
        {start_block.data(), start_block.size()},
        {end_block.data(), end_block.size()},
        steps,
        &write);
    return result.is_ok ? diplomat::result<std::string, NucleationError>(diplomat::Ok<std::string>(std::move(output))) : diplomat::result<std::string, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}
template<typename W>
inline diplomat::result<std::monostate, NucleationError> Palette::gradient_ids_between_blocks_json_write(std::string_view start_block, std::string_view end_block, uint32_t steps, W& writeable) const {
    diplomat::capi::DiplomatWrite write = diplomat::WriteTrait<W>::Construct(writeable);
    auto result = diplomat::capi::Palette_gradient_ids_between_blocks_json(this->AsFFI(),
        {start_block.data(), start_block.size()},
        {end_block.data(), end_block.size()},
        steps,
        &write);
    return result.is_ok ? diplomat::result<std::monostate, NucleationError>(diplomat::Ok<std::monostate>()) : diplomat::result<std::monostate, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::unique_ptr<Palette>, NucleationError> Palette::from_block_ids(std::string_view ids_json) {
    auto result = diplomat::capi::Palette_from_block_ids({ids_json.data(), ids_json.size()});
    return result.is_ok ? diplomat::result<std::unique_ptr<Palette>, NucleationError>(diplomat::Ok<std::unique_ptr<Palette>>(std::unique_ptr<Palette>(Palette::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Palette>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline size_t Palette::len() const {
    auto result = diplomat::capi::Palette_len(this->AsFFI());
    return result;
}

inline std::string Palette::block_ids_json() const {
    std::string output;
    diplomat::capi::DiplomatWrite write = diplomat::WriteFromString(output);
    diplomat::capi::Palette_block_ids_json(this->AsFFI(),
        &write);
    return output;
}
template<typename W>
inline void Palette::block_ids_json_write(W& writeable) const {
    diplomat::capi::DiplomatWrite write = diplomat::WriteTrait<W>::Construct(writeable);
    diplomat::capi::Palette_block_ids_json(this->AsFFI(),
        &write);
}

inline diplomat::result<std::string, NucleationError> Palette::closest_block_dithered(uint8_t r, uint8_t g, uint8_t b, int32_t x, int32_t y, int32_t z) const {
    std::string output;
    diplomat::capi::DiplomatWrite write = diplomat::WriteFromString(output);
    auto result = diplomat::capi::Palette_closest_block_dithered(this->AsFFI(),
        r,
        g,
        b,
        x,
        y,
        z,
        &write);
    return result.is_ok ? diplomat::result<std::string, NucleationError>(diplomat::Ok<std::string>(std::move(output))) : diplomat::result<std::string, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}
template<typename W>
inline diplomat::result<std::monostate, NucleationError> Palette::closest_block_dithered_write(uint8_t r, uint8_t g, uint8_t b, int32_t x, int32_t y, int32_t z, W& writeable) const {
    diplomat::capi::DiplomatWrite write = diplomat::WriteTrait<W>::Construct(writeable);
    auto result = diplomat::capi::Palette_closest_block_dithered(this->AsFFI(),
        r,
        g,
        b,
        x,
        y,
        z,
        &write);
    return result.is_ok ? diplomat::result<std::monostate, NucleationError>(diplomat::Ok<std::monostate>()) : diplomat::result<std::monostate, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::string, NucleationError> Palette::closest_block(uint8_t r, uint8_t g, uint8_t b) const {
    std::string output;
    diplomat::capi::DiplomatWrite write = diplomat::WriteFromString(output);
    auto result = diplomat::capi::Palette_closest_block(this->AsFFI(),
        r,
        g,
        b,
        &write);
    return result.is_ok ? diplomat::result<std::string, NucleationError>(diplomat::Ok<std::string>(std::move(output))) : diplomat::result<std::string, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}
template<typename W>
inline diplomat::result<std::monostate, NucleationError> Palette::closest_block_write(uint8_t r, uint8_t g, uint8_t b, W& writeable) const {
    diplomat::capi::DiplomatWrite write = diplomat::WriteTrait<W>::Construct(writeable);
    auto result = diplomat::capi::Palette_closest_block(this->AsFFI(),
        r,
        g,
        b,
        &write);
    return result.is_ok ? diplomat::result<std::monostate, NucleationError>(diplomat::Ok<std::monostate>()) : diplomat::result<std::monostate, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::unique_ptr<Schematic>, NucleationError> Palette::quantize_rgba_to_schematic(diplomat::span<const uint8_t> rgba, uint32_t width, uint32_t height, ImageOrientation orientation, ImageDither dither, uint8_t alpha_threshold) const {
    auto result = diplomat::capi::Palette_quantize_rgba_to_schematic(this->AsFFI(),
        {rgba.data(), rgba.size()},
        width,
        height,
        orientation.AsFFI(),
        dither.AsFFI(),
        alpha_threshold);
    return result.is_ok ? diplomat::result<std::unique_ptr<Schematic>, NucleationError>(diplomat::Ok<std::unique_ptr<Schematic>>(std::unique_ptr<Schematic>(Schematic::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Schematic>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline const diplomat::capi::Palette* Palette::AsFFI() const {
    return reinterpret_cast<const diplomat::capi::Palette*>(this);
}

inline diplomat::capi::Palette* Palette::AsFFI() {
    return reinterpret_cast<diplomat::capi::Palette*>(this);
}

inline const Palette* Palette::FromFFI(const diplomat::capi::Palette* ptr) {
    return reinterpret_cast<const Palette*>(ptr);
}

inline Palette* Palette::FromFFI(diplomat::capi::Palette* ptr) {
    return reinterpret_cast<Palette*>(ptr);
}

inline void Palette::operator delete(void* ptr) {
    diplomat::capi::Palette_destroy(reinterpret_cast<diplomat::capi::Palette*>(ptr));
}


#endif // Palette_HPP
