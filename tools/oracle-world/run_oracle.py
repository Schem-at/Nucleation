#!/usr/bin/env python3
"""Run the oracle world through real Minecraft and mc-tick, and compare.

    python3 tools/oracle-world/run_oracle.py                    # latest release vs mc-tick
    python3 tools/oracle-world/run_oracle.py --mc-version 26.4.1
    python3 tools/oracle-world/run_oracle.py --mc-version 26.2 --upgrade

Everything is derived from the books in the world's chests. The server jar is
fetched from Mojang's version manifest once and checked against its hash. The
save is copied first; the original is never opened by the game.

Exit status: 0 agreed (or only known divergences), 1 a new divergence, 2 could
not run.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import urllib.request
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
HARNESS = Path(__file__).resolve().parent / "java" / "VanillaOracle.java"
MANIFEST = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json"


def die(message):
    print(f"run_oracle: {message}", file=sys.stderr)
    sys.exit(2)


def fetch(url, sha1=None):
    with urllib.request.urlopen(url, timeout=120) as response:
        data = response.read()
    if sha1 and hashlib.sha1(data).hexdigest() != sha1:
        die(f"{url} does not match its published hash")
    return data


def server_jar(version, work):
    """The version's name and its server jar, downloaded unless cached."""
    cached = work / version / "server.jar"
    if version != "latest" and cached.exists():
        return version, cached
    manifest = json.loads(fetch(MANIFEST))
    if version == "latest":
        version = manifest["latest"]["release"]
        cached = work / version / "server.jar"
        if cached.exists():
            return version, cached
    entry = next((v for v in manifest["versions"] if v["id"] == version), None)
    if entry is None:
        die(f"Mojang lists no version {version!r}")
    download = json.loads(fetch(entry["url"], entry["sha1"]))["downloads"]["server"]
    print(f"downloading the {version} server ({download['size'] >> 20} MiB)")
    cached.parent.mkdir(parents=True, exist_ok=True)
    partial = cached.with_suffix(".part")
    partial.write_bytes(fetch(download["url"], download["sha1"]))
    partial.rename(cached)
    return version, cached


def unpack(jar, into):
    """Unpack the bundler jar and return the game's classpath."""
    classpath = []
    with zipfile.ZipFile(jar) as bundle:
        for kind in ("versions", "libraries"):
            for line in bundle.read(f"META-INF/{kind}.list").decode().splitlines():
                sha256, _, path = line.split("\t")
                target = (into / kind / path).resolve()
                if not target.is_relative_to(into.resolve()):
                    die(f"{jar}: {path!r} points outside the unpack folder")
                if not target.exists():
                    data = bundle.read(f"META-INF/{kind}/{path}")
                    if hashlib.sha256(data).hexdigest() != sha256:
                        die(f"{jar}: {path} is corrupt")
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_bytes(data)
                classpath.append(target)
        needs = json.loads(bundle.read("version.json"))["java_version"]
    return classpath, needs


def java_tools(needs):
    home = os.environ.get("JAVA_HOME")
    found = [Path(home) / "bin" / tool if home else shutil.which(tool) for tool in ("java", "javac")]
    if not all(tool and Path(tool).exists() for tool in found):
        die("needs a JDK: set JAVA_HOME, or put java and javac on PATH")
    text = subprocess.run([found[1], "-version"], capture_output=True, text=True)
    have = re.search(r"(\d+)", text.stdout + text.stderr)
    if not have or int(have[1]) < needs:
        die(f"this Minecraft needs JDK {needs}, found {have[1] if have else 'none'}")
    return [str(tool) for tool in found]


class Vanilla:
    """One Minecraft version, ready to open copies of the world."""

    def __init__(self, version, work, jar=None):
        if jar:
            self.version, self.jar = version, jar
        else:
            self.version, self.jar = server_jar(version, work)
        self.home = work / self.version
        jars, needs = unpack(self.jar, self.home / "unpacked")
        self.java, javac = java_tools(needs)
        classes = self.home / "classes"
        stamp = classes / "VanillaOracle.class"
        if not stamp.exists() or stamp.stat().st_mtime < HARNESS.stat().st_mtime:
            classes.mkdir(parents=True, exist_ok=True)
            built = subprocess.run(
                [javac, "-nowarn", "-d", str(classes), "-cp", os.pathsep.join(map(str, jars)), str(HARNESS)],
                capture_output=True,
                text=True,
            )
            if built.returncode:
                die(f"the harness does not compile against {self.version}:\n{built.stderr}")
        self.classpath = os.pathsep.join(map(str, [classes, *jars]))

    def run(self, universe, *arguments):
        """Drive the save at `universe/oracle`; returns the game's own (name, data version)."""
        log = universe / "game.log"
        command = [
            self.java, "-Xmx3G", "--enable-native-access=ALL-UNNAMED", "-cp", self.classpath,
            "VanillaOracle", "--universe", str(universe), "--world", "oracle", *map(str, arguments),
        ]  # fmt: skip
        with log.open("w") as out:
            try:
                status = subprocess.run(command, cwd=universe, stdout=out, stderr=out, timeout=900).returncode
            except subprocess.TimeoutExpired:
                die(f"Minecraft hung; see {log}")
        text = log.read_text(errors="replace")
        found = re.search(r"ORACLE version=(\S+) data_version=(\d+)", text)
        if status or not found:
            tail = "\n".join(text.splitlines()[-15:])
            die(f"Minecraft failed; see {log}\n{tail}")
        return found[1], int(found[2])


def fresh(path):
    """An empty folder of ours: only ever called on names below the work folder."""
    shutil.rmtree(path, ignore_errors=True)
    path.mkdir(parents=True)
    return path


