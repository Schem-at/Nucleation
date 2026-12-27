"""Idiomatic veneer over the generated ``Design`` / ``CellExecutor`` core.

Thin by contract: every method here only marshals tuples, dataclasses and
keywords into the exact JSON strings and positional splats the generated
bridge (``nucleation.core``) expects, and parses the JSON it writes back.
No routing/design logic lives on this side. The JS veneer mirrors this
module 1:1.
"""

from __future__ import annotations

import json
import os
from dataclasses import dataclass
from typing import (
    TYPE_CHECKING,
    Any,
    Dict,
    Iterable,
    List,
    Mapping,
    Optional,
    Sequence,
    Tuple,
    Union,
)

from . import nucleation as _core

if TYPE_CHECKING:
    from .nucleation import CellExecutor, Schematic, Value

PathLike = Union[str, "os.PathLike[str]"]
#: Three integers, ``(x, y, z)``.
Vec3 = Sequence[int]
#: What a typed port reads back as.
PortValue = Union[bool, int, float, str]

__all__ = [
    "Bus",
    "CheckReport",
    "Design",
    "DesignCheckError",
    "Executor",
    "Flat",
    "Gate",
    "Style",
]


# --------------------------------------------------------------------------
# small value objects
# --------------------------------------------------------------------------

@dataclass
class Gate:
    """A checkpoint a bus must pass through.

    ``anchor`` is where bit 0 crosses and ``step`` leads to the next bit::

        Gate(anchor=(10, 4, 0), step=(0, 2, 0))

    ``name`` is optional; unnamed gates are auto-named ``g0``, ``g1``, …
    in declaration order. Plain dicts of the same shape are accepted too.
    """

    anchor: Vec3
    step: Vec3
    name: Optional[str] = None


@dataclass
class Style:
    """Per-bus routing style; ``None`` fields fall back to router defaults.

    ``bus_block`` carries the dust and ``transparent_block`` goes where a
    solid block would cut a neighbouring wire, both as block names.
    """

    bus_block: Optional[str] = None
    transparent_block: Optional[str] = None


GateLike = Union[Gate, Mapping[str, Any]]
StyleLike = Union[Style, Mapping[str, Any], str, None]


def _vec3(value: Any, what: str) -> Tuple[int, int, int]:
    """``value`` as three ints, or a ``TypeError`` that names the argument."""
    try:
        x, y, z = value
    except (TypeError, ValueError):
        raise TypeError(
            "%s must be three integers (x, y, z), not %r" % (what, value)
        ) from None
    return x, y, z


def _style_json(style: StyleLike) -> str:
    if style is None:
        return "{}"
    if isinstance(style, Style):
        return json.dumps({k: v for k, v in vars(style).items() if v is not None})
    if isinstance(style, Mapping):
        return json.dumps(dict(style))
    if isinstance(style, str):  # already wire-format JSON
        return style
    raise TypeError(
        "style must be a Style, dict, JSON string or None, not %s" % type(style).__name__
    )


def _gates_json(gates: Iterable[GateLike]) -> Tuple[str, List[str]]:
    """-> (wire JSON, [gate names]) with ``g<i>`` auto-naming."""
    items = []
    for i, g in enumerate(gates):
        if isinstance(g, Gate):
            anchor, step, name = g.anchor, g.step, g.name
        elif isinstance(g, Mapping) and "anchor" in g and "step" in g:
            anchor, step, name = g["anchor"], g["step"], g.get("name")
        else:
            raise TypeError(
                "gates[%d] must be a Gate or a dict with 'anchor' and 'step', not %r" % (i, g)
            )
        items.append({
            "name": name or "g%d" % i,
            "anchor": list(_vec3(anchor, "gates[%d].anchor" % i)),
            "step": list(_vec3(step, "gates[%d].step" % i)),
        })
    return json.dumps(items), [str(g["name"]) for g in items]


