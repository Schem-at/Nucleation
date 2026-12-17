//! Square 32- and 64-pixel frames computed by the same byte processor.
//! Each store to 0xff completes a 16-byte display page. Every pixel is
//! computed independently, including the lower half.
use std::fmt::Write;

#[derive(Debug, Clone, Copy)]
struct View {
    size: usize,
    left: i32,
    top: i32,
    step: i32,
    limit: i32,
}

fn frame(size: usize) -> View {
    // Both images cover approximately the same region of the signed
    // 1/64 lattice. The finer grid also samples points near the boundary
    // where fixed and floating point give different classifications.
    let (left, top, step) = match size {
        32 => (-125, 93, 6),
        64 => (-126, 95, 3),
        _ => panic!("supported frame widths are 32 and 64"),
    };
    View {
        size,
        left,
        top,
        step,
        limit: 9,
    }
}

// A signed byte has six fractional bits. A 16-bit product needs a
// six-bit right shift for x² - y² and a five-bit shift for 2xy.
// Add (coordinate + 128) and half a unit before the shift. Values outside
// the byte range after biasing escape. Flipping bit 7 removes the bias.
fn narrow(code: &mut String, name: &str, lo: u8, hi: u8, coord: u8, result: u8, shift: u8) {
    writeln!(code, "MOV R{result}, R{coord}").unwrap();
    for _ in 0..shift {
        writeln!(code, "SHL R{result}").unwrap();
    }
    writeln!(code, "LDI R8, {}", 1 << (shift - 1)).unwrap();
    writeln!(
        code,
        "OR R{result}, R8
ADD R{lo}, R{result}
JNC {name}_high
ADD R{hi}, R7
{name}_high:
MOV R{result}, R{coord}"
    )
    .unwrap();
    for _ in 0..8 - shift {
        writeln!(code, "SHR R{result}").unwrap();
    }
    writeln!(code, "ADD R{hi}, R{result}").unwrap();
    for _ in 0..8 - shift {
        writeln!(code, "SHL R{hi}\nJC escaped").unwrap();
    }
    for _ in 0..shift {
        writeln!(code, "SHR R{lo}").unwrap();
    }
    writeln!(
        code,
        "MOV R{result}, R{hi}\nOR R{result}, R{lo}\nXOR R{result}, R14"
    )
    .unwrap();
}

/// Emit a single program. The host supplies loop bounds and the camera.
/// The processor performs every multiply, escape test and pixel store.
pub fn source(size: usize, mmio: bool) -> String {
    let kernel = if mmio {
        Kernel::Accelerated
    } else {
        Kernel::Software
    };
    program(frame(size), kernel)
}

/// Scan from the rightmost column to the left, visiting pixels top to
/// bottom. Use the signed multiplier and send bit 7 of each byte first.
/// Shifting one completed column into the left of the display puts every
/// pixel at the same coordinate as the row-oriented program.
pub fn columns(size: usize) -> String {
    program(frame(size), Kernel::Columns)
}

/// Replace only the multiply subroutine. The surrounding sign handling,
/// branches, calls and RAM accesses are identical to the software baseline.
pub fn swap_only(size: usize) -> String {
    program(frame(size), Kernel::SwapOnly)
}

#[derive(Clone, Copy)]
enum Kernel {
    Software,
    SwapOnly,
    Accelerated,
    Columns,
}

fn program(view: View, kernel: Kernel) -> String {
    let View {
        size,
        left,
        top,
        step,
        limit,
    } = view;
    assert!((-128..128).contains(&left));
    assert!((-128..128).contains(&(left + step * (size as i32 - 1))));
    assert!((-128..128).contains(&top));
    assert!((-128..128).contains(&(top - step * (size as i32 - 1))));
    assert!((1..=255).contains(&limit) && step > 0);
    match kernel {
        Kernel::Accelerated => accelerated(view, false),
        Kernel::Columns => accelerated(view, true),
        Kernel::Software => software(view, false),
        Kernel::SwapOnly => software(view, true),
    }
}

