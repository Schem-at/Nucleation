import pytest

import nucleation as n


@pytest.fixture
def hut():
    s = n.Schematic.create("hut")
    assert n.fill(s, (4, 0, 4), (0, 0, 0), "oak_planks") == 25
    assert n.fill(s, (0, 1, 0), (1, 2, 0), n.block("oak_log", axis="x")) == 4
    return s


def test_block_writes_names_and_states():
    assert n.block("stone") == "minecraft:stone"
    assert n.block("create:cogwheel") == "create:cogwheel"
    assert n.block("oak_log[axis=x]") == "minecraft:oak_log[axis=x]"
    assert (
        n.block("repeater", facing="north", delay=2, locked=False)
        == "minecraft:repeater[facing=north,delay=2,locked=false]"
    )
    with pytest.raises(ValueError, match="already has a state"):
        n.block("oak_log[axis=x]", axis="y")


def test_counts_and_iteration_agree(hut):
    assert list(n.block_counts(hut).items()) == [
        ("minecraft:oak_planks", 25),
        ("minecraft:oak_log", 4),
    ]
    blocks = list(n.iter_blocks(hut))
    assert len(blocks) == 29
    assert {b.pos for b in blocks if b.name == "minecraft:oak_log"} == {
        (0, 1, 0), (1, 1, 0), (0, 2, 0), (1, 2, 0)
    }
    log = next(b for b in blocks if b.y == 1)
    assert isinstance(log, n.PlacedBlock)
    assert log.properties == {"axis": "x"}
    assert str(log) == "minecraft:oak_log[axis=x]" == hut.get_block_string(*log.pos)
    assert list(n.iter_blocks(hut, "Main")) == blocks
    assert list(n.iter_blocks(n.Schematic.create("empty"))) == []


def test_fill_wants_corners(hut):
    with pytest.raises(TypeError, match=r"start must be three integers \(x, y, z\), not 3"):
        n.fill(hut, 3, (1, 1, 1), "minecraft:stone")


@pytest.mark.parametrize("format", ["litematic", "schem", ".SCHEM", "mcstructure", "nbt", "snbt", "snapshot"])
def test_to_bytes_round_trips(hut, format):
    data = n.to_bytes(hut, format)
    assert isinstance(data, bytes)
    assert n.block_counts(n.Schematic.from_data(data)) == n.block_counts(hut)


def test_to_bytes_names_the_formats(hut):
    with pytest.raises(ValueError, match="unknown format 'zip'; use one of litematic"):
        n.to_bytes(hut, "zip")


def test_reprs_show_values(hut):
    assert repr(hut) == "<Schematic 'hut' 5x3x5>"
    assert repr(n.Dimensions(1, 2, 3)) == "Dimensions(x=1, y=2, z=3)"
    assert repr(n.BlockPos(1, 2, 3)) == "BlockPos(x=1, y=2, z=3)"
    state = n.BlockState.create("minecraft:oak_log").with_property("axis", "x")
    assert repr(state) == "<BlockState minecraft:oak_log[axis=x]>"
    if hasattr(n, "Value"):
        assert repr(n.Value.from_bool(True)) == "<Value bool True>"
        assert repr(n.Value.from_string("hi")) == "<Value string 'hi'>"


def test_errors_say_what_went_wrong(hut):
    with pytest.raises(n.NucleationError) as missing:
        hut.get_block(99, 99, 99)
    assert str(missing.value) == (
        "NucleationErrorCode.NotFound: nothing exists at that position or under that name"
    )
    assert missing.value.detail == ""

    with pytest.raises(n.NucleationError) as named:
        n.iter_blocks(hut, "attic")
    assert str(named.value) == "NucleationErrorCode.NotFound: no region named `attic`"
    assert named.value.detail == "no region named `attic`"

    # The engine still holds that explanation; it must not leak into this one.
    with pytest.raises(n.NucleationError) as later:
        hut.get_block(99, 99, 99)
    assert later.value.detail == ""
    assert "attic" not in str(later.value)

    assert n.NucleationError("raised from Python").detail == ""


def test_error_details_need_not_be_utf8_safe(hut):
    # Quoted back by the engine; must not turn into a UnicodeError.
    with pytest.raises(n.NucleationError, match="région 🏠"):
        n.iter_blocks(hut, "région 🏠")
