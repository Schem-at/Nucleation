#ifndef NUCLEATION_Grid2D_HPP
#define NUCLEATION_Grid2D_HPP

#include "Grid2D.d.hpp"

#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <memory>
#include <functional>
#include <optional>
#include <cstdlib>
#include "Field.hpp"
#include "GridColormap.hpp"
#include "NucleationError.hpp"
#include "Schematic.hpp"
#include "diplomat_runtime.hpp"


namespace nucleation {
namespace capi {
    extern "C" {

    typedef struct Grid2D_create_result {union {nucleation::capi::Grid2D* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_create_result;
    Grid2D_create_result Grid2D_create(uint32_t width, uint32_t height, float fill);

    typedef struct Grid2D_from_slice_result {union {nucleation::capi::Grid2D* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_from_slice_result;
    Grid2D_from_slice_result Grid2D_from_slice(uint32_t width, uint32_t height, nucleation::diplomat::capi::DiplomatF32View values);

    typedef struct Grid2D_from_field_result {union {nucleation::capi::Grid2D* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_from_field_result;
    Grid2D_from_field_result Grid2D_from_field(const nucleation::capi::Field* field, float min_x, float min_z, uint32_t width, uint32_t height, float y, float step);

    uint32_t Grid2D_width(const nucleation::capi::Grid2D* self);

    uint32_t Grid2D_height(const nucleation::capi::Grid2D* self);

    size_t Grid2D_len(const nucleation::capi::Grid2D* self);

    float Grid2D_get(const nucleation::capi::Grid2D* self, uint32_t x, uint32_t z);

    bool Grid2D_set(nucleation::capi::Grid2D* self, uint32_t x, uint32_t z, float value);

    float Grid2D_min_val(const nucleation::capi::Grid2D* self);

    float Grid2D_max_val(const nucleation::capi::Grid2D* self);

    size_t Grid2D_copy_data_into(const nucleation::capi::Grid2D* self, nucleation::diplomat::capi::DiplomatF32ViewMut out);

    size_t Grid2D_copy_rgba_into(const nucleation::capi::Grid2D* self, nucleation::capi::GridColormap colormap, nucleation::diplomat::capi::DiplomatU8ViewMut out);

    nucleation::capi::Grid2D* Grid2D_normalize(const nucleation::capi::Grid2D* self);

    nucleation::capi::Grid2D* Grid2D_clamp(const nucleation::capi::Grid2D* self, float lo, float hi);

    nucleation::capi::Grid2D* Grid2D_scale_offset(const nucleation::capi::Grid2D* self, float mul, float add);

    nucleation::capi::Grid2D* Grid2D_terrace(const nucleation::capi::Grid2D* self, uint32_t steps);

    typedef struct Grid2D_add_grid_result {union {nucleation::capi::Grid2D* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_add_grid_result;
    Grid2D_add_grid_result Grid2D_add_grid(const nucleation::capi::Grid2D* self, const nucleation::capi::Grid2D* other);

    typedef struct Grid2D_sub_grid_result {union {nucleation::capi::Grid2D* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_sub_grid_result;
    Grid2D_sub_grid_result Grid2D_sub_grid(const nucleation::capi::Grid2D* self, const nucleation::capi::Grid2D* other);

    typedef struct Grid2D_mul_grid_result {union {nucleation::capi::Grid2D* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_mul_grid_result;
    Grid2D_mul_grid_result Grid2D_mul_grid(const nucleation::capi::Grid2D* self, const nucleation::capi::Grid2D* other);

    typedef struct Grid2D_min_grid_result {union {nucleation::capi::Grid2D* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_min_grid_result;
    Grid2D_min_grid_result Grid2D_min_grid(const nucleation::capi::Grid2D* self, const nucleation::capi::Grid2D* other);

    typedef struct Grid2D_max_grid_result {union {nucleation::capi::Grid2D* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_max_grid_result;
    Grid2D_max_grid_result Grid2D_max_grid(const nucleation::capi::Grid2D* self, const nucleation::capi::Grid2D* other);

    typedef struct Grid2D_lerp_grid_result {union {nucleation::capi::Grid2D* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_lerp_grid_result;
    Grid2D_lerp_grid_result Grid2D_lerp_grid(const nucleation::capi::Grid2D* self, const nucleation::capi::Grid2D* other, float t);

    nucleation::capi::Grid2D* Grid2D_blur(const nucleation::capi::Grid2D* self, uint32_t radius);

    nucleation::capi::Grid2D* Grid2D_erode(const nucleation::capi::Grid2D* self, uint32_t iterations, float talus, float rate);

    typedef struct Grid2D_to_schematic_heightmap_result {union {nucleation::capi::Schematic* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_to_schematic_heightmap_result;
    Grid2D_to_schematic_heightmap_result Grid2D_to_schematic_heightmap(const nucleation::capi::Grid2D* self, float amplitude, int32_t base_y, int32_t water_y, nucleation::diplomat::capi::DiplomatStringView surface_block, nucleation::diplomat::capi::DiplomatStringView subsurface_block, nucleation::diplomat::capi::DiplomatStringView deep_block, nucleation::diplomat::capi::DiplomatStringView water_block);

    typedef struct Grid2D_to_schematic_biomes_result {union {nucleation::capi::Schematic* ok; nucleation::capi::NucleationError err;}; bool is_ok;} Grid2D_to_schematic_biomes_result;
    Grid2D_to_schematic_biomes_result Grid2D_to_schematic_biomes(const nucleation::capi::Grid2D* self, const nucleation::capi::Grid2D* moisture, float amplitude, int32_t base_y, int32_t water_y, nucleation::diplomat::capi::DiplomatStringView water_block, nucleation::diplomat::capi::DiplomatStringView biomes_json);

    void Grid2D_destroy(Grid2D* self);

    } // extern "C"
} // namespace capi
} // namespace

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError> nucleation::Grid2D::create(uint32_t width, uint32_t height, float fill) {
    auto result = nucleation::capi::Grid2D_create(width,
        height,
        fill);
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Grid2D>>(std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError> nucleation::Grid2D::from_slice(uint32_t width, uint32_t height, nucleation::diplomat::span<const float> values) {
    auto result = nucleation::capi::Grid2D_from_slice(width,
        height,
        {values.data(), values.size()});
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Grid2D>>(std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError> nucleation::Grid2D::from_field(const nucleation::Field& field, float min_x, float min_z, uint32_t width, uint32_t height, float y, float step) {
    auto result = nucleation::capi::Grid2D_from_field(field.AsFFI(),
        min_x,
        min_z,
        width,
        height,
        y,
        step);
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Grid2D>>(std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline uint32_t nucleation::Grid2D::width() const {
    auto result = nucleation::capi::Grid2D_width(this->AsFFI());
    return result;
}

inline uint32_t nucleation::Grid2D::height() const {
    auto result = nucleation::capi::Grid2D_height(this->AsFFI());
    return result;
}

inline size_t nucleation::Grid2D::len() const {
    auto result = nucleation::capi::Grid2D_len(this->AsFFI());
    return result;
}

inline float nucleation::Grid2D::get(uint32_t x, uint32_t z) const {
    auto result = nucleation::capi::Grid2D_get(this->AsFFI(),
        x,
        z);
    return result;
}

inline bool nucleation::Grid2D::set(uint32_t x, uint32_t z, float value) {
    auto result = nucleation::capi::Grid2D_set(this->AsFFI(),
        x,
        z,
        value);
    return result;
}

inline float nucleation::Grid2D::min_val() const {
    auto result = nucleation::capi::Grid2D_min_val(this->AsFFI());
    return result;
}

inline float nucleation::Grid2D::max_val() const {
    auto result = nucleation::capi::Grid2D_max_val(this->AsFFI());
    return result;
}

inline size_t nucleation::Grid2D::copy_data_into(nucleation::diplomat::span<float> out) const {
    auto result = nucleation::capi::Grid2D_copy_data_into(this->AsFFI(),
        {out.data(), out.size()});
    return result;
}

inline size_t nucleation::Grid2D::copy_rgba_into(nucleation::GridColormap colormap, nucleation::diplomat::span<uint8_t> out) const {
    auto result = nucleation::capi::Grid2D_copy_rgba_into(this->AsFFI(),
        colormap.AsFFI(),
        {out.data(), out.size()});
    return result;
}

inline std::unique_ptr<nucleation::Grid2D> nucleation::Grid2D::normalize() const {
    auto result = nucleation::capi::Grid2D_normalize(this->AsFFI());
    return std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result));
}

inline std::unique_ptr<nucleation::Grid2D> nucleation::Grid2D::clamp(float lo, float hi) const {
    auto result = nucleation::capi::Grid2D_clamp(this->AsFFI(),
        lo,
        hi);
    return std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result));
}

inline std::unique_ptr<nucleation::Grid2D> nucleation::Grid2D::scale_offset(float mul, float add) const {
    auto result = nucleation::capi::Grid2D_scale_offset(this->AsFFI(),
        mul,
        add);
    return std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result));
}

inline std::unique_ptr<nucleation::Grid2D> nucleation::Grid2D::terrace(uint32_t steps) const {
    auto result = nucleation::capi::Grid2D_terrace(this->AsFFI(),
        steps);
    return std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result));
}

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError> nucleation::Grid2D::add_grid(const nucleation::Grid2D& other) const {
    auto result = nucleation::capi::Grid2D_add_grid(this->AsFFI(),
        other.AsFFI());
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Grid2D>>(std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError> nucleation::Grid2D::sub_grid(const nucleation::Grid2D& other) const {
    auto result = nucleation::capi::Grid2D_sub_grid(this->AsFFI(),
        other.AsFFI());
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Grid2D>>(std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError> nucleation::Grid2D::mul_grid(const nucleation::Grid2D& other) const {
    auto result = nucleation::capi::Grid2D_mul_grid(this->AsFFI(),
        other.AsFFI());
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Grid2D>>(std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError> nucleation::Grid2D::min_grid(const nucleation::Grid2D& other) const {
    auto result = nucleation::capi::Grid2D_min_grid(this->AsFFI(),
        other.AsFFI());
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Grid2D>>(std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError> nucleation::Grid2D::max_grid(const nucleation::Grid2D& other) const {
    auto result = nucleation::capi::Grid2D_max_grid(this->AsFFI(),
        other.AsFFI());
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Grid2D>>(std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError> nucleation::Grid2D::lerp_grid(const nucleation::Grid2D& other, float t) const {
    auto result = nucleation::capi::Grid2D_lerp_grid(this->AsFFI(),
        other.AsFFI(),
        t);
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Grid2D>>(std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Grid2D>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline std::unique_ptr<nucleation::Grid2D> nucleation::Grid2D::blur(uint32_t radius) const {
    auto result = nucleation::capi::Grid2D_blur(this->AsFFI(),
        radius);
    return std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result));
}

inline std::unique_ptr<nucleation::Grid2D> nucleation::Grid2D::erode(uint32_t iterations, float talus, float rate) const {
    auto result = nucleation::capi::Grid2D_erode(this->AsFFI(),
        iterations,
        talus,
        rate);
    return std::unique_ptr<nucleation::Grid2D>(nucleation::Grid2D::FromFFI(result));
}

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Schematic>, nucleation::NucleationError> nucleation::Grid2D::to_schematic_heightmap(float amplitude, int32_t base_y, int32_t water_y, std::string_view surface_block, std::string_view subsurface_block, std::string_view deep_block, std::string_view water_block) const {
    auto result = nucleation::capi::Grid2D_to_schematic_heightmap(this->AsFFI(),
        amplitude,
        base_y,
        water_y,
        {surface_block.data(), surface_block.size()},
        {subsurface_block.data(), subsurface_block.size()},
        {deep_block.data(), deep_block.size()},
        {water_block.data(), water_block.size()});
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Schematic>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Schematic>>(std::unique_ptr<nucleation::Schematic>(nucleation::Schematic::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Schematic>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline nucleation::diplomat::result<std::unique_ptr<nucleation::Schematic>, nucleation::NucleationError> nucleation::Grid2D::to_schematic_biomes(const nucleation::Grid2D& moisture, float amplitude, int32_t base_y, int32_t water_y, std::string_view water_block, std::string_view biomes_json) const {
    auto result = nucleation::capi::Grid2D_to_schematic_biomes(this->AsFFI(),
        moisture.AsFFI(),
        amplitude,
        base_y,
        water_y,
        {water_block.data(), water_block.size()},
        {biomes_json.data(), biomes_json.size()});
    return result.is_ok ? nucleation::diplomat::result<std::unique_ptr<nucleation::Schematic>, nucleation::NucleationError>(nucleation::diplomat::Ok<std::unique_ptr<nucleation::Schematic>>(std::unique_ptr<nucleation::Schematic>(nucleation::Schematic::FromFFI(result.ok)))) : nucleation::diplomat::result<std::unique_ptr<nucleation::Schematic>, nucleation::NucleationError>(nucleation::diplomat::Err<nucleation::NucleationError>(nucleation::NucleationError::FromFFI(result.err)));
}

inline const nucleation::capi::Grid2D* nucleation::Grid2D::AsFFI() const {
    return reinterpret_cast<const nucleation::capi::Grid2D*>(this);
}

inline nucleation::capi::Grid2D* nucleation::Grid2D::AsFFI() {
    return reinterpret_cast<nucleation::capi::Grid2D*>(this);
}

inline const nucleation::Grid2D* nucleation::Grid2D::FromFFI(const nucleation::capi::Grid2D* ptr) {
    return reinterpret_cast<const nucleation::Grid2D*>(ptr);
}

inline nucleation::Grid2D* nucleation::Grid2D::FromFFI(nucleation::capi::Grid2D* ptr) {
    return reinterpret_cast<nucleation::Grid2D*>(ptr);
}

inline void nucleation::Grid2D::operator delete(void* ptr) {
    nucleation::capi::Grid2D_destroy(reinterpret_cast<nucleation::capi::Grid2D*>(ptr));
}


#endif // NUCLEATION_Grid2D_HPP