fn emit_line(code: &mut String, first: usize, bytes: usize) {
    for byte in first..first + bytes {
        writeln!(code, "CALL byte\nST R2, 0x{:x}", 0xf0 + byte).unwrap();
    }
}

fn software(view: View, swap: bool) -> String {
    let View {
        size,
        left,
        top,
        step,
        limit,
    } = view;
    let mut code = format!(
        "LDI R1, {}
LDI R7, 1
LDI R14, 128
page:
",
        top + 128
    );
    for first in (0..16).step_by(size / 8) {
        writeln!(code, "LDI R0, {}", left + 128).unwrap();
        emit_line(&mut code, first, size / 8);
        writeln!(code, "LDI R4, {step}\nSUB R1, R4").unwrap();
    }
    writeln!(
        code,
        "LDI R4, {}\nCMP R1, R4\nJNZ page\nHALT",
        (top + 128 - size as i32 * step) as u8
    )
    .unwrap();
    // R0 and R1 are biased cx and cy. R2 collects eight pixels. R3 and
    // R4 count remaining pixels and iterations. R5 and R6 hold x and y.
    // Keep the outer return address in RAM while calling the multiplier.
    writeln!(
        code,
        "byte:
ST R15, 0
LDI R2, 0
LDI R3, 8
pixel:
SHL R2
MOV R5, R0
XOR R5, R14
MOV R6, R1
XOR R6, R14
LDI R4, {limit}
iterate:
MOV R13, R5
XOR R13, R6
ST R13, 1"
    )
    .unwrap();
    // Save the product sign. Both magnitudes are in 0..=128.
    for r in [5, 6] {
        writeln!(
            code,
            "CMP R{r}, R14
JNC abs{r}
NOT R{r}
ADD R{r}, R7
abs{r}:
MOV R8, R{r}
MOV R9, R{r}
CALL multiply"
        )
        .unwrap();
        if r == 5 {
            code.push_str("MOV R11, R9\nMOV R12, R10\n");
        }
    }
    // Unsigned x²+y² > 4*64². Equality survives this test.
    code.push_str(
        "MOV R8, R11
ADD R8, R9
MOV R13, R12
JNC norm
ADD R13, R7
norm:
ADD R13, R10
SHL R13
JC escaped
CMP R13, R14
JNC bounded
JNZ escaped
OR R8, R8
JNZ escaped
bounded:
SUB R4, R7
JZ inside
SUB R11, R9
JC difference
SUB R12, R7
difference:
SUB R12, R10
MOV R8, R5
MOV R9, R6
CALL multiply
LD R13, 1
CMP R13, R14
JNC positive
NOT R10
NOT R9
ADD R9, R7
JNC positive
ADD R10, R7
positive:
",
    );
    narrow(&mut code, "real", 11, 12, 0, 5, 6);
    narrow(&mut code, "imag", 9, 10, 1, 6, 5);
    writeln!(
        code,
        "JMP iterate
inside:
ADD R2, R7
escaped:
LDI R4, {step}
ADD R0, R4
SUB R3, R7
JNZ pixel
LD R15, 0
RET
multiply:"
    )
    .unwrap();
    if swap {
        // Magnitude 128 is interpreted as -128 by the device. Squaring
        // still gives 16384. For xy we already checked x²+y² <= 16384,
        // so the other factor must be zero. Both cases are exact.
        code.push_str("ST R8, 0xec\nST R9, 0xed\nLD R9, 0xee\nLD R10, 0xef\nRET\n");
        return code;
    }
    code.push_str("LDI R10, 0\n");
    // Unsigned 8×8 product. R10:R9 starts at 0:multiplier. On each
    // shift add R8 to the high byte if the next multiplier bit is set.
    // The high byte before addition is at most 127, so the sum fits.
    for bit in 0..8 {
        writeln!(
            code,
            "SHR R9
JNC half{bit}
ADD R10, R8
half{bit}:
SHR R10
JNC done{bit}
OR R9, R14
done{bit}:"
        )
        .unwrap();
    }
    code.push_str("RET\n");
    code
}

