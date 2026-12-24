package io.schemat.nucleation.tick;

import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.FontDescription;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.Style;
import net.minecraft.network.chat.TextColor;

import java.util.ArrayList;
import java.util.List;

/**
 * Generalizable, server-side 2x HiDPI floating glass pill HUD layout engine.
 *
 * <p>Composes any number of shrink-wrapped 9-slice glass pills side-by-side
 * with clean transparent gaps, zero manual pixel math, automatic dark-glass
 * backdrop + dynamically tinted neon rim, and automatic plain-text fallback
 * for players who decline the resource pack.
 *
 * <pre>{@code
 * Component hud = HudKit.dock()
 *     .pill(HudKit.CYAN)
 *         .icon(NucleationHudAssets.ICON_BOLT, HudKit.CYAN)
 *         .text("6x6", HudKit.WHITE, true)
 *         .gap(5)
 *         .text("20.0", HudKit.EMERALD, true)
 *         .text(" TPS", HudKit.MUTED, false)
 *     .done()
 *     .pill(HudKit.CYAN)
 *         .bars(levels, colors)
 *     .done()
 *     .build(hasResourcePack);
 * }</pre>
 */
public final class HudKit {
    // Shared cohesive neon palette
    public static final int CYAN = 0x22EEFF;
    public static final int EMERALD = 0x3CF078;
    public static final int AMBER = 0xFFB830;
    public static final int VIOLET = 0xC86BFF;
    public static final int CRIMSON = 0xFF4D5E;
    public static final int WHITE = 0xF2F7FF;
    public static final int MUTED = 0x8FA4BD;
    public static final int SLATE = 0x4A637D;
    public static final int MUTED_GOLD = 0xB8913A;
    public static final int SHADOW_DARK = 0xB0040810;

    /** Smooth 0..15 redstone signal strength RGB palette (dim slate -> crimson -> amber -> gold -> emerald 15). */
    private static final int[] SIGNAL_RGB = {
            0x5C6B7A, // 0  OFF
            0xB83B3B, // 1
            0xCC413B, // 2
            0xDF493B, // 3
            0xF2533B, // 4
            0xFF6438, // 5
            0xFF7A33, // 6
            0xFF912E, // 7
            0xFFA829, // 8
            0xFFBD29, // 9
            0xFFD030, // 10
            0xFFE13D, // 11
            0xFFF054, // 12
            0xD4FF5C, // 13
            0x99FF66, // 14
            0x4DFF7E, // 15 FULL
    };

    /** Returns crisp RGB color for a 0..15 redstone signal power level. */
    public static int signalRgb(int power) {
        return SIGNAL_RGB[Math.max(0, Math.min(15, power))];
    }

    private static final int PILL_PAD_LEFT = 5;
    private static final int PILL_PAD_RIGHT = 5;
    private static final int PILL_GAP = 4;

    private static final Style HUD_RAW = Style.EMPTY
            .withFont(NucleationHudAssets.HUD_FONT)
            .withoutShadow();

    private HudKit() {}

    /**
     * Three depth-separated layers (backdrop, neon rim, foreground) for zero-Z-fighting
     * 3D world {@code TextDisplay} rendering, plus a single-entity plain-text fallback.
     */
    public record Layered3d(Component bg, Component rim, Component fg, Component plain) {}

    /**
     * Stacks multiple {@link Layered3d} rows vertically with an exact 4px transparent air gap
     * ({@code "\n\n"} = 18px line advance minus 14px pill height = 4px gap) across all layers.
     */
    public static Layered3d stack3d(List<Layered3d> rows) {
        if (rows == null || rows.isEmpty()) {
            return new Layered3d(Component.empty(), Component.empty(), Component.empty(), Component.empty());
        }
        if (rows.size() == 1) {
            return rows.get(0);
        }
        MutableComponent bg = Component.empty();
        MutableComponent rim = Component.empty();
        MutableComponent fg = Component.empty();
        MutableComponent plain = Component.empty();
        Component glassSep = Component.literal("\n\n");
        Component plainSep = Component.literal("\n");
        int appended = 0;
        for (Layered3d row : rows) {
            if (row == null || (row.bg().getString().isEmpty() && row.fg().getString().isEmpty() && row.plain().getString().isEmpty())) {
                continue;
            }
            if (appended > 0) {
                bg.append(glassSep);
                rim.append(glassSep);
                fg.append(glassSep);
                plain.append(plainSep);
            }
            bg.append(row.bg());
            rim.append(row.rim());
            fg.append(row.fg());
            plain.append(row.plain());
            appended++;
        }
        return new Layered3d(bg, rim, fg, plain);
    }

