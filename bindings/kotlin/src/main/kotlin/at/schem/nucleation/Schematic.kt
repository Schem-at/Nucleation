package at.schem.nucleation;
import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.Structure

internal interface SchematicLib: Library {
    fun Schematic_destroy(handle: Pointer)
    fun Schematic_create(name: Slice): Pointer
    fun Schematic_clear_contents(handle: Pointer): Unit
    fun Schematic_deep_clone(handle: Pointer): Pointer
    fun Schematic_inspect_transform_plan_json(handle: Pointer, planJson: Slice, write: Pointer): ResultUnitInt
    fun Schematic_apply_transform_plan_json(handle: Pointer, planJson: Slice, write: Pointer): ResultUnitInt
    fun Schematic_canonicalize_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_inspect_registry_safe_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_split_connected_attach_nearby(handle: Pointer, minStandaloneBlocks: FFIUint32, maxAirGap: FFIUint32): Pointer
    fun Schematic_dimensions(handle: Pointer): DimensionsNative
    fun Schematic_set_block(handle: Pointer, x: Int, y: Int, z: Int, blockName: Slice): ResultByteInt
    fun Schematic_get_block_name(handle: Pointer, x: Int, y: Int, z: Int, write: Pointer): ResultUnitInt
    fun Schematic_save_to_file(handle: Pointer, path: Slice): ResultUnitInt
    fun Schematic_save(handle: Pointer, path: Slice): ResultUnitInt
    fun Schematic_load_from_file(path: Slice): ResultPointerInt
    fun Schematic_open(path: Slice): ResultPointerInt
    fun Schematic_from_data(data: Slice): ResultPointerInt
    fun Schematic_from_data_bounded(data: Slice, limitsJson: Slice): ResultPointerInt
    fun Schematic_from_litematic(data: Slice): ResultPointerInt
    fun Schematic_to_litematic_b64(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_to_litematic_bytes(handle: Pointer): ResultPointerInt
    fun Schematic_from_schematic(data: Slice): ResultPointerInt
    fun Schematic_to_schematic_b64(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_to_schematic_bytes(handle: Pointer): ResultPointerInt
    fun Schematic_simulation_origin_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_from_structure_nbt(data: Slice): ResultPointerInt
    fun Schematic_to_structure_nbt_bytes(handle: Pointer): ResultPointerInt
    fun Schematic_from_snapshot(data: Slice): ResultPointerInt
    fun Schematic_to_snapshot_b64(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_to_snapshot_bytes(handle: Pointer): ResultPointerInt
    fun Schematic_from_mcstructure(data: Slice): ResultPointerInt
    fun Schematic_to_mcstructure_b64(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_from_mca(data: Slice): ResultPointerInt
    fun Schematic_from_mca_bounded(data: Slice, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int): ResultPointerInt
    fun Schematic_from_world_zip(data: Slice): ResultPointerInt
    fun Schematic_from_world_zip_bounded(data: Slice, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int): ResultPointerInt
    fun Schematic_from_world_directory(path: Slice): ResultPointerInt
    fun Schematic_from_world_directory_bounded(path: Slice, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int): ResultPointerInt
    fun Schematic_to_world_json(handle: Pointer, optionsJson: Slice, write: Pointer): ResultUnitInt
    fun Schematic_save_world(handle: Pointer, directory: Slice, optionsJson: Slice): ResultUnitInt
    fun Schematic_to_world_zip_b64(handle: Pointer, optionsJson: Slice, write: Pointer): ResultUnitInt
    fun Schematic_set_block_with_properties(handle: Pointer, x: Int, y: Int, z: Int, blockName: Slice, propertiesJson: Slice): ResultUnitInt
    fun Schematic_set_block_from_string(handle: Pointer, x: Int, y: Int, z: Int, blockString: Slice): ResultUnitInt
    fun Schematic_prepare_block(handle: Pointer, blockName: Slice): ResultIntInt
    fun Schematic_place(handle: Pointer, x: Int, y: Int, z: Int, paletteIndex: Int): ResultUnitInt
    fun Schematic_set_blocks_raw(handle: Pointer, data: Slice): ResultIntInt
    fun Schematic_set_blocks(handle: Pointer, positions: Slice, blockName: Slice): ResultIntInt
    fun Schematic_set_blocks_indexed(handle: Pointer, positions: Slice, indices: Slice, paletteJson: Slice): ResultIntInt
    fun Schematic_set_blocks_simulated(handle: Pointer, positions: Slice, blockName: Slice): ResultIntInt
    fun Schematic_set_blocks_simulated_full_world(handle: Pointer, positions: Slice, blockName: Slice): ResultIntInt
    fun Schematic_get_blocks_json(handle: Pointer, positions: Slice, write: Pointer): ResultUnitInt
    fun Schematic_stamp_box(handle: Pointer, source: Pointer, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int, targetX: Int, targetY: Int, targetZ: Int, excludedBlocksJson: Slice): ResultUnitInt
    fun Schematic_stamp_region(handle: Pointer, source: Pointer, sourceRegionName: Slice, targetX: Int, targetY: Int, targetZ: Int, excludedBlocksJson: Slice): ResultUnitInt
    fun Schematic_copy_region(handle: Pointer, source: Pointer, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int, targetX: Int, targetY: Int, targetZ: Int, excludedBlocksJson: Slice): ResultUnitInt
    fun Schematic_get_block(handle: Pointer, x: Int, y: Int, z: Int): ResultPointerInt
    fun Schematic_get_block_with_properties(handle: Pointer, x: Int, y: Int, z: Int): ResultPointerInt
    fun Schematic_get_block_in_region(handle: Pointer, regionName: Slice, x: Int, y: Int, z: Int): ResultPointerInt
    fun Schematic_get_block_string_in_region(handle: Pointer, regionName: Slice, x: Int, y: Int, z: Int, write: Pointer): ResultUnitInt
    fun Schematic_get_block_string(handle: Pointer, x: Int, y: Int, z: Int, write: Pointer): ResultUnitInt
    fun Schematic_get_block_entity_json(handle: Pointer, x: Int, y: Int, z: Int, write: Pointer): ResultUnitInt
    fun Schematic_get_block_entity_json_in_region(handle: Pointer, regionName: Slice, x: Int, y: Int, z: Int, write: Pointer): ResultUnitInt
    fun Schematic_get_all_block_entities_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_entity_count(handle: Pointer): FFIUint32
    fun Schematic_get_entities_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_add_entity(handle: Pointer, id: Slice, x: Double, y: Double, z: Double, nbtJson: Slice): ResultUnitInt
    fun Schematic_add_armor_stand(handle: Pointer, x: Double, y: Double, z: Double, yaw: Float, armorMaterial: Slice): ResultUnitInt
    fun Schematic_remove_entity(handle: Pointer, index: FFIUint32): ResultUnitInt
    fun Schematic_canonical_data_version(): Int
    fun Schematic_convert_to_data_version(handle: Pointer, targetDataVersion: Int, sourceDataVersion: Int, write: Pointer): Unit
    fun Schematic_convert_to_version(handle: Pointer, targetDataVersion: Int, write: Pointer): Unit
    fun Schematic_source_data_version(handle: Pointer): Int
    fun Schematic_set_source_data_version(handle: Pointer, version: Int): Unit
    fun Schematic_to_litematic_for_version_json(handle: Pointer, targetDataVersion: Int, write: Pointer): ResultUnitInt
    fun Schematic_get_block_entity_snbt(handle: Pointer, x: Int, y: Int, z: Int, write: Pointer): ResultUnitInt
    fun Schematic_set_block_entity(handle: Pointer, x: Int, y: Int, z: Int, id: Slice, snbt: Slice): ResultUnitInt
    fun Schematic_remove_block_entity(handle: Pointer, x: Int, y: Int, z: Int): ResultUnitInt
    fun Schematic_get_all_block_entities_snbt_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_get_entities_snbt_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_add_entity_from_snbt(handle: Pointer, snbt: Slice): ResultUnitInt
    fun Schematic_get_all_blocks_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_get_region_non_air_blocks_json(handle: Pointer, regionName: Slice, write: Pointer): ResultUnitInt
    fun Schematic_get_non_air_blocks_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_count_blocks_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_replace_blocks_json(handle: Pointer, mapJson: Slice): ResultFFIUint64Int
    fun Schematic_non_air_blocks_packed_b64(handle: Pointer, write: Pointer): Unit
    fun Schematic_get_chunk_blocks_json(handle: Pointer, offsetX: Int, offsetY: Int, offsetZ: Int, width: Int, height: Int, length: Int, write: Pointer): Unit
    fun Schematic_get_chunk_non_air_blocks_json(handle: Pointer, offsetX: Int, offsetY: Int, offsetZ: Int, width: Int, height: Int, length: Int, write: Pointer): ResultUnitInt
    fun Schematic_render_regions_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_region_block_indices(handle: Pointer, regionName: Slice, start: FFIUint32, out: Slice): ResultFFIUint32Int
    fun Schematic_get_chunks_json(handle: Pointer, chunkWidth: Int, chunkHeight: Int, chunkLength: Int, write: Pointer): Unit
    fun Schematic_get_chunks_with_strategy_json(handle: Pointer, chunkWidth: Int, chunkHeight: Int, chunkLength: Int, strategy: Slice, cameraX: Float, cameraY: Float, cameraZ: Float, write: Pointer): Unit
    fun Schematic_block_count(handle: Pointer): Int
    fun Schematic_volume(handle: Pointer): Int
    fun Schematic_region_names_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_debug_info(handle: Pointer, write: Pointer): Unit
    fun Schematic_print_string(handle: Pointer, write: Pointer): Unit
    fun Schematic_print_schematic_string(handle: Pointer, write: Pointer): Unit
    fun Schematic_debug_string(handle: Pointer, write: Pointer): Unit
    fun Schematic_debug_json_string(handle: Pointer, write: Pointer): Unit
    fun Schematic_name(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_set_name(handle: Pointer, name: Slice): ResultUnitInt
    fun Schematic_author(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_set_author(handle: Pointer, author: Slice): ResultUnitInt
    fun Schematic_description(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_set_description(handle: Pointer, description: Slice): ResultUnitInt
    fun Schematic_created(handle: Pointer): Long
    fun Schematic_set_created(handle: Pointer, created: FFIUint64): Unit
    fun Schematic_modified(handle: Pointer): Long
    fun Schematic_set_modified(handle: Pointer, modified: FFIUint64): Unit
    fun Schematic_lm_version(handle: Pointer): Int
    fun Schematic_set_lm_version(handle: Pointer, version: Int): Unit
    fun Schematic_mc_version(handle: Pointer): Int
    fun Schematic_set_mc_version(handle: Pointer, version: Int): Unit
    fun Schematic_we_version(handle: Pointer): Int
    fun Schematic_set_we_version(handle: Pointer, version: Int): Unit
    fun Schematic_provenance_json(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_set_provenance_json(handle: Pointer, json: Slice): ResultUnitInt
    fun Schematic_clear_provenance(handle: Pointer): Unit
    fun Schematic_transformation_history_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_clear_transformation_history(handle: Pointer): Unit
    fun Schematic_flip_x(handle: Pointer): Unit
    fun Schematic_flip_y(handle: Pointer): Unit
    fun Schematic_flip_z(handle: Pointer): Unit
    fun Schematic_rotate_x(handle: Pointer, degrees: Int): ResultUnitInt
    fun Schematic_rotate_y(handle: Pointer, degrees: Int): ResultUnitInt
    fun Schematic_rotate_z(handle: Pointer, degrees: Int): ResultUnitInt
    fun Schematic_translate(handle: Pointer, dx: Int, dy: Int, dz: Int): ResultUnitInt
    fun Schematic_flip_region_x(handle: Pointer, regionName: Slice): ResultUnitInt
    fun Schematic_flip_region_y(handle: Pointer, regionName: Slice): ResultUnitInt
    fun Schematic_flip_region_z(handle: Pointer, regionName: Slice): ResultUnitInt
    fun Schematic_rotate_region_x(handle: Pointer, regionName: Slice, degrees: Int): ResultUnitInt
    fun Schematic_rotate_region_y(handle: Pointer, regionName: Slice, degrees: Int): ResultUnitInt
    fun Schematic_rotate_region_z(handle: Pointer, regionName: Slice, degrees: Int): ResultUnitInt
    fun Schematic_translate_region(handle: Pointer, regionName: Slice, dx: Int, dy: Int, dz: Int): ResultUnitInt
    fun Schematic_rotate_schematic_x(handle: Pointer, degrees: Int): ResultUnitInt
    fun Schematic_rotate_schematic_y(handle: Pointer, degrees: Int): ResultUnitInt
    fun Schematic_rotate_schematic_z(handle: Pointer, degrees: Int): ResultUnitInt
    fun Schematic_flip_schematic_x(handle: Pointer): ResultUnitInt
    fun Schematic_flip_schematic_y(handle: Pointer): ResultUnitInt
    fun Schematic_flip_schematic_z(handle: Pointer): ResultUnitInt
    fun Schematic_translate_schematic(handle: Pointer, dx: Int, dy: Int, dz: Int): ResultUnitInt
    fun Schematic_fill_cuboid(handle: Pointer, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int, blockName: Slice): ResultUnitInt
    fun Schematic_fill_sphere(handle: Pointer, cx: Float, cy: Float, cz: Float, radius: Float, blockName: Slice): ResultUnitInt
    fun Schematic_paste_schematic(handle: Pointer, source: Pointer, dx: Int, dy: Int, dz: Int, skipAir: Boolean): ResultUnitInt
    fun Schematic_hollow_box(handle: Pointer, x1: Int, y1: Int, z1: Int, x2: Int, y2: Int, z2: Int, blockName: Slice): ResultIntInt
    fun Schematic_box_walls(handle: Pointer, x1: Int, y1: Int, z1: Int, x2: Int, y2: Int, z2: Int, blockName: Slice): ResultIntInt
    fun Schematic_draw_line(handle: Pointer, x1: Int, y1: Int, z1: Int, x2: Int, y2: Int, z2: Int, blockName: Slice): ResultIntInt
    fun Schematic_block_counts_json(handle: Pointer, includeAir: Boolean, write: Pointer): Unit
    fun Schematic_fill_expr(handle: Pointer, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int, exprSource: Slice, paletteJson: Slice): ResultIntInt
    fun Schematic_save_as_b64(handle: Pointer, format: Slice, version: Slice, settings: Slice, write: Pointer): ResultUnitInt
    fun Schematic_save_to_file_with_format(handle: Pointer, path: Slice, format: Slice, version: Slice): ResultUnitInt
    fun Schematic_to_schematic_version_b64(handle: Pointer, version: Slice, write: Pointer): ResultUnitInt
    fun Schematic_available_schematic_versions_json(write: Pointer): ResultUnitInt
    fun Schematic_set_block_with_nbt(handle: Pointer, x: Int, y: Int, z: Int, blockName: Slice, nbtJson: Slice): ResultUnitInt
    fun Schematic_set_block_in_region(handle: Pointer, regionName: Slice, x: Int, y: Int, z: Int, blockName: Slice): ResultUnitInt
    fun Schematic_has_region(handle: Pointer, regionName: Slice): ResultByteInt
    fun Schematic_create_region(handle: Pointer, regionName: Slice): ResultUnitInt
    fun Schematic_remove_region(handle: Pointer, regionName: Slice): ResultUnitInt
    fun Schematic_rename_region(handle: Pointer, oldName: Slice, newName: Slice): ResultUnitInt
    fun Schematic_bounding_box_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_region_bounding_box_json(handle: Pointer, regionName: Slice, write: Pointer): ResultUnitInt
    fun Schematic_palette_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_tight_dimensions(handle: Pointer): DimensionsNative
    fun Schematic_allocated_dimensions(handle: Pointer): DimensionsNative
    fun Schematic_extract_signs_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_compile_insign_json(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_set_cell_contract_json(handle: Pointer, json: Slice): ResultUnitInt
    fun Schematic_cell_contract_json(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_resolve_cell_contract_json(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_compile_io_contracts_json(handle: Pointer, write: Pointer): ResultUnitInt
    fun Schematic_all_palettes_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_default_region_palette_json(handle: Pointer, write: Pointer): Unit
    fun Schematic_region_palette_json(handle: Pointer, regionName: Slice, write: Pointer): ResultUnitInt
    fun Schematic_tight_bounds_min(handle: Pointer): ResultBlockPosNativeInt
    fun Schematic_tight_bounds_max(handle: Pointer): ResultBlockPosNativeInt
}

class Schematic internal constructor (
    internal val handle: Pointer,
    // These ensure that anything that is borrowed is kept alive and not cleaned
    // up by the garbage collector.
    internal val selfEdges: List<Any>,
    internal var owned: Boolean,
)  {

    init {
        if (this.owned) {
            this.registerCleaner()
        }
    }

    private class SchematicCleaner(val handle: Pointer, val lib: SchematicLib) : Runnable {
        override fun run() {
            lib.Schematic_destroy(handle)
        }
    }
    private fun registerCleaner() {
        CLEANER.register(this, Schematic.SchematicCleaner(handle, Schematic.lib));
    }

    companion object {
        internal val libClass: Class<SchematicLib> = SchematicLib::class.java
        internal val lib: SchematicLib = Native.load("nucleation", libClass)
        @JvmStatic

        /** Create a new, empty schematic with the given name.
        */
        fun create(name: String): Schematic {
            val nameSliceMemory = PrimitiveArrayTools.borrowUtf8(name)

            val returnVal = lib.Schematic_create(nameSliceMemory.slice);
            try {
                val selfEdges: List<Any> = listOf()
                val handle = returnVal
                val returnOpaque = Schematic(handle, selfEdges, true)
                return returnOpaque
            } finally {
                nameSliceMemory.close()
            }
        }
        @JvmStatic

        /** Load a schematic from a file, auto-detecting the format from the
        *contents (any supported format, whatever the extension says).
        *Not available in JS: the WASM build has no filesystem — read the
        *bytes yourself and use `from_data`.
        */
        fun loadFromFile(path: String): Result<Schematic> {
            val pathSliceMemory = PrimitiveArrayTools.borrowUtf8(path)

            val returnVal = lib.Schematic_load_from_file(pathSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                pathSliceMemory.close()
            }
        }
        @JvmStatic

        /** Convenience alias for `load_from_file`, matching the established
        *Python API (`Schematic.open("build.schem")`).
        */
        fun open(path: String): Result<Schematic> {
            val pathSliceMemory = PrimitiveArrayTools.borrowUtf8(path)

            val returnVal = lib.Schematic_open(pathSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                pathSliceMemory.close()
            }
        }
        @JvmStatic

        /** Build a schematic from raw byte data, auto-detecting the format.
        *Supports Litematic, Sponge Schematic, and McStructure (Bedrock) formats.
        *`Parse` if a format was detected but failed to parse, `InvalidArgument` if
        *no format was recognized.
        */
        fun fromData(data: UByteArray): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)

            val returnVal = lib.Schematic_from_data(dataSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
            }
        }
        @JvmStatic

        /** Decode untrusted bytes using a serialized `DecodeLimits` object.
        *Empty JSON selects the conservative library defaults. Limits are
        *enforced while decompressing/parsing and again before region
        *allocations are accepted.
        */
        fun fromDataBounded(data: UByteArray, limitsJson: String): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)
            val limitsJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(limitsJson)

            val returnVal = lib.Schematic_from_data_bounded(dataSliceMemory.slice, limitsJsonSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
                limitsJsonSliceMemory.close()
            }
        }
        @JvmStatic

        /** Build a schematic from Litematic data.
        */
        fun fromLitematic(data: UByteArray): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)

            val returnVal = lib.Schematic_from_litematic(dataSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
            }
        }
        @JvmStatic

        /** Build a schematic from classic `.schematic` data.
        */
        fun fromSchematic(data: UByteArray): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)

            val returnVal = lib.Schematic_from_schematic(dataSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
            }
        }
        @JvmStatic

        /** Load a binary Java structure (.nbt), including its entities.
        */
        fun fromStructureNbt(data: UByteArray): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)

            val returnVal = lib.Schematic_from_structure_nbt(dataSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
            }
        }
        @JvmStatic

        /** Build a schematic from snapshot (fast binary) data.
        */
        fun fromSnapshot(data: UByteArray): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)

            val returnVal = lib.Schematic_from_snapshot(dataSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
            }
        }
        @JvmStatic

