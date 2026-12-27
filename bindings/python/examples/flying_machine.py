"""A slime flying machine: build it, fly it ten blocks, save it as flying_machine.schem.

    pip install nucleation && python flying_machine.py
"""

import nucleation as n

# Build: the machine from above, x to the right and z down. One piston pushes
# the front half forward, the other pulls the back half after it.
drawing = ["SS<)",
           "(>SS"]
blocks = {
    "S": n.block("slime_block"),
    "<": n.block("sticky_piston", facing="west", extended=False),
    ">": n.block("sticky_piston", facing="east", extended=False),
    "(": n.block("observer", facing="west", powered=False),
    ")": n.block("observer", facing="east", powered=False),
}
build = n.Schematic.create("flying_machine")
for z, row in enumerate(drawing):
    for x, letter in enumerate(row):
        build.set_block(x, 0, z, blocks[letter])

# Launch: show the observer at the back a block, then take it away. InWorld
# loads the build as saved; Placement would set the observers off by itself.
sim = n.TickSimulation.from_schematic(build, n.TickSettleMode.InWorld, 0, 0, 0, "[]")
sim.place_block(-1, 0, 1, "minecraft:stone")
sim.run(1)
sim.place_block(-1, 0, 1, "minecraft:air")

# Fly: one block every ten ticks, or two blocks a second.
sim.run(100)
flown = sim.non_air_min_x()
print("flew", flown, "blocks east")

# Verify: every block came along, and nothing was left behind.
parts = list(n.iter_blocks(build))
assert sim.non_air_count() == len(parts)
for part in parts:
    assert sim.get_block(part.x + flown, part.y, part.z) == str(part)

build.save("flying_machine.schem")