    public static Dock dock() {
        return new Dock();
    }

    private static Style graphic(int rgb) {
        return HUD_RAW.withColor(TextColor.fromRgb(rgb));
    }

    private static Style textStyle(int rgb, boolean bold) {
        return Style.EMPTY
                .withFont(FontDescription.DEFAULT)
                .withColor(TextColor.fromRgb(rgb))
                .withBold(bold)
                .withShadowColor(SHADOW_DARK);
    }

    // -------------------------------------------------------------------------
    // Composable Dock & Pill Builders
    // -------------------------------------------------------------------------

    public static final class Dock {
        private final List<Pill> pills = new ArrayList<>(4);

        public Pill pill(int rimRgb) {
            return new Pill(this, rimRgb);
        }

        public boolean isEmpty() {
            return pills.isEmpty();
        }

        /** Builds the 2x HiDPI glass pill dock (or crisp plain-text fallback when {@code hasPack == false}). */
        public Component build(boolean hasPack) {
            if (pills.isEmpty()) {
                return Component.empty();
            }
            return hasPack ? buildGlass() : buildPlain();
        }

        public Component buildGlass() {
            MutableComponent out = Component.empty();
            for (int i = 0; i < pills.size(); i++) {
                if (i > 0) {
                    out.append(Component.literal(NucleationHudAssets.shift(PILL_GAP)).withStyle(HUD_RAW));
                }
                pills.get(i).appendGlassTo(out);
            }
            return out;
        }

        public Component buildPlain() {
            MutableComponent out = Component.empty();
            for (int i = 0; i < pills.size(); i++) {
                if (i > 0) {
                    out.append(Component.literal("  ·  ").withStyle(Style.EMPTY.withColor(TextColor.fromRgb(SLATE))));
                }
                pills.get(i).appendPlainTo(out);
            }
            return out;
        }

        /**
         * Builds three pixel-width-matched layers (bg, rim, fg) for 3D {@code TextDisplay}
         * mounting with 4mm local Z separation (100% zero Z-fighting at any angle/distance!).
         */
        public Layered3d buildLayered3d() {
            if (pills.isEmpty()) {
                return new Layered3d(Component.empty(), Component.empty(), Component.empty(), Component.empty());
            }
            MutableComponent bg = Component.empty();
            MutableComponent rim = Component.empty();
            MutableComponent fg = Component.empty();
            Component gap = Component.literal(NucleationHudAssets.shift(PILL_GAP)).withStyle(HUD_RAW);
            for (int i = 0; i < pills.size(); i++) {
                if (i > 0) {
                    bg.append(gap);
                    rim.append(gap);
                    fg.append(gap);
                }
                pills.get(i).appendLayersTo(bg, rim, fg);
            }
            return new Layered3d(bg, rim, fg, buildPlain());
        }
    }

    private sealed interface Part permits IconPart, TextPart, GapPart, BarsPart {
        int widthPx();
        void appendGlass(MutableComponent out);
        void appendPlain(MutableComponent out);
    }

    private record IconPart(String glyph, int rgb, String plainFallback) implements Part {
        @Override
        public int widthPx() {
            return NucleationHudAssets.ICON_ADVANCE;
        }

        @Override
        public void appendGlass(MutableComponent out) {
            out.append(Component.literal(glyph).withStyle(graphic(rgb)));
        }

        @Override
        public void appendPlain(MutableComponent out) {
            if (plainFallback != null && !plainFallback.isEmpty()) {
                out.append(Component.literal(plainFallback)
                        .withStyle(Style.EMPTY.withColor(TextColor.fromRgb(rgb))));
            }
        }
    }

