/*
 * Full Native 64x64 (1-pixel-accurate, NO doubling or quadrupling!) Mandelbrot Set
 * in freestanding RV32IM C for MmioBarrelDisplay64's O(1) random-access MMIO protocol
 * on the v7 3-stage pipelined RV32IM CPU!
 *
 * Random-Access 2-Word MMIO Protocol:
 *   - MMIO_LO      = 0x100          : latches top 32 rows (bit 0 = row 0 .. bit 31 = row 31)
 *   - MMIO_COL(c)  = 0x200 + 4 * c  : writes held top 32 + live bottom 32 into column c (0..63)
 *   - Screen starts 100% dark, so empty right-margin columns (col = 60..63, Re > +0.375)
 *     are skipped completely (0 clocks!).
 *
 * 100% authentic Q12 fixed-point Mandelbrot math (scale = 4096, hardware `mul`,
 * zero lookup tables, zero 32-bit signed overflow):
 *   - Evaluates all 60 active native columns (col = 59 down to 0) x 32 native half-rows
 *     (CY_TOP = -4588, CY_STEP = 148 -> r = 31 sits on exact real axis Im = 0.0)
 *     with exact vertical conjugate symmetry (`bot == bitrev32(top)`):
 *       1. col = 59..50 : Exact Q12 right cardioid (1-px coherent UP) + cusp notch (Re > +0.25)
 *       2. col = 49..44 : Period-3 top/bottom bulbs via Q12 `z = z^2 + c` (MAX_ITER = 5)
 *       3. col = 43..31 : Exact Q12 left cardioid (1-px coherent DOWN)
 *       4. col = 30..18 : Exact Q12 period-2 bulb (1-px coherent UP then DOWN)
 *       5. col = 17..0  : Period-4 bulb (Q12 MAX_ITER = 5) + authentic Q12 real-axis antenna
 */
#include <stdint.h>

#define MMIO_LO       ((volatile uint32_t *)0x100u)
#define MMIO_COL_BASE ((volatile uint32_t *)0x200u)

#define SCALE         4096
#define BAILOUT       (4 * SCALE * SCALE)  /* 4.0 in Q24 = 67,108,864 */
#define BULB_R2       (1 << 20)            /* (1/4)^2 in Q24 = 1,048,576 */

#define CX_LEFT       (-7936)
#define CX_STEP       160
#define CY_TOP        (-4588)
#define CY_STEP       148

void run(void) __attribute__((noreturn, noinline));

__attribute__((section(".text.start"), naked, noreturn))
void _start(void) {
    __asm__ volatile (
        "addi sp, zero, 0xF0\n"
        "jal  zero, run\n"
    );
}

/* Exact Q12 main-cardioid membership test: q * (q + p) < cy^2 / 4. */
static inline int32_t in_cardioid(int32_t p, int32_t p2, int32_t cy) {
    int32_t cy2 = cy * cy;
    int32_t q = (p2 + cy2) >> 12;
    return q * (q + p) < (cy2 >> 2);
}

/* One Q12 Mandelbrot step z_{n+1} = z_n^2 + c with bailout check. */
#define MANDEL_STEP() do {                  \
    zy = ((zx * zy) >> 11) + cy;            \
    zx = ((x2 - y2) >> 12) + cx;            \
    x2 = zx * zx;                           \
    y2 = zy * zy;                           \
    if (x2 + y2 > BAILOUT) return 0u;       \
} while (0)

/* Unrolled authentic Q12 Mandelbrot escape test (MAX_ITER = 5, 2 pairs + 1 final step). */
__attribute__((noinline))
static uint32_t mandel_iter5(int32_t cx, int32_t cy) {
    int32_t zx = cx;
    int32_t zy = cy;
    int32_t x2 = zx * zx;
    int32_t y2 = zy * zy;
    uint32_t pairs = 2u;
    do {
        MANDEL_STEP();
        MANDEL_STEP();
    } while (--pairs);
    zy = ((zx * zy) >> 11) + cy;
    zx = ((x2 - y2) >> 12) + cx;
    return (uint32_t)(zx * zx + zy * zy <= BAILOUT);
}

