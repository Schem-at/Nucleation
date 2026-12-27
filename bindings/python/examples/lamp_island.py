"""A floating island whose lamps light one by one: lamp_island.gif and lamp_island.schem.

    pip install nucleation && python lamp_island.py
"""

import json

import nucleation as n

# Build: half an ellipsoid, 24x9x14 blocks with its lowest corner at 0,0,0.
half = n.Field.ellipsoid(12, 9, 7).intersection_with(n.Field.plane(0, 1, 0, 0))
island = half.translate(12, 9, 7)

# Paint: these blocks from bottom to top, blended where they meet.
layers = ["minecraft:deepslate", "minecraft:tuff", "minecraft:stone", "minecraft:moss_block"]
paint = n.Material.field_ramp(n.Field.coord_y(), 0, 9, json.dumps(layers), True)
pipeline = n.VoxelPipeline.create(island, paint)
build = pipeline.to_schematic_bounded("lamp_island", 0, 0, 0, 23, 8, 13)

# Wire: a lever, then a repeater in front of every lamp.
build.set_block(4, 9, 7, n.block("lever", face="floor", facing="east", powered=False))
for x in range(5, 20, 2):
    build.set_block(x, 9, 7, n.block("repeater", facing="west", delay=2, locked=False, powered=False))
    build.set_block(x + 1, 9, 7, n.block("redstone_lamp", lit=False))

# Simulate: pull the lever, wait two seconds, look at the last lamp.
sim = n.TickSimulation.from_schematic(build, n.TickSettleMode.Placement, 0, 0, 0, "[]")
sim.use_block(4, 9, 7)
sim.run(40)
print("last lamp:", sim.get_block(20, 9, 7))

# Render the same two seconds, then save. The GIF needs a GPU; nothing else does.
view = n.RenderConfig.create(640, 480)
view.set_isometric()
plan = {"ticks": 40, "actions": [{"tick": 0, "pos": [4, 9, 7]}]}
n.Renderer.render_ticks_to_file(build, b"", view, json.dumps(plan), '{"fps": 20}', "lamp_island.gif")
build.save("lamp_island.schem")
