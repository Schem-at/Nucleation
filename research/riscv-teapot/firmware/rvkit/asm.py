"""A small two-pass RV32I assembler.

Accepts the GNU-style subset the firmware needs: all RV32I instructions, the
usual pseudo-instructions, `.text`/`.data`, `.word/.half/.byte/.ascii/.asciz`,
`.space/.zero/.align/.balign`, `.equ/.set`, `.macro/.endm`, `.rept/.endr`,
`.include`, numeric local labels, and `%hi()/%lo()`.

Anything it does not understand is an error with a file and line number; it
never guesses.
"""

import os
import re
from dataclasses import dataclass, field

from . import platform as hw


class AsmError(Exception):
    pass


ABI = (
    "zero ra sp gp tp t0 t1 t2 s0 s1 a0 a1 a2 a3 a4 a5 a6 a7 "
    "s2 s3 s4 s5 s6 s7 s8 s9 s10 s11 t3 t4 t5 t6"
).split()
REGS = {name: i for i, name in enumerate(ABI)}
REGS.update({f"x{i}": i for i in range(32)})
REGS["fp"] = 8

R_OPS = {
    "add": (0, 0x00), "sub": (0, 0x20), "sll": (1, 0x00), "slt": (2, 0x00),
    "sltu": (3, 0x00), "xor": (4, 0x00), "srl": (5, 0x00), "sra": (5, 0x20),
    "or": (6, 0x00), "and": (7, 0x00),
}  # fmt: skip
I_OPS = {"addi": 0, "slti": 2, "sltiu": 3, "xori": 4, "ori": 6, "andi": 7}
SHIFTS = {"slli": (1, 0x00), "srli": (5, 0x00), "srai": (5, 0x20)}
LOADS = {"lb": 0, "lh": 1, "lw": 2, "lbu": 4, "lhu": 5}
STORES = {"sb": 0, "sh": 1, "sw": 2}
BRANCHES = {"beq": 0, "bne": 1, "blt": 4, "bge": 5, "bltu": 6, "bgeu": 7}
MNEMONICS = frozenset(
    [*R_OPS, *I_OPS, *SHIFTS, *LOADS, *STORES, *BRANCHES]
    + ["lui", "auipc", "jal", "jalr", "fence", "ecall", "ebreak"]
)

# Pseudo-instructions that rewrite to exactly one real instruction.
SIMPLE_PSEUDO = {
    ("nop", 0): "addi x0, x0, 0",
    ("mv", 2): "addi {0}, {1}, 0",
    ("not", 2): "xori {0}, {1}, -1",
    ("neg", 2): "sub {0}, x0, {1}",
    ("seqz", 2): "sltiu {0}, {1}, 1",
    ("snez", 2): "sltu {0}, x0, {1}",
    ("sltz", 2): "slt {0}, {1}, x0",
    ("sgtz", 2): "slt {0}, x0, {1}",
    ("beqz", 2): "beq {0}, x0, {1}",
    ("bnez", 2): "bne {0}, x0, {1}",
    ("blez", 2): "bge x0, {0}, {1}",
    ("bgez", 2): "bge {0}, x0, {1}",
    ("bltz", 2): "blt {0}, x0, {1}",
    ("bgtz", 2): "blt x0, {0}, {1}",
    ("bgt", 3): "blt {1}, {0}, {2}",
    ("ble", 3): "bge {1}, {0}, {2}",
    ("bgtu", 3): "bltu {1}, {0}, {2}",
    ("bleu", 3): "bgeu {1}, {0}, {2}",
    ("j", 1): "jal x0, {0}",
    ("tail", 1): "jal x0, {0}",
    ("jal", 1): "jal x1, {0}",
    ("call", 1): "jal x1, {0}",
    ("jr", 1): "jalr x0, 0({0})",
    ("jalr", 1): "jalr x1, 0({0})",
    ("jalr", 3): "jalr {0}, {2}({1})",
    ("ret", 0): "jalr x0, 0(x1)",
}


