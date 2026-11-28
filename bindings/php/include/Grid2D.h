#ifndef Grid2D_H
#define Grid2D_H

#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include "diplomat_runtime.h"

#include "Field.d.h"
#include "GridColormap.d.h"
#include "NucleationError.d.h"
#include "Schematic.d.h"

#include "Grid2D.d.h"






typedef struct Grid2D_create_result {union {Grid2D* ok; NucleationError err;}; bool is_ok;} Grid2D_create_result;
Grid2D_create_result Grid2D_create(uint32_t width, uint32_t height, float fill);

typedef struct Grid2D_from_slice_result {union {Grid2D* ok; NucleationError err;}; bool is_ok;} Grid2D_from_slice_result;
Grid2D_from_slice_result Grid2D_from_slice(uint32_t width, uint32_t height, DiplomatF32View values);

typedef struct Grid2D_from_field_result {union {Grid2D* ok; NucleationError err;}; bool is_ok;} Grid2D_from_field_result;
Grid2D_from_field_result Grid2D_from_field(const Field* field, float min_x, float min_z, uint32_t width, uint32_t height, float y, float step);

uint32_t Grid2D_width(const Grid2D* self);

uint32_t Grid2D_height(const Grid2D* self);

size_t Grid2D_len(const Grid2D* self);

float Grid2D_get(const Grid2D* self, uint32_t x, uint32_t z);

bool Grid2D_set(Grid2D* self, uint32_t x, uint32_t z, float value);

float Grid2D_min_val(const Grid2D* self);

float Grid2D_max_val(const Grid2D* self);

size_t Grid2D_copy_data_into(const Grid2D* self, DiplomatF32ViewMut out);

size_t Grid2D_copy_rgba_into(const Grid2D* self, GridColormap colormap, DiplomatU8ViewMut out);

Grid2D* Grid2D_normalize(const Grid2D* self);

Grid2D* Grid2D_clamp(const Grid2D* self, float lo, float hi);

Grid2D* Grid2D_scale_offset(const Grid2D* self, float mul, float add);

Grid2D* Grid2D_terrace(const Grid2D* self, uint32_t steps);

typedef struct Grid2D_add_grid_result {union {Grid2D* ok; NucleationError err;}; bool is_ok;} Grid2D_add_grid_result;
Grid2D_add_grid_result Grid2D_add_grid(const Grid2D* self, const Grid2D* other);

typedef struct Grid2D_sub_grid_result {union {Grid2D* ok; NucleationError err;}; bool is_ok;} Grid2D_sub_grid_result;
Grid2D_sub_grid_result Grid2D_sub_grid(const Grid2D* self, const Grid2D* other);

typedef struct Grid2D_mul_grid_result {union {Grid2D* ok; NucleationError err;}; bool is_ok;} Grid2D_mul_grid_result;
Grid2D_mul_grid_result Grid2D_mul_grid(const Grid2D* self, const Grid2D* other);

typedef struct Grid2D_min_grid_result {union {Grid2D* ok; NucleationError err;}; bool is_ok;} Grid2D_min_grid_result;
Grid2D_min_grid_result Grid2D_min_grid(const Grid2D* self, const Grid2D* other);

typedef struct Grid2D_max_grid_result {union {Grid2D* ok; NucleationError err;}; bool is_ok;} Grid2D_max_grid_result;
Grid2D_max_grid_result Grid2D_max_grid(const Grid2D* self, const Grid2D* other);

typedef struct Grid2D_lerp_grid_result {union {Grid2D* ok; NucleationError err;}; bool is_ok;} Grid2D_lerp_grid_result;
Grid2D_lerp_grid_result Grid2D_lerp_grid(const Grid2D* self, const Grid2D* other, float t);

Grid2D* Grid2D_blur(const Grid2D* self, uint32_t radius);

Grid2D* Grid2D_erode(const Grid2D* self, uint32_t iterations, float talus, float rate);

typedef struct Grid2D_to_schematic_heightmap_result {union {Schematic* ok; NucleationError err;}; bool is_ok;} Grid2D_to_schematic_heightmap_result;
Grid2D_to_schematic_heightmap_result Grid2D_to_schematic_heightmap(const Grid2D* self, float amplitude, int32_t base_y, int32_t water_y, DiplomatStringView surface_block, DiplomatStringView subsurface_block, DiplomatStringView deep_block, DiplomatStringView water_block);

typedef struct Grid2D_to_schematic_biomes_result {union {Schematic* ok; NucleationError err;}; bool is_ok;} Grid2D_to_schematic_biomes_result;
Grid2D_to_schematic_biomes_result Grid2D_to_schematic_biomes(const Grid2D* self, const Grid2D* moisture, float amplitude, int32_t base_y, int32_t water_y, DiplomatStringView water_block, DiplomatStringView biomes_json);

void Grid2D_destroy(Grid2D* self);





#endif // Grid2D_H
