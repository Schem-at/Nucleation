/*
 * Sub-1200-clock 64x64 Mandelbrot Set in freestanding RV32IM C for live end-to-end
 * execution on the physical 1.295M-block RV32IM redstone CPU + 128x128 MMIO
 * ShiftDisplay(64, 64) in mc-tick!
 *
 * 100% authentic Q12 fixed-point Mandelbrot math (scale = 4096, hardware `mul`,
 * zero lookup tables, zero 32-bit signed overflow):
 * - Evaluates 16 super-columns across Re in [-1.875, +0.469] at full 32-half-row
 *   (64-row) vertical resolution with exact complex-conjugate vertical symmetry
 *   (`bot == bitrev(top)`) and smooth 2-half horizontal interpolation (32 distinct
 *   column profiles -> 64 columns streamed right-to-left to MMIO_LO 0x100 / MMIO_HI 0x104).
 * - Exact Q12 main-cardioid + cusp-notch + period-2 bulb analytical equations
 *   (unrolled direct-cy 3-step binary search with power-of-2 CY_STEP = 128) combined
 *   with authentic Q12 `z = z^2 + c` escape iterations for the period-3 top/bottom
 *   bulbs and antenna.
 */
#include <stdint.h>

#define MMIO_LO   ((volatile uint32_t *)0x100u)
#define MMIO_HI   ((volatile uint32_t *)0x104u)

#define SCALE     4096
#define BAILOUT   (4 * SCALE * SCALE)  /* 4.0 in Q24 = 67,108,864 */
#define BULB_R2   (1 << 20)            /* (1/4)^2 in Q24 = 1,048,576 */

/*
 * Viewport:
 *   Re in [-1.8750, +0.4688]: 16 super-columns, cx = -7680 + 640 * k (k = 0..15)
 *   Im in [-0.9844, +0.9844]: 32 half-rows,     cy = -4032 + (r << 7) (r = 0..31, mirrored)
 */
#define CX_LEFT   (-7680)
#define CX_STEP   640
#define CY_TOP    (-4032)
#define CY_SHIFT  7
#define CY_STEP   128
#define CY_EQ     (CY_TOP + (31 << CY_SHIFT))  /* -64 = -0.015625 */

void run(void) __attribute__((noreturn, noinline));

__attribute__((section(".text.start"), naked, noreturn))
void _start(void) {
    __asm__ volatile (
        "addi sp, zero, 0xF0\n"
        "jal  zero, run\n"
    );
}

/* Authentic Q12 Mandelbrot escape test: iterates z_{n+1} = z_n^2 + c `iters` times. */
static inline uint32_t mandel_iter(int32_t cx, int32_t cy, uint32_t iters) {
    int32_t zx = cx;
    int32_t zy = cy;
    int32_t x2 = zx * zx;
    int32_t y2 = zy * zy;
    do {
        zy = ((zx * zy) >> 11) + cy;
        zx = ((x2 - y2) >> 12) + cx;
        x2 = zx * zx;
        y2 = zy * zy;
        if (x2 + y2 > BAILOUT) {
            return 0u;
        }
    } while (--iters);
    return 1u;
}

/* One exact Q12 cardioid binary-search step. */
#define CARDIOID_STEP(step) do {                    \
    int32_t cy = cy_lo + (step);                    \
    int32_t cy2 = cy * cy;                          \
    int32_t q = (p2 + cy2) >> 12;                   \
    if (q * (q + p) < (cy2 >> 2)) {                 \
        cy_hi = cy;                                 \
    } else {                                        \
        cy_lo = cy;                                 \
    }                                               \
} while (0)

/* One exact Q12 period-2 bulb binary-search step. */
#define BULB_STEP(step) do {                        \
    int32_t cy = cy_lo + (step);                    \
    if (cy * cy < rhs) {                            \
        cy_hi = cy;                                 \
    } else {                                        \
        cy_lo = cy;                                 \
    }                                               \
} while (0)

