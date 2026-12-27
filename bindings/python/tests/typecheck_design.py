"""Checked by test_typing.py, never run: the design veneer, as an editor sees it.

Apart from typecheck_api.py because a feature-subset wheel has no ``Design``.
"""

from typing import Any, Dict, List, Optional, assert_type

import nucleation as n

design = n.Design.for_schematic("typed", n.Schematic.create("typed"))
assert_type(design, n.Design)
design.declare_input("a", anchor=(0, 1, 0), step=(0, 2, 0), width=4)

bus = design.route_bus(
    "bus", driver="a", sinks=["u0.a"], gates=[n.Gate((1, 1, 1), (0, 2, 0))],
    style=n.Style(bus_block="minecraft:stone"),
)
assert_type(bus, n.Bus)
assert_type(bus.state, str)
assert_type(bus.report, Optional[Dict[str, Any]])
assert_type(design.instance_ports(), List[Dict[str, Any]])
assert_type(design.check(strict=True), n.CheckReport)

flat = design.bake()
assert_type(flat, n.Flat)
assert_type(flat.raw, n.Schematic)
executor = flat.executor()
assert_type(executor, n.Executor)
executor["a"] = 3
assert_type(executor.settle(), bool)
assert_type(executor.read_output("b"), n.Value)

# Reaching the core object through `.raw` keeps its types.
assert_type(design.raw.layer_revision(), int)

# Mistakes an editor should underline; an unneeded ignore is an error too.
design.declare_input("a", anchor=(0, 1, 0), step=(0, 2, 0))  # type: ignore[call-arg]
design.place("u0", "cell", at=3)  # type: ignore[arg-type]