def _names(names: Union[str, Iterable[str]]) -> List[str]:
    return [names] if isinstance(names, str) else list(names)


def _names_json(names: Union[str, Iterable[str]]) -> str:
    return json.dumps(_names(names))


def _unwrap(schematic: Union["Schematic", "Flat"]) -> "Schematic":
    return schematic.raw if isinstance(schematic, Flat) else schematic


def _optional_report(raw: Any) -> Optional[Dict[str, Any]]:
    """The JSON a routing call wrote back, or ``None`` when it wrote a plain
    state string (or nothing)."""
    try:
        report = json.loads(raw)
    except (TypeError, ValueError):
        return None
    return report if isinstance(report, dict) else None


# --------------------------------------------------------------------------
# reports
# --------------------------------------------------------------------------

class CheckReport:
    """Parsed ``d.check()``: ``.clean`` plus the DRC/LVS/rule sections.

    ``report["drc"]`` reads any section by its wire name, and ``.raw`` is the
    whole document. A report is truthy when it is clean::

        report = design.check()
        if not report:
            print(report.drc)
    """

    raw: Dict[str, Any]

    def __init__(self, raw: Dict[str, Any]) -> None:
        self.raw = raw

    @property
    def clean(self) -> bool:
        """Whether nothing at all was found."""
        return bool(self.raw.get("clean", False))

    @property
    def drc(self) -> List[Any]:
        """Design-rule violations: wires that touch what they should not."""
        return list(self.raw.get("drc", []))

    @property
    def lvs(self) -> Dict[str, Any]:
        """Layout versus schematic: nets that do not match the declaration."""
        return dict(self.raw.get("lvs", {}))

    @property
    def rules(self) -> List[Any]:
        """Violations of the rules set with :meth:`Design.set_bus_rule`."""
        return list(self.raw.get("rules", []))

    @property
    def buses(self) -> Dict[str, Any]:
        """Per-bus results, by bus name."""
        return dict(self.raw.get("buses", {}))

    @property
    def skew(self) -> Dict[str, Any]:
        """Per-bus timing skew, by bus name."""
        return dict(self.raw.get("skew", self.raw.get("buses", {})))

    def __bool__(self) -> bool:
        return self.clean

    def __getitem__(self, key: str) -> Any:
        return self.raw[key]

    def __repr__(self) -> str:
        return "CheckReport(clean=%r, drc=%d, rules=%d)" % (
            self.clean, len(self.drc), len(self.rules))


class DesignCheckError(RuntimeError):
    """Raised by ``d.check(strict=True)`` when the report is not clean.

    ``.report`` is the :class:`CheckReport`.
    """

    report: CheckReport

    def __init__(self, report: CheckReport) -> None:
        super().__init__("design check failed: %s" % json.dumps(report.raw, indent=2))
        self.report = report


# --------------------------------------------------------------------------
# executor sugar
# --------------------------------------------------------------------------

def _to_value(v: Union[PortValue, "Value"]) -> "Value":
    if isinstance(v, _core.Value):
        return v
    if isinstance(v, bool):  # before int: bool is one
        return _core.Value.from_bool(v)
    if isinstance(v, int):
        return _core.Value.from_u32(v) if v >= 0 else _core.Value.from_i32(v)
    if isinstance(v, float):
        return _core.Value.from_f32(v)
    if isinstance(v, str):
        return _core.Value.from_string(v)
    raise TypeError(
        "a port takes a bool, int, float, str or Value, not %s" % type(v).__name__
    )


def _from_value(value: "Value") -> Any:
    # By type, not by trying each in turn: `as_u32` also accepts a bool, which
    # would read a Boolean port back as 0 or 1.
    reader = {
        "bool": value.as_bool,
        "u32": value.as_u32,
        "u64": value.as_u32,
        "i32": value.as_i32,
        "i64": value.as_i32,
        "f32": value.as_f32,
        "string": value.as_string,
    }.get(value.type_name())
    if reader is None:
        return value
    try:
        return reader()
    except _core.NucleationError:  # a 64-bit value that does not fit
        return value