@dataclass
class Program:
    """An assembled image. `text`/`data` load at `text_base`/`data_base`."""

    text: bytes
    data: bytes
    text_base: int
    data_base: int
    symbols: dict
    listing: list = field(default_factory=list)  # (address, word, source text)

    def text_words(self):
        return words(self.text)

    def data_words(self):
        return words(self.data)


def words(blob):
    blob = bytes(blob) + b"\0" * (-len(blob) % 4)
    return [int.from_bytes(blob[i : i + 4], "little") for i in range(0, len(blob), 4)]


@dataclass
class Item:
    where: str
    section: str
    addr: int
    size: int
    kind: str  # "insn", "li", "la", "data"
    op: str = ""
    args: tuple = ()
    source: str = ""


# --- expressions ----------------------------------------------------------

TOKEN = re.compile(
    r"\s*(?:(0[xX][0-9a-fA-F_]+|0[bB][01_]+|\d+[fb](?![\w])|\d[\d_]*)"
    r"|('(?:\\.|[^'\\])')|(%hi|%lo|[A-Za-z_.$][\w.$]*)|(<<|>>|[-+*/%&|^~()]))"
)
PRECEDENCE = [["|"], ["^"], ["&"], ["<<", ">>"], ["+", "-"], ["*", "/", "%"]]
ESCAPES = {"n": 10, "t": 9, "0": 0, "\\": 92, "'": 39, '"': 34, "r": 13}


class Undefined(AsmError):
    pass


def evaluate(text, lookup):
    tokens, pos = [], 0
    text = text.strip()
    while pos < len(text):
        m = TOKEN.match(text, pos)
        if not m:
            raise AsmError(f"cannot parse expression {text!r}")
        tokens.append(m.group().strip())
        pos = m.end()
    if not tokens:
        raise AsmError("missing expression")
    tokens.append(None)
    at = 0

    def take():
        nonlocal at
        at += 1
        return tokens[at - 1]

    def expect(tok):
        if take() != tok:
            raise AsmError(f"expected {tok!r} in expression {text!r}")

    def atom():
        tok = take()
        if tok is None:
            raise AsmError(f"incomplete expression {text!r}")
        if tok == "(":
            v = level(0)
            expect(")")
            return v
        if tok == "-":
            return -atom()
        if tok == "+":
            return atom()
        if tok == "~":
            return ~atom()
        if tok in ("%hi", "%lo"):
            expect("(")
            v = level(0) & 0xFFFFFFFF
            expect(")")
            return hi20(v) if tok == "%hi" else lo12(v)
        if tok[0] == "'":
            body = tok[1:-1]
            return ESCAPES[body[1]] if body[0] == "\\" else ord(body)
        if tok[0].isdigit():
            if tok[-1] in "fb" and tok[:-1].isdigit():
                return lookup(tok)
            return int(tok.replace("_", ""), 0)
        if tok[0].isalpha() or tok[0] in "_.$":
            return lookup(tok)
        raise AsmError(f"unexpected {tok!r} in expression {text!r}")

    def level(n):
        if n == len(PRECEDENCE):
            return atom()
        v = level(n + 1)
        while tokens[at] in PRECEDENCE[n]:
            op, rhs = take(), level(n + 1)
            if op in "/%" and rhs == 0:
                raise AsmError("division by zero")
            v = {
                "|": lambda: v | rhs, "^": lambda: v ^ rhs, "&": lambda: v & rhs,
                "<<": lambda: v << rhs, ">>": lambda: v >> rhs,
                "+": lambda: v + rhs, "-": lambda: v - rhs, "*": lambda: v * rhs,
                "/": lambda: v // rhs, "%": lambda: v % rhs,
            }[op]()  # fmt: skip
        return v

    result = level(0)
    if tokens[at] is not None:
        raise AsmError(f"unexpected {tokens[at]!r} in expression {text!r}")
    return result


