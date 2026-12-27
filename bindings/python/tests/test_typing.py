"""The installed package type-checks for its users, strictly."""

import subprocess
import sys
from pathlib import Path

import pytest

import nucleation as n

TESTS = Path(__file__).parent


@pytest.mark.parametrize("sample", ["typecheck_api.py", "typecheck_design.py"])
def test_samples_pass_mypy_strict(sample, tmp_path):
    pytest.importorskip("mypy")
    if sample == "typecheck_design.py" and not hasattr(n, "Design"):
        pytest.skip("built without routing")
    run = subprocess.run(
        [sys.executable, "-m", "mypy", "--strict", "--python-version", "3.12",
         "--cache-dir", str(tmp_path), str(TESTS / sample)],
        capture_output=True, text=True, cwd=tmp_path,
    )
    assert run.returncode == 0, run.stdout + run.stderr


def test_the_stub_describes_the_exception():
    stub = (Path(n.__file__).parent / "nucleation.pyi").read_text()
    body = stub.split("class NucleationError(Exception):", 1)[1].split("\nclass ", 1)[0]
    assert "    code: NucleationErrorCode\n" in body
    assert "    detail: str\n" in body
    assert '"""' in body


def test_the_package_stub_names_every_public_symbol():
    stub = (Path(n.__file__).parent / "__init__.pyi").read_text()
    missing = [
        name for name in dir(n)
        if not name.startswith("_")
        and name not in {"arrays", "curation", "design", "helpers", "nucleation", "processing"}
        and " as %s" % name not in stub
    ]
    assert missing == []