class Executor:
    """Drive a built circuit by port name::

        ex = design.bake().executor()
        ex["a"] = 0x55
        ex.settle()
        ex["a_out"]

    Item access converts plain Python values to and from typed port ``Value``s;
    the explicit :meth:`set_input` / :meth:`read_output` / :meth:`settle`
    methods stay available. ``.cell`` is the core ``CellExecutor``, and
    anything not defined here is looked up on it.
    """

    cell: "CellExecutor"

    def __init__(self, cell: "CellExecutor") -> None:
        self.cell = cell

    @classmethod
    def for_schematic(
        cls, schematic: Union["Schematic", "Flat"], settle: int = 4000
    ) -> "Executor":
        """An executor for a schematic that declares its ports, in its metadata
        or on Insign signs. Runs up to ``settle`` ticks first (0 for none)."""
        ex = cls(_core.CellExecutor.for_schematic(_unwrap(schematic)))
        if settle:
            ex.cell.settle(settle)
        return ex

    def __setitem__(self, name: str, value: Union[PortValue, "Value"]) -> None:
        self.cell.set_input(name, _to_value(value))

    def __getitem__(self, name: str) -> Any:
        return _from_value(self.cell.read_output(name))

    def set_input(self, name: str, value: Union[PortValue, "Value"]) -> None:
        """Set input port ``name``; same as ``ex[name] = value``."""
        self.cell.set_input(name, _to_value(value))

    def read_output(self, name: str) -> "Value":
        """Output port ``name`` as a typed core ``Value``; ``ex[name]`` gives
        the plain Python value."""
        return self.cell.read_output(name)

    def settle(self, budget: int = 4000) -> bool:
        """Run until nothing is pending. ``False`` when ``budget`` ticks were
        not enough."""
        return self.cell.settle(budget)

    def reset(self) -> None:
        """Return to the state the circuit started in."""
        self.cell.reset()

    def __repr__(self) -> str:
        return "Executor(%s)" % type(self.cell).__name__

    def __getattr__(self, attr: str) -> Any:
        return _delegate(self, "cell", attr)

    def __dir__(self) -> List[str]:
        return sorted(set(super().__dir__()) | set(dir(self.cell)))


class Flat:
    """A flattened or baked artifact: the core ``Schematic`` plus sugar.

    :meth:`executor` drives it and :meth:`save` writes it. ``.raw`` is the core
    ``Schematic`` for APIs that want it, and anything not defined here is
    looked up on it, so a ``Flat`` can be used like a ``Schematic``.
    """

    raw: "Schematic"

    def __init__(self, raw: "Schematic") -> None:
        self.raw = raw

    def executor(self, settle: int = 4000) -> Executor:
        """A settled :class:`Executor` over the declared ports."""
        return Executor.for_schematic(self.raw, settle)

    def save(self, path: PathLike) -> None:
        """Write the schematic; the extension picks the format."""
        self.raw.save_to_file(str(path))

    def __getattr__(self, attr: str) -> Any:
        return _delegate(self, "raw", attr)

    def __dir__(self) -> List[str]:
        return sorted(set(super().__dir__()) | set(dir(self.raw)))

    def __repr__(self) -> str:
        return "Flat(%r)" % (self.raw,)


def _delegate(wrapper: Any, field: str, attr: str) -> Any:
    """``wrapper.attr`` from the wrapped core object.

    Dunders and the field itself are refused: ``copy`` and ``pickle`` probe for
    them on a half-made instance, which would recurse forever.
    """
    if attr == field or attr.startswith("__"):
        raise AttributeError(attr)
    try:
        return getattr(getattr(wrapper, field), attr)
    except AttributeError:
        raise AttributeError(
            "%r object has no attribute %r" % (type(wrapper).__name__, attr)
        ) from None