        /** Build a schematic from McStructure (Bedrock) data.
        */
        fun fromMcstructure(data: UByteArray): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)

            val returnVal = lib.Schematic_from_mcstructure(dataSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
            }
        }
        @JvmStatic

        /** Import from a single MCA region file.
        */
        fun fromMca(data: UByteArray): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)

            val returnVal = lib.Schematic_from_mca(dataSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
            }
        }
        @JvmStatic

        /** Import from MCA with coordinate bounds.
        */
        fun fromMcaBounded(data: UByteArray, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)

            val returnVal = lib.Schematic_from_mca_bounded(dataSliceMemory.slice, minX, minY, minZ, maxX, maxY, maxZ);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
            }
        }
        @JvmStatic

        /** Import from a zipped world folder.
        */
        fun fromWorldZip(data: UByteArray): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)

            val returnVal = lib.Schematic_from_world_zip(dataSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
            }
        }
        @JvmStatic

        /** Import from zipped world with coordinate bounds.
        */
        fun fromWorldZipBounded(data: UByteArray, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int): Result<Schematic> {
            val dataSliceMemory = PrimitiveArrayTools.borrow(data)

            val returnVal = lib.Schematic_from_world_zip_bounded(dataSliceMemory.slice, minX, minY, minZ, maxX, maxY, maxZ);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                dataSliceMemory.close()
            }
        }
        @JvmStatic

        /** Import from a Minecraft world directory path.
        */
        fun fromWorldDirectory(path: String): Result<Schematic> {
            val pathSliceMemory = PrimitiveArrayTools.borrowUtf8(path)

            val returnVal = lib.Schematic_from_world_directory(pathSliceMemory.slice);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                pathSliceMemory.close()
            }
        }
        @JvmStatic

        /** Import from world directory with coordinate bounds.
        */
        fun fromWorldDirectoryBounded(path: String, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int): Result<Schematic> {
            val pathSliceMemory = PrimitiveArrayTools.borrowUtf8(path)

            val returnVal = lib.Schematic_from_world_directory_bounded(pathSliceMemory.slice, minX, minY, minZ, maxX, maxY, maxZ);
            try {
                val nativeOkVal = returnVal.getNativeOk();
                if (nativeOkVal != null) {
                    val selfEdges: List<Any> = listOf()
                    val handle = nativeOkVal
                    val returnOpaque = Schematic(handle, selfEdges, true)
                    return returnOpaque.ok()
                } else {
                    return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
                }
            } finally {
                pathSliceMemory.close()
            }
        }
        @JvmStatic

        /** The canonical in-memory data version (the forward-conversion target).
        */
        fun canonicalDataVersion(): Int {

            val returnVal = lib.Schematic_canonical_data_version();
            return (returnVal)
        }
        @JvmStatic

        /** The available Sponge schematic exporter versions, as a JSON array of
        *strings.
        */
        fun availableSchematicVersionsJson(): Result<String> {
            val write = DW.lib.diplomat_buffer_write_create(0)
            val returnVal = lib.Schematic_available_schematic_versions_json(write);
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        }
    }

    /** Release all block/entity storage immediately, keeping an empty valid
    *schematic handle. JS consumers should call this when a parsed world or
    *editing session is no longer needed instead of waiting for finalizers.
    */
    fun clearContents(): Unit {

        val returnVal = lib.Schematic_clear_contents(handle);

    }

    /** Return an independent deep copy. Subsequent block, region, entity,
    *metadata, or transform changes do not affect the original.
    */
    fun deepClone(): Schematic {

        val returnVal = lib.Schematic_deep_clone(handle);
        val selfEdges: List<Any> = listOf()
        val handle = returnVal
        val returnOpaque = Schematic(handle, selfEdges, true)
        return returnOpaque
    }

    /** Inspect a versioned transform-plan JSON document without modifying
    *this schematic. Writes a deterministic audit-report JSON document.
    */
    fun inspectTransformPlanJson(planJson: String): Result<String> {
        val planJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(planJson)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_inspect_transform_plan_json(handle, planJsonSliceMemory.slice, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            planJsonSliceMemory.close()
        }
    }

    /** Atomically apply a versioned transform-plan JSON document. Policy
    *rejection is represented by `report.rejected == true` and leaves the
    *schematic unchanged; malformed plans raise `InvalidArgument`.
    */
    fun applyTransformPlanJson(planJson: String): Result<String> {
        val planJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(planJson)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_apply_transform_plan_json(handle, planJsonSliceMemory.slice, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            planJsonSliceMemory.close()
        }
    }

    /** Apply the bundled deterministic, lossless canonicalization preset.
    */
    fun canonicalizeJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_canonicalize_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Inspect the bundled public-registry policy without modifying this
    *schematic. Applications should review `rejected` and `quarantined`
    *before choosing whether to call `apply_transform_plan_json`.
    */
    fun inspectRegistrySafeJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_inspect_registry_safe_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Split spatially independent machines while keeping nearby tiny
    *detached parts with their machine. Components at least
    *`min_standalone_blocks` large always remain independent; smaller
    *components attach only directly to a core within `max_air_gap`.
    *Attachment is non-transitive and the operation is lossless.
    */
    fun splitConnectedAttachNearby(minStandaloneBlocks: UInt, maxAirGap: UInt): SchematicSplitResult {

        val returnVal = lib.Schematic_split_connected_attach_nearby(handle, FFIUint32(minStandaloneBlocks), FFIUint32(maxAirGap));
        val selfEdges: List<Any> = listOf()
        val handle = returnVal
        val returnOpaque = SchematicSplitResult(handle, selfEdges, true)
        return returnOpaque
    }

    /** The dimensions (width, height, length) of the schematic's bounding box.
    */
    fun dimensions(): Dimensions {

        val returnVal = lib.Schematic_dimensions(handle);
        val returnStruct = Dimensions.fromNative(returnVal)
        return returnStruct
    }

    /** Returns `true` if a block was placed (out-of-range coordinates extend the
    *schematic rather than erroring, matching `UniversalSchematic::set_block`).
    */
    fun setBlock(x: Int, y: Int, z: Int, blockName: String): Result<Boolean> {
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_set_block(handle, x, y, z, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal > 0).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            blockNameSliceMemory.close()
        }
    }

    /** The name of the block at a position. `NotFound` if the position is
    *outside every region.
    */
    fun getBlockName(x: Int, y: Int, z: Int): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_block_name(handle, x, y, z, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Save the schematic to a file, picking the format from the file
    *extension (`.litematic`, `.schem`, `.schematic`, `.mcstructure`,
    *`.nbt`, `.nusn`; unknown extensions write Litematic). For an
    *explicit format or version, use `save_to_file_with_format`.
    *Not available in JS: the WASM build has no filesystem — use
    *`save_as_b64` there.
    */
    fun saveToFile(path: String): Result<Unit> {
        val pathSliceMemory = PrimitiveArrayTools.borrowUtf8(path)

        val returnVal = lib.Schematic_save_to_file(handle, pathSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            pathSliceMemory.close()
        }
    }

    /** Convenience alias for `save_to_file`, matching the established
    *Python API (`schematic.save("build.schem")`).
    */
    fun save(path: String): Result<Unit> {
        val pathSliceMemory = PrimitiveArrayTools.borrowUtf8(path)

        val returnVal = lib.Schematic_save(handle, pathSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            pathSliceMemory.close()
        }
    }

    /** The schematic as Litematic bytes, base64-encoded.
    */
    fun toLitematicB64(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_to_litematic_b64(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The schematic as raw Litematic bytes (zero Base64 overhead).
    */
    fun toLitematicBytes(): Result<SchematicBytes> {

        val returnVal = lib.Schematic_to_litematic_bytes(handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = SchematicBytes(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The schematic as classic `.schematic` bytes, base64-encoded.
    */
    fun toSchematicB64(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_to_schematic_b64(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The schematic as raw `.schem` bytes (zero Base64 overhead).
    */
    fun toSchematicBytes(): Result<SchematicBytes> {

        val returnVal = lib.Schematic_to_schematic_bytes(handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = SchematicBytes(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Absolute coordinates of the simulation's local zero as [x,y,z],
    *or JSON null when the format has no world position information.
    */
    fun simulationOriginJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_simulation_origin_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Write binary Java structure NBT, keeping the simulation origin
    *when known. The returned bytes can be passed directly to another API.
    */
    fun toStructureNbtBytes(): Result<SchematicBytes> {

        val returnVal = lib.Schematic_to_structure_nbt_bytes(handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = SchematicBytes(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The schematic as snapshot (fast binary) bytes, base64-encoded.
    */
    fun toSnapshotB64(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_to_snapshot_b64(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The schematic as raw snapshot (fast binary) bytes (zero Base64 overhead).
    */
    fun toSnapshotBytes(): Result<SchematicBytes> {

        val returnVal = lib.Schematic_to_snapshot_bytes(handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = SchematicBytes(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The schematic as McStructure (Bedrock) bytes, base64-encoded.
    */
    fun toMcstructureB64(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_to_mcstructure_b64(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Export the schematic as a Minecraft world: a JSON array of
    *`{"path": <relative file path>, "data_b64": <base64 bytes>}` entries
    *(the old `CFileMap`). `options_json` may be empty for defaults.
    */
    fun toWorldJson(optionsJson: String): Result<String> {
        val optionsJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(optionsJson)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_to_world_json(handle, optionsJsonSliceMemory.slice, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            optionsJsonSliceMemory.close()
        }
    }

    /** Export and write world files to a directory. `options_json` may be empty.
    */
    fun saveWorld(directory: String, optionsJson: String): Result<Unit> {
        val directorySliceMemory = PrimitiveArrayTools.borrowUtf8(directory)
        val optionsJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(optionsJson)

        val returnVal = lib.Schematic_save_world(handle, directorySliceMemory.slice, optionsJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            directorySliceMemory.close()
            optionsJsonSliceMemory.close()
        }
    }

    /** Export the schematic as a zipped Minecraft world, base64-encoded.
    *`options_json` may be empty for defaults.
    */
    fun toWorldZipB64(optionsJson: String): Result<String> {
        val optionsJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(optionsJson)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_to_world_zip_b64(handle, optionsJsonSliceMemory.slice, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            optionsJsonSliceMemory.close()
        }
    }

    /** Set a block with properties given as a JSON object of string→string
    *(the old `CProperty` array).
    */
    fun setBlockWithProperties(x: Int, y: Int, z: Int, blockName: String, propertiesJson: String): Result<Unit> {
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)
        val propertiesJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(propertiesJson)

        val returnVal = lib.Schematic_set_block_with_properties(handle, x, y, z, blockNameSliceMemory.slice, propertiesJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            blockNameSliceMemory.close()
            propertiesJsonSliceMemory.close()
        }
    }

    /** Set a block from a full block string, e.g.
    *`minecraft:chest[facing=north]{Items:[...]}`.
    */
    fun setBlockFromString(x: Int, y: Int, z: Int, blockString: String): Result<Unit> {
        val blockStringSliceMemory = PrimitiveArrayTools.borrowUtf8(blockString)

        val returnVal = lib.Schematic_set_block_from_string(handle, x, y, z, blockStringSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            blockStringSliceMemory.close()
        }
    }

    /** Pre-resolve a plain block name to a palette index for use with `place`.
    *Pair them in hot loops with many unique block names to skip the per-call
    *name → palette lookup.
    */
    fun prepareBlock(blockName: String): Result<Int> {
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_prepare_block(handle, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            blockNameSliceMemory.close()
        }
    }

    /** Place a block by pre-resolved palette index (from `prepare_block`).
    */
    fun place(x: Int, y: Int, z: Int, paletteIndex: Int): Result<Unit> {

        val returnVal = lib.Schematic_place(handle, x, y, z, paletteIndex);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Batch-place blocks using pre-resolved palette indices (from `prepare_block`).
    *`data` is flat `[x0, y0, z0, id0, x1, y1, z1, id1, ...]` (length must be a
    *multiple of 4). Performs a single bounds check + resize and zero per-block
    *string parsing. Returns the number of blocks placed.
    */
    fun setBlocksRaw(data: IntArray): Result<Int> {
        val dataSliceMemory = PrimitiveArrayTools.borrow(data)

        val returnVal = lib.Schematic_set_blocks_raw(handle, dataSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            dataSliceMemory.close()
        }
    }

    /** Batch-set blocks at multiple positions to the same block (name, block
    *string with properties, or block string with NBT). `positions` is flat
    *`[x0,y0,z0, x1,y1,z1, ...]` (length must be a multiple of 3).
    *Returns the number of blocks set.
    */
    fun setBlocks(positions: IntArray, blockName: String): Result<Int> {
        val positionsSliceMemory = PrimitiveArrayTools.borrow(positions)
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_set_blocks(handle, positionsSliceMemory.slice, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            positionsSliceMemory.close()
            blockNameSliceMemory.close()
        }
    }

    /** Place many different blocks in one call: position `i` gets
    *`palette[indices[i]]`. `positions` is flat `[x0,y0,z0, ...]`,
    *`indices` has one entry per position, and `palette_json` is a JSON
    *array of block strings (properties and NBT allowed, `simulate` not).
    *Returns the number of blocks set.
    */
    fun setBlocksIndexed(positions: IntArray, indices: UIntArray, paletteJson: String): Result<Int> {
        val positionsSliceMemory = PrimitiveArrayTools.borrow(positions)
        val indicesSliceMemory = PrimitiveArrayTools.borrow(indices)
        val paletteJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(paletteJson)

        val returnVal = lib.Schematic_set_blocks_indexed(handle, positionsSliceMemory.slice, indicesSliceMemory.slice, paletteJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            positionsSliceMemory.close()
            indicesSliceMemory.close()
            paletteJsonSliceMemory.close()
        }
    }

    /** Sequentially hand-place the same block at many positions in one
    *local simulated component. `positions` is flat
    *`[x0,y0,z0, x1,y1,z1, ...]`; placements run in that order and each
    *settles before the next. Returns the number of final cells written
    *back, including neighbours changed by redstone or pistons.
    *
    *Nearby passive blocks are loaded as environmental context, but the
    *write-back is confined to the active component's effect window. Its
    *runtime is therefore independent of unrelated schematic volume.
    *Use `set_blocks_simulated_full_world` to opt into global updates.
    *
    *This is the efficient bulk form of repeated `{simulate=true}`:
    *structure conversion and simulator wiring happen once for the
    *complete sequence. Propagation is not constant-time—a placement can
    *affect an arbitrarily large circuit—but fixed setup is amortized.
    */
    fun setBlocksSimulated(positions: IntArray, blockName: String): Result<Int> {
        val positionsSliceMemory = PrimitiveArrayTools.borrow(positions)
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_set_blocks_simulated(handle, positionsSliceMemory.slice, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            positionsSliceMemory.close()
            blockNameSliceMemory.close()
        }
    }

    /** Explicit full-world counterpart to `set_blocks_simulated`.
    *Unrelated schematic volume participates in setup and any resulting
    *changes anywhere in the loaded world are written back.
    */
    fun setBlocksSimulatedFullWorld(positions: IntArray, blockName: String): Result<Int> {
        val positionsSliceMemory = PrimitiveArrayTools.borrow(positions)
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_set_blocks_simulated_full_world(handle, positionsSliceMemory.slice, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            positionsSliceMemory.close()
            blockNameSliceMemory.close()
        }
    }

    /** Batch-get block names at multiple positions. `positions` is flat
    *`[x0,y0,z0, ...]` (length must be a multiple of 3). Writes a JSON array,
    *one entry per position: the block name string, or `null` for
    *empty/out-of-bounds positions.
    */
    fun getBlocksJson(positions: IntArray): Result<String> {
        val positionsSliceMemory = PrimitiveArrayTools.borrow(positions)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_blocks_json(handle, positionsSliceMemory.slice, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            positionsSliceMemory.close()
        }
    }

    /** Stamp a merged source box into the default region. Excluded blocks
    *are skipped, preserving destination content. Empty string or `[]`
    *means no exclusions.
    */
    fun stampBox(source: Schematic, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int, targetX: Int, targetY: Int, targetZ: Int, excludedBlocksJson: String): Result<Unit> {
        val excludedBlocksJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(excludedBlocksJson)

        val returnVal = lib.Schematic_stamp_box(handle, source.handle, minX, minY, minZ, maxX, maxY, maxZ, targetX, targetY, targetZ, excludedBlocksJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            excludedBlocksJsonSliceMemory.close()
        }
    }

    /** Stamp one explicitly named source region into the default region.
    *The region's minimum corner is mapped to the target position.
    */
    fun stampRegion(source: Schematic, sourceRegionName: String, targetX: Int, targetY: Int, targetZ: Int, excludedBlocksJson: String): Result<Unit> {
        val sourceRegionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(sourceRegionName)
        val excludedBlocksJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(excludedBlocksJson)

        val returnVal = lib.Schematic_stamp_region(handle, source.handle, sourceRegionNameSliceMemory.slice, targetX, targetY, targetZ, excludedBlocksJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            sourceRegionNameSliceMemory.close()
            excludedBlocksJsonSliceMemory.close()
        }
    }

    /** Compatibility alias for `stamp_box`.
    */
    fun copyRegion(source: Schematic, minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int, targetX: Int, targetY: Int, targetZ: Int, excludedBlocksJson: String): Result<Unit> {
        val excludedBlocksJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(excludedBlocksJson)

        val returnVal = lib.Schematic_copy_region(handle, source.handle, minX, minY, minZ, maxX, maxY, maxZ, targetX, targetY, targetZ, excludedBlocksJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            excludedBlocksJsonSliceMemory.close()
        }
    }

    /** The full block state at a position. `NotFound` if the position is
    *outside every region.
    */
    fun getBlock(x: Int, y: Int, z: Int): Result<BlockState> {

        val returnVal = lib.Schematic_get_block(handle, x, y, z);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = BlockState(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The block at a position with its properties, as a `BlockState`.
    *Kept as an explicit alias for callers migrating from the older API.
    */
    fun getBlockWithProperties(x: Int, y: Int, z: Int): Result<BlockState> {

        val returnVal = lib.Schematic_get_block_with_properties(handle, x, y, z);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val selfEdges: List<Any> = listOf()
            val handle = nativeOkVal
            val returnOpaque = BlockState(handle, selfEdges, true)
            return returnOpaque.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The full block state at a position in one specific region. This
    *avoids composite lookup ambiguity when regions overlap.
    */
    fun getBlockInRegion(regionName: String, x: Int, y: Int, z: Int): Result<BlockState> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_get_block_in_region(handle, regionNameSliceMemory.slice, x, y, z);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                val selfEdges: List<Any> = listOf()
                val handle = nativeOkVal
                val returnOpaque = BlockState(handle, selfEdges, true)
                return returnOpaque.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** The block string at a position in one specific region.
    */
    fun getBlockStringInRegion(regionName: String, x: Int, y: Int, z: Int): Result<String> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_block_string_in_region(handle, regionNameSliceMemory.slice, x, y, z, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** The full block string (name, properties, NBT) at a position.
    */
    fun getBlockString(x: Int, y: Int, z: Int): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_block_string(handle, x, y, z, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The block entity at a position as JSON
    *`{"id": ..., "position": [x,y,z], "nbt": {...}}` (the old `CBlockEntity`).
    */
    fun getBlockEntityJson(x: Int, y: Int, z: Int): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_block_entity_json(handle, x, y, z, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The block entity at a position in one specific region as JSON.
    */
    fun getBlockEntityJsonInRegion(regionName: String, x: Int, y: Int, z: Int): Result<String> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_block_entity_json_in_region(handle, regionNameSliceMemory.slice, x, y, z, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Every block entity as a JSON array of
    *`{"id": ..., "position": [x,y,z], "nbt": {...}}`.
    */
    fun getAllBlockEntitiesJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_all_block_entities_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** The number of mobile entities (not block entities).
    */
    fun entityCount(): UInt {

        val returnVal = lib.Schematic_entity_count(handle);
        return (returnVal.toUInt())
    }

    /** Every mobile entity as a JSON array of
    *`{"id": ..., "position": [x,y,z], "nbt": {...}}` (the old `CEntityArray`).
    */
    fun getEntitiesJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_entities_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Add a mobile entity. `nbt_json` is a JSON object (may be empty).
    */
    fun addEntity(id: String, x: Double, y: Double, z: Double, nbtJson: String): Result<Unit> {
        val idSliceMemory = PrimitiveArrayTools.borrowUtf8(id)
        val nbtJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(nbtJson)

        val returnVal = lib.Schematic_add_entity(handle, idSliceMemory.slice, x, y, z, nbtJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            idSliceMemory.close()
            nbtJsonSliceMemory.close()
        }
    }

    /** Add an armor stand without hand-authoring entity NBT.
    *
    *`armor_material` accepts `diamond`, `netherite`, `iron`, etc.; an
    *empty string creates an unarmored stand. `yaw` uses Minecraft degrees.
    */
    fun addArmorStand(x: Double, y: Double, z: Double, yaw: Float, armorMaterial: String): Result<Unit> {
        val armorMaterialSliceMemory = PrimitiveArrayTools.borrowUtf8(armorMaterial)

        val returnVal = lib.Schematic_add_armor_stand(handle, x, y, z, yaw, armorMaterialSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            armorMaterialSliceMemory.close()
        }
    }

    /** Remove a mobile entity by index.
    */
    fun removeEntity(index: UInt): Result<Unit> {

        val returnVal = lib.Schematic_remove_entity(handle, FFIUint32(index));
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Convert block/item/entity data between Minecraft data versions. Forward
    *(`target >= source`) is lossless; reverse is lossy. Writes a JSON loss
    *report (`[]` when lossless).
    */
    fun convertToDataVersion(targetDataVersion: Int, sourceDataVersion: Int): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_convert_to_data_version(handle, targetDataVersion, sourceDataVersion, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Convert to `target_data_version` using the schematic's captured source
    *version (else `mc_version`, else canonical) as origin, updating metadata
    *to the target. Writes a JSON loss report (`[]` when lossless).
    */
    fun convertToVersion(targetDataVersion: Int): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_convert_to_version(handle, targetDataVersion, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** The Minecraft data version of the file this schematic was loaded from, or
    *`-1` if none was captured (versionless / freshly built).
    */
    fun sourceDataVersion(): Int {

        val returnVal = lib.Schematic_source_data_version(handle);
        return (returnVal)
    }

    /** Override the source data version for formats that carry no Java data
    *version, so the converter knows what to convert *from*.
    */
    fun setSourceDataVersion(version: Int): Unit {

        val returnVal = lib.Schematic_set_source_data_version(handle, version);

    }

    /** Serialize a `.litematic` targeting a specific Minecraft data version. A
    *COPY is converted and the matching Version header written; the schematic
    *is left unchanged. Writes JSON
    *`{"data_b64": <base64 .litematic>, "loss": <loss report>}`.
    */
    fun toLitematicForVersionJson(targetDataVersion: Int): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_to_litematic_for_version_json(handle, targetDataVersion, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The block entity's NBT as a typed SNBT string. Round-trips losslessly.
    */
    fun getBlockEntitySnbt(x: Int, y: Int, z: Int): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_block_entity_snbt(handle, x, y, z, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Set (or replace) a block entity at a position from a typed SNBT string.
    */
    fun setBlockEntity(x: Int, y: Int, z: Int, id: String, snbt: String): Result<Unit> {
        val idSliceMemory = PrimitiveArrayTools.borrowUtf8(id)
        val snbtSliceMemory = PrimitiveArrayTools.borrowUtf8(snbt)

        val returnVal = lib.Schematic_set_block_entity(handle, x, y, z, idSliceMemory.slice, snbtSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            idSliceMemory.close()
            snbtSliceMemory.close()
        }
    }

    /** Remove the block entity at a position. `NotFound` if none was there.
    */
    fun removeBlockEntity(x: Int, y: Int, z: Int): Result<Unit> {

        val returnVal = lib.Schematic_remove_block_entity(handle, x, y, z);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Every block entity as a JSON array of `{id, position: [x,y,z], snbt}`.
    *The `snbt` is the inner data only (no `Id`/`Pos`).
    */
    fun getAllBlockEntitiesSnbtJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_all_block_entities_snbt_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Every mobile entity as a JSON array of typed SNBT strings (full compound
    *incl. `id`/`Pos`).
    */
    fun getEntitiesSnbtJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_entities_snbt_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Add a mobile entity from a full SNBT entity compound (must contain `id`
    *and `Pos`).
    */
    fun addEntityFromSnbt(snbt: String): Result<Unit> {
        val snbtSliceMemory = PrimitiveArrayTools.borrowUtf8(snbt)

        val returnVal = lib.Schematic_add_entity_from_snbt(handle, snbtSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            snbtSliceMemory.close()
        }
    }

    /** Every IN-BOUNDS cell as a JSON array of
    *`{"x", "y", "z", "name", "properties"}` (the old `CBlockArray`).
    *Air cells are materialized too — on a large sparse build this
    *dump is `volume()`-sized and can exhaust wasm memory; renderers
    *and analyzers want `get_non_air_blocks_json`.
    *
    *Prefer `get_non_air_blocks_json` for a block list,
    *`count_blocks_json` for a material tally and
    *`non_air_blocks_packed_b64` for bulk transfer. This method is
    *kept for compatibility and is the wrong tool at any real size.
    */
    fun getAllBlocksJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_all_blocks_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Every non-air block of ONE named region (a flattened design names
    *one per layer: `inst:{name}`, `bus:{name}`), same JSON shape as
    *`get_all_blocks_json`. Unknown region names error.
    */
    fun getRegionNonAirBlocksJson(regionName: String): Result<String> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_region_non_air_blocks_json(handle, regionNameSliceMemory.slice, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Every non-air block, same JSON shape as `get_all_blocks_json`.
    *`block_count()`-sized regardless of the bounding volume.
    */
    fun getNonAirBlocksJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_non_air_blocks_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Non-air blocks tallied by id: `{"minecraft:stone": 123, ...}`.
    *One pass, no per block allocation, so a caller that only wants a
    *material list never has to pull `get_non_air_blocks_json`. "Air"
    *covers `minecraft:air`, `cave_air` and `void_air` alike.
    */
    fun countBlocksJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_count_blocks_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Apply a `{"from id": "to id"}` map in place and return how many
    *blocks changed. Keys match on block id only, ignoring block
    *states; values may carry states (`minecraft:oak_stairs[facing=north]`),
    *but not NBT: `parse_block_string` only returns a `BlockState`, so
    *any `{...}` payload on a `to` value is silently dropped rather
    *than copied onto the replaced block.
    *A block whose id is not a key is left alone, and so is one that
    *already equals its target: the count is the number of blocks
    *actually changed, so a map that rewrites stone to stone returns 0.
    *Errors with `Parse` on malformed JSON or an unparseable target id.
    */
    fun replaceBlocksJson(mapJson: String): Result<ULong> {
        val mapJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(mapJson)

        val returnVal = lib.Schematic_replace_blocks_json(handle, mapJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal.toULong()).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            mapJsonSliceMemory.close()
        }
    }

    /** Every non-air block as a compact binary blob, base64 encoded
    *(`DiplomatWrite` is UTF-8 only, see `to_litematic_b64`). Little
    *endian throughout:
    *
    *```text
    *u32 count
    *count * { i32 x, i32 y, i32 z, u16 palette_index }
    *u32 palette_json_len
    *u8[palette_json_len]   ["minecraft:stone", ...]
    *```
    *
    *Palette indices are assigned in first-seen order, so the same
    *schematic always packs identically. About seven times smaller
    *than `get_non_air_blocks_json` and free of per block JSON
    *parsing on the far side.
    *
    *Palette indices are `u16`, so at most 65,535 distinct non-air
    *block states can be addressed. A schematic with more than that
    *writes **an empty string**, not a truncated palette: callers must
    *treat an empty result as "too many distinct states, fall back to
    *`get_non_air_blocks_json`". No real build has that many.
    */
    fun nonAirBlocksPackedB64(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_non_air_blocks_packed_b64(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** All blocks within a sub-region (chunk) of the schematic, as the same
    *JSON array shape as `get_all_blocks_json`.
    */
    fun getChunkBlocksJson(offsetX: Int, offsetY: Int, offsetZ: Int, width: Int, height: Int, length: Int): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_chunk_blocks_json(handle, offsetX, offsetY, offsetZ, width, height, length, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Non-air blocks inside a bounded box, retaining block-state properties.
    *Visits only intersecting region cells, not the whole schematic. Bounds
    *and arithmetic are checked; queries may scan at most 1,048,576 cells
    *(including region overlaps) and emit at most 32 MiB of JSON. Renderers
    *should request 16³ sections. Coordinates may be negative.
    */
    fun getChunkNonAirBlocksJson(offsetX: Int, offsetY: Int, offsetZ: Int, width: Int, height: Int, length: Int): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_chunk_non_air_blocks_json(handle, offsetX, offsetY, offsetZ, width, height, length, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Storage metadata and full block states for palette-index streaming. Region order
    *is default first, then sorted names (highest precedence first); indices are LOCAL to each region. `min`
    *and `size` are the region's bounds (never tight bounds); `length` cells, x fastest, then z, then y.
    *No block buffer is cloned or serialized here.
    */
    fun renderRegionsJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_render_regions_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Copy a window of a region's palette indices (air included) into `out`:
    *cells `start..start + out.len()` of its bounds, in `render_regions_json`
    *order. Returns the number of cells written (fewer than `out.len()` at the
    *end of the region). No coordinate tuples or intermediate allocation.
    */
    fun regionBlockIndices(regionName: String, start: UInt, count: UInt): Result<UIntArray> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)
        val outSliceMemory = PrimitiveArrayTools.borrow(UIntArray(count.toInt()))

        val returnVal = lib.Schematic_region_block_indices(handle, regionNameSliceMemory.slice, FFIUint32(start), outSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return PrimitiveArrayTools.getUIntArray(outSliceMemory.slice).copyOf(nativeOkVal.toUInt().toInt()).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
            outSliceMemory.close()
        }
    }

    /** Split the schematic into chunks (default bottom-up strategy). Writes a
    *JSON array of `{"chunk_x", "chunk_y", "chunk_z", "blocks": [...]}` where
    *blocks have the `get_all_blocks_json` shape (the old `CChunkArray`).
    */
    fun getChunksJson(chunkWidth: Int, chunkHeight: Int, chunkLength: Int): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_chunks_json(handle, chunkWidth, chunkHeight, chunkLength, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Split the schematic into chunks with a loading strategy: one of
    *`distance_to_camera`, `top_down`, `bottom_up`, `center_outward`,
    *`random` (anything else falls back to `bottom_up`). Camera coordinates
    *are only used by `distance_to_camera`. Same JSON shape as
    *`get_chunks_json`.
    */
    fun getChunksWithStrategyJson(chunkWidth: Int, chunkHeight: Int, chunkLength: Int, strategy: String, cameraX: Float, cameraY: Float, cameraZ: Float): String {
        val strategySliceMemory = PrimitiveArrayTools.borrowUtf8(strategy)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_get_chunks_with_strategy_json(handle, chunkWidth, chunkHeight, chunkLength, strategySliceMemory.slice, cameraX, cameraY, cameraZ, write);
        try {

            val returnString = DW.writeToString(write)
            return returnString
        } finally {
            strategySliceMemory.close()
        }
    }

    /** The total number of non-air blocks in the schematic.
    */
    fun blockCount(): Int {

        val returnVal = lib.Schematic_block_count(handle);
        return (returnVal)
    }

    /** The total volume of the schematic's bounding box.
    */
    fun volume(): Int {

        val returnVal = lib.Schematic_volume(handle);
        return (returnVal)
    }

    /** The names of all regions, as a JSON array of strings.
    */
    fun regionNamesJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_region_names_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Basic debug info about the schematic (name + region count).
    */
    fun debugInfo(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_debug_info(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** A formatted schematic layout string (old `schematic_print`).
    */
    fun printString(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_print_string(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** A formatted schematic layout string (old `schematic_print_schematic`;
    *same output as `print_string`).
    */
    fun printSchematicString(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_print_schematic_string(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** A detailed debug string, including a visual layout (old `debug_schematic`).
    */
    fun debugString(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_debug_string(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** A detailed debug string with a JSON layout (old `debug_json_schematic`).
    */
    fun debugJsonString(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_debug_json_string(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** The schematic name, or the empty string if not set.
    *
    *Total, like every other metadata accessor: absence is a blank
    *field, not an error — a file that simply doesn't carry the field
    *(Sponge without attribution, a fresh schematic) reads as `""`,
    *the same value a litematic round-trip of an unset field yields.
    */
    fun name(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_name(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Set the schematic name.
    */
    fun setName(name: String): Result<Unit> {
        val nameSliceMemory = PrimitiveArrayTools.borrowUtf8(name)

        val returnVal = lib.Schematic_set_name(handle, nameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            nameSliceMemory.close()
        }
    }

    /** The schematic author, or the empty string if not set.
    *
    *Total, like every other metadata accessor: absence is a blank
    *field, not an error — a file that simply doesn't carry the field
    *(Sponge without attribution, a fresh schematic) reads as `""`,
    *the same value a litematic round-trip of an unset field yields.
    */
    fun author(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_author(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Set the schematic author.
    */
    fun setAuthor(author: String): Result<Unit> {
        val authorSliceMemory = PrimitiveArrayTools.borrowUtf8(author)

        val returnVal = lib.Schematic_set_author(handle, authorSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            authorSliceMemory.close()
        }
    }

    /** The schematic description, or the empty string if not set.
    *
    *Total, like every other metadata accessor: absence is a blank
    *field, not an error — a file that simply doesn't carry the field
    *(Sponge without attribution, a fresh schematic) reads as `""`,
    *the same value a litematic round-trip of an unset field yields.
    */
    fun description(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_description(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Set the schematic description.
    */
    fun setDescription(description: String): Result<Unit> {
        val descriptionSliceMemory = PrimitiveArrayTools.borrowUtf8(description)

        val returnVal = lib.Schematic_set_description(handle, descriptionSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            descriptionSliceMemory.close()
        }
    }

    /** The creation timestamp (milliseconds since epoch), or `-1` if not set.
    */
    fun created(): Long {

        val returnVal = lib.Schematic_created(handle);
        return (returnVal)
    }

    /** Set the creation timestamp (milliseconds since epoch).
    */
    fun setCreated(created: ULong): Unit {

        val returnVal = lib.Schematic_set_created(handle, FFIUint64(created));

    }

    /** The modification timestamp (milliseconds since epoch), or `-1` if not set.
    */
    fun modified(): Long {

        val returnVal = lib.Schematic_modified(handle);
        return (returnVal)
    }

    /** Set the modification timestamp (milliseconds since epoch).
    */
    fun setModified(modified: ULong): Unit {

        val returnVal = lib.Schematic_set_modified(handle, FFIUint64(modified));

    }

    /** The Litematic format version, or `-1` if not set.
    */
    fun lmVersion(): Int {

        val returnVal = lib.Schematic_lm_version(handle);
        return (returnVal)
    }

    /** Set the Litematic format version.
    */
    fun setLmVersion(version: Int): Unit {

        val returnVal = lib.Schematic_set_lm_version(handle, version);

    }

    /** The Minecraft data version, or `-1` if not set.
    */
    fun mcVersion(): Int {

        val returnVal = lib.Schematic_mc_version(handle);
        return (returnVal)
    }

    /** Set the Minecraft data version.
    */
    fun setMcVersion(version: Int): Unit {

        val returnVal = lib.Schematic_set_mc_version(handle, version);

    }

    /** The WorldEdit version, or `-1` if not set.
    */
    fun weVersion(): Int {

        val returnVal = lib.Schematic_we_version(handle);
        return (returnVal)
    }

    /** Set the WorldEdit version.
    */
    fun setWeVersion(version: Int): Unit {

        val returnVal = lib.Schematic_set_we_version(handle, version);

    }

    /** Standard embedded source provenance as canonical JSON. Returns an
    *empty string when none is present.
    */
    fun provenanceJson(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_provenance_json(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Validate and set standard embedded source provenance from JSON.
    */
    fun setProvenanceJson(json: String): Result<Unit> {
        val jsonSliceMemory = PrimitiveArrayTools.borrowUtf8(json)

        val returnVal = lib.Schematic_set_provenance_json(handle, jsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            jsonSliceMemory.close()
        }
    }

    /** Remove embedded source provenance.
    */
    fun clearProvenance(): Unit {

        val returnVal = lib.Schematic_clear_provenance(handle);

    }

    /** Content-addressed processing history as a JSON array. This audit
    *trail is deliberately separate from immutable source provenance.
    */
    fun transformationHistoryJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_transformation_history_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Clear processing history without changing source provenance or
    *schematic content. Intended for callers constructing a new artifact
    *lineage, not for hiding registry audit records.
    */
    fun clearTransformationHistory(): Unit {

        val returnVal = lib.Schematic_clear_transformation_history(handle);

    }

    /** Mirror the default region along the X axis (in place). Block
    *orientations, block entities, and entities are mirrored too.
    */
    fun flipX(): Unit {

        val returnVal = lib.Schematic_flip_x(handle);

    }

    /** Mirror the default region along the Y axis (in place).
    */
    fun flipY(): Unit {

        val returnVal = lib.Schematic_flip_y(handle);

    }

    /** Mirror the default region along the Z axis (in place).
    */
    fun flipZ(): Unit {

        val returnVal = lib.Schematic_flip_z(handle);

    }

    /** Rotate the default region about the X axis. +90° maps south (+Z)
    *to down (-Y). Only multiples of 90 are accepted; invalid angles
    *return `InvalidArgument` without changing the schematic. Negative
    *values wrap.
    */
    fun rotateX(degrees: Int): Result<Unit> {

        val returnVal = lib.Schematic_rotate_x(handle, degrees);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Rotate the default region clockwise about the Y axis when viewed
    *from above. +90° maps east (+X) to south (+Z).
    */
    fun rotateY(degrees: Int): Result<Unit> {

        val returnVal = lib.Schematic_rotate_y(handle, degrees);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Rotate the default region about the Z axis. +90° maps up (+Y) to
    *west (-X).
    */
    fun rotateZ(degrees: Int): Result<Unit> {

        val returnVal = lib.Schematic_rotate_z(handle, degrees);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Move the default region and all attached block entities/entities.
    */
    fun translate(dx: Int, dy: Int, dz: Int): Result<Unit> {

        val returnVal = lib.Schematic_translate(handle, dx, dy, dz);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Mirror a named region along the X axis.
    */
    fun flipRegionX(regionName: String): Result<Unit> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_flip_region_x(handle, regionNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Mirror a named region along the Y axis.
    */
    fun flipRegionY(regionName: String): Result<Unit> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_flip_region_y(handle, regionNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Mirror a named region along the Z axis.
    */
    fun flipRegionZ(regionName: String): Result<Unit> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_flip_region_z(handle, regionNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Rotate a named region about the X axis by a multiple of 90 degrees.
    */
    fun rotateRegionX(regionName: String, degrees: Int): Result<Unit> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_rotate_region_x(handle, regionNameSliceMemory.slice, degrees);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Rotate a named region clockwise about the Y axis by a multiple of
    *90 degrees.
    */
    fun rotateRegionY(regionName: String, degrees: Int): Result<Unit> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_rotate_region_y(handle, regionNameSliceMemory.slice, degrees);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Rotate a named region about the Z axis by a multiple of 90 degrees.
    */
    fun rotateRegionZ(regionName: String, degrees: Int): Result<Unit> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_rotate_region_z(handle, regionNameSliceMemory.slice, degrees);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Move one named region without affecting its siblings.
    */
    fun translateRegion(regionName: String, dx: Int, dy: Int, dz: Int): Result<Unit> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_translate_region(handle, regionNameSliceMemory.slice, dx, dy, dz);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Rotate every region as one rigid schematic around the shared bounds.
    */
    fun rotateSchematicX(degrees: Int): Result<Unit> {

        val returnVal = lib.Schematic_rotate_schematic_x(handle, degrees);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Rotate every region as one rigid schematic around the shared bounds.
    */
    fun rotateSchematicY(degrees: Int): Result<Unit> {

        val returnVal = lib.Schematic_rotate_schematic_y(handle, degrees);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Rotate every region as one rigid schematic around the shared bounds.
    */
    fun rotateSchematicZ(degrees: Int): Result<Unit> {

        val returnVal = lib.Schematic_rotate_schematic_z(handle, degrees);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Mirror every region across the shared schematic X bounds.
    */
    fun flipSchematicX(): Result<Unit> {

        val returnVal = lib.Schematic_flip_schematic_x(handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Mirror every region across the shared schematic Y bounds.
    */
    fun flipSchematicY(): Result<Unit> {

        val returnVal = lib.Schematic_flip_schematic_y(handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Mirror every region across the shared schematic Z bounds.
    */
    fun flipSchematicZ(): Result<Unit> {

        val returnVal = lib.Schematic_flip_schematic_z(handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Move every region by the same delta, preserving their relative layout.
    */
    fun translateSchematic(dx: Int, dy: Int, dz: Int): Result<Unit> {

        val returnVal = lib.Schematic_translate_schematic(handle, dx, dy, dz);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Fill a cuboid with a block string: an id with optional
    *`[properties]` and `{nbt}`. Errors with `InvalidArgument`, leaving
    *the schematic alone, if it is malformed.
    */
    fun fillCuboid(minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int, blockName: String): Result<Unit> {
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_fill_cuboid(handle, minX, minY, minZ, maxX, maxY, maxZ, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            blockNameSliceMemory.close()
        }
    }

    /** Fill a sphere with a block string, as `fill_cuboid` does.
    */
    fun fillSphere(cx: Float, cy: Float, cz: Float, radius: Float, blockName: String): Result<Unit> {
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_fill_sphere(handle, cx, cy, cz, radius, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            blockNameSliceMemory.close()
        }
    }

    /** Paste all content of `source` into this schematic shifted by `(dx, dy, dz)`.
    *When `skip_air` is true, air cells in `source` do not overwrite destination blocks.
    */
    fun pasteSchematic(source: Schematic, dx: Int, dy: Int, dz: Int, skipAir: Boolean): Result<Unit> {

        val returnVal = lib.Schematic_paste_schematic(handle, source.handle, dx, dy, dz, skipAir);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            return Unit.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Draw the 6 outer faces of an axis-aligned hollow box (`min..=max` inclusive).
    *Returns the number of blocks placed.
    */
    fun hollowBox(x1: Int, y1: Int, z1: Int, x2: Int, y2: Int, z2: Int, blockName: String): Result<Int> {
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_hollow_box(handle, x1, y1, z1, x2, y2, z2, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            blockNameSliceMemory.close()
        }
    }

    /** Draw the 4 vertical perimeter walls of a box (open top and bottom).
    *Returns the number of blocks placed.
    */
    fun boxWalls(x1: Int, y1: Int, z1: Int, x2: Int, y2: Int, z2: Int, blockName: String): Result<Int> {
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_box_walls(handle, x1, y1, z1, x2, y2, z2, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            blockNameSliceMemory.close()
        }
    }

    /** Draw a 3D integer line segment between `(x1, y1, z1)` and `(x2, y2, z2)` inclusive.
    *Returns the number of blocks placed.
    */
    fun drawLine(x1: Int, y1: Int, z1: Int, x2: Int, y2: Int, z2: Int, blockName: String): Result<Int> {
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_draw_line(handle, x1, y1, z1, x2, y2, z2, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            blockNameSliceMemory.close()
        }
    }

    /** Count occurrences of every block in the schematic across all regions,
    *sorted descending by count, as JSON `[{"block":"minecraft:stone","count":42}, ...]`.
    *When `include_air` is false, air blocks (`minecraft:air`) are omitted.
    */
    fun blockCountsJson(includeAir: Boolean): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_block_counts_json(handle, includeAir, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Evaluate a sandboxed Rust voxel kernel expression (`crate::sdf::expr`)
    *over the inclusive 3D box `min..=max` and write blocks directly in Rust.
    *
    *The expression receives `(x, y, z, p)` and supports `let`, `if/else`,
    *bounded `for i in 0..N { ... }`, `break`, math, noise, and SDF primitives.
    *For each voxel, if the returned value `v >= 0`, `idx = floor(v)` selects
    *`palette[idx]` (from `palette_json`, a JSON array of block strings).
    *Values `< 0`, `NaN`, or `>= palette.len()` leave the voxel untouched.
    *Returns the number of blocks placed.
    */
    fun fillExpr(minX: Int, minY: Int, minZ: Int, maxX: Int, maxY: Int, maxZ: Int, exprSource: String, paletteJson: String): Result<Int> {
        val exprSourceSliceMemory = PrimitiveArrayTools.borrowUtf8(exprSource)
        val paletteJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(paletteJson)

        val returnVal = lib.Schematic_fill_expr(handle, minX, minY, minZ, maxX, maxY, maxZ, exprSourceSliceMemory.slice, paletteJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            exprSourceSliceMemory.close()
            paletteJsonSliceMemory.close()
        }
    }

    /** Serialize to a named format, base64-encoded. `version` and `settings`
    *may be empty strings for defaults.
    */
    fun saveAsB64(format: String, version: String, settings: String): Result<String> {
        val formatSliceMemory = PrimitiveArrayTools.borrowUtf8(format)
        val versionSliceMemory = PrimitiveArrayTools.borrowUtf8(version)
        val settingsSliceMemory = PrimitiveArrayTools.borrowUtf8(settings)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_save_as_b64(handle, formatSliceMemory.slice, versionSliceMemory.slice, settingsSliceMemory.slice, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            formatSliceMemory.close()
            versionSliceMemory.close()
            settingsSliceMemory.close()
        }
    }

    /** Save to a file. If `format` is empty, the format is auto-detected from
    *the file extension; `version` may be empty for the default.
    *Not available in JS (no filesystem in WASM) — use `save_as_b64`.
    */
    fun saveToFileWithFormat(path: String, format: String, version: String): Result<Unit> {
        val pathSliceMemory = PrimitiveArrayTools.borrowUtf8(path)
        val formatSliceMemory = PrimitiveArrayTools.borrowUtf8(format)
        val versionSliceMemory = PrimitiveArrayTools.borrowUtf8(version)

        val returnVal = lib.Schematic_save_to_file_with_format(handle, pathSliceMemory.slice, formatSliceMemory.slice, versionSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            pathSliceMemory.close()
            formatSliceMemory.close()
            versionSliceMemory.close()
        }
    }

    /** Serialize as a Sponge schematic targeting a specific format version,
    *base64-encoded.
    */
    fun toSchematicVersionB64(version: String): Result<String> {
        val versionSliceMemory = PrimitiveArrayTools.borrowUtf8(version)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_to_schematic_version_b64(handle, versionSliceMemory.slice, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            versionSliceMemory.close()
        }
    }

    /** Set a block with NBT data given as a JSON object of string→string
    *(may be empty).
    */
    fun setBlockWithNbt(x: Int, y: Int, z: Int, blockName: String, nbtJson: String): Result<Unit> {
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)
        val nbtJsonSliceMemory = PrimitiveArrayTools.borrowUtf8(nbtJson)

        val returnVal = lib.Schematic_set_block_with_nbt(handle, x, y, z, blockNameSliceMemory.slice, nbtJsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            blockNameSliceMemory.close()
            nbtJsonSliceMemory.close()
        }
    }

    /** Set a block (by name) in a named region.
    */
    fun setBlockInRegion(regionName: String, x: Int, y: Int, z: Int, blockName: String): Result<Unit> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)
        val blockNameSliceMemory = PrimitiveArrayTools.borrowUtf8(blockName)

        val returnVal = lib.Schematic_set_block_in_region(handle, regionNameSliceMemory.slice, x, y, z, blockNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
            blockNameSliceMemory.close()
        }
    }

    /** Whether a default or named schematic region exists.
    */
    fun hasRegion(regionName: String): Result<Boolean> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_has_region(handle, regionNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return (nativeOkVal > 0).ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Create an empty named region. Its first block anchors its bounds.
    */
    fun createRegion(regionName: String): Result<Unit> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_create_region(handle, regionNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Remove a named region. The default region cannot be removed.
    */
    fun removeRegion(regionName: String): Result<Unit> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)

        val returnVal = lib.Schematic_remove_region(handle, regionNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** Rename a named region. The default region cannot be renamed.
    */
    fun renameRegion(oldName: String, newName: String): Result<Unit> {
        val oldNameSliceMemory = PrimitiveArrayTools.borrowUtf8(oldName)
        val newNameSliceMemory = PrimitiveArrayTools.borrowUtf8(newName)

        val returnVal = lib.Schematic_rename_region(handle, oldNameSliceMemory.slice, newNameSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            oldNameSliceMemory.close()
            newNameSliceMemory.close()
        }
    }

    /** The schematic bounding box as a JSON array
    *`[min_x, min_y, min_z, max_x, max_y, max_z]`.
    */
    fun boundingBoxJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_bounding_box_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** A named region's bounding box as a JSON array
    *`[min_x, min_y, min_z, max_x, max_y, max_z]`. `"default"`/`"Default"`
    *address the default region.
    */
    fun regionBoundingBoxJson(regionName: String): Result<String> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_region_bounding_box_json(handle, regionNameSliceMemory.slice, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** The merged-region palette block names, as a JSON array of strings.
    */
    fun paletteJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_palette_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** The tight (content) dimensions.
    */
    fun tightDimensions(): Dimensions {

        val returnVal = lib.Schematic_tight_dimensions(handle);
        val returnStruct = Dimensions.fromNative(returnVal)
        return returnStruct
    }

    /** The default region's storage dimensions: its bounds plus growth
    *padding (named for parity with the old
    *`schematic_get_allocated_dimensions`).
    */
    fun allocatedDimensions(): Dimensions {

        val returnVal = lib.Schematic_allocated_dimensions(handle);
        val returnStruct = Dimensions.fromNative(returnVal)
        return returnStruct
    }

    /** Every sign in the schematic, as a JSON array of
    *`{"pos": [x,y,z], "text": [...]}`.
    */
    fun extractSignsJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_extract_signs_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** Compile the schematic's insign annotations to JSON.
    */
    fun compileInsignJson(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_compile_insign_json(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Embed a `CellContract` (JSON) in the schematic's metadata,
    *validating it parses first. The contract is carried through
    *`.schem` save/open and autodetected on open — schematic +
    *contract = one self-describing typed cell.
    */
    fun setCellContractJson(json: String): Result<Unit> {
        val jsonSliceMemory = PrimitiveArrayTools.borrowUtf8(json)

        val returnVal = lib.Schematic_set_cell_contract_json(handle, jsonSliceMemory.slice);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {
                return Unit.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            jsonSliceMemory.close()
        }
    }

    /** The contract embedded in the schematic's metadata, as JSON.
    *Errors with `NotFound` when none is embedded, `Parse` when an
    *embedded string exists but is corrupt (loud, never silent).
    */
    fun cellContractJson(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_cell_contract_json(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Resolve the schematic's cell contract from its sources in
    *strict precedence — embedded metadata over Insign signs — with
    *loud conflict warnings. Writes `{"contract": ..., "warnings":
    *[...]}`; errors with `NotFound` when no source defines one.
    */
    fun resolveCellContractJson(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_resolve_cell_contract_json(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Parse the schematic's IO-contract insign annotations (`#cell`
    *header, `bus.*` port annotations, `#route_zone` zones) to JSON:
    *`{"cell": ..., "buses": [...], "route_zones": {...}}`.
    */
    fun compileIoContractsJson(): Result<String> {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_compile_io_contracts_json(handle, write);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {

            val returnString = DW.writeToString(write)
            return returnString.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** Every region's palette, as a JSON object mapping region name → array of
    *block names (the default region under `"default"`).
    */
    fun allPalettesJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_all_palettes_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** The default region's palette block names, as a JSON array of strings.
    */
    fun defaultRegionPaletteJson(): String {
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_default_region_palette_json(handle, write);

        val returnString = DW.writeToString(write)
        return returnString
    }

    /** A named region's palette block names, as a JSON array of strings.
    *`"default"`/`"Default"` address the default region.
    */
    fun regionPaletteJson(regionName: String): Result<String> {
        val regionNameSliceMemory = PrimitiveArrayTools.borrowUtf8(regionName)
        val write = DW.lib.diplomat_buffer_write_create(0)
        val returnVal = lib.Schematic_region_palette_json(handle, regionNameSliceMemory.slice, write);
        try {
            val nativeOkVal = returnVal.getNativeOk();
            if (nativeOkVal != null) {

                val returnString = DW.writeToString(write)
                return returnString.ok()
            } else {
                return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
            }
        } finally {
            regionNameSliceMemory.close()
        }
    }

    /** The minimum corner of the tight (content) bounds. `NotFound` when the
    *schematic has no content.
    */
    fun tightBoundsMin(): Result<BlockPos> {

        val returnVal = lib.Schematic_tight_bounds_min(handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val returnStruct = BlockPos.fromNative(nativeOkVal)
            return returnStruct.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

    /** The maximum corner of the tight (content) bounds. `NotFound` when the
    *schematic has no content.
    */
    fun tightBoundsMax(): Result<BlockPos> {

        val returnVal = lib.Schematic_tight_bounds_max(handle);
        val nativeOkVal = returnVal.getNativeOk();
        if (nativeOkVal != null) {
            val returnStruct = BlockPos.fromNative(nativeOkVal)
            return returnStruct.ok()
        } else {
            return NucleationErrorError(NucleationError.fromNative(returnVal.getNativeErr()!!)).err()
        }
    }

}
