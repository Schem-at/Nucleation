"""The cookbooks in ``examples/`` run as written, up to the GPU."""

import json
import runpy
from pathlib import Path

import pytest

import nucleation as n

EXAMPLES = Path(__file__).parents[1] / "examples"


@pytest.mark.skipif(not hasattr(n, "TickSimulation"), reason="built without mc-tick")
def test_lamp_island(tmp_path, monkeypatch, capsys):
    movies = []

    class Renderer:
        @staticmethod
        def render_ticks_to_file(build, pack, view, plan, playback, path):
            movies.append((json.loads(plan), json.loads(playback), path))

    class RenderConfig:
        @staticmethod
        def create(width, height):
            return RenderConfig()

        def set_isometric(self):
            pass

    monkeypatch.setattr(n, "Renderer", Renderer, raising=False)
    monkeypatch.setattr(n, "RenderConfig", RenderConfig, raising=False)
    monkeypatch.chdir(tmp_path)
    runpy.run_path(str(EXAMPLES / "lamp_island.py"))

    assert capsys.readouterr().out == "last lamp: minecraft:redstone_lamp[lit=true]\n"
    [(plan, _, path)] = movies
    assert path == "lamp_island.gif"
    saved = n.Schematic.open("lamp_island.schem")
    size = saved.tight_dimensions()
    assert (size.x, size.y, size.z) == (24, 10, 14)
    # The movie presses the lever that the file has.
    assert saved.get_block_name(*plan["actions"][0]["pos"]) == "minecraft:lever"
    assert n.block_counts(saved)["minecraft:redstone_lamp"] == 8
