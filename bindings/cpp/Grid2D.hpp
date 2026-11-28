#ifndef Grid2D_HPP
#define Grid2D_HPP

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


namespace diplomat {
namespace capi {
    extern "C" {

    typedef struct Grid2D_create_result {union {diplomat::capi::Grid2D* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_create_result;
    Grid2D_create_result Grid2D_create(uint32_t width, uint32_t height, float fill);

    typedef struct Grid2D_from_slice_result {union {diplomat::capi::Grid2D* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_from_slice_result;
    Grid2D_from_slice_result Grid2D_from_slice(uint32_t width, uint32_t height, diplomat::capi::DiplomatF32View values);

    typedef struct Grid2D_from_field_result {union {diplomat::capi::Grid2D* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_from_field_result;
    Grid2D_from_field_result Grid2D_from_field(const diplomat::capi::Field* field, float min_x, float min_z, uint32_t width, uint32_t height, float y, float step);

    uint32_t Grid2D_width(const diplomat::capi::Grid2D* self);

    uint32_t Grid2D_height(const diplomat::capi::Grid2D* self);

    size_t Grid2D_len(const diplomat::capi::Grid2D* self);

    float Grid2D_get(const diplomat::capi::Grid2D* self, uint32_t x, uint32_t z);

    bool Grid2D_set(diplomat::capi::Grid2D* self, uint32_t x, uint32_t z, float value);

    float Grid2D_min_val(const diplomat::capi::Grid2D* self);

    float Grid2D_max_val(const diplomat::capi::Grid2D* self);

    size_t Grid2D_copy_data_into(const diplomat::capi::Grid2D* self, diplomat::capi::DiplomatF32ViewMut out);

    size_t Grid2D_copy_rgba_into(const diplomat::capi::Grid2D* self, diplomat::capi::GridColormap colormap, diplomat::capi::DiplomatU8ViewMut out);

    diplomat::capi::Grid2D* Grid2D_normalize(const diplomat::capi::Grid2D* self);

    diplomat::capi::Grid2D* Grid2D_clamp(const diplomat::capi::Grid2D* self, float lo, float hi);

    diplomat::capi::Grid2D* Grid2D_scale_offset(const diplomat::capi::Grid2D* self, float mul, float add);

    diplomat::capi::Grid2D* Grid2D_terrace(const diplomat::capi::Grid2D* self, uint32_t steps);

    typedef struct Grid2D_add_grid_result {union {diplomat::capi::Grid2D* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_add_grid_result;
    Grid2D_add_grid_result Grid2D_add_grid(const diplomat::capi::Grid2D* self, const diplomat::capi::Grid2D* other);

    typedef struct Grid2D_sub_grid_result {union {diplomat::capi::Grid2D* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_sub_grid_result;
    Grid2D_sub_grid_result Grid2D_sub_grid(const diplomat::capi::Grid2D* self, const diplomat::capi::Grid2D* other);

    typedef struct Grid2D_mul_grid_result {union {diplomat::capi::Grid2D* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_mul_grid_result;
    Grid2D_mul_grid_result Grid2D_mul_grid(const diplomat::capi::Grid2D* self, const diplomat::capi::Grid2D* other);

    typedef struct Grid2D_min_grid_result {union {diplomat::capi::Grid2D* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_min_grid_result;
    Grid2D_min_grid_result Grid2D_min_grid(const diplomat::capi::Grid2D* self, const diplomat::capi::Grid2D* other);

    typedef struct Grid2D_max_grid_result {union {diplomat::capi::Grid2D* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_max_grid_result;
    Grid2D_max_grid_result Grid2D_max_grid(const diplomat::capi::Grid2D* self, const diplomat::capi::Grid2D* other);

    typedef struct Grid2D_lerp_grid_result {union {diplomat::capi::Grid2D* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_lerp_grid_result;
    Grid2D_lerp_grid_result Grid2D_lerp_grid(const diplomat::capi::Grid2D* self, const diplomat::capi::Grid2D* other, float t);

    diplomat::capi::Grid2D* Grid2D_blur(const diplomat::capi::Grid2D* self, uint32_t radius);

    diplomat::capi::Grid2D* Grid2D_erode(const diplomat::capi::Grid2D* self, uint32_t iterations, float talus, float rate);

    typedef struct Grid2D_to_schematic_heightmap_result {union {diplomat::capi::Schematic* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_to_schematic_heightmap_result;
    Grid2D_to_schematic_heightmap_result Grid2D_to_schematic_heightmap(const diplomat::capi::Grid2D* self, float amplitude, int32_t base_y, int32_t water_y, diplomat::capi::DiplomatStringView surface_block, diplomat::capi::DiplomatStringView subsurface_block, diplomat::capi::DiplomatStringView deep_block, diplomat::capi::DiplomatStringView water_block);

    typedef struct Grid2D_to_schematic_biomes_result {union {diplomat::capi::Schematic* ok; diplomat::capi::NucleationError err;}; bool is_ok;} Grid2D_to_schematic_biomes_result;
    Grid2D_to_schematic_biomes_result Grid2D_to_schematic_biomes(const diplomat::capi::Grid2D* self, const diplomat::capi::Grid2D* moisture, float amplitude, int32_t base_y, int32_t water_y, diplomat::capi::DiplomatStringView water_block, diplomat::capi::DiplomatStringView biomes_json);

    void Grid2D_destroy(Grid2D* self);

    } // extern "C"
} // namespace capi
} // namespace

inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> Grid2D::create(uint32_t width, uint32_t height, float fill) {
    auto result = diplomat::capi::Grid2D_create(width,
        height,
        fill);
    return result.is_ok ? diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Ok<std::unique_ptr<Grid2D>>(std::unique_ptr<Grid2D>(Grid2D::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> Grid2D::from_slice(uint32_t width, uint32_t height, diplomat::span<const float> values) {
    auto result = diplomat::capi::Grid2D_from_slice(width,
        height,
        {values.data(), values.size()});
    return result.is_ok ? diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Ok<std::unique_ptr<Grid2D>>(std::unique_ptr<Grid2D>(Grid2D::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> Grid2D::from_field(const Field& field, float min_x, float min_z, uint32_t width, uint32_t height, float y, float step) {
    auto result = diplomat::capi::Grid2D_from_field(field.AsFFI(),
        min_x,
        min_z,
        width,
        height,
        y,
        step);
    return result.is_ok ? diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Ok<std::unique_ptr<Grid2D>>(std::unique_ptr<Grid2D>(Grid2D::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline uint32_t Grid2D::width() const {
    auto result = diplomat::capi::Grid2D_width(this->AsFFI());
    return result;
}

inline uint32_t Grid2D::height() const {
    auto result = diplomat::capi::Grid2D_height(this->AsFFI());
    return result;
}

inline size_t Grid2D::len() const {
    auto result = diplomat::capi::Grid2D_len(this->AsFFI());
    return result;
}

inline float Grid2D::get(uint32_t x, uint32_t z) const {
    auto result = diplomat::capi::Grid2D_get(this->AsFFI(),
        x,
        z);
    return result;
}

inline bool Grid2D::set(uint32_t x, uint32_t z, float value) {
    auto result = diplomat::capi::Grid2D_set(this->AsFFI(),
        x,
        z,
        value);
    return result;
}

inline float Grid2D::min_val() const {
    auto result = diplomat::capi::Grid2D_min_val(this->AsFFI());
    return result;
}

inline float Grid2D::max_val() const {
    auto result = diplomat::capi::Grid2D_max_val(this->AsFFI());
    return result;
}

inline size_t Grid2D::copy_data_into(diplomat::span<float> out) const {
    auto result = diplomat::capi::Grid2D_copy_data_into(this->AsFFI(),
        {out.data(), out.size()});
    return result;
}

inline size_t Grid2D::copy_rgba_into(GridColormap colormap, diplomat::span<uint8_t> out) const {
    auto result = diplomat::capi::Grid2D_copy_rgba_into(this->AsFFI(),
        colormap.AsFFI(),
        {out.data(), out.size()});
    return result;
}

inline std::unique_ptr<Grid2D> Grid2D::normalize() const {
    auto result = diplomat::capi::Grid2D_normalize(this->AsFFI());
    return std::unique_ptr<Grid2D>(Grid2D::FromFFI(result));
}

inline std::unique_ptr<Grid2D> Grid2D::clamp(float lo, float hi) const {
    auto result = diplomat::capi::Grid2D_clamp(this->AsFFI(),
        lo,
        hi);
    return std::unique_ptr<Grid2D>(Grid2D::FromFFI(result));
}

inline std::unique_ptr<Grid2D> Grid2D::scale_offset(float mul, float add) const {
    auto result = diplomat::capi::Grid2D_scale_offset(this->AsFFI(),
        mul,
        add);
    return std::unique_ptr<Grid2D>(Grid2D::FromFFI(result));
}

inline std::unique_ptr<Grid2D> Grid2D::terrace(uint32_t steps) const {
    auto result = diplomat::capi::Grid2D_terrace(this->AsFFI(),
        steps);
    return std::unique_ptr<Grid2D>(Grid2D::FromFFI(result));
}

inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> Grid2D::add_grid(const Grid2D& other) const {
    auto result = diplomat::capi::Grid2D_add_grid(this->AsFFI(),
        other.AsFFI());
    return result.is_ok ? diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Ok<std::unique_ptr<Grid2D>>(std::unique_ptr<Grid2D>(Grid2D::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> Grid2D::sub_grid(const Grid2D& other) const {
    auto result = diplomat::capi::Grid2D_sub_grid(this->AsFFI(),
        other.AsFFI());
    return result.is_ok ? diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Ok<std::unique_ptr<Grid2D>>(std::unique_ptr<Grid2D>(Grid2D::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> Grid2D::mul_grid(const Grid2D& other) const {
    auto result = diplomat::capi::Grid2D_mul_grid(this->AsFFI(),
        other.AsFFI());
    return result.is_ok ? diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Ok<std::unique_ptr<Grid2D>>(std::unique_ptr<Grid2D>(Grid2D::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> Grid2D::min_grid(const Grid2D& other) const {
    auto result = diplomat::capi::Grid2D_min_grid(this->AsFFI(),
        other.AsFFI());
    return result.is_ok ? diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Ok<std::unique_ptr<Grid2D>>(std::unique_ptr<Grid2D>(Grid2D::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> Grid2D::max_grid(const Grid2D& other) const {
    auto result = diplomat::capi::Grid2D_max_grid(this->AsFFI(),
        other.AsFFI());
    return result.is_ok ? diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Ok<std::unique_ptr<Grid2D>>(std::unique_ptr<Grid2D>(Grid2D::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> Grid2D::lerp_grid(const Grid2D& other, float t) const {
    auto result = diplomat::capi::Grid2D_lerp_grid(this->AsFFI(),
        other.AsFFI(),
        t);
    return result.is_ok ? diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Ok<std::unique_ptr<Grid2D>>(std::unique_ptr<Grid2D>(Grid2D::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Grid2D>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline std::unique_ptr<Grid2D> Grid2D::blur(uint32_t radius) const {
    auto result = diplomat::capi::Grid2D_blur(this->AsFFI(),
        radius);
    return std::unique_ptr<Grid2D>(Grid2D::FromFFI(result));
}

inline std::unique_ptr<Grid2D> Grid2D::erode(uint32_t iterations, float talus, float rate) const {
    auto result = diplomat::capi::Grid2D_erode(this->AsFFI(),
        iterations,
        talus,
        rate);
    return std::unique_ptr<Grid2D>(Grid2D::FromFFI(result));
}

inline diplomat::result<std::unique_ptr<Schematic>, NucleationError> Grid2D::to_schematic_heightmap(float amplitude, int32_t base_y, int32_t water_y, std::string_view surface_block, std::string_view subsurface_block, std::string_view deep_block, std::string_view water_block) const {
    auto result = diplomat::capi::Grid2D_to_schematic_heightmap(this->AsFFI(),
        amplitude,
        base_y,
        water_y,
        {surface_block.data(), surface_block.size()},
        {subsurface_block.data(), subsurface_block.size()},
        {deep_block.data(), deep_block.size()},
        {water_block.data(), water_block.size()});
    return result.is_ok ? diplomat::result<std::unique_ptr<Schematic>, NucleationError>(diplomat::Ok<std::unique_ptr<Schematic>>(std::unique_ptr<Schematic>(Schematic::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Schematic>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline diplomat::result<std::unique_ptr<Schematic>, NucleationError> Grid2D::to_schematic_biomes(const Grid2D& moisture, float amplitude, int32_t base_y, int32_t water_y, std::string_view water_block, std::string_view biomes_json) const {
    auto result = diplomat::capi::Grid2D_to_schematic_biomes(this->AsFFI(),
        moisture.AsFFI(),
        amplitude,
        base_y,
        water_y,
        {water_block.data(), water_block.size()},
        {biomes_json.data(), biomes_json.size()});
    return result.is_ok ? diplomat::result<std::unique_ptr<Schematic>, NucleationError>(diplomat::Ok<std::unique_ptr<Schematic>>(std::unique_ptr<Schematic>(Schematic::FromFFI(result.ok)))) : diplomat::result<std::unique_ptr<Schematic>, NucleationError>(diplomat::Err<NucleationError>(NucleationError::FromFFI(result.err)));
}

inline const diplomat::capi::Grid2D* Grid2D::AsFFI() const {
    return reinterpret_cast<const diplomat::capi::Grid2D*>(this);
}

inline diplomat::capi::Grid2D* Grid2D::AsFFI() {
    return reinterpret_cast<diplomat::capi::Grid2D*>(this);
}

inline const Grid2D* Grid2D::FromFFI(const diplomat::capi::Grid2D* ptr) {
    return reinterpret_cast<const Grid2D*>(ptr);
}

inline Grid2D* Grid2D::FromFFI(diplomat::capi::Grid2D* ptr) {
    return reinterpret_cast<Grid2D*>(ptr);
}

inline void Grid2D::operator delete(void* ptr) {
    diplomat::capi::Grid2D_destroy(reinterpret_cast<diplomat::capi::Grid2D*>(ptr));
}


#endif // Grid2D_HPP
