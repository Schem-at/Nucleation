"""Exercise the settled MCP operations in a disposable stdio server."""
import json
import os
from pathlib import Path
import subprocess
import sys
from time import perf_counter


def main(server, folder):
    ports = json.loads((folder / "ports.json").read_text())
    samples = json.loads((folder / "examples.json").read_text())
    rows = ["".join(example["grid"].split()) for example in samples]
    request = 0

    def call(name, **args):
        nonlocal request
        request += 1
        msg = {"jsonrpc": "2.0", "id": request, "method": "tools/call",
               "params": {"name": name, "arguments": args}}
        print(json.dumps(msg), file=server.stdin, flush=True)
        while True:
            line = server.stdout.readline()
            if not line:
                raise RuntimeError("server closed stdio")
            reply = json.loads(line)
            if reply.get("id") == request:
                break
        result = reply.get("result", {})
        if "error" in reply or result.get("isError"):
            raise RuntimeError(str(reply)[:500])
        return result["structuredContent"]

    def run(op, **args):
        return call("run", workspace="bench", op=op, args=args)

    call("workspace", action="create", id="bench", kind="schematic")
    run("schematic.load", path=str((folder / "MNIST-NN.schem").resolve()))
    print(run("sim.load", settle_ticks=1300))
    before = run("sim.read", pos=ports["pixels"][0])
    plans = run("sim.wire_plans")
    print("Initial wire plans", plans)
    assert plans["enabled"] and plans["active"] > 0
    off = run("sim.wire_plans", enabled=False)
    assert not off["enabled"] and off["table_bytes"] == off["tick"] == 0
    on = run("sim.wire_plans", enabled=True)
    assert on["enabled"] and on["builds"] == on["tick"] == 0
    assert run("sim.read", pos=ports["pixels"][0]) == before
    compiled = run("sim.compile_settled", inputs=ports["pixels"], probes=ports["winners"])
    print(compiled)
    handle = compiled["handle"]
    start = perf_counter()
    batch = run("sim.eval_settled", handle=handle, rows=rows * 100)
    elapsed = perf_counter() - start
    expected = ["0" * i + "f" + "0" * (9 - i) for i in range(10)]
    assert batch["strengths"] == expected * 100
    assert run("sim.read", pos=ports["pixels"][0]) == before
    print(f"1,000 predictions, {batch['compute_us']} us compute, {elapsed*1000:.2f} ms round trip")
    for key, vectors, reason in [(handle, ["x"*144], "only 0 and 1"),
                                 (handle, ["1"], "input bits"),
                                 ("invalid", rows, "stale handle")]:
        try:
            run("sim.eval_settled", handle=key, rows=vectors)
        except RuntimeError as error:
            assert reason in str(error), error
        else:
            raise AssertionError("unexpected success")
    run("sim.poke", pos=ports["pixels"][0])
    try:
        run("sim.eval_settled", handle=handle, rows=rows)
    except RuntimeError as error:
        assert "stale handle" in str(error), error
    else:
        raise AssertionError("stale handle survived poke")
    for digit in (3, 7):
        changes = 0
        for i in range(0, 144, 24):
            changes += run("sim.set_bus", pins=ports["pixels"][i:i+24],
                           value=int(rows[digit][i:i+24][::-1], 2), settle_ticks=0)["toggled"]
        assert run("sim.step", ticks=900)["quiescent"]
        winners = [run("sim.read", pos=p)["bit"] for p in ports["winners"]]
        print(digit, changes, winners, run("sim.wire_plans"))
        assert winners == [i == digit for i in range(10)], winners
    plans = run("sim.wire_plans")
    print("After live drive", plans)
    assert plans["tick"] == 1800 and plans["builds"] > 0
    print("MNIST PASS")
    if len(sys.argv) > 3:
        clocked(run, Path(sys.argv[3]))


def clocked(run, folder):
    for name, x, z, data, rows, expected in [
        ("counter4", 46, 7, [], [""]*18, [i % 16 for i in range(1, 19)]),
        ("accumulator4", 52, 6, [[2*i, 1, 5+13*i] for i in range(4)],
         ["1100", "0010", "0000", "1111"], [3, 7, 7, 6]),
    ]:
        run("schematic.load", path=str((folder / (name + ".schem")).resolve()))
        loaded = run("sim.load", settle_ticks=2000)
        ox, oy, oz = loaded["offset"]
        def point(pos):
            return [pos[0]+ox, pos[1]+oy, pos[2]+oz]
        probes = [point([x+2, 1, z+3+13*i]) for i in range(4)]
        before = run("sim.read", pos=probes[0])
        info = run("sim.compile_clocked", clock=point([x, 1, z]),
                   inputs=list(map(point, data)), probes=probes)
        assert info["storage_elements"] == 8
        def advance(batch, reset=False):
            result = run("sim.run_clocked", handle=info["handle"], rows=batch, reset=reset)
            return [sum((int(b, 16) > 0) << i for i, b in enumerate(s))
                    for s in result["strengths"]]
        assert advance(rows[:2]) == expected[:2]
        try:
            advance([rows[0], "invalid"], reset=True)
        except RuntimeError as error:
            assert "input bits" in str(error)
        else:
            raise AssertionError("invalid cycle accepted")
        assert advance(rows[2:]) == expected[2:]
        assert advance(rows, reset=True) == expected
        assert run("sim.read", pos=probes[0]) == before
        print(name, "PASS", expected)


if __name__ == "__main__":
    env = os.environ.copy()
    env.pop("NUCLEATION_MCP_STATE_DIR", None)
    with subprocess.Popen([sys.argv[1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          text=True, env=env) as process:
        try:
            main(process, Path(sys.argv[2]))
        finally:
            process.stdin.close()