// R0 and R1 hold the unscaled real and imaginary coordinates. Keep
// (c + 128) * scale + scale/2 in a register pair for each coordinate
// so the inner iteration can narrow the product with one rounded add.
#[derive(Clone, Copy)]
struct Axis {
    reg: u8,
    lo: u8,
    start: i32,
    scale: i32,
}

impl Axis {
    fn load(self, code: &mut String) {
        let addend = (self.start + 128) * self.scale + self.scale / 2;
        writeln!(code, "LDI R{}, {}", self.reg, self.start).unwrap();
        writeln!(code, "LDI R{}, {}", self.lo, addend & 255).unwrap();
        writeln!(code, "LDI R{}, {}", self.lo + 1, addend >> 8).unwrap();
    }

    fn step(self, code: &mut String, op: &str, step: i32) {
        writeln!(code, "LDI R4, {step}\n{op} R{}, R4", self.reg).unwrap();
        advance(code, op, self.lo, step * self.scale);
    }
}

fn accelerated(view: View, columns: bool) -> String {
    let View {
        size,
        left,
        top,
        step,
        limit,
    } = view;
    let real = Axis {
        reg: 0,
        lo: 8,
        start: if columns {
            left + step * (size as i32 - 1)
        } else {
            left
        },
        scale: 64,
    };
    let imag = Axis {
        reg: 1,
        lo: 10,
        start: top,
        scale: 32,
    };
    let (outer, inner, line, op) = if columns {
        (real, imag, "column", "SUB")
    } else {
        (imag, real, "row", "ADD")
    };
    let mut code = String::new();
    outer.load(&mut code);
    writeln!(code, "LDI R7, 1\nCALL start_{line}\npage:").unwrap();
    for first in (0..16).step_by(size / 8) {
        emit_line(&mut code, first, size / 8);
        writeln!(code, "CALL next_{line}").unwrap();
    }
    writeln!(
        code,
        "LDI R4, {}
CMP R{}, R4
JNZ page
HALT
next_{line}:",
        (outer.start - size as i32 * step) as u8,
        outer.reg
    )
    .unwrap();
    outer.step(&mut code, "SUB", step);
    writeln!(code, "start_{line}:").unwrap();
    inner.load(&mut code);
    // An entire byte is shifted in before each display store, so the
    // previous byte in R2 shifts out without an explicit clear.
    writeln!(
        code,
        "RET
byte:
LDI R3, 8
pixel:
SHL R2
MOV R5, R0
MOV R6, R1
LDI R4, {limit}
iterate:"
    )
    .unwrap();

    // Square x and y. When the high bytes sum to <63 the magnitude
    // cannot exceed 0x4000 even with a carry. The sum is at most 128,
    // so adding 65 sets N precisely for sums >=63. Only read the low
    // byte of y² when needed. The exact boundary test is below.
    code.push_str(
        "ST R5, 0xec
ST R5, 0xed
LD R12, 0xee
LD R13, 0xef
ST R6, 0xec
ST R6, 0xed
LD R6, 0xef
LDI R14, 65
ADD R14, R13
ADD R14, R6
JN boundary
bounded:
SUB R4, R7
JZ inside
LD R14, 0xee
ST R5, 0xec
SUB R12, R14
JC difference
SUB R13, R7
difference:
SUB R13, R6
",
    );
    // One new operand changes y² to x*y. Keep that result in the
    // multiplier until the real component has passed the range check.
    narrow_biased(&mut code, 12, 13, 8, 6);
    code.push_str("LD R14, 0xee\nLD R6, 0xef\n");
    narrow_biased(&mut code, 14, 6, 10, 5);
    code.push_str(
        "LDI R5, 128
XOR R6, R5
XOR R5, R13
JMP iterate
inside:
ADD R2, R7
escaped:
",
    );
    inner.step(&mut code, op, step);

    // At high-byte sum 64 both low bytes must be zero. At 63 their
    // sum may reach 256 exactly. All higher sums escape immediately.
    code.push_str(
        "SUB R3, R7
JNZ pixel
RET
boundary:
SHL R14
JZ high63
SHR R14
CMP R14, R7
JNZ escaped
LD R14, 0xee
OR R14, R12
JZ bounded
JMP escaped
high63:
LD R14, 0xee
ADD R14, R12
JNC bounded
JZ bounded
JMP escaped
",
    );
    code
}

