#!/usr/bin/env python3
"""Fix two memory defects in Diplomat's generated PHP.

1. Argument buffers are allocated with `FFI::new(type, false)`, which hands
   ownership to the caller, and nothing ever frees them: every string or array
   argument leaked until `memory_limit` killed the process. Letting PHP own them
   is enough. The buffer lives in a local until the method returns, and the
   bridge never keeps a borrowed argument past the call.
2. `&mut [T]` arguments (`copyInto`, `copyPositions`, ...) were copied into
   native memory and never back, so callers got a count and an untouched array.
   Take `$out` by reference and copy the result into it.
"""

import re
from pathlib import Path


ROOT = Path("bindings/php")

UNOWNED = re.compile(r'(->new\("\w+\[" \. \$__n\d+ \. "\]"), false\)')
OUT_METHOD = re.compile(
    r"^    public function \w+\([^\n]*\barray \$out\) \{\n.*?^    \}\n", re.M | re.S
)


def copy_back(match: re.Match) -> str:
    method = match.group(0)
    buffer = re.search(r"foreach \(\$out as \$__i(\d+) =>", method)
    call = re.search(r"^        \$(?:ret|result) = Lib::ffi\(\)->[^\n]*;\n", method, re.M)
    if not buffer or not call:
        raise SystemExit(f"output-array binding changed shape:\n{method}")
    n = buffer.group(1)
    back = (
        f"        foreach (array_keys($out) as $__i{n}) "
        f"{{ $out[$__i{n}] = $__arr{n}[$__i{n}]; }}\n"
    )
    method = method[: call.end()] + back + method[call.end() :]
    return method.replace("array $out)", "array &$out)", 1)


def main() -> None:
    owned = outputs = 0
    for path in sorted(ROOT.glob("*.php")):
        original = path.read_text()
        source, count = UNOWNED.subn(r"\1)", original)
        owned += count
        source, count = OUT_METHOD.subn(copy_back, source)
        outputs += count
        if source != original:
            path.write_text(source)
    if not owned or not outputs:
        raise SystemExit(
            f"expected to patch PHP buffers, found {owned} allocations and {outputs} output arrays"
        )


if __name__ == "__main__":
    main()