    private record TextPart(String text, int rgb, boolean bold) implements Part {
        @Override
        public int widthPx() {
            return NucleationHudAssets.measureText(text, bold);
        }

        @Override
        public void appendGlass(MutableComponent out) {
            out.append(Component.literal(text).withStyle(textStyle(rgb, bold)));
        }

        @Override
        public void appendPlain(MutableComponent out) {
            out.append(Component.literal(text)
                    .withStyle(Style.EMPTY.withColor(TextColor.fromRgb(rgb)).withBold(bold)));
        }
    }

    private record GapPart(int px) implements Part {
        @Override
        public int widthPx() {
            return px;
        }

        @Override
        public void appendGlass(MutableComponent out) {
            if (px != 0) {
                out.append(Component.literal(NucleationHudAssets.shift(px)).withStyle(HUD_RAW));
            }
        }

        @Override
        public void appendPlain(MutableComponent out) {
            if (px >= 3) {
                out.append(Component.literal(" "));
            }
        }
    }

    private record BarsPart(int[] levels, int[] rgbs, String plainFallback) implements Part {
        @Override
        public int widthPx() {
            int n = Math.min(levels.length, rgbs.length);
            // Trailing 1px space of last bar sits neatly inside right padding
            return Math.max(0, n * NucleationHudAssets.BAR_ADVANCE - 1);
        }

        @Override
        public void appendGlass(MutableComponent out) {
            int n = Math.min(levels.length, rgbs.length);
            for (int i = 0; i < n; i++) {
                out.append(Component.literal(NucleationHudAssets.barGlyph(levels[i]))
                        .withStyle(graphic(rgbs[i])));
            }
            if (n > 0) {
                // Reclaim trailing 1px glyph kerning so right margin stays symmetric
                out.append(Component.literal(NucleationHudAssets.shift(-1)).withStyle(HUD_RAW));
            }
        }

        @Override
        public void appendPlain(MutableComponent out) {
            if (plainFallback != null && !plainFallback.isEmpty()) {
                int n = Math.min(levels.length, rgbs.length);
                out.append(Component.literal(plainFallback)
                        .withStyle(Style.EMPTY.withColor(TextColor.fromRgb(n > 0 ? rgbs[n - 1] : CYAN))));
            }
        }
    }

    public static final class Pill {
        private final Dock dock;
        private final int rimRgb;
        private final List<Part> parts = new ArrayList<>(6);
        private int padLeft = PILL_PAD_LEFT;
        private int padRight = PILL_PAD_RIGHT;

        Pill(Dock dock, int rimRgb) {
            this.dock = dock;
            this.rimRgb = rimRgb;
        }

        public Pill padding(int left, int right) {
            this.padLeft = left;
            this.padRight = right;
            return this;
        }

        public Pill icon(String glyph, int rgb, String plainFallback) {
            parts.add(new IconPart(glyph, rgb, plainFallback));
            return this;
        }

        public Pill icon(String glyph, int rgb) {
            return icon(glyph, rgb, "");
        }

        public Pill text(String text, int rgb, boolean bold) {
            if (text != null && !text.isEmpty()) {
                parts.add(new TextPart(text, rgb, bold));
            }
            return this;
        }

        public Pill truncatedText(String text, int maxPx, int rgb, boolean bold) {
            if (text != null && !text.isEmpty()) {
                parts.add(new TextPart(NucleationHudAssets.truncateToPx(text, maxPx, bold), rgb, bold));
            }
            return this;
        }

        public Pill gap(int px) {
            if (px != 0) {
                parts.add(new GapPart(px));
            }
            return this;
        }

        /** Subtle inline divider dot inside a single pill (keeps compact HUDs sleek). */
        public Pill sep() {
            return gap(4).text("·", SLATE, false).gap(4);
        }

        /** Appends a compact multi-bar graph (oscilloscope, live probe signals, progress gauge, or timeline). */
        public Pill bars(int[] levels, int[] rgbs, String plainFallback) {
            if (levels != null && levels.length > 0) {
                parts.add(new BarsPart(levels, rgbs, plainFallback));
            }
            return this;
        }

