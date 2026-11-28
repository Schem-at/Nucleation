#ifndef Grid2D_D_HPP
#define Grid2D_D_HPP

#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <memory>
#include <functional>
#include <optional>
#include <cstdlib>
#include "diplomat_runtime.hpp"

namespace diplomat::capi { struct Field; }
class Field;
namespace diplomat::capi { struct Schematic; }
class Schematic;
class GridColormap;
class NucleationError;




namespace diplomat {
namespace capi {
    struct Grid2D;
} // namespace capi
} // namespace

/**
 * Vectorized Rust-backed 2D scalar heightmap/field buffer (`width × height`).
 */
class Grid2D {
public:

  /**
   * Create a `width × height` grid initialized to `fill`.
   */
  inline static diplomat::result<std::unique_ptr<Grid2D>, NucleationError> create(uint32_t width, uint32_t height, float fill);

  /**
   * Create a `width × height` grid from flat row-major (`z * width + x`) `f32` values.
   */
  inline static diplomat::result<std::unique_ptr<Grid2D>, NucleationError> from_slice(uint32_t width, uint32_t height, diplomat::span<const float> values);

  /**
   * Sample any Nucleation {@link Field} on a 2D `width × height` grid at elevation `y`.
   */
  inline static diplomat::result<std::unique_ptr<Grid2D>, NucleationError> from_field(const Field& field, float min_x, float min_z, uint32_t width, uint32_t height, float y, float step);

  inline uint32_t width() const;

  inline uint32_t height() const;

  inline size_t len() const;

  inline float get(uint32_t x, uint32_t z) const;

  inline bool set(uint32_t x, uint32_t z, float value);

  inline float min_val() const;

  inline float max_val() const;

  /**
   * Copy the flat row-major `f32` samples into `out`, returning the number of floats written.
   */
  inline size_t copy_data_into(diplomat::span<float> out) const;

  /**
   * Render the normalized grid as RGBA8 pixels into `out` (`width * height * 4` bytes).
   * Returns the number of bytes written.
   */
  inline size_t copy_rgba_into(GridColormap colormap, diplomat::span<uint8_t> out) const;

  inline std::unique_ptr<Grid2D> normalize() const;

  inline std::unique_ptr<Grid2D> clamp(float lo, float hi) const;

  inline std::unique_ptr<Grid2D> scale_offset(float mul, float add) const;

  inline std::unique_ptr<Grid2D> terrace(uint32_t steps) const;

  inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> add_grid(const Grid2D& other) const;

  inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> sub_grid(const Grid2D& other) const;

  inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> mul_grid(const Grid2D& other) const;

  inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> min_grid(const Grid2D& other) const;

  inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> max_grid(const Grid2D& other) const;

  inline diplomat::result<std::unique_ptr<Grid2D>, NucleationError> lerp_grid(const Grid2D& other, float t) const;

  inline std::unique_ptr<Grid2D> blur(uint32_t radius) const;

  /**
   * Fast 4-neighbour thermal erosion over the heightmap.
   */
  inline std::unique_ptr<Grid2D> erode(uint32_t iterations, float talus, float rate) const;

  /**
   * Materialize a layered terrain {@link Schematic} directly from this heightmap.
   */
  inline diplomat::result<std::unique_ptr<Schematic>, NucleationError> to_schematic_heightmap(float amplitude, int32_t base_y, int32_t water_y, std::string_view surface_block, std::string_view subsurface_block, std::string_view deep_block, std::string_view water_block) const;

  /**
   * Materialize a multi-biome terrain {@link Schematic} using elevation (`self`),
   * `moisture`, and a JSON array of biome rules:
   * `[{"max_elev":0.35,"surface":"minecraft:sand","subsurface":"minecraft:sandstone"}, ...]`.
   */
  inline diplomat::result<std::unique_ptr<Schematic>, NucleationError> to_schematic_biomes(const Grid2D& moisture, float amplitude, int32_t base_y, int32_t water_y, std::string_view water_block, std::string_view biomes_json) const;

    inline const diplomat::capi::Grid2D* AsFFI() const;
    inline diplomat::capi::Grid2D* AsFFI();
    inline static const Grid2D* FromFFI(const diplomat::capi::Grid2D* ptr);
    inline static Grid2D* FromFFI(diplomat::capi::Grid2D* ptr);
    inline static void operator delete(void* ptr);
private:
    Grid2D() = delete;
    Grid2D(const Grid2D&) = delete;
    Grid2D(Grid2D&&) noexcept = delete;
    Grid2D operator=(const Grid2D&) = delete;
    Grid2D operator=(Grid2D&&) noexcept = delete;
    static void operator delete[](void*, size_t) = delete;
};


#endif // Grid2D_D_HPP
