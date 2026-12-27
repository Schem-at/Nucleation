"""The design veneer: marshalling against a stand-in, then the real engine."""

import copy
import json

import pytest

import nucleation as n

if not hasattr(n, "Design"):  # a feature-subset wheel
    pytest.skip("built without routing", allow_module_level=True)

STONE = "minecraft:stone"


class Recorder:
    """Answers any method from ``answers`` and remembers the last call."""

    def __init__(self, **answers):
        self.answers = answers
        self.last = None

    def __getattr__(self, name):
        if name.startswith("__") or name not in self.answers:
            raise AttributeError(name)

        def call(*args):
            self.last = (name,) + args
            return self.answers[name]

        return call


@pytest.fixture
def raw():
    return Recorder(
        declare_input=None, declare_output=None, set_bus_rule=None, rip=None,
        remove_bus=None, place=None, set_block=None, save_nucm=None, export_litematic=None,
        route_bus="routed", route_bus_or="routed", route_bus_adapted="routed",
        reroute="routed", bus_state="routed", add_gate="routed", bus_width_map="null",
        bus_skew='{"skew_rt": 1}', move_gate='{"state": "routed"}',
        move_instance='{"rerouted": []}', remove_instance='{"removed_buses": ["b"]}',
        instance_ports='[{"name": "u0.a"}]', port_modes="[]",
        set_port_mode='{"mode": "bus"}', plan_port_promotion='{"note": "n"}',
        resolve_port='{"name": "u0.a"}', check='{"clean": false, "drc": ["x"], "rules": []}',
        layer_revision=7,
    )


@pytest.fixture
def design(raw):
    return n.Design(raw)


def test_ports(design, raw):
    design.declare_input("a", anchor=(1, 2, 3), step=(0, 2, 0), width=4)
    assert raw.last == ("declare_input", "a", 1, 2, 3, 0, 2, 0, 4, "uint")
    design.declare_output("b", [1, 2, 3], [0, 2, 0], 1, ty="bool")
    assert raw.last == ("declare_output", "b", 1, 2, 3, 0, 2, 0, 1, "bool")
    with pytest.raises(TypeError, match="step must be three integers"):
        design.declare_input("a", anchor=(1, 2, 3), step=2, width=4)


def test_buses(design, raw):
    gates = [n.Gate((1, 1, 1), (0, 2, 0)), {"anchor": [2, 1, 1], "step": [0, 2, 0], "name": "mid"}]
    bus = design.route_bus("n", "a", "u0.a", gates=gates, style=n.Style(bus_block="s"))
    name, *args = raw.last
    assert (name, args[0], args[1], json.loads(args[2])) == ("route_bus", "n", "a", ["u0.a"])
    assert json.loads(args[3]) == [
        {"name": "g0", "anchor": [1, 1, 1], "step": [0, 2, 0]},
        {"name": "mid", "anchor": [2, 1, 1], "step": [0, 2, 0]},
    ]
    assert json.loads(args[4]) == {"bus_block": "s"}
    assert (bus.state, bus.report, bus.promotions, bus.gate_names) == ("routed", None, [], ["g0", "mid"])
    assert repr(bus) == "Bus('n', routed)"

    design.route_bus_or("n", ["a", "b"], ["c"], style='{"x": 1}')
    assert raw.last == ("route_bus_or", "n", '["a", "b"]', '["c"]', "[]", '{"x": 1}')
    design.route_bus_adapted("n", "a", "u0.sum", align="MSB", truncate=True)
    assert raw.last == ("route_bus_adapted", "n", "a", "u0.sum", "[]", "{}", 1, 0, True)
    design.route_bus_adapted("n", "a", ["b", "c"], align="shift", shift=-2)
    assert raw.last == ("route_bus_adapted", "n", "a", "b,c", "[]", "{}", 2, -2, False)
    assert design.bus_width_map("n") is None

    with pytest.raises(ValueError, match="align must be 'lsb', 'msb' or 'shift', not 'up'"):
        design.route_bus_adapted("n", "a", "b", align="up")
    with pytest.raises(TypeError, match=r"gates\[0\] must be a Gate or a dict"):
        design.route_bus("n", "a", "b", gates=[(1, 2, 3)])
    with pytest.raises(TypeError, match=r"gates\[0\].anchor must be three integers"):
        design.route_bus("n", "a", "b", gates=[n.Gate((1, 2), (0, 2, 0))])
    with pytest.raises(TypeError, match="style must be"):
        design.route_bus("n", "a", "b", style=3)


def test_bus_handle(design, raw):
    bus = n.Bus(design, "n", ["g0", "mid"], {"promoted": [{"port": "u0.a"}]})
    assert bus.promotions == [{"port": "u0.a"}]
    assert bus.skew == {"skew_rt": 1}
    assert bus.move_gate(1, (3, 1, 1)) == {"state": "routed"}
    assert raw.last == ("move_gate", "n", "mid", 3, 1, 1)
    bus.move_gate("g0", (3, 1, 1))
    assert raw.last == ("move_gate", "n", "g0", 3, 1, 1)
    assert bus.add_gate((5, 1, 1), (0, 2, 0)) == "routed"
    assert raw.last == ("add_gate", "n", "g2", 5, 1, 1, 0, 2, 0)
    assert bus.gate_names == ["g0", "mid", "g2"]
    bus.rule({"y_band": [0, 4]}, max_len_rt=8)
    assert json.loads(raw.last[2]) == {"y_band": [0, 4], "max_len_rt": 8}
    bus.rip()
    assert raw.last == ("rip", "n")
    assert bus.reroute() == "routed"
    design.remove_bus("n")
    assert raw.last == ("remove_bus", "n")


