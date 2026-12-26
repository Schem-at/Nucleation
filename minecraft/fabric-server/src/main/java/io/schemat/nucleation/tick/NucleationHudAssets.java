package io.schemat.nucleation.tick;

import net.minecraft.network.chat.FontDescription;
import net.minecraft.resources.Identifier;

import java.io.IOException;
import java.util.Map;

/**
 * Fabric thin wrapper over shared pure-Java {@link HudSpriteAssets} (in {@code :common}),
 * exposing Minecraft's {@link FontDescription} handle for {@code nucleation:hud}.
 */
public final class NucleationHudAssets {
    public static final Identifier HUD_FONT_ID =
            Identifier.fromNamespaceAndPath("nucleation", "hud");
    public static final FontDescription HUD_FONT =
            new FontDescription.Resource(HUD_FONT_ID);

    public static final int PILL_CAP_WIDTH = HudSpriteAssets.PILL_CAP_WIDTH;
    public static final String ICON_BOLT = HudSpriteAssets.ICON_BOLT;
    public static final String ICON_PAUSE = HudSpriteAssets.ICON_PAUSE;
    public static final String ICON_WARP = HudSpriteAssets.ICON_WARP;
    public static final String ICON_SLOW = HudSpriteAssets.ICON_SLOW;
    public static final String ICON_WARN = HudSpriteAssets.ICON_WARN;
    public static final String ICON_REC = HudSpriteAssets.ICON_REC;
    public static final String ICON_CUBE = HudSpriteAssets.ICON_CUBE;
    public static final String ICON_SAVE = HudSpriteAssets.ICON_SAVE;
    public static final String ICON_PROBE = HudSpriteAssets.ICON_PROBE;
    public static final String ICON_COMPASS = HudSpriteAssets.ICON_COMPASS;
    public static final String ICON_WAYPOINT = HudSpriteAssets.ICON_WAYPOINT;
    public static final int ICON_ADVANCE = HudSpriteAssets.ICON_ADVANCE;
    public static final int BAR_ADVANCE = HudSpriteAssets.BAR_ADVANCE;
    public static final int SCOPE_BAR_COUNT = HudSpriteAssets.SCOPE_BAR_COUNT;

    private NucleationHudAssets() {}

    public static String shift(int px) {
        return HudSpriteAssets.shift(px);
    }

    public static String composePillSlices(int totalWidthPx, boolean rim) {
        return HudSpriteAssets.composePillSlices(totalWidthPx, rim);
    }

    public static String barGlyph(int level) {
        return HudSpriteAssets.barGlyph(level);
    }

    public static int measureText(String s, boolean bold) {
        return HudSpriteAssets.measureText(s, bold);
    }

    public static String truncateToPx(String s, int maxPx, boolean bold) {
        return HudSpriteAssets.truncateToPx(s, maxPx, bold);
    }

    public static void addPackEntries(Map<String, byte[]> files) throws IOException {
        HudSpriteAssets.addPackEntries(files);
    }
}
