---
name: voxel-studio
description: Load, inspect, edit, diff, transform, and export Minecraft schematics (.schem, .litematic, .snbt, .png, .glb, .usdz) with full undo/checkpoint support.
---

# Nucleation Voxel Studio Workflow

1. **Open or create a workspace:**
   - `workspace({ action: "open", id: "build", path: "input.schem" })` or `workspace({ action: "create", id: "build", kind: "schematic" })`.
2. **Generate or sculpt geometry natively:**
   - `sdf.generate` — evaluate a Nucleation SDF expression (`expr`) or `FieldGraph` JSON with slope/depth/height/field material layers, `fluids` (`water`/`lava`), and `scatter` rules (`short_grass`, wildflowers, `cave_vines`, crystals).
   - For rotational parts use `nuc.building.shape({shape:"revolve",center:[0,0,0],axis:[0,1,0],profile:[[0,7],[10,7],[16,3],[19,0]],hollow:2,palette:["smooth_quartz","smooth_quartz_slab","smooth_quartz_stairs"]})`. Stations are [height, radius] in increasing height order. Ends are capped.
   - `building.shape` — parametric shapes (`revolve`, `sphere`, `cuboid`, `ellipsoid`, `cylinder`, `cone`, `torus`, `pyramid`, `disk`, `line`, `bezier`, optional `hollow`) with solid, RGB `color`, `shaded`, or `gradient` brushes; `building.transform` for `flip_*`, `rotate_*`, `translate`.
   - `voxelize.mesh` — convert `.glb`/`.obj` 3D meshes into textured Minecraft schematics.
3. **Checkpoint before risky edits:**
   - `workspace({ action: "snapshot", id: "build", label: "before_roof" })`
   - Roll back anytime via `workspace({ action: "undo", id: "build" })` or `workspace({ action: "restore", id: "build", label: "before_roof" })`.
3. **Inspect without flooding context:**
   - `inspect({ workspace: "build", kind: "summary" })` for dimensions & top palette blocks.
   - `inspect({ workspace: "build", kind: "slice", y: 0, limit: 200 })` or `box` for local regions.
   - Check valid Minecraft blockstates first via `run({ op: "blockpedia.lookup", args: { block: "minecraft:repeater" } })`.
4. **Export & Render:**
   - `export({ workspace: "build", kind: "schematic", path: "out.litematic" })`
   - `export({ workspace: "build", kind: "png", path: "preview.png", yaw: 35, pitch: 30, tight: true })`
   - `export({ workspace: "build", kind: "glb", path: "model.glb" })` (or `usdz` for macOS Quick Look)
   - Pass `kitty: true` to emit Kitty Graphics Protocol framing for local terminal viewing.