def hi20(v):
    return ((v + 0x800) >> 12) & 0xFFFFF


def lo12(v):
    v &= 0xFFF
    return v - 0x1000 if v & 0x800 else v


# --- encoding -------------------------------------------------------------


def encode(op, a):
    """Encode one instruction. Branch and jump targets are byte offsets."""
    if op in R_OPS:
        f3, f7 = R_OPS[op]
        rd, rs1, rs2 = a
        return f7 << 25 | rs2 << 20 | rs1 << 15 | f3 << 12 | rd << 7 | 0x33
    if op in I_OPS:
        rd, rs1, imm = a
        return signed(imm, 12) << 20 | rs1 << 15 | I_OPS[op] << 12 | rd << 7 | 0x13
    if op in SHIFTS:
        f3, f7 = SHIFTS[op]
        rd, rs1, imm = a
        if not 0 <= imm < 32:
            raise AsmError(f"shift amount {imm} is not in 0..31")
        return f7 << 25 | imm << 20 | rs1 << 15 | f3 << 12 | rd << 7 | 0x13
    if op in LOADS:
        rd, imm, rs1 = a
        return signed(imm, 12) << 20 | rs1 << 15 | LOADS[op] << 12 | rd << 7 | 0x03
    if op in STORES:
        rs2, imm, rs1 = a
        i = signed(imm, 12)
        return (i >> 5) << 25 | rs2 << 20 | rs1 << 15 | STORES[op] << 12 | (i & 31) << 7 | 0x23
    if op in BRANCHES:
        rs1, rs2, off = a
        i = signed(off, 13, even=True)
        return (
            (i >> 12 & 1) << 31 | (i >> 5 & 63) << 25 | rs2 << 20 | rs1 << 15
            | BRANCHES[op] << 12 | (i >> 1 & 15) << 8 | (i >> 11 & 1) << 7 | 0x63
        )  # fmt: skip
    if op in ("lui", "auipc"):
        rd, imm = a
        if not 0 <= imm <= 0xFFFFF:
            raise AsmError(f"upper immediate {imm:#x} is not in 0..0xfffff")
        return imm << 12 | rd << 7 | (0x37 if op == "lui" else 0x17)
    if op == "jal":
        rd, off = a
        i = signed(off, 21, even=True)
        return (
            (i >> 20 & 1) << 31 | (i >> 1 & 0x3FF) << 21 | (i >> 11 & 1) << 20
            | (i >> 12 & 0xFF) << 12 | rd << 7 | 0x6F
        )  # fmt: skip
    if op == "jalr":
        rd, imm, rs1 = a
        return signed(imm, 12) << 20 | rs1 << 15 | rd << 7 | 0x67
    return {"fence": 0x0FF0000F, "ecall": 0x00000073, "ebreak": 0x00100073}[op]


def signed(v, bits, even=False):
    if not -(1 << bits - 1) <= v < 1 << bits - 1:
        raise AsmError(f"value {v} does not fit in a signed {bits}-bit field")
    if even and v & 1:
        raise AsmError(f"offset {v} is odd")
    return v & (1 << bits) - 1


# --- source handling ------------------------------------------------------


def strip_comment(line):
    quote, i = None, 0
    while i < len(line):
        c = line[i]
        if quote:
            if c == "\\":
                i += 1
            elif c == quote:
                quote = None
        elif c == '"' or (c == "'" and re.match(r"'(\\.|[^'\\])'", line[i:])):
            quote = c
        elif c == "#" or line.startswith("//", i):
            return line[:i]
        i += 1
    return line


def split_args(text):
    """Split on commas that are outside parentheses and quotes."""
    out, depth, cur, quoted = [], 0, "", False
    for i, c in enumerate(text):
        if c == '"' and (i == 0 or text[i - 1] != "\\"):
            quoted = not quoted
        if not quoted:
            depth += (c == "(") - (c == ")")
            if c == "," and depth == 0:
                out.append(cur.strip())
                cur = ""
                continue
        cur += c
    if cur.strip() or out:
        out.append(cur.strip())
    return out


