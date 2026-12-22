"""Zero-dependency Python 3.9+ ML/GA client for ``mc-lab`` via ``mc-lab-cli --serve``.

Designed so PyTorch, JAX, and NumPy evolutionary / reinforcement-learning loops
can evaluate large batches of redstone input vectors or delay/mode genomes on
Metal/wgpu GPU (or 256-lane CPU SIMD / pooled ``mc-tick`` fallback), run NSGA-II
structural circuit evolution, and run checkpoint-pooled seed fuzzing with zero
per-call process startup overhead.

Example::

    from nucleation.lab import McLabClient, make_circuit

    circuit = make_circuit([
        ([1, 0, 1], "minecraft:stone"),
        ([2, 0, 1], "minecraft:stone"),
        ([3, 0, 1], "minecraft:stone"),
        ([1, 1, 1], "minecraft:lever[face=floor,facing=east,powered=false]"),
        ([2, 1, 1], "minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"),
        ([3, 1, 1], "minecraft:redstone_lamp[lit=false]"),
    ])

    with McLabClient() as lab:
        caps = lab.info()
        res = lab.eval_batch(circuit, input_vectors=[[0], [1]], ticks=8)
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess
from typing import Any, Dict, Iterable, List, Mapping, Optional, Sequence, Tuple, Union


PathLike = Union[str, os.PathLike]
Vec3 = Sequence[int]


class McLabError(RuntimeError):
    """Raised when ``mc-lab-cli`` returns an error response or exits unexpectedly."""


def _to_jsonable(value: Any) -> Any:
    """Recursively convert NumPy/PyTorch/JAX array-likes (via ``.tolist()``) and
    tuples into plain JSON-serializable Python values without importing ML deps.
    """
    if hasattr(value, "tolist") and callable(value.tolist):
        return _to_jsonable(value.tolist())
    if isinstance(value, dict):
        return {str(k): _to_jsonable(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [_to_jsonable(v) for v in value]
    return value


def resolve_mc_lab_binary(binary: Optional[PathLike] = None) -> str:
    """Locate the ``mc-lab-cli`` executable.

    Search order:
    1. Explicit ``binary`` argument.
    2. ``MC_LAB_CLI`` environment variable.
    3. ``mc-lab-cli`` on ``PATH``.
    4. Cargo ``target/release/mc-lab-cli`` or ``target/debug/mc-lab-cli``
       relative to the current working directory or repository root.
    """
    if binary is not None:
        path = Path(binary)
        if not path.is_file():
            raise FileNotFoundError(f"mc-lab-cli binary not found at {path}")
        return str(path)

    env_bin = os.environ.get("MC_LAB_CLI")
    if env_bin:
        path = Path(env_bin)
        if path.is_file():
            return str(path)
        raise FileNotFoundError(f"MC_LAB_CLI points to missing file: {path}")

    on_path = shutil.which("mc-lab-cli")
    if on_path:
        return on_path

    exe_name = "mc-lab-cli.exe" if os.name == "nt" else "mc-lab-cli"
    repo_root = Path(__file__).resolve().parents[3]
    candidates = [
        Path.cwd() / "target" / "release" / exe_name,
        Path.cwd() / "target" / "debug" / exe_name,
        repo_root / "target" / "release" / exe_name,
        repo_root / "target" / "debug" / exe_name,
    ]
    for cand in candidates:
        if cand.is_file():
            return str(cand)

    raise FileNotFoundError(
        "Could not locate `mc-lab-cli`. Build it with `cargo build -p mc-lab "
        "--bin mc-lab-cli` (optionally `--features gpu`), set MC_LAB_CLI, or "
        "pass `binary=...` to McLabClient."
    )


def make_circuit(
    blocks: Iterable[Union[Mapping[str, Any], Tuple[Vec3, str]]],
    *,
    bounds: Optional[Tuple[Vec3, Vec3]] = None,
    origin: Vec3 = (0, 0, 0),
    inventories: Optional[Sequence[Mapping[str, Any]]] = None,
    tickers: Optional[Sequence[Vec3]] = None,
) -> Dict[str, Any]:
    """Build a compact JSON circuit specification accepted by ``mc-lab-cli``.

    Each element of ``blocks`` may be either ``([x, y, z], "minecraft:...")``
    or a dict ``{"pos": [x, y, z], "state": "minecraft:..."}``.
    """
    block_list: List[Dict[str, Any]] = []
    for item in blocks:
        if isinstance(item, Mapping):
            block_list.append(
                {
                    "pos": [int(c) for c in item["pos"]],
                    "state": str(item["state"]),
                }
            )
        else:
            pos, state = item
            block_list.append(
                {
                    "pos": [int(c) for c in pos],
                    "state": str(state),
                }
            )

    spec: Dict[str, Any] = {
        "blocks": block_list,
        "origin": [int(c) for c in origin],
    }
    if bounds is not None:
        bmin, bmax = bounds
        spec["bounds"] = {
            "min": [int(c) for c in bmin],
            "max": [int(c) for c in bmax],
        }
    if inventories:
        spec["inventories"] = [_to_jsonable(inv) for inv in inventories]
    if tickers:
        spec["tickers"] = [[int(c) for c in t] for t in tickers]
    return spec


class McLabClient:
    """Persistent JSONL worker client for ``mc-lab-cli --serve``.

    Use as a context manager (recommended) so the worker subprocess stays warm
    across hundreds of ML/GA generations and terminates cleanly on exit::

        with McLabClient(binary="target/debug/mc-lab-cli") as lab:
            info = lab.info()
            batch = lab.eval_batch(circuit, population=genomes, timed_inputs=..., ticks=20)
    """

    def __init__(
        self,
        binary: Optional[PathLike] = None,
        *,
        env: Optional[Mapping[str, str]] = None,
        cwd: Optional[PathLike] = None,
    ) -> None:
        self._binary = resolve_mc_lab_binary(binary)
        self._env = dict(os.environ, **env) if env is not None else None
        self._cwd = str(cwd) if cwd is not None else None
        self._proc: Optional[subprocess.Popen[str]] = None
        self._req_id = 0

    @property
    def binary(self) -> str:
        """Resolved path to the ``mc-lab-cli`` executable."""
        return self._binary

    def start(self) -> McLabClient:
        """Spawn the persistent ``mc-lab-cli --serve`` subprocess if not running."""
        if self._proc is not None and self._proc.poll() is None:
            return self
        self._proc = subprocess.Popen(
            [self._binary, "--serve"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            bufsize=1,
            env=self._env,
            cwd=self._cwd,
        )
        return self

    def close(self) -> None:
        """Gracefully shut down the persistent worker subprocess."""
        proc = self._proc
        self._proc = None
        if proc is None:
            return
        try:
            if proc.poll() is None and proc.stdin is not None:
                try:
                    proc.stdin.write(json.dumps({"cmd": "shutdown"}) + "\n")
                    proc.stdin.flush()
                except BrokenPipeError:
                    pass
            if proc.stdin is not None:
                proc.stdin.close()
            try:
                proc.wait(timeout=5.0)
            except subprocess.TimeoutExpired:
                proc.terminate()
                proc.wait(timeout=2.0)
        finally:
            if proc.stdout is not None:
                proc.stdout.close()
            if proc.stderr is not None:
                proc.stderr.close()

    def __enter__(self) -> McLabClient:
        return self.start()

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    def __del__(self) -> None:
        try:
            self.close()
        except Exception:
            pass

    def request(self, cmd: str, **payload: Any) -> Dict[str, Any]:
        """Send one JSONL command to the persistent worker and return its result."""
        if self._proc is None or self._proc.poll() is not None:
            self.start()
        proc = self._proc
        assert proc is not None and proc.stdin is not None and proc.stdout is not None

        self._req_id += 1
        req_id = self._req_id
        message: Dict[str, Any] = {"id": req_id, "cmd": cmd}
        for key, val in payload.items():
            if val is not None:
                message[key] = _to_jsonable(val)

        line = json.dumps(message, separators=(",", ":")) + "\n"
        try:
            proc.stdin.write(line)
            proc.stdin.flush()
        except BrokenPipeError as exc:
            stderr = proc.stderr.read() if proc.stderr is not None else ""
            raise McLabError(f"mc-lab-cli worker pipe closed: {stderr.strip()}") from exc

        resp_line = proc.stdout.readline()
        if not resp_line:
            stderr = proc.stderr.read() if proc.stderr is not None else ""
            rc = proc.poll()
            raise McLabError(
                f"mc-lab-cli worker exited unexpectedly (code={rc}): {stderr.strip()}"
            )

        try:
            envelope = json.loads(resp_line)
        except json.JSONDecodeError as exc:
            raise McLabError(
                f"invalid JSON response from mc-lab-cli: {resp_line!r}"
            ) from exc

        if not envelope.get("ok", False):
            raise McLabError(str(envelope.get("error", "unknown mc-lab-cli error")))

        return envelope["result"]

    def info(self) -> Dict[str, Any]:
        """Query worker version, CPU thread count, and Metal/wgpu GPU availability."""
        return self.request("info")

    def eval_batch(
        self,
        circuit: Mapping[str, Any],
        *,
        inputs: Optional[Sequence[Vec3]] = None,
        outputs: Optional[Sequence[Vec3]] = None,
        input_vectors: Optional[Any] = None,
        population: Optional[Any] = None,
        timed_inputs: Optional[Sequence[Mapping[str, Any]]] = None,
        expected_outputs: Optional[Sequence[Mapping[str, Any]]] = None,
        ticks: int = 40,
        require_settle: bool = True,
        include_comparators: bool = False,
        prefer_backend: str = "auto",
    ) -> Dict[str, Any]:
        """Evaluate a batch of input vectors or delay/mode genomes.

        Automatically dispatches to Metal/wgpu GPU when compiled with
        ``--features gpu`` and the circuit compiles, falling back seamlessly to
        256-lane CPU SIMD or checkpoint-pooled ``mc-tick``.

        ``input_vectors`` and ``population`` accept plain Python lists as well
        as NumPy arrays, PyTorch tensors, or JAX arrays (duck-typed via
        ``.tolist()``).
        """
        payload: Dict[str, Any] = {
            "circuit": circuit,
            "ticks": int(ticks),
            "require_settle": bool(require_settle),
            "include_comparators": bool(include_comparators),
            "prefer_backend": str(prefer_backend),
        }
        if inputs is not None:
            payload["inputs"] = [[int(c) for c in p] for p in inputs]
        if outputs is not None:
            payload["outputs"] = [[int(c) for c in p] for p in outputs]
        if input_vectors is not None:
            payload["input_vectors"] = input_vectors
        if population is not None:
            payload["population"] = population
        if timed_inputs is not None:
            payload["timed_inputs"] = list(timed_inputs)
        if expected_outputs is not None:
            payload["expected_outputs"] = list(expected_outputs)
        return self.request("eval_batch", **payload)

    def evolve_structural(
        self,
        circuit: Mapping[str, Any],
        scenarios: Sequence[Mapping[str, Any]],
        *,
        checks: Optional[Sequence[Mapping[str, Any]]] = None,
        config: Optional[Mapping[str, Any]] = None,
    ) -> Dict[str, Any]:
        """Run NSGA-II structural circuit evolution and return the Pareto frontier
        plus exact block diffs (``BypassToWire``, ``PruneToAir``, ``BufferRepeater``,
        ``Delay``, ``Compare``/``Subtract``).
        """
        payload: Dict[str, Any] = {
            "circuit": circuit,
            "scenarios": list(scenarios),
        }
        if checks is not None:
            payload["checks"] = list(checks)
        if config is not None:
            payload["config"] = dict(config)
        return self.request("evolve_structural", **payload)

    def fuzz_seeds(
        self,
        circuit: Mapping[str, Any],
        scenario: Mapping[str, Any],
        *,
        start_seed: int = 0,
        count: int = 256,
        seeds: Optional[Sequence[int]] = None,
        checks: Optional[Sequence[Mapping[str, Any]]] = None,
        config: Optional[Mapping[str, Any]] = None,
    ) -> Dict[str, Any]:
        """Run checkpoint-pooled ``MassFuzzer`` across RNG seeds and return
        pass/fail counts, exact Wilson 95% CIs, and deduplicated failure clusters.
        """
        payload: Dict[str, Any] = {
            "circuit": circuit,
            "scenario": dict(scenario),
            "start_seed": int(start_seed),
            "count": int(count),
        }
        if seeds is not None:
            payload["seeds"] = [int(s) for s in seeds]
        if checks is not None:
            payload["checks"] = list(checks)
        if config is not None:
            payload["config"] = dict(config)
        return self.request("fuzz_seeds", **payload)


__all__ = [
    "McLabClient",
    "McLabError",
    "make_circuit",
    "resolve_mc_lab_binary",
]