// The real and imaginary increments are compile-time constants.
// Propagate a low carry or borrow before applying the high part.
fn advance(code: &mut String, op: &str, lo: u8, delta: i32) {
    let hi = lo + 1;
    if delta & 255 != 0 {
        let skip = if op == "SUB" { "JC" } else { "JNC" };
        writeln!(
            code,
            "LDI R4, {}
{op} R{lo}, R4
{skip} advanced{lo}
{op} R{hi}, R7
advanced{lo}:",
            delta & 255
        )
        .unwrap();
    }
    for _ in 0..(delta >> 8) {
        writeln!(code, "{op} R{hi}, R7").unwrap();
    }
}

// Leave a biased byte in hi. Since the addend includes +128, a
// representable result has zeros in all bits above the retained byte.
fn narrow_biased(code: &mut String, lo: u8, hi: u8, addend: u8, shift: u8) {
    writeln!(
        code,
        "ADD R{lo}, R{addend}
JNC sum{lo}
ADD R{hi}, R7
sum{lo}:
ADD R{hi}, R{}",
        addend + 1
    )
    .unwrap();
    for _ in 0..8 - shift {
        writeln!(code, "SHL R{hi}\nJC escaped").unwrap();
    }
    for _ in 0..shift {
        writeln!(code, "SHR R{lo}").unwrap();
    }
    writeln!(code, "OR R{hi}, R{lo}").unwrap();
}

fn raster(view: View, test: impl Fn(i32, i32) -> bool) -> Vec<[u8; 16]> {
    let size = view.size;
    let mut pages = vec![[0; 16]; size * size / 128];
    for row in 0..size {
        for col in 0..size {
            let cx = view.left + view.step * col as i32;
            let cy = view.top - view.step * row as i32;
            let i = row * size + col;
            if test(cx, cy) {
                pages[i / 128][(i / 8) % 16] |= 128 >> (i % 8);
            }
        }
    }
    pages
}

/// Reference with widened, signed arithmetic and the same Q2.6 rounding.
pub fn golden(size: usize) -> Vec<[u8; 16]> {
    fixed_view(frame(size))
}

fn fixed_view(view: View) -> Vec<[u8; 16]> {
    raster(view, |cx, cy| {
        let (mut x, mut y) = (cx, cy);
        (0..view.limit).all(|_| {
            if x * x + y * y > 4 * 64 * 64 || x >= 128 || y >= 128 {
                return false;
            }
            (x, y) = (((x * x - y * y + 32) >> 6) + cx, ((x * y + 16) >> 5) + cy);
            true
        })
    })
}

/// Independent double-precision escape test, starting at z = 0.
pub fn floating(size: usize) -> Vec<[u8; 16]> {
    float_view(frame(size))
}

