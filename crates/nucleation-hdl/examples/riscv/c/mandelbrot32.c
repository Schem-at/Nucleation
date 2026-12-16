/*
 * 32x32 Mandelbrot Set in freestanding C for the physical 32-bit RV32IM CPU
 * driving a ShiftDisplay(32, 32) MMIO screen.
 *
 * Uses Q12 fixed-point (scale = 4096, 1/4096 precision) with hardware `mul`.
 * Because bailout checks x^2 + y^2 <= 4.0 (|x|, |y| <= 2.0) before stepping,
 * the next state satisfies |x'| <= 6.0 and |y'| <= 5.5, so x'^2 + y'^2 <= 1.11e9
 * < 2^31 - 1: zero 32-bit signed overflow is mathematically guaranteed without
 * 64-bit arithmetic or `mulh`.
 *
 * Optimizations:
 * - Complex-conjugate symmetry (`cy(31 - row) == -cy(row)`): computes only
 *   rows 0..15 and mirrors each bit into rows 31..16 (2x speedup).
 * - Column-invariant precomputation (`cx^2`, `(cx+1)^2`, `(cx-1/4)^2`).
 * - Order of checks: immediate `|c|^2 > 4` bailout FIRST (drops outer pixels
 *   in 2 instructions), then exact Q12 main-cardioid & period-2 bulb shortcuts.
 * - Minimal register-only inner loop; streams 32 columns right-to-left
 *   (x = 31 down to 0, row 0 = bit 0 at top, row 31 = bit 31 at bottom)
 *   directly to MMIO word address 0x100, then halts via `ecall`.
 */
#include <stdint.h>

#define MMIO_DISP ((volatile uint32_t *)0x100u)

#define SCALE     4096
#define BAILOUT   (4 * SCALE * SCALE)  /* 4.0 in Q24 = 67,108,864 */
#define BULB_R2   (1 << 20)            /* (1/4)^2 in Q24 = 1,048,576 */
#define MAX_ITER  10

/*
 * 32x32 viewport in Q12 (scale = 4096):
 *   Re in [-2.0000, +0.6035] -> cx = -8192 + 344 * x  (x = 0..31)
 *   Im in [-1.2109, +1.2109] -> cy = -4960 + 320 * y  (y = 0..31, exact mirror)
 */
#define CX_LEFT   (-8192)
#define CX_STEP   344
#define CX_RIGHT  (CX_LEFT + 31 * CX_STEP) /* +2472 */
#define CY_TOP    (-4960)                  /* -31 * 160 */
#define CY_STEP   320

__attribute__((section(".text.start"), naked, noreturn))
void _start(void) {
    __asm__ volatile (
        "addi sp, zero, 0xF0\n"
        "jal  ra, main\n"
        "ecall\n"
    );
}

int main(void) {
    int32_t cx = CX_RIGHT;
    for (int32_t col_idx = 31; col_idx >= 0; col_idx--) {
        int32_t cx2 = cx * cx;
        int32_t p = cx - (SCALE / 4);          /* cx - 0.25 */
        int32_t p2 = p * p;
        int32_t cx1 = cx + SCALE;              /* cx + 1.0 */
        int32_t cx1_2 = cx1 * cx1;

        uint32_t col = 0;
        uint32_t top_bit = 1u;
        uint32_t bot_bit = 0x80000000u;
        int32_t cy = CY_TOP;

        do {
            int32_t cy2 = cy * cy;

            /* 1. Fast outer escape: |c|^2 > 4.0 rejects exterior pixels immediately. */
            if (cx2 + cy2 <= BAILOUT) {
                /* 2. Fast interior shortcuts: period-2 bulb and main cardioid. */
                int32_t q = (p2 + cy2) >> 12;
                if (cx1_2 + cy2 < BULB_R2 || q * (q + p) < (cy2 >> 2)) {
                    col |= top_bit | bot_bit;
                } else {
                    /* 3. First step z2 = c^2 + c uses already-computed cx2, cy2! */
                    int32_t zx = ((cx2 - cy2) >> 12) + cx;
                    int32_t zy = ((cx * cy) >> 11) + cy;
                    int32_t it = MAX_ITER - 1;
                    for (;;) {
                        int32_t x2 = zx * zx;
                        int32_t y2 = zy * zy;
                        if (x2 + y2 > BAILOUT) {
                            break;
                        }
                        if (--it == 0) {
                            col |= top_bit | bot_bit;
                            break;
                        }
                        zy = ((zx * zy) >> 11) + cy;
                        zx = ((x2 - y2) >> 12) + cx;
                    }
                }
            }

            cy += CY_STEP;
            top_bit <<= 1;
            bot_bit >>= 1;
        } while (top_bit != (1u << 16));

        *MMIO_DISP = col;
        cx -= CX_STEP;
    }

    return 0;
}
