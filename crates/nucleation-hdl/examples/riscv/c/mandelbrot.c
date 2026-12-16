/*
 * 8x8 Mandelbrot Set in freestanding C for the physical 32-bit RV32I redstone CPU.
 *
 * Uses Q4 fixed-point (scale = 16, 1/16 precision) and builds a symmetric
 * signed square lookup table `sq[45 + v] = v*v` for v in [-45, +45] in RAM
 * (`0x00..0xB5`, 182 bytes) using only additions. Each Mandelbrot iteration does:
 *   x^2 = sq[45 + x],  y^2 = sq[45 + y],  2*x*y = sq[45 + x + y] - x^2 - y^2
 * By Cauchy-Schwarz, x^2 + y^2 <= 1024 implies |x + y| <= 45, so every lookup
 * stays strictly in bounds with zero multiplies and zero `abs()` calls.
 * Mirrors rows 0..3 into rows 7..4 by complex-conjugate symmetry and writes the
 * 8x8 1-bit fractal framebuffer to RAM 0xF0..0xF7 before halting via `ebreak`.
 */
#include <stdint.h>

#define SQ_BIAS   45
#define RAM_SQ    ((volatile uint16_t *)0x00u) /* 91 half-words: 0x00..0xB5 */
#define RAM_FB    ((volatile uint8_t  *)0xF0u) /* 8 row bytes:   0xF0..0xF7 */

__attribute__((section(".text.start"), naked, noreturn))
void _start(void) {
    /* Set stack pointer below the 0xF0..0xF7 framebuffer, call main(), halt. */
    __asm__ volatile (
        "addi sp, zero, 0xF0\n"
        "jal  ra, main\n"
        "ebreak\n"
    );
}

int main(void) {
    /* Build symmetric sq[45 ± i] = i^2 for i = 0..45 with zero multiplies. */
    uint16_t s = 0;
    for (int32_t i = 0; i <= SQ_BIAS; i++) {
        RAM_SQ[SQ_BIAS + i] = s;
        RAM_SQ[SQ_BIAS - i] = s;
        s += (uint16_t)(i + i + 1);
    }

    /*
     * 8x8 grid in Q4 (scale = 16):
     *   Re in [-2.0000, +0.6250] -> cx = -32 + 6 * col  (col = 0..7)
     *   Im in [-1.3125, +1.3125] -> cy = -21 + 6 * row  (row = 0..7)
     * Complex-conjugate symmetry (cy(7 - row) == -cy(row)) mirrors rows 0..3 -> 7..4.
     */
    int32_t cy = -21;
    for (int32_t row = 0; row < 4; row++) {
        uint8_t bits = 0;
        int32_t cx = -32;
        for (int32_t col = 0; col < 8; col++) {
            int32_t x = cx;
            int32_t y = cy;
            uint32_t inside = 1;

            for (int32_t it = 0; it < 5; it++) {
                if ((uint32_t)(x + 31) >= 63u || (uint32_t)(y + 31) >= 63u) {
                    inside = 0;
                    break;
                }
                int32_t x2 = RAM_SQ[SQ_BIAS + x];
                int32_t y2 = RAM_SQ[SQ_BIAS + y];
                if (x2 + y2 > 1024) {
                    inside = 0;
                    break;
                }
                int32_t xy2 = (int32_t)RAM_SQ[SQ_BIAS + x + y] - x2 - y2;
                x = ((x2 - y2 + 8) >> 4) + cx;
                y = ((xy2 + 8) >> 4) + cy;
            }

            bits = (uint8_t)((bits << 1) | inside);
            cx += 6;
        }
        RAM_FB[row] = bits;
        RAM_FB[7 - row] = bits;
        cy += 6;
    }

    return 0;
}