def test_instances(design, raw):
    design.place("u0", "cell", at=(1, 2, 3), rot=90)
    assert raw.last == ("place", "u0", "cell", 1, 2, 3, 90)
    with pytest.raises(TypeError, match="at must be three integers"):
        design.place("u0", "cell", at=3)
    assert design.move_instance("u0", (1, 2, 3)) == {"rerouted": []}
    assert design.remove_instance("u0") == {"removed_buses": ["b"]}
    assert design.instance_ports() == [{"name": "u0.a"}]
    assert design.port_modes() == []
    assert design.promote_port("u0", "a") == {"mode": "bus"}
    assert raw.last == ("set_port_mode", "u0", "a", "bus")
    assert design.plan_port_promotion("u0", "a") == {"note": "n"}
    assert design.resolve_port("u0.a") == {"name": "u0.a"}
    design.set_block(1, 2, 3, STONE)
    assert raw.last == ("set_block", 1, 2, 3, STONE)


def test_check_and_saving(design, raw):
    report = design.check()
    assert not report and not report.clean
    assert (report.drc, report.rules, report.lvs, report.buses, report.skew) == (["x"], [], {}, {}, {})
    assert report["drc"] == ["x"]
    assert repr(report) == "CheckReport(clean=False, drc=1, rules=0)"
    with pytest.raises(n.DesignCheckError) as caught:
        design.check(strict=True)
    assert caught.value.report.drc == ["x"]
    assert n.CheckReport({"clean": True})

    design.save("x.nucm")
    assert raw.last == ("save_nucm", "x.nucm")
    design.save("x.litematic")
    assert raw.last == ("export_litematic", "x.litematic")


def test_unwrapped_methods_pass_through(design):
    assert design.layer_revision() == 7
    assert repr(design) == "<Design with instance ports: u0.a>"
    with pytest.raises(AttributeError, match="'Design' object has no attribute 'nope'"):
        design.nope
    # `copy` probes a half-made object, which must not recurse.
    flat = n.Flat(n.Schematic.create("flat"))
    assert copy.copy(flat).raw is flat.raw


def test_autocomplete_lists_the_core_methods():
    design = n.Design.create("d")
    assert {"route_bus", "layer_revision"} <= set(dir(design))
    assert {"executor", "block_count"} <= set(dir(design.flatten()))


class Cell:
    def __init__(self):
        self.ports = {}

    def set_input(self, name, value):
        self.ports[name] = value

    def read_output(self, name):
        return self.ports[name]

    def settle(self, budget):
        return budget >= 10

    def reset(self):
        self.ports.clear()


def test_executor_converts_plain_values():
    ex = n.Executor(Cell())
    for value, kind in [(3, "u32"), (-3, "i32"), (0.5, "f32"), ("hi", "string"), (True, "bool")]:
        ex["p"] = value
        assert ex.read_output("p").type_name() == kind
        assert ex["p"] == value and type(ex["p"]) is type(value)
    ex.set_input("q", n.Value.from_u32(9))
    assert ex["q"] == 9
    with pytest.raises(TypeError, match="a port takes a bool, int, float, str or Value, not list"):
        ex["p"] = []
    assert ex.settle() is True
    assert ex.settle(1) is False
    assert repr(ex) == "Executor(Cell)"
    ex.reset()
    assert ex.cell.ports == {}


def test_a_design_survives_every_file_format(tmp_path):
    s = n.Schematic.create("pads")
    n.fill(s, (0, 0, 0), (0, 0, 2), STONE)
    design = n.Design.for_schematic("pads", s)
    design.set_block(0, 1, 0, "minecraft:gold_block")
    assert design.check(strict=True).clean
    flat = design.flatten()
    assert isinstance(flat, n.Flat) and repr(flat).startswith("Flat(<Schematic")
    assert flat.block_count() == 4  # from the core Schematic
    assert design.flatten_composite().block_count() == 4

    design.save(tmp_path / "pads.nucm")
    assert n.Design.load_nucm(tmp_path / "pads.nucm").flatten().block_count() == 4
    data = (tmp_path / "pads.nucm").read_bytes()
    assert n.Design.from_nucm(data).flatten().block_count() == 4
    design.save(tmp_path / "pads.litematic")
    assert n.Design.import_litematic(tmp_path / "pads.litematic").flatten().block_count() == 4
    data = (tmp_path / "pads.litematic").read_bytes()
    assert n.Design.from_litematic(data).flatten().block_count() == 4
    design.save(tmp_path / "pads.schem")
    assert n.Schematic.open(tmp_path / "pads.schem").block_count() == 4


def test_a_cell_without_ports_is_refused():
    with pytest.raises(n.NucleationError):
        n.Design.create("d").add_cell("blank", n.Schematic.create("blank"))