class Assembler:
    def __init__(self, text_base=hw.IMEM_BASE, data_base=hw.DMEM_BASE):
        self.base = {"text": text_base, "data": data_base}
        self.pc = dict(self.base)
        self.section = "text"
        self.symbols = {}
        self.local = {}  # number -> [(address, index of the next item)]
        self.macros = {}
        self.items = []
        self.expansions = 0

    # Pass 0: files, macros and repetition become a flat stream of statements.

    def read(self, path, stack=()):
        path = os.path.abspath(path)
        if path in stack:
            raise AsmError(f"{path}: recursive .include")
        try:
            with open(path, encoding="utf-8") as f:
                text = f.read()
        except OSError as e:
            raise AsmError(f"{path}: {e.strerror}") from None
        name = os.path.basename(path)
        lines = [(f"{name}:{n}", s) for n, s in enumerate(text.splitlines(), 1)]
        self.run(lines, os.path.dirname(path), (*stack, path))

    def run(self, lines, folder=".", stack=(), depth=0):
        if depth > 40:
            raise AsmError(f"{lines[0][0] if lines else '?'}: macro expansion is too deep")
        i = 0
        while i < len(lines):
            where, raw = lines[i]
            i += 1
            text = strip_comment(raw).strip()
            while True:
                m = re.match(r"([A-Za-z_.$][\w.$]*|\d+):\s*", text)
                if not m:
                    break
                self.at(where, self.define_label, m.group(1))
                text = text[m.end() :]
            if not text:
                continue
            op, rest = (text.split(None, 1) + [""])[:2]
            if op in (".macro", ".rept"):
                end = {".macro": ".endm", ".rept": ".endr"}[op]
                body, level = [], 1
                while True:
                    if i == len(lines):
                        raise AsmError(f"{where}: {op} without {end}")
                    word = strip_comment(lines[i][1]).split()[:1]
                    level += (word == [op]) - (word == [end])
                    i += 1
                    if level == 0:
                        break
                    body.append(lines[i - 1])
                if op == ".macro":
                    head = rest.replace(",", " ").split()
                    if not head:
                        raise AsmError(f"{where}: .macro needs a name")
                    self.macros[head[0]] = (head[1:], body)
                else:
                    count = self.at(where, self.value, rest)
                    for _ in range(count):
                        self.run(body, folder, stack, depth + 1)
            elif op == ".include":
                self.at(where, self.read, os.path.join(folder, rest.strip('"')), stack)
            elif op in self.macros:
                self.run(self.expand(where, op, split_args(rest)), folder, stack, depth + 1)
            else:
                self.at(where, self.statement, where, op, rest, raw.strip())

    def at(self, where, fn, *args):
        try:
            return fn(*args)
        except AsmError as e:
            if re.match(r"\S+:\d+: ", str(e)):
                raise
            raise AsmError(f"{where}: {e}") from None

    def expand(self, where, name, args):
        params, body = self.macros[name]
        if len(args) != len(params):
            raise AsmError(f"{where}: {name} takes {len(params)} arguments, got {len(args)}")
        self.expansions += 1
        table = {**dict(zip(params, args)), "@": str(self.expansions)}

        def sub(m):
            if m.group(1) not in table:
                raise AsmError(f"{where}: unknown macro parameter \\{m.group(1)}")
            return table[m.group(1)]

        return [(w, re.sub(r"\\(@|[A-Za-z_]\w*)", sub, strip_comment(s))) for w, s in body]

    # Pass 1: assign addresses.

    def define_label(self, name):
        here = self.pc[self.section]
        if name.isdigit():
            self.local.setdefault(name, []).append((here, len(self.items)))
            return
        self.define(name, here)

    def define(self, name, value):
        if name in self.symbols:
            raise AsmError(f"{name!r} is already defined")
        if name in REGS:
            raise AsmError(f"{name!r} is a register name")
        self.symbols[name] = value

    def lookup(self, name):
        if name == ".":
            return self.pc[self.section]
        if name not in self.symbols:
            raise Undefined(f"undefined symbol {name!r}")
        return self.symbols[name]

    def value(self, text):
        return evaluate(text, self.lookup)

    def emit(self, where, size, kind, op="", args=(), source=""):
        here = self.pc[self.section]
        self.items.append(Item(where, self.section, here, size, kind, op, tuple(args), source))
        self.pc[self.section] = here + size

    def statement(self, where, op, rest, source):
        args = split_args(rest)
        if op.startswith("."):
            return self.directive(where, op, rest, args, source)
        if self.section != "text":
            raise AsmError(f"instruction {op!r} outside .text")
        if op == "li":
            self.need(op, args, 2)
            try:
                v = self.value(args[1])
            except Undefined:
                raise AsmError(f"li needs a constant already defined; use la for {args[1]!r}") from None
            if not -(1 << 31) <= v < 1 << 32:
                raise AsmError(f"li constant {v} does not fit in 32 bits")
            v = (v + (1 << 31)) % (1 << 32) - (1 << 31)
            short = -2048 <= v < 2048
            size = 4 if short or v & 0xFFF == 0 else 8
            return self.emit(where, size, "li", op, (args[0], v), source)
        if op == "la":
            self.need(op, args, 2)
            return self.emit(where, 8, "la", op, args, source)
        simple = SIMPLE_PSEUDO.get((op, len(args)))
        if simple:
            op, _, rest = simple.format(*args).partition(" ")
            args = split_args(rest)
        if op not in MNEMONICS:
            raise AsmError(f"unknown instruction {op!r} with {len(args)} operands")
        self.emit(where, 4, "insn", op, args, source)

    @staticmethod
    def need(op, args, n):
        if len(args) != n:
            raise AsmError(f"{op} takes {n} operands, got {len(args)}")

    def directive(self, where, op, rest, args, source):
        width = {".word": 4, ".half": 2, ".byte": 1}.get(op)
        if op in (".text", ".data"):
            self.section = op[1:]
        elif op in (".globl", ".global"):
            pass
        elif op in (".equ", ".set"):
            self.need(op, args, 2)
            self.define(args[0], self.value(args[1]))
        elif width:
            if not args:
                raise AsmError(f"{op} needs a value")
            if self.pc[self.section] % width:
                raise AsmError(f"{op} at misaligned address {self.pc[self.section]:#x}")
            self.emit(where, width * len(args), "data", op, args, source)
        elif op in (".space", ".zero"):
            self.need(op, args, 1)
            n = self.value(args[0])
            if n < 0:
                raise AsmError(f"{op} size is negative")
            self.emit(where, n, "data", ".space", (), source)
        elif op in (".align", ".balign"):
            self.need(op, args, 1)
            n = self.value(args[0])
            n = 1 << n if op == ".align" else n
            if n < 1 or n & n - 1:
                raise AsmError(f"alignment {n} is not a power of two")
            pad = -self.pc[self.section] % n
            if self.section == "text" and pad % 4 == 0:
                for _ in range(pad // 4):
                    self.emit(where, 4, "insn", "addi", ("x0", "x0", "0"), source)
            else:
                self.emit(where, pad, "data", ".space", (), source)
        elif op in (".ascii", ".asciz"):
            m = re.fullmatch(r'"((?:\\.|[^"\\])*)"', rest)
            if not m:
                raise AsmError(f"{op} needs one quoted string")
            raw = re.sub(r"\\(.)", lambda e: chr(ESCAPES.get(e.group(1), ord(e.group(1)))), m.group(1))
            blob = raw.encode("latin-1") + (b"\0" if op == ".asciz" else b"")
            self.emit(where, len(blob), "data", ".ascii", (blob,), source)
        else:
            raise AsmError(f"unknown directive {op!r}")

    # Pass 2: encode.

    def finish(self):
        image = {k: bytearray(self.pc[k] - self.base[k]) for k in self.base}
        listing = []
        for index, item in enumerate(self.items):
            blob = self.at(item.where, self.encode_item, index, item)
            if len(blob) != item.size:
                raise AsmError(f"{item.where}: internal error: size changed between passes")
            start = item.addr - self.base[item.section]
            image[item.section][start : start + item.size] = blob
            if item.kind != "data":
                for k, w in enumerate(words(blob)):
                    listing.append((item.addr + 4 * k, w, item.source if k == 0 else ""))
        return Program(
            bytes(image["text"]), bytes(image["data"]), self.base["text"], self.base["data"],
            dict(self.symbols), listing,
        )  # fmt: skip

    def encode_item(self, index, item):
        def lookup(name):
            if name == ".":
                return item.addr
            if name[0].isdigit():
                return self.find_local(name, index)
            return Assembler.lookup(self, name)

        def value(text):
            return evaluate(text, lookup)

        a = item.args
        if item.kind == "data":
            if item.op == ".space":
                return bytes(item.size)
            if item.op == ".ascii":
                return a[0]
            width = item.size // len(a)
            out = b""
            for text in a:
                v = value(text)
                if not -(1 << 8 * width - 1) <= v < 1 << 8 * width:
                    raise AsmError(f"value {v} does not fit in {item.op}")
                out += (v & (1 << 8 * width) - 1).to_bytes(width, "little")
            return out
        if item.kind in ("li", "la"):
            rd = register(a[0])
            v = (a[1] if item.kind == "li" else value(a[1])) & 0xFFFFFFFF
            low = lo12(v)
            if item.kind == "li" and item.size == 4:
                code = [encode("lui", (rd, v >> 12))] if v & 0xFFF == 0 and v else [encode("addi", (rd, 0, low))]
            else:
                code = [encode("lui", (rd, hi20(v))), encode("addi", (rd, rd, low))]
            return b"".join(w.to_bytes(4, "little") for w in code)
        return encode(item.op, self.operands(item, a, value)).to_bytes(4, "little")

    def find_local(self, name, index):
        number, forward = name[:-1], name[-1] == "f"
        found = None
        for addr, position in self.local.get(number, []):
            if forward and position > index:
                return addr
            if not forward and position <= index:
                found = addr
        if found is None:
            raise AsmError(f"no local label {name!r}")
        return found

    def operands(self, item, a, value):
        op = item.op
        if op in ("fence", "ecall", "ebreak"):
            self.need(op, a, 0)
            return ()
        if op in LOADS or op in STORES or op == "jalr":
            self.need(op, a, 2)
            m = re.fullmatch(r"(.*)\(\s*([\w]+)\s*\)", a[1])
            if not m:
                raise AsmError(f"{op} needs an offset(register) operand, got {a[1]!r}")
            return register(a[0]), value(m.group(1)) if m.group(1).strip() else 0, register(m.group(2))
        if op in ("lui", "auipc"):
            self.need(op, a, 2)
            return register(a[0]), value(a[1])
        if op == "jal":
            self.need(op, a, 2)
            return register(a[0]), value(a[1]) - item.addr
        self.need(op, a, 3)
        if op in BRANCHES:
            return register(a[0]), register(a[1]), value(a[2]) - item.addr
        if op in R_OPS:
            return tuple(register(r) for r in a)
        return register(a[0]), register(a[1]), value(a[2])


def register(name):
    if name not in REGS:
        raise AsmError(f"unknown register {name!r}")
    return REGS[name]


def assemble_file(path, **kw):
    a = Assembler(**kw)
    a.read(path)
    return a.finish()


def assemble(text, folder=".", **kw):
    a = Assembler(**kw)
    a.run([(f"<source>:{n}", s) for n, s in enumerate(text.splitlines(), 1)], folder)
    return a.finish()