# --------------------------------------------------------------------------
# bus handle
# --------------------------------------------------------------------------

class Bus:
    """Handle returned by ``route_bus``: live ``.state``, drag and rip.

    ``.gate_names`` lists the gates in order and ``.report`` is what routing
    did beyond the bus itself (``None`` when there was nothing to say).
    """

    design: "Design"
    name: str
    gate_names: List[str]
    report: Optional[Dict[str, Any]]

    def __init__(
        self,
        design: "Design",
        name: str,
        gate_names: Iterable[str],
        report: Optional[Dict[str, Any]] = None,
    ) -> None:
        self.design = design
        self.name = name
        self.gate_names = list(gate_names)
        self.report = report

    @property
    def promotions(self) -> List[Dict[str, Any]]:
        """Ports the router switched from executor hardware to dust so the bus
        could land, as ``{port, from, to, note}``."""
        report = self.report or {}
        found = report.get("promotions", report.get("promoted", []))
        return list(found) if isinstance(found, list) else []

    @property
    def state(self) -> str:
        """``"routed"``, or ``"failed: <reason>"``. Read live."""
        return self.design.bus_state(self.name)

    @property
    def skew(self) -> Dict[str, Any]:
        """``{per_bit_rt, skew_rt, max_rt}``, in redstone ticks."""
        return self.design.bus_skew(self.name)

    def _gate(self, gate: Union[int, str]) -> str:
        return self.gate_names[gate] if isinstance(gate, int) else gate

    def move_gate(self, gate: Union[int, str], anchor: Vec3) -> Dict[str, Any]:
        """Drag a gate (by index or name) to ``anchor``; -> reroute report."""
        return self.design.move_gate(self.name, self._gate(gate), anchor=anchor)

    def add_gate(self, anchor: Vec3, step: Vec3, name: Optional[str] = None) -> str:
        """Add a gate and reroute through it; -> the new bus state."""
        name = name or "g%d" % len(self.gate_names)
        state = self.design.add_gate(self.name, name, anchor=anchor, step=step)
        self.gate_names.append(name)
        return state

    def rule(self, rule: Optional[Mapping[str, Any]] = None, **fields: Any) -> None:
        """Attach a rule :meth:`Design.check` enforces, such as
        ``bus.rule(max_len_rt=8)``."""
        self.design.set_bus_rule(self.name, rule, **fields)

    def rip(self) -> None:
        """Remove the routed blocks but keep the declaration."""
        self.design.rip(self.name)

    def reroute(self) -> str:
        """Route again from the declaration; -> the new state."""
        return self.design.reroute(self.name)

    def __repr__(self) -> str:
        return "Bus(%r, %s)" % (self.name, self.state)


# --------------------------------------------------------------------------
# the design document
# --------------------------------------------------------------------------

_ALIGN = {"lsb": 0, "msb": 1, "shift": 2}


