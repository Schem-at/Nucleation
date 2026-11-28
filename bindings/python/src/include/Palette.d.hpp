#ifndef NUCLEATION_Palette_D_HPP
#define NUCLEATION_Palette_D_HPP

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
namespace capi { struct Palette; }
class Palette;
namespace capi { struct Schematic; }
class Schematic;
class ImageDither;
class ImageOrientation;
class NucleationError;
} // namespace nucleation



namespace nucleation {
namespace capi {
    struct Palette;
} // namespace capi
} // namespace

namespace nucleation {
/**
 * A set of colored blocks that color/gradient brushes snap their computed
 * colors to (nearest neighbor in Oklab space). Wraps an Arc'd
 * {@link crate::building::BlockPalette}; sharing one palette across many
 * brushes is cheap.
 */
class Palette {
public:

  /**
   * Opaque building blocks and full glass blocks, for material-aware imports.
   */
  inline static std::unique_ptr<nucleation::Palette> materials();

  /**
   * Keep only opaque blocks (`false`) or full glass blocks (`true`).
   * Includes/excludes remain respected. Returns an empty palette when
   * no suitable block exists; check `len()` before matching colours.
   */
  inline std::unique_ptr<nucleation::Palette> for_material(bool translucent) const;

  /**
   * Every block blockpedia knows a color for (the default palette
   * brushes use when none is set).
   */
  inline static std::unique_ptr<nucleation::Palette> all();

  /**
   * Only solid blocks: no transparency, gravity, tile entities, or
   * support requirements.
   */
  inline static std::unique_ptr<nucleation::Palette> solid();

  /**
   * Conservative structural set (full building blocks).
   */
  inline static std::unique_ptr<nucleation::Palette> structural();

  /**
   * Decorative set: allows stairs/slabs but no tile entities.
   */
  inline static std::unique_ptr<nucleation::Palette> decorative();

  /**
   * The 16 concrete colors (excludes concrete powder).
   */
  inline static std::unique_ptr<nucleation::Palette> concrete();

  /**
   * The 16 wool colors.
   */
  inline static std::unique_ptr<nucleation::Palette> wool();

  /**
   * Terracotta colors (excludes glazed variants).
   */
  inline static std::unique_ptr<nucleation::Palette> terracotta();

  /**
   * Genuinely gray blocks: opaque full cubes whose measured color
   * is near-neutral (low Oklab chroma) — judged from color data,
   * not names.
   */
  inline static std::unique_ptr<nucleation::Palette> grayscale();

  /**
   * The planks family — a natural light→dark wood ramp.
   */
  inline static std::unique_ptr<nucleation::Palette> wood();

  /**
   * A copy of this palette with ordered dithering enabled: brushes
   * snapping through it alternate between the two nearest blocks per
   * voxel (4x4 Bayer threshold, deterministic in position), which
   * reads as intermediate shades at a distance — the classic map-art
   * trick. Ramp and list queries are unaffected.
   */
  inline std::unique_ptr<nucleation::Palette> dithered() const;

  /**
   * A copy of this palette ordered by perceptual lightness (Oklab L,
   * dark → light). Combined with `block_ids_json`, gives a
   * ready-to-index ramp: `ids[i]` for intensity `i / (len - 1)`.
   */
  inline std::unique_ptr<nucleation::Palette> sorted_by_lightness() const;

  /**
   * JSON array of exactly `steps` DISTINCT block ids forming the
   * smoothest ramp this palette can make from (`r1`,`g1`,`b1`) to
   * (`r2`,`g2`,`b2`): targets are evenly spaced along the Oklab line
   * and blocks are chosen by a minimum-cost monotonic matching, so
   * off-hue blocks are penalized and no block repeats. Errors with
   * `InvalidArgument` when the palette has fewer than `steps` blocks,
   * `steps` is 0, or start equals end.
   */
  inline nucleation::diplomat::result<std::string, nucleation::NucleationError> ramp_ids_json(uint8_t r1, uint8_t g1, uint8_t b1, uint8_t r2, uint8_t g2, uint8_t b2, uint32_t steps) const;
  template<typename W>
  inline nucleation::diplomat::result<std::monostate, nucleation::NucleationError> ramp_ids_json_write(uint8_t r1, uint8_t g1, uint8_t b1, uint8_t r2, uint8_t g2, uint8_t b2, uint32_t steps, W& writeable_output) const;

