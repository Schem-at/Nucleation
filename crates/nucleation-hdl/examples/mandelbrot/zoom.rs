//! A 32 by 32 image computed by the same byte processor. Four rows fill
//! its 16 display bytes. Snapshot each page after the store to 0xff.
//! Every pixel is computed independently, including the lower half.
use std::fmt::Write;

pub const WIDTH: usize = 32;
pub const HEIGHT: usize = 32;
pub const PAGES: usize = WIDTH * HEIGHT / 128;
#[derive(Debug, Clone, Copy)]
struct View {
    left: i32,
    top: i32,
    step: i32,
    limit: i32,
}

// Choose the center and scale on the signed 1/64 lattice. Rounding
// happens to preserve all nine-iteration classifications here. A closer
// view exercises cases where this precision no longer suffices.
const FRAME: View = View {
    left: -125,
    top: 93,
    step: 6,
    limit: 9,
};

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
pub fn source() -> String {
    program(FRAME)
}

fn program(view: View) -> String {
    let View {
        left,
        top,
        step,
        limit,
    } = view;
    assert!((-128..128).contains(&left));
    assert!((-128..128).contains(&(left + step * (WIDTH as i32 - 1))));
    assert!((-128..128).contains(&top));
    assert!((-128..128).contains(&(top - step * (HEIGHT as i32 - 1))));
    assert!((1..=255).contains(&limit) && step > 0);
    let mut code = format!(
        "LDI R1, {}
LDI R7, 1
LDI R14, 128
page:
",
        top + 128
    );
    // Four byte calls per row. Direct stores use distinct MMIO addresses.
    for row in 0..4 {
        writeln!(code, "LDI R0, {}", left + 128).unwrap();
        for byte in 0..4 {
            writeln!(code, "CALL byte\nST R2, 0x{:x}", 0xf0 + row * 4 + byte).unwrap();
        }
        writeln!(code, "LDI R4, {step}\nSUB R1, R4").unwrap();
    }
    writeln!(
        code,
        "LDI R4, {}\nCMP R1, R4\nJNZ page\nHALT",
        (top + 128 - HEIGHT as i32 * step) as u8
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
multiply:
LDI R10, 0"
    )
    .unwrap();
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

fn raster(view: View, test: impl Fn(i32, i32) -> bool) -> [[u8; 16]; PAGES] {
    let mut pages = [[0; 16]; PAGES];
    for row in 0..HEIGHT {
        for col in 0..WIDTH {
            let cx = view.left + view.step * col as i32;
            let cy = view.top - view.step * row as i32;
            let i = row * WIDTH + col;
            if test(cx, cy) {
                pages[i / 128][(i / 8) % 16] |= 128 >> (i % 8);
            }
        }
    }
    pages
}

/// Reference with widened, signed arithmetic and the same Q2.6 rounding.
pub fn golden() -> [[u8; 16]; PAGES] {
    fixed_view(FRAME)
}

fn fixed_view(view: View) -> [[u8; 16]; PAGES] {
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
pub fn floating() -> [[u8; 16]; PAGES] {
    float_view(FRAME)
}

fn float_view(view: View) -> [[u8; 16]; PAGES] {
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

    fn execute(view: View) -> [[u8; 16]; PAGES] {
        let rom = assemble(&program(view)).unwrap();
        let mut cpu = Machine::default();
        let mut pages = [[0; 16]; PAGES];
        let mut stores = 0;
        for _ in 0..5_000_000 {
            if cpu.halted {
                break;
            }
            let ins = rom[cpu.pc as usize];
            cpu.step(&rom);
            if ins.op == Op::St && ins.b >= 0xf0 {
                assert_eq!(ins.b as usize, 0xf0 + stores % 16);
                if ins.b == 0xff {
                    pages[stores / 16].copy_from_slice(&cpu.mem[0xf0..]);
                }
                stores += 1;
            }
        }
        assert!(cpu.halted);
        assert_eq!(stores, PAGES * 16);
        pages
    }

    #[test]
    fn one_run_produces_eight_complete_pages() {
        assert_eq!(execute(FRAME), golden());
        assert_eq!(golden(), floating());
    }

    #[test]
    fn deeper_zoom_shows_the_precision_limit() {
        let close = View {
            left: -79,
            top: 31,
            step: 2,
            limit: 16,
        };
        let actual = execute(close);
        assert_eq!(actual, fixed_view(close));
        let double = float_view(close);
        let mut extra = 0;
        let mut missing = 0;
        for (a, b) in actual
            .into_iter()
            .flatten()
            .zip(double.into_iter().flatten())
        {
            extra += (a & !b).count_ones();
            missing += (b & !a).count_ones();
        }
        assert_eq!((extra, missing), (18, 11));
    }
}
