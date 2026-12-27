"""``examples/flying_machine.py`` runs as written, and the file it saves flies."""

import runpy
from pathlib import Path

import pytest

import nucleation as n

EXAMPLE = Path(__file__).parents[1] / "examples" / "flying_machine.py"

pytestmark = pytest.mark.skipif(
    not hasattr(n, "TickSimulation"), reason="built without mc-tick"
)


@pytest.fixture
def saved(tmp_path, monkeypatch, capsys):
    monkeypatch.chdir(tmp_path)
    runpy.run_path(str(EXAMPLE))
    assert capsys.readouterr().out == "flew 10 blocks east\n"
    return n.Schematic.open("flying_machine.schem")


def load(build):
    return n.TickSimulation.from_schematic(
        build, n.TickSettleMode.InWorld, 0, 0, 0, "[]"
    )


def test_the_saved_machine_is_the_drawing(saved):
    assert n.block_counts(saved) == {
        "minecraft:slime_block": 4,
        "minecraft:sticky_piston": 2,
        "minecraft:observer": 2,
    }
    size = saved.tight_dimensions()
    assert (size.x, size.y, size.z) == (4, 1, 2)


def test_it_waits_until_an_observer_sees_something(saved):
    sim = load(saved)
    sim.run(100)
    assert sim.changes_count() == 0


@pytest.mark.parametrize("trigger, direction", [((-1, 0, 1), 1), ((4, 0, 0), -1)])
def test_it_flies_away_from_the_end_that_was_triggered(saved, trigger, direction):
    sim = load(saved)
    sim.place_block(*trigger, "minecraft:stone")
    sim.run(1)
    sim.place_block(*trigger, "minecraft:air")
    for blocks in (1, 2, 3):
        sim.run(10)
        assert sim.non_air_min_x() == blocks * direction
        assert sim.non_air_count() == 8