        /** Convenience segmented progress/speed gauge ({@code count} bars filled proportionally to {@code frac}). */
        public Pill gauge(int count, float frac, int fillRgb, int emptyRgb, String plainFallback) {
            int[] levels = new int[count];
            int[] rgbs = new int[count];
            float clamped = Math.max(0.0f, Math.min(1.0f, frac));
            int lit = Math.round(clamped * count);
            for (int i = 0; i < count; i++) {
                boolean on = i < lit;
                levels[i] = on ? 8 : 1;
                rgbs[i] = on ? fillRgb : emptyRgb;
            }
            return bars(levels, rgbs, plainFallback);
        }

        /** Convenience timeline scrubber showing a glowing playhead inside {@code count} slots. */
        public Pill timeline(int count, int cursor, int total, int activeRgb, int trackRgb) {
            int[] levels = new int[count];
            int[] rgbs = new int[count];
            int slot = total <= 1 ? count - 1 : Math.max(0, Math.min(count - 1,
                    Math.round((cursor / (float) (total - 1)) * (count - 1))));
            for (int i = 0; i < count; i++) {
                if (i == slot) {
                    levels[i] = 10;
                    rgbs[i] = activeRgb;
                } else if (i < slot) {
                    levels[i] = 4;
                    rgbs[i] = MUTED;
                } else {
                    levels[i] = 1;
                    rgbs[i] = trackRgb;
                }
            }
            return bars(levels, rgbs, (cursor + 1) + "/" + total);
        }

        public Dock done() {
            if (!parts.isEmpty()) {
                dock.pills.add(this);
            }
            return dock;
        }

        private void appendGlassTo(MutableComponent out) {
            int innerW = 0;
            for (Part p : parts) {
                innerW += p.widthPx();
            }
            int totalW = Math.max(NucleationHudAssets.PILL_CAP_WIDTH * 2, padLeft + innerW + padRight);

            // 1. Dark obsidian-glass 9-slice backdrop
            out.append(Component.literal(NucleationHudAssets.composePillSlices(totalW, false)).withStyle(HUD_RAW));
            out.append(Component.literal(NucleationHudAssets.shift(-totalW)).withStyle(HUD_RAW));

            // 2. Dynamically tinted neon rim
            out.append(Component.literal(NucleationHudAssets.composePillSlices(totalW, true)).withStyle(graphic(rimRgb)));
            out.append(Component.literal(NucleationHudAssets.shift(-totalW + padLeft)).withStyle(HUD_RAW));

            // 3. Inner widgets
            for (Part p : parts) {
                p.appendGlass(out);
            }

            // 4. Right padding to align cursor cleanly at exact pill right edge
            int trailing = totalW - padLeft - innerW;
            if (trailing != 0) {
                out.append(Component.literal(NucleationHudAssets.shift(trailing)).withStyle(HUD_RAW));
            }
        }

        private void appendLayersTo(MutableComponent bgOut, MutableComponent rimOut, MutableComponent fgOut) {
            int innerW = 0;
            for (Part p : parts) {
                innerW += p.widthPx();
            }
            int totalW = Math.max(NucleationHudAssets.PILL_CAP_WIDTH * 2, padLeft + innerW + padRight);

            // Layer 1: Backdrop (exact width totalW)
            bgOut.append(Component.literal(NucleationHudAssets.composePillSlices(totalW, false)).withStyle(HUD_RAW));

            // Layer 2: Neon rim (exact width totalW)
            rimOut.append(Component.literal(NucleationHudAssets.composePillSlices(totalW, true)).withStyle(graphic(rimRgb)));

            // Layer 3: Foreground content padded to exact totalW so TextDisplay center-alignment matches 1:1!
            if (padLeft != 0) {
                fgOut.append(Component.literal(NucleationHudAssets.shift(padLeft)).withStyle(HUD_RAW));
            }
            for (Part p : parts) {
                p.appendGlass(fgOut);
            }
            int trailing = totalW - padLeft - innerW;
            if (trailing != 0) {
                fgOut.append(Component.literal(NucleationHudAssets.shift(trailing)).withStyle(HUD_RAW));
            }
        }

        private void appendPlainTo(MutableComponent out) {
            for (Part p : parts) {
                p.appendPlain(out);
            }
        }
    }
}
