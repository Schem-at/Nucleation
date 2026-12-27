from typing import Dict, List, Tuple, assert_type

import nucleation


schematic = nucleation.Schematic.create("typed")
assert_type(schematic, nucleation.Schematic)

dimensions = schematic.tight_dimensions()
assert_type(dimensions, nucleation.Dimensions)

effect = nucleation.AnimationEffect.create(250.0)
effect.add_tween("opacity", start=0.0, end=1.0, easing_name="linear")

space = nucleation.InterpolationSpace.Rgb
assert_type(space, nucleation.InterpolationSpace)


def catch_engine_error(schematic: nucleation.Schematic) -> None:
    try:
        schematic.get_block(99, 99, 99)
    except nucleation.NucleationError as error:
        code: nucleation.NucleationErrorCode = error.code
        assert_type(error.detail, str)
        if code == nucleation.NucleationErrorCode.NotFound:
            return
        raise


# The helpers, and the types of what they hand back.
assert_type(nucleation.block("repeater", facing="north", delay=2, locked=False), str)
assert_type(nucleation.fill(schematic, (0, 0, 0), [1, 1, 1], "minecraft:stone"), int)
assert_type(nucleation.block_counts(schematic), Dict[str, int])
assert_type(nucleation.to_bytes(schematic, "schem"), bytes)
for placed in nucleation.iter_blocks(schematic, region="Main"):
    assert_type(placed, nucleation.PlacedBlock)
    assert_type(placed.pos, Tuple[int, int, int])
    assert_type(placed.properties, Dict[str, str])

assert_type(nucleation.set_blocks_array(schematic, [[0, 0, 0]], "minecraft:stone"), int)
_, palette, origin = nucleation.region_array(schematic)
assert_type(palette, List[str])
assert_type(origin, Tuple[int, int, int])

plan = nucleation.TransformPlan.registry_safe()
assert_type(nucleation.inspect_transform(schematic, plan), nucleation.TransformReport)
assert_type(nucleation.decode_bounded(b""), nucleation.Schematic)

# Mistakes an editor should underline; an unneeded ignore is an error too.
nucleation.fill(schematic, 0, 1, "minecraft:stone")  # type: ignore[arg-type]
nucleation.block("stone", waterlogged=None)  # type: ignore[arg-type]
