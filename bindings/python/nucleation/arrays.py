"""NumPy in and out of a schematic in a few calls instead of one per block.

Each bridge call costs a few hundred nanoseconds, many times the work of
placing one block, so bulk edits should go through these (or the batch
methods they wrap: ``Schematic.set_blocks`` / ``set_blocks_indexed``).
"""

from __future__ import annotations

import json
from typing import TYPE_CHECKING, Any, Dict, List, Optional, Sequence, Tuple, Union

if TYPE_CHECKING:
    import numpy as np
    from numpy.typing import ArrayLike, NDArray

    from .nucleation import Schematic


def set_blocks_array(
    schematic: "Schematic",
    positions: "ArrayLike",
    palette: Union[str, Sequence[str]],
    indices: "Optional[ArrayLike]" = None,
) -> int:
    """Place blocks at ``positions`` (an ``(N, 3)`` int array).

    ``palette`` is one block string for every position, or a list of block
    strings with ``indices`` (``N`` ints) choosing one per position. Later
    positions win over earlier ones. Returns the number of blocks set.
    """
    import numpy as np

    # `Any`: the core reads the buffer, though its stub only says Sequence[int].
    flat: Any = np.ascontiguousarray(positions, dtype=np.int32).reshape(-1)
    if flat.size % 3:
        raise ValueError(
            "positions must have shape (N, 3), not %r" % (np.shape(positions),)
        )
    if isinstance(palette, str):
        return schematic.set_blocks(flat, palette)
    if indices is None:
        raise ValueError(
            "a list palette needs indices choosing a block per position; "
            "pass one block string to use it everywhere"
        )
    chosen: Any = np.ascontiguousarray(indices, dtype=np.uint32).reshape(-1)
    if chosen.size * 3 != flat.size:
        raise ValueError(
            "got %d indices for %d positions" % (chosen.size, flat.size // 3)
        )
    return schematic.set_blocks_indexed(flat, chosen, json.dumps(list(palette)))


def region_array(
    schematic: "Schematic", region: str = "Main"
) -> "Tuple[NDArray[np.uint32], List[str], Tuple[int, int, int]]":
    """A region's blocks as ``(indices, palette, origin)``.

    ``indices[x, y, z]`` indexes ``palette`` (block strings) for the block at
    ``origin + (x, y, z)``. The array covers the region's bounds, which can
    extend past the placed blocks (as air).
    """
    import numpy as np

    regions = {r["name"]: r for r in json.loads(schematic.render_regions_json())}
    if region not in regions:
        raise ValueError(
            "no region named %r; this schematic has %s"
            % (region, ", ".join(map(repr, regions)) or "none")
        )
    info = regions[region]
    sx, sy, sz = info["size"]
    flat: Any = np.empty(info["length"], dtype=np.uint32)
    schematic.region_block_indices(region, 0, flat)  # fills `flat` in place
    palette = [_block_string(b) for b in info["palette"]]
    x, y, z = info["min"]
    # Cells are x fastest, then z, then y.
    return flat.reshape(sy, sz, sx).transpose(2, 0, 1), palette, (x, y, z)


def _block_string(block: Dict[str, Any]) -> str:
    props = block.get("properties") or []
    pairs = props.items() if isinstance(props, dict) else props
    inner = ",".join(f"{k}={v}" for k, v in pairs)
    return f"{block['name']}[{inner}]" if inner else str(block["name"])