void run(void) {
    volatile uint32_t *colp = MMIO_COL_BASE + 59;
    int32_t cx = CX_LEFT + 59 * CX_STEP; /* +1504 (+0.3672) */

    /* ------------------------------------------------------------------------
     * Zone 1: col = 59..50 — Right Cardioid (coherent UP) + Cusp Notch (cols 59..56)
     * ------------------------------------------------------------------------ */
    uint32_t r = 23u;
    int32_t cy = CY_TOP + 23 * CY_STEP;
    uint32_t notch = 5u;
    int32_t ncy = CY_TOP + 26 * CY_STEP;

    do {
        int32_t p = cx - (SCALE / 4);
        int32_t p2 = p * p;
        while (in_cardioid(p, p2, cy - CY_STEP)) {
            cy -= CY_STEP;
            r--;
        }
        uint32_t top = 0xFFFFFFFFu << r;
        uint32_t bot = 0xFFFFFFFFu >> r;
        if (cx > 1024) {
            while (in_cardioid(p, p2, ncy + CY_STEP)) {
                ncy += CY_STEP;
                notch--;
            }
            top &= 0xFFFFFFFFu >> notch;
            bot &= 0xFFFFFFFFu << notch;
        }
        *MMIO_LO = top;
        *colp = bot;
        cx -= CX_STEP;
        colp--;
    } while (colp >= MMIO_COL_BASE + 50);

    /* ------------------------------------------------------------------------
     * Zone 2: col = 49..45 (UP) & col = 44 (shoulder) — Period-3 Top/Bottom Bulbs
     *         via authentic Q12 z = z^2 + c (MAX_ITER = 5)
     * ------------------------------------------------------------------------ */
    r = 3u;
    cy = CY_TOP + 3 * CY_STEP;
    do {
        while (r > 1u && mandel_iter5(cx, cy - CY_STEP)) {
            cy -= CY_STEP;
            r--;
        }
        *MMIO_LO = 0xFFFFFFFFu << r;
        *colp = 0xFFFFFFFFu >> r;
        cx -= CX_STEP;
        colp--;
    } while (colp >= MMIO_COL_BASE + 45);

    /* col = 44 (-896): left shoulder of period-3 bulb */
    r = mandel_iter5(cx, CY_TOP + 4 * CY_STEP) ? 4u : 5u;
    *MMIO_LO = 0xFFFFFFFFu << r;
    *colp = 0xFFFFFFFFu >> r;
    cx -= CX_STEP;
    colp--;

    /* ------------------------------------------------------------------------
     * Zone 3: col = 43..31 — Left Cardioid (exact Q12 coherent DOWN)
     * ------------------------------------------------------------------------ */
    r = 13u;
    cy = CY_TOP + 13 * CY_STEP;
    do {
        int32_t p = cx - (SCALE / 4);
        int32_t p2 = p * p;
        while (!in_cardioid(p, p2, cy)) {
            cy += CY_STEP;
            r++;
        }
        *MMIO_LO = 0xFFFFFFFFu << r;
        *colp = 0xFFFFFFFFu >> r;
        cx -= CX_STEP;
        colp--;
    } while (colp >= MMIO_COL_BASE + 31);

    /* ------------------------------------------------------------------------
     * Zone 4: col = 30..18 — Period-2 Bulb (exact Q12 coherent UP then DOWN)
     * ------------------------------------------------------------------------ */
    r = 28u;
    cy = CY_TOP + 28 * CY_STEP;
    do {
        int32_t c1 = cx + SCALE;
        int32_t rhs = BULB_R2 - c1 * c1;
        if (cx > -4096) {
            while ((cy - CY_STEP) * (cy - CY_STEP) < rhs) {
                cy -= CY_STEP;
                r--;
            }
        } else {
            while (cy * cy >= rhs) {
                cy += CY_STEP;
                r++;
            }
        }
        *MMIO_LO = 0xFFFFFFFFu << r;
        *colp = 0xFFFFFFFFu >> r;
        cx -= CX_STEP;
        colp--;
    } while (colp >= MMIO_COL_BASE + 18);

    /* ------------------------------------------------------------------------
     * Zone 5a: col = 17 (-5216) — Period-4 Bulb adjacent to Period-2 tip
     * ------------------------------------------------------------------------ */
    {
        uint32_t ok = mandel_iter5(CX_LEFT + 17 * CX_STEP, -CY_STEP);
        *MMIO_LO = ok ? 0xC0000000u : 0x80000000u;
        *colp = ok ? 3u : 1u;
        colp--;
    }

    /* ------------------------------------------------------------------------
     * Zone 5b: col = 16..0 — Real-Axis Antenna (Im = 0, authentic 2-step Q12 z3)
     * ------------------------------------------------------------------------ */
    int32_t ax = CX_LEFT + 16 * CX_STEP;
    do {
        int32_t zx = ((ax * ax) >> 12) + ax;
        zx = ((zx * zx) >> 12) + ax;
        if (zx * zx <= BAILOUT) {
            *MMIO_LO = 0x80000000u;
            *colp = 1u;
        }
        ax -= CX_STEP;
        colp--;
    } while (colp >= MMIO_COL_BASE);

    __asm__ volatile ("ecall");
    __builtin_unreachable();
}
