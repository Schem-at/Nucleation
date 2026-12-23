#!/usr/bin/env python3
"""Stage the Rust core inside bindings/python for a self-contained sdist."""

from __future__ import annotations

import re
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEST = ROOT / "bindings" / "python" / "rust"

if DEST.exists():
    shutil.rmtree(DEST)
DEST.mkdir(parents=True)

for name in ("Cargo.toml", "Cargo.lock", "LICENSE", "README.md"):
    shutil.copy2(ROOT / name, DEST / name)

# The root manifest is a virtual workspace declaring `[workspace] members = ["crates/*", "services/*"]`,
# and cargo resolves those globs before building anything — so every member's
# manifest must exist in the sdist. `crates/nucleation` also carries `build.rs`
# and `data/` needed to build the library.
for group in ("crates", "services"):
    for member in sorted((ROOT / group).glob("*")):
        if not (member / "Cargo.toml").is_file():
            continue
        member_dest = DEST / group / member.name
        member_dest.mkdir(parents=True, exist_ok=True)
        shutil.copy2(member / "Cargo.toml", member_dest / "Cargo.toml")
        if (member / "build.rs").is_file():
            shutil.copy2(member / "build.rs", member_dest / "build.rs")
        if (member / "src").is_dir():
            shutil.copytree(member / "src", member_dest / "src")
        if (member / "data").is_dir():
            shutil.copytree(member / "data", member_dest / "data")

        # Cargo validates conventional targets named by [[bin]], [[example]],
        # [[test]], and [[bench]] while loading a workspace manifest, even when the
        # requested build is `--lib`. Copy only Rust sources, keeping large test
        # fixtures and benchmark captures out of the sdist.
        for target_root in ("examples", "tests", "benches"):
            root = member / target_root
            if not root.exists():
                continue
            for source in root.rglob("*.rs"):
                destination = member_dest / source.relative_to(member)
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, destination)

        # Non-conventional explicit target paths need the same treatment. Paths in
        # a member manifest are relative to that member, not the workspace root.
        member_manifest = (member / "Cargo.toml").read_text()
        for relative in sorted(
            set(re.findall(r'^path\s*=\s*"([^"]+)"', member_manifest, re.MULTILINE))
        ):
            source = member / relative
            if source.is_file() and not relative.startswith("src/"):
                destination = member_dest / relative
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, destination)

# The refresh binary runs these source files via the target server JDK.
for probe in (ROOT / "tools/mc-data").glob("*.java"):
    shutil.copy2(probe, DEST / probe.relative_to(ROOT))

print(DEST)
