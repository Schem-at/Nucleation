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

    public static final String SLOT_IDLE = HudSpriteAssets.SLOT_IDLE;
    public static final String SLOT_ACTIVE = HudSpriteAssets.SLOT_ACTIVE;
    public static final String SLOT_SWATCH = HudSpriteAssets.SLOT_SWATCH;
    public static final int SLOT_ADVANCE = HudSpriteAssets.SLOT_ADVANCE;

    public static final String SLOT_DIV = HudSpriteAssets.SLOT_DIV;
    public static final int DIV_ADVANCE = HudSpriteAssets.DIV_ADVANCE;
    public static final int ATLAS_SPRITE_ADVANCE = HudSpriteAssets.ATLAS_SPRITE_ADVANCE;

    public static final String TOOL_BUS = HudSpriteAssets.TOOL_BUS;
    public static final String TOOL_WP = HudSpriteAssets.TOOL_WP;
    public static final String TOOL_PROBE = HudSpriteAssets.TOOL_PROBE;
    public static final String TOOL_STACK = HudSpriteAssets.TOOL_STACK;
    public static final String TOOL_INSPECT = HudSpriteAssets.TOOL_INSPECT;
    public static final String TOOL_EQ_ON = HudSpriteAssets.TOOL_EQ_ON;
    public static final String TOOL_EQ_OFF = HudSpriteAssets.TOOL_EQ_OFF;
    public static final int TOOL_ADVANCE = HudSpriteAssets.TOOL_ADVANCE;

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
