"""Everyday schematic chores as plain Python values.

::

    import nucleation as n

    s = n.Schematic.create("hut")
    n.fill(s, (0, 0, 0), (4, 0, 4), "minecraft:oak_planks")
    s.set_block(2, 1, 4, n.block("oak_door", facing="south", half="lower"))
    n.block_counts(s)               # {'minecraft:oak_planks': 25, ...}
    for b in n.iter_blocks(s):
        print(b.pos, b.name, b.properties)
    data = n.to_bytes(s, "litematic")   # and back: n.Schematic.from_data(data)
"""

from __future__ import annotations

import base64
import json
from typing import (
    TYPE_CHECKING,
    Any,
    Dict,
    Iterator,
    NamedTuple,
    Optional,
    Sequence,
    Tuple,
    Union,
)

from . import nucleation as _core

if TYPE_CHECKING:
    from .nucleation import Schematic


class PlacedBlock(NamedTuple):
    """One block of a schematic, from :func:`iter_blocks`."""

    x: int
    y: int
    z: int
    #: The block id, such as ``"minecraft:oak_stairs"``.
    name: str
    #: The block state, such as ``{"facing": "north"}``.
    properties: Dict[str, str]

    @property
    def pos(self) -> Tuple[int, int, int]:
        """``(x, y, z)``."""
        return self.x, self.y, self.z

    def __str__(self) -> str:
        """The block string ``Schematic.set_block`` accepts."""
        return block(self.name, **self.properties)


def block(name: str, **properties: Union[str, int, bool]) -> str:
    """A block string from a name and its state.

    >>> block("repeater", facing="north", delay=2, locked=False)
    'minecraft:repeater[facing=north,delay=2,locked=false]'
    """
    if ":" not in name.split("[", 1)[0]:
        name = "minecraft:" + name
    if not properties:
        return name
    if "[" in name or "{" in name:
        raise ValueError("%r already has a state; give it one way or the other" % (name,))
    return "%s[%s]" % (
        name,
        ",".join(
            "%s=%s" % (key, str(value).lower() if isinstance(value, bool) else value)
            for key, value in properties.items()
        ),
    )


def block_counts(schematic: "Schematic") -> Dict[str, int]:
    """How many of each block there are, by id, most common first. No air."""
    counts: Dict[str, int] = json.loads(schematic.count_blocks_json())
    return dict(sorted(counts.items(), key=lambda item: (-item[1], item[0])))


def iter_blocks(
    schematic: "Schematic", region: Optional[str] = None
) -> Iterator[PlacedBlock]:
    """Every block except air, in one region or (by default) all of them.

    For millions of blocks use :func:`nucleation.region_array` instead.
    """
    raw = (
        schematic.get_non_air_blocks_json()
        if region is None
        else schematic.get_region_non_air_blocks_json(region)
    )
    return (
        PlacedBlock(b["x"], b["y"], b["z"], b["name"], dict(b["properties"] or {}))
        for b in json.loads(raw)
    )


def fill(
    schematic: "Schematic", start: Sequence[int], end: Sequence[int], block_string: str
) -> int:
    """Fill the box between two corners, both included; -> its volume.

    ``block_string`` is a name with or without a state, and ``minecraft:`` is
    implied. (``Schematic.fill_cuboid`` takes ``"oak_log[axis=x]"`` for a name.)
    """
    name = block(block_string)
    corners = [_position(start, "start"), _position(end, "end")]
    low = [min(axis) for axis in zip(*corners)]
    high = [max(axis) for axis in zip(*corners)]
    volume = 1
    for a, b in zip(low, high):
        volume *= b - a + 1
    if "[" in name or "{" in name:
        # One call per layer, so a big box does not become one huge list.
        for y in range(low[1], high[1] + 1):
            schematic.set_blocks(
                [
                    c
                    for z in range(low[2], high[2] + 1)
                    for x in range(low[0], high[0] + 1)
                    for c in (x, y, z)
                ],
                name,
            )
    else:
        schematic.fill_cuboid(low[0], low[1], low[2], high[0], high[1], high[2], name)
    return volume


#: Formats :func:`to_bytes` writes, with the names people use for them.
_FORMATS = {
    "litematic": "litematic",
    "schem": "schematic",
    "schematic": "schematic",
    "mcstructure": "mcstructure",
    "nbt": "structure_nbt",
    "structure_nbt": "structure_nbt",
    "snbt": "structure_snbt",
    "structure_snbt": "structure_snbt",
    "snapshot": "snapshot",
}


def to_bytes(schematic: "Schematic", format: str = "litematic") -> bytes:
    """The schematic as a file's contents, for uploads and responses.

    ``format`` is ``litematic``, ``schem``, ``mcstructure``, ``nbt``, ``snbt``
    or ``snapshot``. To write a file use ``schematic.save(path)``, and to read
    bytes back ``Schematic.from_data(data)``.
    """
    name = _FORMATS.get(format.lower().lstrip("."))
    if name is None:
        raise ValueError(
            "unknown format %r; use one of %s" % (format, ", ".join(_FORMATS))
        )
    return base64.b64decode(schematic.save_as_b64(name, "", ""))


def _position(value: Sequence[int], what: str) -> Tuple[int, int, int]:
    try:
        x, y, z = value
    except (TypeError, ValueError):
        raise TypeError(
            "%s must be three integers (x, y, z), not %r" % (what, value)
        ) from None
    return x, y, z


# --------------------------------------------------------------------------
# readable reprs for the core classes
# --------------------------------------------------------------------------


def _schematic_repr(self: Any) -> str:
    size = self.dimensions()
    return "<Schematic %r %dx%dx%d>" % (self.name(), size.x, size.y, size.z)


def _block_state_repr(self: Any) -> str:
    state = ",".join("%s=%s" % p for p in json.loads(self.properties_json()).items())
    return "<BlockState %s%s>" % (self.name(), "[%s]" % state if state else "")


def _value_repr(self: Any) -> str:
    kind = self.type_name()
    read = {
        "bool": self.as_bool,
        "u32": self.as_u32,
        "i32": self.as_i32,
        "f32": self.as_f32,
        "string": self.as_string,
    }.get(kind)
    return "<Value %s %r>" % (kind, read()) if read else "<Value %s>" % kind


def _fields_repr(*fields: str) -> Any:
    def show(self: Any) -> str:
        return "%s(%s)" % (
            type(self).__name__,
            ", ".join("%s=%r" % (f, getattr(self, f)) for f in fields),
        )

    return show


def _install_reprs() -> None:
    # The generated classes print as addresses. Installed from here because the
    # generated sources are rewritten from scratch by tools/gen-bindings.sh.
    for name, show in {
        "Schematic": _schematic_repr,
        "BlockState": _block_state_repr,
        "Value": _value_repr,
        "Dimensions": _fields_repr("x", "y", "z"),
        "BlockPos": _fields_repr("x", "y", "z"),
        "RegionBounds": _fields_repr("min_x", "min_y", "min_z", "max_x", "max_y", "max_z"),
    }.items():
        cls = getattr(_core, name, None)
        if cls is not None and cls.__repr__ is object.__repr__:
            cls.__repr__ = show


_install_reprs()