def copy_save(world, universe):
    shutil.copytree(world, fresh(universe) / "oracle", ignore=shutil.ignore_patterns("*.md", "*.html", "*.json", "*.gz", "datapacks"))
    return universe / "oracle"


def build_cli(engines, work):
    """Build the Rust CLI and return a copy of our own: cargo keeps one file for
    every feature set, so another build could swap it under a long run."""
    features = ["jit"] if "jit" in engines else ["compiled"] if "compiled" in engines else []
    command = ["cargo", "build", "-p", "mc-test", "--bin", "oracle-world", "--message-format=json"]
    if features:
        command += ["--features", ",".join(features)]
    built = subprocess.run(command, cwd=REPO, stdout=subprocess.PIPE, text=True)
    if built.returncode:
        die("the oracle-world CLI does not build")
    messages = (json.loads(line) for line in built.stdout.splitlines() if line.startswith("{"))
    executable = Path(next(m["executable"] for m in messages if m.get("executable")))
    copy = work / f"cli-{'-'.join(features) or 'plain'}" / executable.name
    copy.parent.mkdir(parents=True, exist_ok=True)
    partial = copy.with_name(f"{copy.name}.{os.getpid()}")
    shutil.copy2(executable, partial)
    partial.replace(copy)
    return str(copy)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--world", type=Path, default=REPO / "worlds" / "mc-tick-oracle")
    parser.add_argument("--mc-version", default="latest", help="a release from 26.1 on, or 'latest' (default)")
    parser.add_argument("--server-jar", type=Path, help="use this bundler jar instead of downloading")
    parser.add_argument("--work", type=Path, help="downloads, saves and captures (default: <target>/oracle-world)")
    parser.add_argument(
        "--engine", action="append", choices=["interpreted", "compiled", "jit"],
        help="mc-tick engine; repeat for several (default: interpreted)",
    )  # fmt: skip
    parser.add_argument("--upgrade", action="store_true", help="also upgrade a copy on disk and re-check its books")
    parser.add_argument("--datapack", action="store_true", help="also drive vanilla by the datapack and compare")
    parser.add_argument(
        "--accept", action="store_true",
        help="make this run the standard: rewrite the world's vanilla recording, known divergences and dashboard",
    )  # fmt: skip
    args = parser.parse_args()

    # The ledger and the dashboard cover every engine.
    engines = args.engine or (["interpreted", "compiled", "jit"] if args.accept else ["interpreted"])
    if args.accept and "jit" not in engines:
        parser.error("--accept needs every engine; leave out --engine")
    target = Path(os.environ.get("CARGO_TARGET_DIR") or REPO / "target")
    work = (args.work or target / "oracle-world").resolve()
    world = args.world.resolve()
    cli = build_cli(engines, work)

    def oracle(*arguments):
        status = subprocess.run([cli, *map(str, arguments)], cwd=REPO).returncode
        if status > 1:
            die(f"`oracle-world {arguments[0]}` could not run")
        return status == 0

    vanilla = Vanilla(args.mc_version, work, args.server_jar)
    runs = work / vanilla.version / "runs"

    def record(captures, *export):
        """Export a copy of the world and play it; returns what the game says it is."""
        universe = runs / f"save-{captures.name}"
        save = copy_save(world, universe)
        plan = universe / "plan.json"
        oracle("export", save, "--plan", plan, *export)
        drive = ["--via-datapack"] if export else []
        return vanilla.run(universe, "--plan", plan, "--out", fresh(captures), *drive)

    def upgrade():
        universe = runs / "save-upgraded"
        save = copy_save(world, universe)
        vanilla.run(universe, "--upgrade-only")
        return save

    truth = runs / "vanilla"
    by_datapack = runs / "vanilla-datapack"
    print(f"running Minecraft {vanilla.version}", flush=True)
    # Each pass has its own copy of the save, so they need not wait in line.
    with ThreadPoolExecutor() as pool:
        clicked = pool.submit(record, truth)
        commanded = pool.submit(record, by_datapack, "--datapack") if args.datapack else None
        upgraded = pool.submit(upgrade) if args.upgrade else None
        name, data_version = clicked.result()
        if commanded:
            commanded.result()
        upgraded = upgraded and upgraded.result()

    def heading(text):
        print(f"\n== {text}", flush=True)

    heading(f"do the books describe vanilla {name}?")
    good = oracle("verify", truth, world)
    if args.accept:
        if not good:
            die("vanilla contradicts the books; fix the plots before accepting anything")
        heading("accepting what vanilla and mc-tick do now")
        good &= oracle("accept", world, "--vanilla", truth, "--version", f"{name}={data_version}")
        good &= oracle("dashboard", world)
    elif (world / "vanilla.json.gz").exists():
        heading(f"has Minecraft changed by {name}?")
        good &= oracle("drift", truth, world)
    for engine in engines:
        captures = fresh(runs / f"mc-tick-{engine}")
        heading(f"mc-tick, {engine}")
        good &= oracle("run", world, "--engine", engine, "--captures", captures, "--version", f"{name}={data_version}")
        # The compiled engines answer to the interpreter, which `run` checks.
        if engine == "interpreted":
            heading(f"vanilla {name} against mc-tick")
            good &= oracle("compare", truth, captures, "--world", world, "--json", runs / "diff.json")
    if args.datapack:
        # Commands cannot click, so a few plots differ (see the README). The
        # known list is about mc-tick and excuses nothing here.
        heading("clicks against the datapack, both in vanilla")
        oracle("compare", truth, by_datapack, "--world", runs)
    if upgraded:
        heading(f"the save, upgraded on disk to {name}")
        good &= oracle("upgrade-check", upgraded, "--original", world)

    print(f"\ncaptures, logs and diffs: {runs}")
    sys.exit(0 if good else 1)


if __name__ == "__main__":
    main()