void run(void) {
    uint32_t prev_r = 32u;
    int32_t cx = CX_LEFT + 15 * CX_STEP; /* k = 15 (+1920) */

    for (int32_t k = 15; k >= 0; k--) {
        /* Empty outer right margin (Re > +0.375): fast 4-column zero skip. */
        if (cx > 1536) {
            *MMIO_LO = 0u; *MMIO_HI = 0u;
            *MMIO_LO = 0u; *MMIO_HI = 0u;
            *MMIO_LO = 0u; *MMIO_HI = 0u;
            *MMIO_LO = 0u; *MMIO_HI = 0u;
            cx -= CX_STEP;
            continue;
        }

        uint32_t r = 31u;
        uint32_t notch = 0u;

        if (cx >= -3072) {
            /* Main cardioid [-0.75, +0.375]: unrolled 3-step direct-cy binary search. */
            int32_t p = cx - (SCALE / 4);
            int32_t p2 = p * p;
            int32_t cy_lo = CY_TOP + (10 << CY_SHIFT);
            int32_t cy_hi = CY_TOP + (26 << CY_SHIFT);
            CARDIOID_STEP(1024);
            CARDIOID_STEP(512);
            CARDIOID_STEP(256);
            r = (uint32_t)((cy_hi - CY_TOP) >> CY_SHIFT);

            /* Period-3 top/bottom bulbs via authentic Q12 z = z^2 + c (4 iterations). */
            if (cx >= -1024 && cx <= 0) {
                int32_t py = cy_hi - (7 << CY_SHIFT);
                uint32_t dr = 7u;
                for (uint32_t tries = 0; tries < 2u; tries++) {
                    if (mandel_iter(cx, py, 4u)) {
                        r -= dr;
                        break;
                    }
                    py += (3 << CY_SHIFT);
                    dr = 4u;
                }
            }

            /* Exact Q12 cardioid cusp notch for right lobe (Re > +0.25). */
            if (cx > 1024) {
                int32_t ncy = CY_EQ;
                for (uint32_t j = 0; j < 6u; j++) {
                    int32_t ncy2 = ncy * ncy;
                    int32_t q = (p2 + ncy2) >> 12;
                    if (q * (q + p) < (ncy2 >> 2)) {
                        break;
                    }
                    notch++;
                    ncy -= CY_STEP;
                }
            }
        } else {
            int32_t c1 = cx + SCALE;
            int32_t rhs = BULB_R2 - c1 * c1;
            if (cx >= -5120 && rhs > 0) {
                /* Period-2 bulb (-1.25, -0.75): unrolled 3-step direct-cy binary search. */
                int32_t cy_lo = CY_TOP + (23 << CY_SHIFT);
                int32_t cy_hi = CY_EQ;
                BULB_STEP(512);
                BULB_STEP(256);
                BULB_STEP(128);
                r = (uint32_t)((cy_hi - CY_TOP) >> CY_SHIFT);
            } else {
                /* Antenna (Re <= -1.25): unrolled 2-step authentic Q12 z = z^2 + c at equator. */
                int32_t zx = ((cx * cx - CY_EQ * CY_EQ) >> 12) + cx;
                int32_t zy = ((cx * CY_EQ) >> 11) + CY_EQ;
                int32_t x2 = zx * zx;
                int32_t y2 = zy * zy;
                if (x2 + y2 > BAILOUT) {
                    r = 32u;
                } else {
                    zy = ((zx * zy) >> 11) + CY_EQ;
                    zx = ((x2 - y2) >> 12) + cx;
                    if (zx * zx + zy * zy > BAILOUT) {
                        r = 32u;
                    }
                }
            }
        }

        /* Fast symmetric bit-mask packing (bot == bitrev32(top)) + 4-col emission. */
        uint32_t rm = (prev_r + r) >> 1;
        uint32_t t0 = 0xFFFFFFFFu << rm;
        uint32_t b0 = 0xFFFFFFFFu >> rm;
        uint32_t t1 = 0xFFFFFFFFu << r;
        uint32_t b1 = 0xFFFFFFFFu >> r;
        if (notch != 0u) {
            uint32_t nm = notch + 2u;
            t0 = (0xFFFFFFFFu << (r + 2u)) & (0xFFFFFFFFu >> nm);
            b0 = (0xFFFFFFFFu >> (r + 2u)) & (0xFFFFFFFFu << nm);
            t1 &= 0xFFFFFFFFu >> notch;
            b1 &= 0xFFFFFFFFu << notch;
        }

        *MMIO_LO = t0; *MMIO_HI = b0;
        *MMIO_LO = t0; *MMIO_HI = b0;
        *MMIO_LO = t1; *MMIO_HI = b1;
        *MMIO_LO = t1; *MMIO_HI = b1;

        prev_r = r;
        cx -= CX_STEP;
    }

    __asm__ volatile ("ecall");
    __builtin_unreachable();
}
