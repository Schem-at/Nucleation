import os
import re
import unittest

from rvkit import asm, platform
from rvkit.emu import decode

HERE = os.path.dirname(os.path.abspath(__file__))
PROGRAMS = os.path.join(HERE, "..", "programs")


def llvm_vectors():
    with open(os.path.join(HERE, "llvm_vectors.txt"), encoding="utf-8") as f:
        for line in f:
            if not line.startswith("#"):
                word, text = line.strip().split(": ")
                yield int(word, 16), text


def one(text):
    words = asm.assemble(text).text_words()
    assert len(words) == 1, words
    return words[0]


class Encoding(unittest.TestCase):
    def test_every_instruction_matches_llvm(self):
        seen = set()
        for word, text in llvm_vectors():
            op = text.split()[0]
            seen.add(op)
            if op in asm.BRANCHES or op == "jal":  # LLVM's bare number is an offset, ours an address
                text = re.sub(r"(-?\d+)$", r". + \1", text)
            self.assertEqual(one(text), word, text)
        self.assertEqual(seen, asm.MNEMONICS)

    def test_decoder_inverts_llvm_encoding(self):
        for word, text in llvm_vectors():
            op, *numbers = re.findall(r"[a-z]+|-?\d+", re.sub(r"\bx(\d)", r"\1", text))
            name, rd, rs1, rs2, imm = decode(word)
            self.assertEqual(name, op)
            n = [int(v) for v in numbers]
            if op in asm.R_OPS:
                self.assertEqual((rd, rs1, rs2), tuple(n))
            elif op in asm.I_OPS or op in asm.SHIFTS:
                self.assertEqual((rd, rs1, imm), tuple(n))
            elif op in asm.LOADS or op == "jalr":
                self.assertEqual((rd, imm, rs1), tuple(n))
            elif op in asm.STORES:
                self.assertEqual((rs2, imm, rs1), tuple(n))
            elif op in asm.BRANCHES:
                self.assertEqual((rs1, rs2, imm), tuple(n))
            elif op == "jal":
                self.assertEqual((rd, imm), tuple(n))
            elif op in ("lui", "auipc"):
                self.assertEqual((rd, imm >> 12), tuple(n))

    def test_pseudo_instructions(self):
        for pseudo, real in {
            "nop": "addi x0, x0, 0", "mv a0, a1": "addi x10, x11, 0", "not a0, a1": "xori x10, x11, -1",
            "neg a0, a1": "sub x10, x0, x11", "seqz a0, a1": "sltiu x10, x11, 1",
            "snez a0, a1": "sltu x10, x0, x11", "sltz a0, a1": "slt x10, x11, x0",
            "sgtz a0, a1": "slt x10, x0, x11", "beqz a0, .+8": "beq x10, x0, .+8",
            "bnez a0, .+8": "bne x10, x0, .+8", "blez a0, .+8": "bge x0, x10, .+8",
            "bgez a0, .+8": "bge x10, x0, .+8", "bltz a0, .+8": "blt x10, x0, .+8",
            "bgtz a0, .+8": "blt x0, x10, .+8", "bgt a0, a1, .+8": "blt x11, x10, .+8",
            "ble a0, a1, .+8": "bge x11, x10, .+8", "bgtu a0, a1, .+8": "bltu x11, x10, .+8",
            "bleu a0, a1, .+8": "bgeu x11, x10, .+8", "j .+8": "jal x0, .+8", "jal .+8": "jal x1, .+8",
            "call .+8": "jal x1, .+8", "jr a0": "jalr x0, 0(x10)", "jalr a0": "jalr x1, 0(x10)",
            "ret": "jalr x0, 0(x1)", "li a0, -2048": "addi x10, x0, -2048", "li a0, 0x5000": "lui x10, 5",
            "li a0, 0xFFFFFFFF": "addi x10, x0, -1", "lw a0, (sp)": "lw x10, 0(x2)",
        }.items():  # fmt: skip
            self.assertEqual(one(pseudo), one(real), pseudo)


