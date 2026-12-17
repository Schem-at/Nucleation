/*
 * 64x64 Mandelbrot Set in freestanding C for the physical 32-bit RV32IM CPU
 * driving a 2-word MMIO ShiftDisplay(64, 64) screen (128x128 = 16,384 lamps).
 *
 * Uses Q12 fixed-point (scale = 4096, 1/4096 precision) with hardware `mul`
 * (zero lookup tables, zero 32-bit signed overflow: bailout at |z|^2 > 4.0
 * bounds next |x'| <= 6.0, |y'| <= 5.5, so x'^2 + y'^2 <= 1.11e9 < 2^31 - 1).
 *
 * 2-word MMIO protocol (right-to-left columns x = 63 down to 0):
 *   - MMIO_LO (0x100): top 32 rows (row 0 = bit 0 at top .. row 31 = bit 31)
 *                      latched into the 32-bit holding register without shifting
 *   - MMIO_HI (0x104): bottom 32 rows (row 32 = bit 0 .. row 63 = bit 31)
 *                      shifts all 64 rows into ShiftDisplay(64, 64) simultaneously
 *
 * Exact vertical complex-conjugate symmetry (`cy(63 - row) == -cy(row)`) lets
 * us compute only rows 0..31 and build `bot == bitrev(top)` in lockstep.
 */
#include <stdint.h>

#define MMIO_LO   ((volatile uint32_t *)0x100u)
#define MMIO_HI   ((volatile uint32_t *)0x104u)

#define SCALE     4096
#define BAILOUT   (4 * SCALE * SCALE)  /* 4.0 in Q24 = 67,108,864 */
#define BULB_R2   (1 << 20)            /* (1/4)^2 in Q24 = 1,048,576 */
#define MAX_ITER  16

/*
 * 64x64 viewport in Q12 (scale = 4096):
 *   Re in [-2.0000, +0.5840] -> cx = -8192 + 168 * x  (x = 0..63)
 *   Im in [-1.1997, +1.1997] -> cy = -4914 + 156 * y  (y = 0..63, exact mirror)
 */
#define CX_LEFT   (-8192)
#define CX_STEP   168
#define CX_RIGHT  (CX_LEFT + 63 * CX_STEP) /* +2392 */
#define CY_TOP    (-4914)                  /* -63 * 78 */
#define CY_STEP   156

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
    for (int32_t col_idx = 63; col_idx >= 0; col_idx--) {
        int32_t cx2 = cx * cx;
        int32_t p = cx - (SCALE / 4);          /* cx - 0.25 */
        int32_t p2 = p * p;
        int32_t cx1 = cx + SCALE;              /* cx + 1.0 */
        int32_t cx1_2 = cx1 * cx1;

        uint32_t top = 0;
        uint32_t bot = 0;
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
                    top |= top_bit;
                    bot |= bot_bit;
                } else {
                    /* 3. First step z2 = c^2 + c reuses already-computed cx2, cy2. */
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
                            top |= top_bit;
                            bot |= bot_bit;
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
        } while (top_bit != 0u);

        *MMIO_LO = top;
        *MMIO_HI = bot;
        cx -= CX_STEP;
    }

    return 0;
}