fn float_view(view: View) -> Vec<[u8; 16]> {
    raster(view, |cx, cy| {
        let (mut x, mut y) = (0.0, 0.0);
        (0..view.limit).all(|_| {
            (x, y) = (
                x * x - y * y + f64::from(cx) / 64.0,
                2.0 * x * y + f64::from(cy) / 64.0,
            );
            x * x + y * y <= 4.0
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::{assemble, Machine, Op};

    fn execute(view: View, kernel: Kernel) -> Vec<[u8; 16]> {
        let rom = assemble(&program(view, kernel)).unwrap();
        let mut cpu = match kernel {
            Kernel::Software => Machine::default(),
            Kernel::SwapOnly | Kernel::Accelerated | Kernel::Columns => Machine::with_multiplier(),
        };
        let mut pages = Vec::new();
        let mut stores = 0;
        for _ in 0..20_000_000 {
            if cpu.halted {
                break;
            }
            let ins = rom[cpu.pc as usize];
            cpu.step(&rom);
            if ins.op == Op::St && ins.b >= 0xf0 {
                assert_eq!(ins.b as usize, 0xf0 + stores % 16);
                if ins.b == 0xff {
                    pages.push(cpu.mem[0xf0..].try_into().unwrap());
                }
                stores += 1;
            }
        }
        assert!(cpu.halted);
        assert_eq!(stores, view.size * view.size / 8);
        pages
    }

    fn check(view: View, expected: (u32, u32)) {
        let fixed = fixed_view(view);
        for kernel in [Kernel::Software, Kernel::SwapOnly, Kernel::Accelerated] {
            assert_eq!(execute(view, kernel), fixed);
        }
        let double = float_view(view);
        let mut extra = 0;
        let mut missing = 0;
        for (a, b) in fixed
            .into_iter()
            .flatten()
            .zip(double.into_iter().flatten())
        {
            extra += (a & !b).count_ones();
            missing += (b & !a).count_ones();
        }
        assert_eq!((extra, missing), expected);
    }

    #[test]
    fn native_columns_shift_in_from_the_left() {
        for size in [32, 64] {
            let bytes = execute(frame(size), Kernel::Columns).concat();
            let mut panel = vec![0u64; size];
            for column in bytes.chunks_exact(size / 8) {
                for (row, word) in panel.iter_mut().enumerate() {
                    let on = column[row / 8] & (128 >> (row % 8)) != 0;
                    *word = *word >> 1 | (u64::from(on) << (size - 1));
                }
            }
            for (word, expected) in panel
                .iter()
                .zip(golden(size).concat().chunks_exact(size / 8))
            {
                assert_eq!(&word.to_be_bytes()[8 - size / 8..], expected);
            }
        }
    }

    #[test]
    fn complete_frames_match_with_and_without_signed_multiplier() {
        check(frame(32), (0, 0));
        check(frame(64), (10, 8));
    }

    #[test]
    fn multiplier_swap_is_local_and_exact_even_for_magnitude_128() {
        for size in [32, 64] {
            let original = source(size, false);
            let swapped = swap_only(size);
            let (prefix, routine) = swapped.split_once("multiply:").unwrap();
            assert_eq!(prefix, original.split_once("multiply:").unwrap().0);
            let rom = assemble(routine).unwrap();
            for a in 0..=128u16 {
                for b in 0..=128u16 {
                    if a != b && a * a + b * b > 16384 {
                        continue;
                    }
                    let mut cpu = Machine::with_multiplier();
                    cpu.regs[8] = a as u8;
                    cpu.regs[9] = b as u8;
                    for _ in 0..rom.len() {
                        cpu.step(&rom);
                    }
                    assert_eq!(cpu.pc, 0);
                    assert_eq!(u16::from_le_bytes([cpu.regs[9], cpu.regs[10]]), a * b);
                }
            }
        }
    }

    #[test]
    fn deeper_zoom_shows_the_precision_limit() {
        check(
            View {
                size: 32,
                left: -79,
                top: 31,
                step: 2,
                limit: 16,
            },
            (18, 11),
        );
        check(
            View {
                size: 64,
                left: -80,
                top: 31,
                step: 1,
                limit: 16,
            },
            (40, 42),
        );
    }
}