class Language(unittest.TestCase):
    def test_li_and_la_reach_every_value(self):
        for v in (0, 1, 2047, 2048, 0x7FF, 0x800, 0xFFF, 0x1800, 0x7FFFFFFF, 0x7FFFF800, 0x80000000, 0xFFFFF800):
            for text in (f"li a0, {v}", f"la a0, {v}"):
                reg = 0
                for w in asm.assemble(text).text_words():
                    op, _, _, _, imm = decode(w)
                    reg = (imm if op == "lui" else reg + imm) & 0xFFFFFFFF
                self.assertEqual(reg, v, text)

    def test_directives_macros_and_expressions(self):
        p = asm.assemble(
            """
            .equ N, 3
            .macro TWICE reg, by
            addi \\reg, \\reg, \\by
            addi \\reg, \\reg, \\by
            .endm
start:      TWICE a0, (N + 1) * 2   # nested parentheses survive
1:          bnez a0, 1b
            beqz a0, 1f
1:          la a1, table + 4
            .data
            .byte 1, -1
            .align 2
table:      .word start, 1b, ~0, 1 << 4 | N, 'A', %hi(0x12345FFF), %lo(0xFFF)
            .half -2, 0xFFFF
            .rept N - 1
            .byte 7
            .endr
            .asciz "a,#\\n"
            """
        )
        self.assertEqual(p.text_words()[:2], [one("addi a0, a0, 8")] * 2)
        self.assertEqual(p.text_words()[2:4], [one("bnez a0, ."), one("beqz a0, . + 4")])
        self.assertEqual(p.data[:4], b"\x01\xff\0\0")
        self.assertEqual(asm.words(p.data[4:32]), [0, 16, 0xFFFFFFFF, 19, 65, 0x12346, 0xFFFFFFFF])
        self.assertEqual(p.data[32:], b"\xfe\xff\xff\xff\x07\x07a,#\n\0")

    def test_mistakes_are_reported_with_their_line(self):
        for text, message in {
            "addi a0, a0, 2048": "does not fit", "slli a0, a0, 32": "not in 0..31", "lui a0, 0x100000": "not in",
            "beq a0, a1, . + 4096": "does not fit", "jal ra, . + 3": "odd", "mul a0, a1, a2": "unknown instruction",
            "add a0, a1": "takes 3 operands", "add a0, a1, q9": "unknown register", "j nowhere": "undefined symbol",
            "li a0, later": "li needs a constant", "x: \n x:": "already defined", "a0: nop": "register name",
            ".data\n nop": "outside .text", ".word 1 +": "incomplete", ".bogus": "unknown directive",
            ".macro M a\n.endm\nM": "takes 1 arguments", "beqz a0, 1b": "no local label",
            ".data\n.byte 256": "does not fit", ".data\n.byte 1\n.word 1": "misaligned", ".macro M": "without .endm",
            "lw a0, 4": "offset(register)", '.include "missing.inc"': "No such file",
        }.items():  # fmt: skip
            with self.assertRaises(asm.AsmError, msg=text) as e:
                asm.assemble(text)
            self.assertIn(message, str(e.exception), text)
            self.assertRegex(str(e.exception), r"^\S+:\d+: |missing\.inc", text)


class Contract(unittest.TestCase):
    def test_platform_inc_agrees_with_platform_py(self):
        with open(os.path.join(PROGRAMS, "platform.inc"), encoding="utf-8") as f:
            names = re.findall(r"\.equ\s+(\w+)", f.read())
        p = asm.assemble('.include "platform.inc"', PROGRAMS)
        self.assertEqual(p.symbols["STACK_TOP"], platform.DMEM_BASE + platform.DMEM_SIZE)
        for name in set(names) - {"STACK_TOP"}:
            self.assertEqual(p.symbols[name], getattr(platform, name), name)

    def test_platform_py_agrees_with_the_specification(self):
        with open(os.path.join(PROGRAMS, "..", "..", "SPEC.md"), encoding="utf-8") as f:
            spec = f.read()
        if "`FB_CMD`" not in spec:
            self.skipTest("SPEC.md does not describe the registers of rvkit/platform.py yet")
        registers = re.findall(r"^\| `0x4000_00(\w\w)` \| `0x(\w\w)` \| `(\w+)`", spec, re.M)
        self.assertEqual(len(registers), 19)
        for address, offset, name in registers:
            self.assertEqual((int(address, 16), int(offset, 16)), (getattr(platform, name),) * 2, name)
        regions = re.findall(r"^\| `0x(\w+)` \| `0x(\w+)` \| 16 KiB .*\*\*(\w+)\*\*", spec, re.M)
        self.assertEqual([name for _, _, name in regions], ["IMEM", "DMEM"])
        for first, last, name in regions:
            base = getattr(platform, f"{name}_BASE")
            self.assertEqual((int(first, 16), int(last, 16)), (base, base + getattr(platform, f"{name}_SIZE") - 1))


if __name__ == "__main__":
    unittest.main()