  /**
   * JSON array of exactly `steps` block ids sampling the color
   * gradient from (`r1`,`g1`,`b1`) to (`r2`,`g2`,`b2`) in Oklab
   * space, each step snapped to this palette's closest block. Built
   * for value→block lookups (heatmaps, fractals): index the returned
   * list by `intensity * (steps - 1)`. Entries may repeat on coarse
   * palettes; errors with `NotFound` on an empty palette.
   */
  inline nucleation::diplomat::result<std::string, nucleation::NucleationError> gradient_ids_json(uint8_t r1, uint8_t g1, uint8_t b1, uint8_t r2, uint8_t g2, uint8_t b2, uint32_t steps) const;
  template<typename W>
  inline nucleation::diplomat::result<std::monostate, nucleation::NucleationError> gradient_ids_json_write(uint8_t r1, uint8_t g1, uint8_t b1, uint8_t r2, uint8_t g2, uint8_t b2, uint32_t steps, W& writeable_output) const;

  /**
   * JSON array of exactly `steps` block ids sampling an Oklab gradient
   * whose endpoints are the measured texture colors of `start_block`
   * and `end_block`. Errors with `NotFound` when either id is unknown
   * or has no measured color, or when this palette is empty.
   */
  inline nucleation::diplomat::result<std::string, nucleation::NucleationError> gradient_ids_between_blocks_json(std::string_view start_block, std::string_view end_block, uint32_t steps) const;
  template<typename W>
  inline nucleation::diplomat::result<std::monostate, nucleation::NucleationError> gradient_ids_between_blocks_json_write(std::string_view start_block, std::string_view end_block, uint32_t steps, W& writeable_output) const;

  /**
   * Custom palette from a JSON array of block ids, e.g.
   * `["minecraft:stone", "minecraft:oak_planks"]`. Ids blockpedia has
   * no color for are silently skipped — check `len` afterwards.
   */
  inline static nucleation::diplomat::result<std::unique_ptr<nucleation::Palette>, nucleation::NucleationError> from_block_ids(std::string_view ids_json);

  /**
   * Number of blocks in the palette.
   */
  inline size_t len() const;

  /**
   * The palette's block ids as a JSON array string.
   */
  inline std::string block_ids_json() const;
  template<typename W>
  inline void block_ids_json_write(W& writeable_output) const;

  /**
   * Position-aware dithered snap: the block for the given RGB at
   * voxel (x, y, z), alternating between the two nearest palette
   * blocks per position (4x4 Bayer) — the per-pixel entry point for
   * pixel art and image mapping. Deterministic. Errors with
   * `NotFound` on an empty palette.
   */
  inline nucleation::diplomat::result<std::string, nucleation::NucleationError> closest_block_dithered(uint8_t r, uint8_t g, uint8_t b, int32_t x, int32_t y, int32_t z) const;
  template<typename W>
  inline nucleation::diplomat::result<std::monostate, nucleation::NucleationError> closest_block_dithered_write(uint8_t r, uint8_t g, uint8_t b, int32_t x, int32_t y, int32_t z, W& writeable_output) const;

  /**
   * The palette block whose color is closest (Oklab distance) to the
   * given RGB. Errors with `NotFound` on an empty palette.
   */
  inline nucleation::diplomat::result<std::string, nucleation::NucleationError> closest_block(uint8_t r, uint8_t g, uint8_t b) const;
  template<typename W>
  inline nucleation::diplomat::result<std::monostate, nucleation::NucleationError> closest_block_write(uint8_t r, uint8_t g, uint8_t b, W& writeable_output) const;

  /**
   * Quantize a tightly packed RGBA8 image (`width * height * 4` bytes)
   * directly into a {@link Schematic} using this palette's Oklab matcher.
   * Pixels with `alpha < alpha_threshold` are skipped.
   */
  inline nucleation::diplomat::result<std::unique_ptr<nucleation::Schematic>, nucleation::NucleationError> quantize_rgba_to_schematic(nucleation::diplomat::span<const uint8_t> rgba, uint32_t width, uint32_t height, nucleation::ImageOrientation orientation, nucleation::ImageDither dither, uint8_t alpha_threshold) const;

    inline const nucleation::capi::Palette* AsFFI() const;
    inline nucleation::capi::Palette* AsFFI();
    inline static const nucleation::Palette* FromFFI(const nucleation::capi::Palette* ptr);
    inline static nucleation::Palette* FromFFI(nucleation::capi::Palette* ptr);
    inline static void operator delete(void* ptr);
private:
    Palette() = delete;
    Palette(const nucleation::Palette&) = delete;
    Palette(nucleation::Palette&&) noexcept = delete;
    Palette operator=(const nucleation::Palette&) = delete;
    Palette operator=(nucleation::Palette&&) noexcept = delete;
    static void operator delete[](void*, size_t) = delete;
};

} // namespace
#endif // NUCLEATION_Palette_D_HPP