class Design:
    """A redstone design: placed cells, and buses routed between their ports.

    ::

        design = Design.create("adder")
        design.add_cell("add4", nucleation.Schematic.open("add4.schem"))
        design.place("u0", "add4", at=(0, 0, 0))
        design.declare_input("a", anchor=(-8, 1, 0), step=(0, 2, 0), width=4)
        design.route_bus("a_bus", driver="a", sinks="u0.a")
        design.check(strict=True)
        design.bake().save("adder.litematic")

    Positions are ``(x, y, z)`` tuples. Methods not wrapped here
    (``to_nucm_b64``, ``layer_revision``, …) are looked up on ``.raw``, the
    core object, unchanged.
    """

    def __init__(self, raw: "_core.Design") -> None:
        self._d = raw

    @property
    def raw(self) -> "_core.Design":
        """The core ``Design``: JSON strings and positional coordinates."""
        return self._d

    # -- constructors ------------------------------------------------------

    @classmethod
    def create(cls, name: str) -> "Design":
        """An empty design."""
        return cls(_core.Design.create(name))

    @classmethod
    def for_schematic(cls, name: str, schematic: Union["Schematic", Flat]) -> "Design":
        """A design on top of existing blocks."""
        return cls(_core.Design.for_schematic(name, _unwrap(schematic)))

    @classmethod
    def from_nucm(cls, data: bytes) -> "Design":
        """Reopen a ``.nucm`` project from bytes."""
        return cls(_core.Design.from_nucm(data))

    @classmethod
    def load_nucm(cls, path: PathLike) -> "Design":
        """Reopen a ``.nucm`` project from a file."""
        return cls(_core.Design.load_nucm(str(path)))

    @classmethod
    def from_litematic(cls, data: bytes) -> "Design":
        """Reopen a design exported as a layered ``.litematic``, from bytes."""
        return cls(_core.Design.from_litematic(data))

    @classmethod
    def import_litematic(cls, path: PathLike) -> "Design":
        """Reopen a design exported as a layered ``.litematic``, from a file."""
        return cls(_core.Design.import_litematic(str(path)))

    # -- ports -------------------------------------------------------------

    def declare_input(
        self, name: str, anchor: Vec3, step: Vec3, width: int, ty: str = "uint"
    ) -> None:
        """Declare a port that drives buses. ``anchor`` is where bit 0
        connects, ``step`` leads to the next bit, and ``ty`` is ``"uint"`` or
        ``"bool"``. Each bit needs a lever next to it."""
        (ax, ay, az), (sx, sy, sz) = _vec3(anchor, "anchor"), _vec3(step, "step")
        self._d.declare_input(name, ax, ay, az, sx, sy, sz, width, ty)

    def declare_output(
        self, name: str, anchor: Vec3, step: Vec3, width: int, ty: str = "uint"
    ) -> None:
        """Declare a port that buses drive; see :meth:`declare_input`."""
        (ax, ay, az), (sx, sy, sz) = _vec3(anchor, "anchor"), _vec3(step, "step")
        self._d.declare_output(name, ax, ay, az, sx, sy, sz, width, ty)

    # -- buses -------------------------------------------------------------

    def route_bus(
        self,
        name: str,
        driver: str,
        sinks: Union[str, Iterable[str]],
        gates: Iterable[GateLike] = (),
        style: StyleLike = None,
    ) -> Bus:
        """Route a bus from one port to one or more others.

        A bus with no possible route does not raise: look at ``bus.state``, or
        call ``check(strict=True)`` once at the end.
        """
        gates_json, gate_names = _gates_json(gates)
        raw = self._d.route_bus(name, driver, _names_json(sinks), gates_json,
                                _style_json(style))
        return Bus(self, name, gate_names, _optional_report(raw))

    def route_bus_or(
        self,
        name: str,
        drivers: Union[str, Iterable[str]],
        sinks: Union[str, Iterable[str]],
        gates: Iterable[GateLike] = (),
        style: StyleLike = None,
    ) -> Bus:
        """Like :meth:`route_bus` with several drivers, wired together (OR)."""
        gates_json, gate_names = _gates_json(gates)
        raw = self._d.route_bus_or(name, _names_json(drivers), _names_json(sinks),
                                   gates_json, _style_json(style))
        return Bus(self, name, gate_names, _optional_report(raw))

    def route_bus_adapted(
        self,
        name: str,
        driver: str,
        sinks: Union[str, Iterable[str]],
        gates: Iterable[GateLike] = (),
        style: StyleLike = None,
        align: str = "lsb",
        shift: int = 0,
        truncate: bool = False,
    ) -> Bus:
        """Route between ports of different widths.

        ``align`` is ``"lsb"`` (bit 0 to bit 0, so the number is unchanged),
        ``"msb"`` (top bit to top bit) or ``"shift"`` by ``shift`` bits.
        Bits that would be lost are an error unless ``truncate`` is set.
        """
        try:
            code = _ALIGN[align.lower()]
        except (AttributeError, KeyError):
            raise ValueError(
                "align must be 'lsb', 'msb' or 'shift', not %r" % (align,)
            ) from None
        gates_json, gate_names = _gates_json(gates)
        raw = self._d.route_bus_adapted(name, driver, ",".join(_names(sinks)), gates_json,
                                        _style_json(style), code, shift, truncate)
        return Bus(self, name, gate_names, _optional_report(raw))

    def bus_width_map(self, name: str) -> Optional[Dict[str, Any]]:
        """How an adapted bus's bits line up, or ``None`` when the widths
        matched."""
        return _optional_report(self._d.bus_width_map(name))

    def add_gate(self, bus: str, gate: str, anchor: Vec3, step: Vec3) -> str:
        """Add a named gate to a bus and reroute it; -> the new state."""
        (x, y, z), (sx, sy, sz) = _vec3(anchor, "anchor"), _vec3(step, "step")
        return self._d.add_gate(bus, gate, x, y, z, sx, sy, sz)

    def move_gate(self, bus: str, gate: str, anchor: Vec3) -> Dict[str, Any]:
        """Move a gate, rerouting only the two spans it joins;
        -> ``{state, rerouted_segments, changed}``."""
        x, y, z = _vec3(anchor, "anchor")
        return _loads(self._d.move_gate(bus, gate, x, y, z))

    def set_bus_rule(
        self, bus: str, rule: Optional[Mapping[str, Any]] = None, **fields: Any
    ) -> None:
        """Attach a rule :meth:`check` enforces, as a dict or as keywords
        (``max_len_rt``, ``y_band``, …)."""
        merged = dict(rule or {})
        merged.update(fields)
        self._d.set_bus_rule(bus, json.dumps(merged))

    def bus_state(self, name: str) -> str:
        """``"routed"``, or ``"failed: <reason>"``."""
        return self._d.bus_state(name)

    def bus_skew(self, name: str) -> Dict[str, Any]:
        """``{per_bit_rt, skew_rt, max_rt}``, in redstone ticks."""
        return _loads(self._d.bus_skew(name))

    def rip(self, name: str) -> None:
        """Remove a bus's blocks but keep its declaration."""
        self._d.rip(name)

    def reroute(self, name: str) -> str:
        """Route a ripped or failed bus again; -> the new state."""
        return self._d.reroute(name)

    def remove_bus(self, name: str) -> None:
        """Delete a bus and its declaration, freeing the name."""
        self._d.remove_bus(name)

    # -- cells / instances -------------------------------------------------

    def add_cell(self, name: str, schematic: Union["Schematic", Flat]) -> str:
        """Add a schematic to the library so it can be placed. It must declare
        its ports; -> warnings, as a JSON list."""
        return self._d.add_cell(name, _unwrap(schematic))

    def place(self, name: str, cell: str, at: Vec3, rot: int = 0) -> None:
        """Place library cell ``cell`` as instance ``name``, turned ``rot``
        degrees (a multiple of 90)."""
        x, y, z = _vec3(at, "at")
        self._d.place(name, cell, x, y, z, rot)

    def move_instance(self, name: str, at: Vec3, rot: int = 0) -> Dict[str, Any]:
        """Move an instance and reroute the buses it touches;
        -> ``{rerouted, failed}``."""
        x, y, z = _vec3(at, "at")
        return _loads(self._d.move_instance(name, x, y, z, rot))

    def remove_instance(self, name: str) -> Dict[str, Any]:
        """Remove an instance, and every bus that ended on it;
        -> ``{removed_buses, rerouted, failed}``."""
        return _loads(self._d.remove_instance(name))

    # -- instance ports ----------------------------------------------------

    def instance_ports(self) -> List[Dict[str, Any]]:
        """Every port of the placed instances.

        ``name`` (``"u0.sum"``) is what :meth:`route_bus` accepts. A port with
        no dust to connect to has ``routable: False`` and the reason in
        ``blocked``; see :meth:`promote_port`.
        """
        ports: List[Dict[str, Any]] = json.loads(self._d.instance_ports())
        return ports

    def set_port_mode(self, instance: str, port: str, mode: str) -> Dict[str, Any]:
        """Switch a port between ``"executor"`` hardware (levers and lamps) and
        ``"bus"`` dust. Reversible; buses on the port are ripped."""
        return _loads(self._d.set_port_mode(instance, port, mode))

    def promote_port(self, instance: str, port: str) -> Dict[str, Any]:
        """``set_port_mode(instance, port, "bus")``."""
        return self.set_port_mode(instance, port, "bus")

    def port_modes(self) -> List[Dict[str, Any]]:
        """Ports whose mode was switched, as ``{name, mode, patch}``."""
        modes: List[Dict[str, Any]] = json.loads(self._d.port_modes())
        return modes

    def plan_port_promotion(self, instance: str, port: str) -> Dict[str, Any]:
        """What :meth:`promote_port` would change, without changing it."""
        return _loads(self._d.plan_port_promotion(instance, port))

    def resolve_port(self, name: str) -> Dict[str, Any]:
        """Where a bus to ``name`` would connect: ``{name, anchor, step, width,
        direction, connectable}``."""
        return _loads(self._d.resolve_port(name))

    # -- loose blocks ------------------------------------------------------

    def set_block(self, x: int, y: int, z: int, block: str) -> None:
        """Place one block outside any cell or bus."""
        self._d.set_block(x, y, z, block)

    # -- lifecycle ---------------------------------------------------------

    def check(self, strict: bool = False) -> CheckReport:
        """Check the wiring against the declarations. With ``strict``, raise
        :class:`DesignCheckError` unless the report is clean."""
        report = CheckReport(json.loads(self._d.check()))
        if strict and not report.clean:
            raise DesignCheckError(report)
        return report

    def flatten(self) -> Flat:
        """All layers as one schematic, one region per layer."""
        return Flat(self._d.flatten())

    def flatten_composite(self) -> Flat:
        """All layers as one schematic with a single region, which is what
        other tools expect."""
        return Flat(self._d.flatten_composite())

    def bake(self, budget: int = 4000) -> Flat:
        """Flatten, then run up to ``budget`` ticks and keep the settled state,
        so the build is at rest when pasted."""
        return Flat(self._d.bake(budget))

    # -- persistence -------------------------------------------------------

    def save(self, path: PathLike) -> None:
        """``.nucm`` -> project tier, ``.litematic`` -> layered interchange,
        anything else -> the flattened artifact."""
        p = str(path)
        if p.endswith(".nucm"):
            self._d.save_nucm(p)
        elif p.endswith(".litematic"):
            self._d.export_litematic(p)
        else:
            self.flatten().save(p)

    def save_nucm(self, path: PathLike) -> None:
        """Save the project, to reopen with :meth:`load_nucm`."""
        self._d.save_nucm(str(path))

    def export_litematic(self, path: PathLike) -> None:
        """Save a layered ``.litematic``, to reopen with
        :meth:`import_litematic`."""
        self._d.export_litematic(str(path))

    # -- passthrough -------------------------------------------------------

    def __getattr__(self, attr: str) -> Any:
        return _delegate(self, "_d", attr)

    def __dir__(self) -> List[str]:
        return sorted(set(super().__dir__()) | set(dir(self._d)))

    def __repr__(self) -> str:
        ports = [port["name"] for port in self.instance_ports()]
        return "<Design with instance ports: %s>" % (", ".join(ports) or "none")


def _loads(raw: str) -> Dict[str, Any]:
    report: Dict[str, Any] = json.loads(raw)
    return report
