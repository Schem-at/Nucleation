package io.schemat.nucleation.tick;

import com.mojang.math.Transformation;
import io.schemat.nucleation.tick.NucleationWandState.BusSettings;
import io.schemat.nucleation.tick.NucleationWandState.WandMode;
import net.minecraft.ChatFormatting;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.particles.DustParticleOptions;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.TextColor;
import net.minecraft.network.protocol.game.ClientboundAddEntityPacket;
import net.minecraft.network.protocol.game.ClientboundRemoveEntitiesPacket;
import net.minecraft.network.protocol.game.ClientboundSetEntityDataPacket;
import net.minecraft.network.syncher.SynchedEntityData;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;
import net.minecraft.util.Brightness;
import net.minecraft.world.entity.Display;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.item.ItemDisplayContext;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.CustomData;
import net.minecraft.world.item.component.CustomModelData;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.ButtonBlock;
import net.minecraft.world.level.block.PressurePlateBlock;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.Vec3;
import org.joml.Quaternionf;
import org.joml.Vector3f;

import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.Deque;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;

/**
 * Interactive Auto-Bus pin, ordered waypoint, per-player routing settings,
 * and packet-only 3D X-Ray shader bezel manager.
 *
 * <ul>
 *   <li><b>Left-click</b>: add source pin {@code S0, S1, ...}</li>
 *   <li><b>Shift + Left-click</b>: auto-scan contiguous horizontal source bus (1- or 2-block pitch, up to 32 pins)</li>
 *   <li><b>Right-click</b>: add destination pin {@code D0, D1, ...}</li>
 *   <li><b>Shift + Right-click</b>: auto-scan contiguous horizontal destination bus</li>
 *   <li><b>Path mode</b>: add/pop ordered control points {@code W0, W1, ...} + Shift+Right eyedropper pick</li>
 * </ul>
 */
public final class AutoBusWandManager {
    public static final String AUTOBUS_WAND_TAG = "nucleation_autobus_wand";
    public static final int MAX_BUS_PINS = 32;
    public static final int MAX_WAYPOINTS = 16;

    private static final long CLICK_DEBOUNCE_MS = 120L;
    private static final int PARTICLE_INTERVAL_TICKS = 12;
    private static final double PARTICLE_STEP_BLOCKS = 1.25;
    private static final int MAX_PARTICLES_PER_PLAYER = 96;

    private static final int SRC_COLOR_RGB = 0x26EBFF;
    private static final int DST_COLOR_RGB = 0xFFB829;
    private static final int WP_COLOR_RGB = 0xE066FF;
    private static final int FAIL_COLOR_RGB = 0xFF4B4B;
    private static final int SRC_BG_ARGB = 0xCC0A2833;
    private static final int DST_BG_ARGB = 0xCC332408;
    private static final int WP_BG_ARGB = 0xCC240B33;
    private static final int FAIL_BG_ARGB = 0xE63D0A0A;

    private static final int PIN_CID_SRC = 0;  // cyan
    private static final int PIN_CID_DST = 3;  // gold
    private static final int PIN_CID_WP = 6;   // violet/magenta
    private static final int PIN_CID_FAIL = 4; // crimson/coral alert
    private static final int PIN_SIGNAL_GLOW = 12;

    private static final Identifier PIN_MODEL_ID =
            Identifier.fromNamespaceAndPath("nucleation", "region_field");
    private static final Brightness MARKER_BRIGHTNESS = new Brightness(15, 15);
    private static final Brightness SHADER_BRIGHTNESS = new Brightness(15, 13);
    private static final Quaternionf IDENTITY_ROT = new Quaternionf();
    private static final Vector3f MARKER_SCALE = new Vector3f(1.0f, 1.0f, 1.0f);
    private static final Vector3f BEZEL_SCALE = new Vector3f(1.045f, 1.045f, 1.045f);
    private static final Vector3f WP_BEZEL_SCALE = new Vector3f(1.065f, 1.065f, 1.065f);
    private static final Vector3f FAIL_BEZEL_SCALE = new Vector3f(1.105f, 1.105f, 1.105f);

    private static final List<String> CARD_BLOCK_PRESETS = List.of(
            "smooth_stone", "white_concrete", "wool", "concrete", "terracotta"
    );
    private static final int[] CARD_MARGINS = { 4, 8, 12, 16 };
    private static final int[] CARD_REFRESHES = { 11, 13 };
    private static final int[] CARD_STAIR_CAPS = { 2, 4, 6 };

    private static final Set<Block> PIN_BLOCKS = Set.of(
            Blocks.REDSTONE_WIRE,
            Blocks.REPEATER,
            Blocks.COMPARATOR,
            Blocks.REDSTONE_LAMP,
            Blocks.REDSTONE_TORCH,
            Blocks.REDSTONE_WALL_TORCH,
            Blocks.REDSTONE_BLOCK,
            Blocks.TARGET,
            Blocks.LEVER,
            Blocks.OBSERVER
    );

    private static final Map<UUID, PinState> STATES = new ConcurrentHashMap<>();
    private static final BusSettings DEFAULT_SETTINGS = new BusSettings();
    private static long tickCounter = 0L;

    private AutoBusWandManager() {}

    private enum PinKind { SRC, DST, WP }

    private record UndoOp(PinKind kind, int addedCount) {}

    static final class PinState {
        ResourceKey<Level> dimension;
        final BusSettings settings = new BusSettings();
        final List<BlockPos> srcPins = new ArrayList<>();
        final List<BlockPos> dstPins = new ArrayList<>();
        final List<BlockPos> waypoints = new ArrayList<>();
        final List<NucleationCoreUi.FailedPin> failedPins = new ArrayList<>();
        final Deque<UndoOp> history = new ArrayDeque<>();
        final List<Integer> markerIds = new ArrayList<>();
        long lastPinEditSeq = 0L;
        long lastLeftClickMs = 0L;
        long lastRightClickMs = 0L;
    }

    public static boolean isAutoBusWand(ItemStack stack) {
        if (stack == null || stack.isEmpty()) {
            return false;
        }
        CustomData cd = stack.get(DataComponents.CUSTOM_DATA);
        if (cd == null) {
            return false;
        }
        CompoundTag tag = cd.copyTag();
        return tag.getBooleanOr(AUTOBUS_WAND_TAG, false);
    }

    public static ItemStack createWand() {
        return NucleationWandManager.createWand(WandMode.BUS);
    }

    public static void giveWand(CommandSourceStack src, ServerPlayer player) {
        NucleationWandManager.giveOrSwitch(src, player, WandMode.BUS);
    }

    public static void handleLeftClick(ServerPlayer player, ServerLevel level, BlockPos pos) {
        handleClick(player, level, pos, null, true);
    }

    public static void handleLeftClick(ServerPlayer player, ServerLevel level, BlockPos pos, Direction face) {
        handleClick(player, level, pos, face, true);
    }

    public static void handleRightClick(ServerPlayer player, ServerLevel level, BlockPos pos) {
        handleClick(player, level, pos, null, false);
    }

    public static void handleRightClick(ServerPlayer player, ServerLevel level, BlockPos pos, Direction face) {
        handleClick(player, level, pos, face, false);
    }

    public static boolean addPinAt(CommandSourceStack src, ServerPlayer player, boolean isSource, BlockPos pos) {
        ServerLevel level = player.level();
        PinState st = stateFor(player, level);
        addSinglePin(player, level, st, pos, isSource);
        List<BlockPos> target = isSource ? st.srcPins : st.dstPins;
        int idx = target.indexOf(pos);
        if (idx >= 0) {
            String prefix = isSource ? "S" : "D";
            NucleationUi.ok(src, String.format(
                    Locale.ROOT, "Pinned %s%d at (%s) · %dS / %dW / %dD",
                    prefix, idx, pos.toShortString(), st.srcPins.size(), st.waypoints.size(), st.dstPins.size()));
            return true;
        }
        return false;
    }

    // -------------------------------------------------------------------------
    // Ordered Waypoints (Control Points) & Eyedropper Block Picker
    // -------------------------------------------------------------------------

    public static void handleWaypointAdd(ServerPlayer player, ServerLevel level, BlockPos pos, Direction face) {
        BlockPos effectivePos = resolvePinPos(level, pos, face);
        addWaypointExact(player, level, effectivePos);
    }

    public static void addWaypointExact(ServerPlayer player, ServerLevel level, BlockPos pos) {
        PinState st = stateFor(player, level);
        if (st.waypoints.contains(pos)) {
            int idx = st.waypoints.indexOf(pos);
            showMiniToast(player, WP_COLOR_RGB, NucleationHudAssets.ICON_WAYPOINT,
                    "W" + idx + " already at " + pos.toShortString());
            return;
        }
        if (st.waypoints.size() >= MAX_WAYPOINTS) {
            showMiniToast(player, HudKit.CRIMSON, NucleationHudAssets.ICON_WARN,
                    "Waypoint limit (" + MAX_WAYPOINTS + ")");
            level.playSound(null, pos, SoundEvents.VILLAGER_NO, SoundSource.PLAYERS, 0.5f, 1.0f);
            return;
        }
        BlockPos immutable = pos.immutable();
        st.waypoints.add(immutable);
        st.failedPins.clear();
        st.history.push(new UndoOp(PinKind.WP, 1));
        st.lastPinEditSeq = AutoBusUndoDecision.nextActionSeq();
        redrawMarkers(player, level, st);
        int idx = st.waypoints.size() - 1;
        float pitch = 1.05f + Math.min(idx, 10) * 0.055f;
        level.playSound(null, pos, SoundEvents.AMETHYST_BLOCK_CHIME, SoundSource.PLAYERS, 0.55f, pitch);
        NucleationHudManager.refreshWandToolbar(player);
    }

    public static void addWaypointFromCommand(CommandSourceStack src, ServerPlayer player, BlockPos pos) {
        ServerLevel level = player.level();
        PinState st = stateFor(player, level);
        addWaypointExact(player, level, pos);
        int idx = st.waypoints.indexOf(pos);
        if (idx >= 0) {
            NucleationUi.ok(src, String.format(
                    Locale.ROOT, "Added waypoint W%d at (%s) · %d waypoint%s total",
                    idx, pos.toShortString(), st.waypoints.size(), st.waypoints.size() == 1 ? "" : "s"));
        }
    }

    public static void popWaypoint(ServerPlayer player) {
        PinState st = STATES.get(player.getUUID());
        if (st == null || st.waypoints.isEmpty()) {
            showMiniToast(player, HudKit.AMBER, NucleationHudAssets.ICON_WAYPOINT, "No waypoints to pop");
            return;
        }
        BlockPos removed = st.waypoints.remove(st.waypoints.size() - 1);
        pruneLastUndoFor(st.history, PinKind.WP);
        redrawMarkers(player, player.level(), st);
        player.level().playSound(null, removed, SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 0.85f);
        NucleationHudManager.refreshWandToolbar(player);
    }

    public static void popWaypoint(CommandSourceStack src, ServerPlayer player) {
        PinState st = STATES.get(player.getUUID());
        if (st == null || st.waypoints.isEmpty()) {
            NucleationUi.fail(src, "No waypoints to pop.");
            return;
        }
        BlockPos removed = st.waypoints.remove(st.waypoints.size() - 1);
        pruneLastUndoFor(st.history, PinKind.WP);
        redrawMarkers(player, player.level(), st);
        player.level().playSound(null, removed, SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 0.85f);
        NucleationHudManager.refreshWandToolbar(player);
        NucleationUi.ok(src, String.format(
                Locale.ROOT, "Popped waypoint (%s) · %d remaining.",
                removed.toShortString(), st.waypoints.size()));
    }

    public static void clearWaypoints(CommandSourceStack src, ServerPlayer player) {
        PinState st = STATES.get(player.getUUID());
        if (st == null || st.waypoints.isEmpty()) {
            NucleationUi.ok(src, "No waypoints to clear.");
            return;
        }
        int count = st.waypoints.size();
        st.waypoints.clear();
        st.history.removeIf(op -> op.kind == PinKind.WP);
        redrawMarkers(player, player.level(), st);
        player.level().playSound(null, player.blockPosition(), SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 0.8f);
        NucleationHudManager.refreshWandToolbar(player);
        NucleationUi.ok(src, "Cleared " + count + " waypoint" + (count == 1 ? "" : "s") + ".");
    }

    public static void listWaypoints(CommandSourceStack src, ServerPlayer player) {
        PinState st = STATES.get(player.getUUID());
        List<BlockPos> wps = st == null ? List.of() : st.waypoints;
        MutableComponent line = NucleationUi.brand()
                .append(Component.literal("Waypoints: ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(formatWaypointChain(wps))
                .append(Component.literal("  "))
                .append(NucleationUi.pill("+ WP Here", "/nuc bus wp add", "Add waypoint at your position", ChatFormatting.LIGHT_PURPLE))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Pop WP", "/nuc bus wp pop", "Remove last waypoint", ChatFormatting.YELLOW))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Clear WPs", "/nuc bus wp clear", "Remove all waypoints", ChatFormatting.RED));
        src.sendSuccess(() -> line, false);
    }

    public static void eyedropperPickBlock(ServerPlayer player, ServerLevel level, BlockPos pos) {
        BlockState state = level.getBlockState(pos);
        if (state.isAir()) {
            showMiniToast(player, HudKit.AMBER, NucleationHudAssets.ICON_WARN, "Cannot pick air");
            return;
        }
        String blockId = BuiltInRegistries.BLOCK.getKey(state.getBlock()).toString();
        PinState st = STATES.computeIfAbsent(player.getUUID(), k -> new PinState());
        try {
            st.settings.setOption("block", blockId);
        } catch (IllegalArgumentException e) {
            showMiniToast(player, HudKit.CRIMSON, NucleationHudAssets.ICON_WARN, e.getMessage());
            return;
        }
        level.playSound(null, pos, SoundEvents.AMETHYST_BLOCK_CHIME, SoundSource.PLAYERS, 0.65f, 1.48f);
        NucleationHudManager.refreshWandToolbar(player);
        showMiniToast(player, WP_COLOR_RGB, NucleationHudAssets.ICON_CUBE,
                "Carrier → " + st.settings.shortBlockLabel());
        player.sendSystemMessage(NucleationUi.brand()
                .append(Component.literal("Carrier block set to ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal(st.settings.shortBlockLabel()).withStyle(ChatFormatting.LIGHT_PURPLE, ChatFormatting.BOLD))
                .append(Component.literal("  "))
                .append(NucleationUi.pill("⚙ Config", "/nuc bus config", "Open Auto-Bus settings card", ChatFormatting.GOLD)));
    }

    // -------------------------------------------------------------------------
    // Per-Player Bus Settings & Interactive Chat Card
    // -------------------------------------------------------------------------

    public static BusSettings getSettings(UUID uuid) {
        PinState st = STATES.get(uuid);
        return st != null ? st.settings : DEFAULT_SETTINGS;
    }

    public static void setSetting(CommandSourceStack src, ServerPlayer player, String key, String value) {
        PinState st = STATES.computeIfAbsent(player.getUUID(), k -> new PinState());
        final String msg;
        try {
            msg = st.settings.setOption(key, value);
        } catch (IllegalArgumentException e) {
            NucleationUi.fail(src, e.getMessage());
            return;
        }
        player.level().playSound(null, player.blockPosition(),
                SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 1.28f);
        NucleationHudManager.refreshWandToolbar(player);
        src.sendSuccess(() -> NucleationUi.brand()
                .append(Component.literal(msg + "  ").withStyle(ChatFormatting.GREEN))
                .append(NucleationUi.pill("⚙ Config", "/nuc bus config", "View all Auto-Bus settings", ChatFormatting.GOLD))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("⚡ Route", "/nuc bus go", "Route bus with current settings", ChatFormatting.AQUA)), false);
    }

    public static void sendSettingsCard(ServerPlayer player) {
        PinState st = STATES.get(player.getUUID());
        BusSettings cfg = st != null ? st.settings : DEFAULT_SETTINGS;
        List<BlockPos> wps = st != null ? st.waypoints : List.of();
        int sCount = st != null ? st.srcPins.size() : 0;
        int dCount = st != null ? st.dstPins.size() : 0;

        String curBlock = cfg.supportBlock.startsWith("minecraft:")
                ? cfg.supportBlock.substring("minecraft:".length())
                : cfg.supportBlock;

        player.sendSystemMessage(NucleationUi.brand()
                .append(Component.literal("Auto-Bus Settings ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal("· " + sCount + "S·" + wps.size() + "W·" + dCount + "D")
                        .withStyle(ChatFormatting.GRAY)));

        // Row 1: Carrier block presets
        MutableComponent blocksRow = Component.literal("  Carrier: ").withStyle(ChatFormatting.GRAY);
        for (int i = 0; i < CARD_BLOCK_PRESETS.size(); i++) {
            String preset = CARD_BLOCK_PRESETS.get(i);
            boolean active = curBlock.equalsIgnoreCase(preset);
            String label = switch (preset) {
                case "wool", "concrete", "terracotta" -> preset + "*";
                default -> preset;
            };
            if (i > 0) blocksRow.append(NucleationUi.sp());
            blocksRow.append(NucleationUi.pill(
                    label,
                    "/nuc bus set block " + preset,
                    "Set carrier block to " + label,
                    active ? ChatFormatting.AQUA : ChatFormatting.DARK_GRAY));
        }
        player.sendSystemMessage(blocksRow);

        // Row 2: Equalize & Margin
        MutableComponent eqMarginRow = Component.literal("  Equalize: ").withStyle(ChatFormatting.GRAY)
                .append(NucleationUi.pill("ON", "/nuc bus set equalize true", "Match delay across all lanes",
                        cfg.equalize ? ChatFormatting.GREEN : ChatFormatting.DARK_GRAY))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("OFF", "/nuc bus set equalize false", "Shortest path per lane",
                        !cfg.equalize ? ChatFormatting.RED : ChatFormatting.DARK_GRAY))
                .append(Component.literal("  |  Margin: ").withStyle(ChatFormatting.GRAY));
        for (int i = 0; i < CARD_MARGINS.length; i++) {
            int m = CARD_MARGINS[i];
            if (i > 0) eqMarginRow.append(NucleationUi.sp());
            eqMarginRow.append(NucleationUi.pill(
                    String.valueOf(m),
                    "/nuc bus set margin " + m,
                    "Set capture margin to " + m + " blocks",
                    cfg.margin == m ? ChatFormatting.AQUA : ChatFormatting.DARK_GRAY));
        }
        player.sendSystemMessage(eqMarginRow);

        // Row 3: Refresh & Stair Cap
        MutableComponent refStairRow = Component.literal("  Refresh: ").withStyle(ChatFormatting.GRAY);
        for (int i = 0; i < CARD_REFRESHES.length; i++) {
            int r = CARD_REFRESHES[i];
            if (i > 0) refStairRow.append(NucleationUi.sp());
            refStairRow.append(NucleationUi.pill(
                    String.valueOf(r),
                    "/nuc bus set refresh " + r,
                    "Repeater spacing limit: " + r,
                    cfg.refresh == r ? ChatFormatting.AQUA : ChatFormatting.DARK_GRAY));
        }
        refStairRow.append(Component.literal("  |  Stairs: ").withStyle(ChatFormatting.GRAY));
        for (int i = 0; i < CARD_STAIR_CAPS.length; i++) {
            int sc = CARD_STAIR_CAPS[i];
            if (i > 0) refStairRow.append(NucleationUi.sp());
            refStairRow.append(NucleationUi.pill(
                    String.valueOf(sc),
                    "/nuc bus set staircap " + sc,
                    "Max staircase step height: " + sc,
                    cfg.stairCap == sc ? ChatFormatting.AQUA : ChatFormatting.DARK_GRAY));
        }
        player.sendSystemMessage(refStairRow);

        // Row 3b: Floor Painting & Anti-Twist
        MutableComponent smartRow = Component.literal("  Floor: ").withStyle(ChatFormatting.GRAY)
                .append(NucleationUi.pill("AUTO", "/nuc bus set paintfloor auto", "Paint floor for wool/concrete/terracotta",
                        cfg.paintFloor == null ? ChatFormatting.AQUA : ChatFormatting.DARK_GRAY))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("ON", "/nuc bus set paintfloor on", "Always paint solid floor under routed lanes",
                        Boolean.TRUE.equals(cfg.paintFloor) ? ChatFormatting.GREEN : ChatFormatting.DARK_GRAY))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("OFF", "/nuc bus set paintfloor off", "Air-only bridging (keep existing floor blocks)",
                        Boolean.FALSE.equals(cfg.paintFloor) ? ChatFormatting.RED : ChatFormatting.DARK_GRAY))
                .append(Component.literal("  |  Anti-Twist: ").withStyle(ChatFormatting.GRAY))
                .append(NucleationUi.pill("ON", "/nuc bus set antitwist on", "Auto-untwist crossed bus endpoints",
                        cfg.antiTwist ? ChatFormatting.GREEN : ChatFormatting.DARK_GRAY))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("OFF", "/nuc bus set antitwist off", "Preserve exact S→D pairing (3D crossovers)",
                        !cfg.antiTwist ? ChatFormatting.RED : ChatFormatting.DARK_GRAY));
        player.sendSystemMessage(smartRow);

        // Row 3c: Analog Signal-Strength & 3D Bridges
        MutableComponent modeRow = Component.literal("  Analog: ").withStyle(ChatFormatting.GRAY)
                .append(NucleationUi.pill("ON", "/nuc bus set analog on", "Comparator zero-loss signal-strength (0..15) mode",
                        cfg.analog ? ChatFormatting.LIGHT_PURPLE : ChatFormatting.DARK_GRAY))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("OFF", "/nuc bus set analog off", "Digital repeater mode (boosts to 15)",
                        !cfg.analog ? ChatFormatting.AQUA : ChatFormatting.DARK_GRAY))
                .append(Component.literal("  |  3D Bridges: ").withStyle(ChatFormatting.GRAY))
                .append(NucleationUi.pill("ON", "/nuc bus set bridge on", "Allow 3D over/under bridges & 0-tick glass towers",
                        cfg.bridge ? ChatFormatting.GREEN : ChatFormatting.DARK_GRAY))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("OFF", "/nuc bus set bridge off", "Keep routing flat/planar when possible",
                        !cfg.bridge ? ChatFormatting.RED : ChatFormatting.DARK_GRAY));
        player.sendSystemMessage(modeRow);

        // Row 4: Waypoints + actions
        MutableComponent wpRow = Component.literal("  Waypoints: ").withStyle(ChatFormatting.GRAY)
                .append(formatWaypointChain(wps));
        player.sendSystemMessage(wpRow);

        MutableComponent actRow = Component.literal("  ")
                .append(NucleationUi.pill("+ WP Here", "/nuc bus wp add", "Drop waypoint at your feet", ChatFormatting.LIGHT_PURPLE))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Pop WP", "/nuc bus wp pop", "Pop last waypoint", ChatFormatting.YELLOW))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Clear WPs", "/nuc bus wp clear", "Clear all waypoints", ChatFormatting.RED))
                .append(NucleationUi.sp())
                .append(NucleationUi.primaryPill("⚡ Route", "/nuc bus go", "Route bus now", ChatFormatting.GREEN));
        player.sendSystemMessage(actRow);
    }

    private static MutableComponent formatWaypointChain(List<BlockPos> wps) {
        if (wps.isEmpty()) {
            return Component.literal("none").withStyle(ChatFormatting.DARK_GRAY);
        }
        MutableComponent out = Component.empty();
        for (int i = 0; i < wps.size(); i++) {
            if (i > 0) {
                out.append(Component.literal(" → ").withStyle(ChatFormatting.DARK_GRAY));
            }
            BlockPos p = wps.get(i);
            out.append(Component.literal("W" + i)
                    .withStyle(s -> s.withColor(TextColor.fromRgb(WP_COLOR_RGB)).withBold(true)))
                    .append(Component.literal(" (" + p.getX() + "," + p.getY() + "," + p.getZ() + ")")
                            .withStyle(ChatFormatting.GRAY));
        }
        return out;
    }

    // -------------------------------------------------------------------------
    // Pin Clicking & Auto-Scan
    // -------------------------------------------------------------------------

    private static BlockPos resolvePinPos(ServerLevel level, BlockPos clickedPos, Direction face) {
        if (face != Direction.UP) {
            return clickedPos;
        }
        BlockState state = level.getBlockState(clickedPos);
        Block block = state.getBlock();
        boolean isRedstoneComponent = PIN_BLOCKS.contains(block)
                || block instanceof ButtonBlock
                || block instanceof PressurePlateBlock;
        if (!isRedstoneComponent && !state.isAir()) {
            return clickedPos.above();
        }
        return clickedPos;
    }

    private static void handleClick(
            ServerPlayer player,
            ServerLevel level,
            BlockPos pos,
            Direction face,
            boolean isSource
    ) {
        PinState st = stateFor(player, level);
        long now = System.currentTimeMillis();
        if (isSource) {
            if (now - st.lastLeftClickMs < CLICK_DEBOUNCE_MS) return;
            st.lastLeftClickMs = now;
        } else {
            if (now - st.lastRightClickMs < CLICK_DEBOUNCE_MS) return;
            st.lastRightClickMs = now;
        }

        BlockPos effectivePos = resolvePinPos(level, pos, face);
        if (player.isShiftKeyDown()) {
            autoScanAndAdd(player, level, st, effectivePos, isSource);
        } else {
            addSinglePin(player, level, st, effectivePos, isSource);
        }
    }

    private static PinState stateFor(ServerPlayer player, ServerLevel level) {
        PinState st = STATES.computeIfAbsent(player.getUUID(), k -> new PinState());
        if (st.dimension == null || !st.dimension.equals(level.dimension())) {
            destroyMarkers(player, st);
            st.srcPins.clear();
            st.dstPins.clear();
            st.waypoints.clear();
            st.history.clear();
            st.dimension = level.dimension();
        }
        return st;
    }

    private static void addSinglePin(
            ServerPlayer player,
            ServerLevel level,
            PinState st,
            BlockPos pos,
            boolean isSource
    ) {
        List<BlockPos> target = isSource ? st.srcPins : st.dstPins;
        String prefix = isSource ? "S" : "D";

        if (target.contains(pos)) {
            showMiniToast(player, HudKit.AMBER, NucleationHudAssets.ICON_WARN,
                    prefix + target.indexOf(pos) + " already at " + pos.toShortString());
            return;
        }
        if (target.size() >= MAX_BUS_PINS) {
            showMiniToast(player, HudKit.CRIMSON, NucleationHudAssets.ICON_WARN,
                    "Pin limit (" + MAX_BUS_PINS + ")");
            level.playSound(null, pos, SoundEvents.VILLAGER_NO, SoundSource.PLAYERS, 0.5f, 1.0f);
            return;
        }

        BlockPos immutable = pos.immutable();
        target.add(immutable);
        st.failedPins.clear();
        st.history.push(new UndoOp(isSource ? PinKind.SRC : PinKind.DST, 1));
        st.lastPinEditSeq = AutoBusUndoDecision.nextActionSeq();
        redrawMarkers(player, level, st);

        int idx = target.size() - 1;
        float pitch = 0.9f + Math.min(idx, 12) * 0.06f;
        level.playSound(null, pos, SoundEvents.EXPERIENCE_ORB_PICKUP, SoundSource.PLAYERS, 0.5f, pitch);
        NucleationHudManager.refreshWandToolbar(player);

        // Immediate support hint when pinning above a non-sturdy or transparent block.
        BlockState atState = level.getBlockState(pos);
        if (atState.isAir()) {
            BlockPos belowPos = pos.below();
            BlockState belowState = level.getBlockState(belowPos);
            if (!belowState.isAir()) {
                boolean sturdyTop = belowState.isFaceSturdy(level, belowPos, Direction.UP);
                if (!sturdyTop) {
                    String blkName = BuiltInRegistries.BLOCK.getKey(belowState.getBlock()).getPath();
                    showMiniToast(player, HudKit.AMBER, NucleationHudAssets.ICON_WARN,
                            prefix + idx + " on " + blkName + " (not sturdy for dust)");
                } else if (!belowState.isRedstoneConductor(level, belowPos)) {
                    String blkName = BuiltInRegistries.BLOCK.getKey(belowState.getBlock()).getPath();
                    showMiniToast(player, isSource ? SRC_COLOR_RGB : DST_COLOR_RGB, NucleationHudAssets.ICON_BOLT,
                            prefix + idx + " on " + blkName + " (uphill diode)");
                }
            }
        }
    }

    private static void autoScanAndAdd(
            ServerPlayer player,
            ServerLevel level,
            PinState st,
            BlockPos origin,
            boolean isSource
    ) {
        BlockState seedState = level.getBlockState(origin);
        Block seedBlock = seedState.getBlock();
        boolean seedIsPin = PIN_BLOCKS.contains(seedBlock);

        Direction look = player.getDirection();
        Direction primaryAxis = (look.getAxis() == Direction.Axis.X) ? Direction.SOUTH : Direction.EAST;
        Direction secondaryAxis = (primaryAxis == Direction.EAST) ? Direction.SOUTH : Direction.EAST;

        ScanResult best = scanBestAxis(level, origin, seedBlock, seedIsPin, primaryAxis);
        ScanResult alt = scanBestAxis(level, origin, seedBlock, seedIsPin, secondaryAxis);
        if (alt.pins.size() > best.pins.size()) {
            best = alt;
        }

        List<BlockPos> target = isSource ? st.srcPins : st.dstPins;
        int added = 0;
        for (BlockPos p : best.pins) {
            if (target.size() >= MAX_BUS_PINS) {
                break;
            }
            if (!target.contains(p)) {
                target.add(p.immutable());
                added++;
            }
        }
        if (added > 0) {
            st.failedPins.clear();
            st.history.push(new UndoOp(isSource ? PinKind.SRC : PinKind.DST, added));
            st.lastPinEditSeq = AutoBusUndoDecision.nextActionSeq();
        }
        redrawMarkers(player, level, st);

        String side = isSource ? "S" : "D";
        int col = isSource ? SRC_COLOR_RGB : DST_COLOR_RGB;
        if (added > 0) {
            level.playSound(null, origin, SoundEvents.AMETHYST_BLOCK_CHIME, SoundSource.PLAYERS, 0.7f, 1.3f);
            showMiniToast(player, col, NucleationHudAssets.ICON_BOLT,
                    "Scanned +" + added + side + " (p" + best.pitch + ") · "
                            + st.srcPins.size() + "S·" + st.waypoints.size() + "W·" + st.dstPins.size() + "D");
        } else {
            showMiniToast(player, HudKit.AMBER, NucleationHudAssets.ICON_WARN,
                    "No new " + side + " pins here");
        }
    }

    private record ScanResult(List<BlockPos> pins, int pitch) {}

    private static ScanResult scanBestAxis(
            ServerLevel level,
            BlockPos origin,
            Block seedBlock,
            boolean seedIsPin,
            Direction axisDir
    ) {
        List<BlockPos> pitch2 = scanDirection(level, origin, seedBlock, seedIsPin, axisDir, 2);
        List<BlockPos> pitch1 = scanDirection(level, origin, seedBlock, seedIsPin, axisDir, 1);
        if (pitch2.size() >= 2 && pitch2.size() >= pitch1.size()) {
            return new ScanResult(pitch2, 2);
        }
        if (pitch1.size() >= pitch2.size()) {
            return new ScanResult(pitch1, 1);
        }
        return new ScanResult(pitch2, 2);
    }

    private static List<BlockPos> scanDirection(
            ServerLevel level,
            BlockPos origin,
            Block seedBlock,
            boolean seedIsPin,
            Direction axisDir,
            int pitch
    ) {
        List<BlockPos> found = new ArrayList<>();
        found.add(origin.immutable());
        int dx = axisDir.getStepX() * pitch;
        int dz = axisDir.getStepZ() * pitch;

        for (int step = 1; step < MAX_BUS_PINS; step++) {
            BlockPos p = origin.offset(dx * step, 0, dz * step);
            if (!matchesBusPin(level.getBlockState(p), seedBlock, seedIsPin)) {
                break;
            }
            found.add(p.immutable());
        }
        for (int step = 1; step < MAX_BUS_PINS && found.size() < MAX_BUS_PINS; step++) {
            BlockPos p = origin.offset(-dx * step, 0, -dz * step);
            if (!matchesBusPin(level.getBlockState(p), seedBlock, seedIsPin)) {
                break;
            }
            found.add(p.immutable());
        }
        Comparator<BlockPos> cmp = axisDir.getAxis() == Direction.Axis.X
                ? Comparator.comparingInt(BlockPos::getX)
                : Comparator.comparingInt(BlockPos::getZ);
        found.sort(cmp);
        return found;
    }

    private static boolean matchesBusPin(BlockState candidate, Block seedBlock, boolean seedIsPin) {
        if (candidate.isAir()) {
            return false;
        }
        Block cb = candidate.getBlock();
        if (cb == seedBlock) {
            return true;
        }
        return seedIsPin && PIN_BLOCKS.contains(cb);
    }

    // -------------------------------------------------------------------------
    // State Accessors & List / Undo / Swap / Clear
    // -------------------------------------------------------------------------

    public static List<BlockPos> getSrcPins(UUID playerUuid) {
        PinState st = STATES.get(playerUuid);
        return st == null ? List.of() : List.copyOf(st.srcPins);
    }

    public static List<BlockPos> getDstPins(UUID playerUuid) {
        PinState st = STATES.get(playerUuid);
        return st == null ? List.of() : List.copyOf(st.dstPins);
    }

    public static List<BlockPos> getWaypoints(UUID playerUuid) {
        PinState st = STATES.get(playerUuid);
        return st == null ? List.of() : List.copyOf(st.waypoints);
    }

    public static List<int[]> getWaypointArrays(UUID playerUuid) {
        PinState st = STATES.get(playerUuid);
        if (st == null || st.waypoints.isEmpty()) {
            return List.of();
        }
        List<int[]> out = new ArrayList<>(st.waypoints.size());
        for (BlockPos p : st.waypoints) {
            out.add(new int[]{ p.getX(), p.getY(), p.getZ() });
        }
        return out;
    }

    public static ResourceKey<Level> getDimension(UUID playerUuid) {
        PinState st = STATES.get(playerUuid);
        return st == null ? null : st.dimension;
    }

    public static void setFailedPins(ServerPlayer player, ServerLevel level, List<NucleationCoreUi.FailedPin> failed) {
        if (player == null || level == null) return;
        PinState st = stateFor(player, level);
        st.failedPins.clear();
        if (failed != null && !failed.isEmpty()) {
            st.failedPins.addAll(failed);
        }
        redrawMarkers(player, level, st);
    }

    public static void clearFailedPins(ServerPlayer player) {
        if (player == null) return;
        PinState st = STATES.get(player.getUUID());
        if (st == null || st.failedPins.isEmpty()) return;
        st.failedPins.clear();
        redrawMarkers(player, player.level(), st);
    }

    public static BusSettings getOrCreateSettings(UUID uuid) {
        return STATES.computeIfAbsent(uuid, k -> new PinState()).settings;
    }

    public static void clear(ServerPlayer player, boolean notify) {
        PinState st = STATES.get(player.getUUID());
        if (st != null) {
            destroyMarkers(player, st);
            st.srcPins.clear();
            st.dstPins.clear();
            st.waypoints.clear();
            st.failedPins.clear();
            st.history.clear();
        }
        NucleationHudManager.refreshWandToolbar(player);
        if (notify) {
            player.level().playSound(null, player.blockPosition(),
                    SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 0.8f);
            NucleationUi.ok(player.createCommandSourceStack(),
                    "Cleared all Auto-Bus pins, waypoints & markers (settings kept).");
        }
    }

    public static void undoLast(CommandSourceStack src, ServerPlayer player) {
        UUID pid = player.getUUID();
        PinState st = STATES.get(pid);
        AutoBusUndoDecision.UndoAction action = resolveUndoAction(pid);
        switch (action) {
            case CANCEL_BUS_GHOST -> {
                PlacementGhostManager.cancelGhost(player, true);
                clearFailedPins(player);
                player.level().playSound(null, player.blockPosition(),
                        SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 0.8f);
                NucleationUi.ok(src, "Cancelled active Auto-Bus preview.");
            }
            case UNDO_BUS_PASTE -> {
                int res = PlacementGhostManager.undoLastPaste(player);
                clearFailedPins(player);
                if (res == 0) {
                    NucleationUi.fail(src, "Nothing to undo.");
                }
            }
            case UNDO_PIN -> {
                if (st == null || st.history.isEmpty()) {
                    NucleationUi.fail(src, "No Auto-Bus preview, pasted bus, pins, or waypoints to undo.");
                    return;
                }
                UndoOp op = st.history.pop();
                List<BlockPos> list = switch (op.kind) {
                    case SRC -> st.srcPins;
                    case DST -> st.dstPins;
                    case WP -> st.waypoints;
                };
                int removed = 0;
                for (int i = 0; i < op.addedCount && !list.isEmpty(); i++) {
                    list.remove(list.size() - 1);
                    removed++;
                }
                st.failedPins.clear();
                redrawMarkers(player, player.level(), st);
                NucleationHudManager.refreshWandToolbar(player);
                player.level().playSound(null, player.blockPosition(),
                        SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 0.9f);
                String label = switch (op.kind) {
                    case SRC -> "source pin";
                    case DST -> "dest pin";
                    case WP -> "waypoint";
                };
                NucleationUi.ok(src, String.format(
                        Locale.ROOT, "Removed %d %s%s (%dS / %dW / %dD remaining).",
                        removed, label, removed == 1 ? "" : "s",
                        st.srcPins.size(), st.waypoints.size(), st.dstPins.size()));
            }
            case NONE -> NucleationUi.fail(src, "No Auto-Bus preview, pasted bus, pins, or waypoints to undo.");
        }
    }

    static AutoBusUndoDecision.UndoAction resolveUndoAction(UUID playerUuid) {
        PinState st = STATES.get(playerUuid);
        boolean hasBusGhost = PlacementGhostManager.hasActiveBusGhost(playerUuid);
        long topBusPasteSeq = PlacementGhostManager.topBusUndoSeq(playerUuid);
        boolean hasPinHistory = st != null && !st.history.isEmpty();
        long lastPinSeq = st != null ? st.lastPinEditSeq : 0L;
        return AutoBusUndoDecision.resolveBusUndo(
                hasBusGhost,
                topBusPasteSeq >= 0L,
                topBusPasteSeq,
                hasPinHistory,
                lastPinSeq
        );
    }

    static void addPinForTest(UUID playerUuid, boolean isSource, BlockPos pos) {
        PinState st = STATES.computeIfAbsent(playerUuid, k -> new PinState());
        (isSource ? st.srcPins : st.dstPins).add(pos.immutable());
        st.failedPins.clear();
        st.history.push(new UndoOp(isSource ? PinKind.SRC : PinKind.DST, 1));
        st.lastPinEditSeq = AutoBusUndoDecision.nextActionSeq();
    }

    static void clearPinsForTest(UUID playerUuid) {
        PinState st = STATES.get(playerUuid);
        if (st != null) {
            st.srcPins.clear();
            st.dstPins.clear();
            st.waypoints.clear();
            st.failedPins.clear();
            st.history.clear();
        }
    }

    static void resetAllForTest() {
        STATES.clear();
    }

    public static void swapDest(CommandSourceStack src, ServerPlayer player) {
        PinState st = STATES.get(player.getUUID());
        if (st == null || st.dstPins.size() < 2) {
            NucleationUi.fail(src, "Need at least 2 destination pins to swap order.");
            return;
        }
        Collections.reverse(st.dstPins);
        st.failedPins.clear();
        st.lastPinEditSeq = AutoBusUndoDecision.nextActionSeq();
        redrawMarkers(player, player.level(), st);
        player.level().playSound(null, player.blockPosition(),
                SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 1.25f);
        NucleationUi.ok(src, "Reversed destination pin order (D0 ↔ D" + (st.dstPins.size() - 1) + ") to untwist bus.");
    }

    public static void listPins(CommandSourceStack src, ServerPlayer player) {
        PinState st = STATES.get(player.getUUID());
        if (st == null || (st.srcPins.isEmpty() && st.dstPins.isEmpty() && st.waypoints.isEmpty())) {
            src.sendSuccess(() -> NucleationUi.brand()
                    .append(Component.literal("No Auto-Bus pins placed yet.  ").withStyle(ChatFormatting.GRAY))
                    .append(NucleationUi.primaryPill("Wand", "/nuc wand bus", "Get the Nucleation Wand", ChatFormatting.GOLD)), false);
            return;
        }
        MutableComponent head = NucleationUi.brand()
                .append(Component.literal("Auto-Bus Pins ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(st.srcPins.size() + "S").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                .append(Component.literal(" → ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal(st.waypoints.size() + "W")
                        .withStyle(s -> s.withColor(TextColor.fromRgb(WP_COLOR_RGB)).withBold(true)))
                .append(Component.literal(" → ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal(st.dstPins.size() + "D  ").withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD))
                .append(NucleationUi.primaryPill("⚡ Route", "/nuc bus go", "Route bus with current settings", ChatFormatting.GREEN))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("⚙ Config", "/nuc bus config", "Auto-Bus settings & waypoints", ChatFormatting.GOLD))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("⇄ Swap D", "/nuc bus swap", "Reverse destination order", ChatFormatting.YELLOW))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Undo", "/nuc bus undo", "Pop last pin/scan/waypoint", ChatFormatting.GRAY))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Clear", "/nuc bus clear", "Clear all pins & waypoints", ChatFormatting.RED));
        src.sendSuccess(() -> head, false);

        int rows = Math.max(st.srcPins.size(), st.dstPins.size());
        for (int i = 0; i < rows; i++) {
            MutableComponent row = Component.literal("  ");
            if (i < st.srcPins.size()) {
                BlockPos p = st.srcPins.get(i);
                row.append(Component.literal("S" + i).withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                        .append(Component.literal(" (" + p.toShortString() + ")").withStyle(ChatFormatting.GRAY));
            } else {
                row.append(Component.literal("S" + i + " (missing)").withStyle(ChatFormatting.RED));
            }
            row.append(Component.literal("  →  ").withStyle(ChatFormatting.DARK_GRAY));
            if (i < st.dstPins.size()) {
                BlockPos p = st.dstPins.get(i);
                row.append(Component.literal("D" + i).withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD))
                        .append(Component.literal(" (" + p.toShortString() + ")").withStyle(ChatFormatting.GRAY));
            } else {
                row.append(Component.literal("D" + i + " (missing)").withStyle(ChatFormatting.RED));
            }
            src.sendSuccess(() -> row, false);
        }
        if (!st.waypoints.isEmpty()) {
            src.sendSuccess(() -> Component.literal("  via: ").withStyle(ChatFormatting.DARK_GRAY)
                    .append(formatWaypointChain(st.waypoints)), false);
        }
    }

    public static void onPlayerDisconnect(UUID uuid) {
        STATES.remove(uuid);
    }

    // -------------------------------------------------------------------------
    // Periodic Corridor Dust Trail (while holding wand in BUS / PATH mode)
    // -------------------------------------------------------------------------

    public static void onServerTick(MinecraftServer server) {
        tickCounter++;
        if (STATES.isEmpty() || (tickCounter % PARTICLE_INTERVAL_TICKS) != 0L) {
            return;
        }
        for (Map.Entry<UUID, PinState> entry : STATES.entrySet()) {
            PinState st = entry.getValue();
            if (st.srcPins.isEmpty() && st.dstPins.isEmpty() && st.waypoints.isEmpty()) {
                continue;
            }
            ServerPlayer player = server.getPlayerList().getPlayer(entry.getKey());
            if (player == null || st.dimension == null || !st.dimension.equals(player.level().dimension())) {
                continue;
            }
            ItemStack held = player.getMainHandItem();
            if (!NucleationWandManager.isNucleationWand(held)) {
                continue;
            }
            WandMode mode = NucleationWandManager.getMode(held);
            if (mode != WandMode.BUS && mode != WandMode.PATH) {
                continue;
            }
            emitCorridorTrail(player, st);
        }
    }

    private static void emitCorridorTrail(ServerPlayer player, PinState st) {
        List<Vec3> path = new ArrayList<>(st.waypoints.size() + 2);
        if (!st.srcPins.isEmpty()) {
            path.add(averageCenter(st.srcPins));
        }
        for (BlockPos wp : st.waypoints) {
            path.add(new Vec3(wp.getX() + 0.5, wp.getY() + 0.6, wp.getZ() + 0.5));
        }
        if (!st.dstPins.isEmpty()) {
            path.add(averageCenter(st.dstPins));
        }
        if (path.size() < 2) {
            return;
        }

        ServerLevel level = player.level();
        DustParticleOptions dust = new DustParticleOptions(
                st.waypoints.isEmpty() ? SRC_COLOR_RGB : WP_COLOR_RGB,
                st.waypoints.isEmpty() ? 0.8f : 0.9f);

        int emitted = 0;
        for (int s = 0; s < path.size() - 1 && emitted < MAX_PARTICLES_PER_PLAYER; s++) {
            Vec3 a = path.get(s);
            Vec3 b = path.get(s + 1);
            double dist = a.distanceTo(b);
            if (dist < 0.5) {
                continue;
            }
            int steps = Math.max(1, (int) Math.floor(dist / PARTICLE_STEP_BLOCKS));
            for (int i = 1; i <= steps && emitted < MAX_PARTICLES_PER_PLAYER; i++) {
                double t = i / (double) (steps + 1);
                double x = a.x + (b.x - a.x) * t;
                double y = a.y + (b.y - a.y) * t;
                double z = a.z + (b.z - a.z) * t;
                level.sendParticles(player, dust, true, false, x, y, z, 1, 0, 0, 0, 0);
                emitted++;
            }
        }
    }

    private static Vec3 averageCenter(List<BlockPos> pins) {
        double sx = 0.0, sy = 0.0, sz = 0.0;
        for (BlockPos p : pins) {
            sx += p.getX() + 0.5;
            sy += p.getY() + 0.6;
            sz += p.getZ() + 0.5;
        }
        double inv = 1.0 / pins.size();
        return new Vec3(sx * inv, sy * inv, sz * inv);
    }

    // -------------------------------------------------------------------------
    // Packet-Only Badges + 3D X-Ray Shader Pin/Waypoint Bezels (style == 9)
    // -------------------------------------------------------------------------

    private static void redrawMarkers(ServerPlayer player, ServerLevel level, PinState st) {
        destroyMarkers(player, st);
        boolean hasShader = NucleationPackServer.isReady()
                && NucleationPackServer.hasPackLoaded(player.getUUID());
        int srcEncoded = NucleationShaderSource.encodeProbePin(
                PIN_CID_SRC, PIN_SIGNAL_GLOW, NucleationShaderSource.PIN_STATE_PROBE);
        int dstEncoded = NucleationShaderSource.encodeProbePin(
                PIN_CID_DST, PIN_SIGNAL_GLOW, NucleationShaderSource.PIN_STATE_PROBE);
        int wpEncoded = NucleationShaderSource.encodeProbePin(
                PIN_CID_WP, PIN_SIGNAL_GLOW, NucleationShaderSource.PIN_STATE_BREAKPOINT_ARMED);
        int failEncoded = NucleationShaderSource.encodeProbePin(
                PIN_CID_FAIL, 15, NucleationShaderSource.PIN_STATE_BREAKPOINT_HIT);

        for (int i = 0; i < st.srcPins.size(); i++) {
            BlockPos pos = st.srcPins.get(i);
            spawnTextBadge(player, level, st, pos, "S" + i, SRC_COLOR_RGB, SRC_BG_ARGB, 1.35);
            if (hasShader) {
                spawnShaderBezel(player, level, st, pos, srcEncoded, BEZEL_SCALE);
            }
        }
        for (int i = 0; i < st.dstPins.size(); i++) {
            BlockPos pos = st.dstPins.get(i);
            spawnTextBadge(player, level, st, pos, "D" + i, DST_COLOR_RGB, DST_BG_ARGB, 1.35);
            if (hasShader) {
                spawnShaderBezel(player, level, st, pos, dstEncoded, BEZEL_SCALE);
            }
        }
        for (int i = 0; i < st.waypoints.size(); i++) {
            BlockPos pos = st.waypoints.get(i);
            spawnTextBadge(player, level, st, pos, "W" + i, WP_COLOR_RGB, WP_BG_ARGB, 1.35);
            if (hasShader) {
                spawnShaderBezel(player, level, st, pos, wpEncoded, WP_BEZEL_SCALE);
            }
        }
        for (NucleationCoreUi.FailedPin fp : st.failedPins) {
            BlockPos pos = new BlockPos(fp.x(), fp.y(), fp.z());
            spawnTextBadge(player, level, st, pos, fp.shortBadgeText(), FAIL_COLOR_RGB, FAIL_BG_ARGB, 1.92);
            if (hasShader) {
                spawnShaderBezel(player, level, st, pos, failEncoded, FAIL_BEZEL_SCALE);
            }
        }
    }

    private static void spawnTextBadge(
            ServerPlayer player,
            ServerLevel level,
            PinState st,
            BlockPos pos,
            String label,
            int rgb,
            int bgArgb,
            double yOffset
    ) {
        Display.TextDisplay td = new Display.TextDisplay(EntityTypes.TEXT_DISPLAY, level);
        td.setPos(pos.getX() + 0.5, pos.getY() + yOffset, pos.getZ() + 0.5);
        td.setBillboardConstraints(Display.BillboardConstraints.CENTER);
        td.setBrightnessOverride(MARKER_BRIGHTNESS);
        td.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                IDENTITY_ROT,
                MARKER_SCALE,
                IDENTITY_ROT
        ));
        td.setLineWidth(220);
        td.setBackgroundColor(bgArgb);
        td.setViewRange(8.0f);
        td.setWidth(0.0f);
        td.setHeight(0.0f);
        td.setShadowRadius(0.0f);
        td.setShadowStrength(0.0f);
        td.setText(Component.literal(label).withStyle(s -> s.withColor(TextColor.fromRgb(rgb)).withBold(true)));
        sendDisplaySpawn(player, td);
        st.markerIds.add(td.getId());
    }

    private static void spawnShaderBezel(
            ServerPlayer player,
            ServerLevel level,
            PinState st,
            BlockPos pos,
            int encodedColor,
            Vector3f scale
    ) {
        Display.ItemDisplay d = new Display.ItemDisplay(EntityTypes.ITEM_DISPLAY, level);
        d.setPos(pos.getX() + 0.5, pos.getY() + 0.5, pos.getZ() + 0.5);
        d.setItemTransform(ItemDisplayContext.NONE);
        d.setBrightnessOverride(SHADER_BRIGHTNESS);
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                IDENTITY_ROT,
                scale,
                IDENTITY_ROT
        ));
        ItemStack stack = new ItemStack(Items.PAPER);
        stack.set(DataComponents.ITEM_MODEL, PIN_MODEL_ID);
        stack.set(DataComponents.CUSTOM_MODEL_DATA,
                new CustomModelData(List.of(), List.of(), List.of(),
                        NucleationShaderSource.uniformBoxColors(encodedColor)));
        d.setItemStack(stack);
        d.setViewRange(6.0f);
        d.setWidth(0.0f);
        d.setHeight(0.0f);
        d.setShadowRadius(0.0f);
        d.setShadowStrength(0.0f);
        sendDisplaySpawn(player, d);
        st.markerIds.add(d.getId());
    }

    private static void sendDisplaySpawn(ServerPlayer player, Display entity) {
        player.connection.send(new ClientboundAddEntityPacket(
                entity.getId(),
                entity.getUUID(),
                entity.getX(),
                entity.getY(),
                entity.getZ(),
                0.0f,
                0.0f,
                entity.getType(),
                0,
                Vec3.ZERO,
                0.0
        ));
        List<SynchedEntityData.DataValue<?>> all = entity.getEntityData().getNonDefaultValues();
        if (all != null && !all.isEmpty()) {
            player.connection.send(new ClientboundSetEntityDataPacket(entity.getId(), all));
        }
    }

    private static void destroyMarkers(ServerPlayer player, PinState st) {
        if (st.markerIds.isEmpty()) {
            return;
        }
        int[] ids = new int[st.markerIds.size()];
        for (int i = 0; i < ids.length; i++) {
            ids[i] = st.markerIds.get(i);
        }
        st.markerIds.clear();
        if (player != null && player.connection != null) {
            player.connection.send(new ClientboundRemoveEntitiesPacket(ids));
        }
    }

    private static void pruneLastUndoFor(Deque<UndoOp> history, PinKind kind) {
        var it = history.iterator();
        while (it.hasNext()) {
            if (it.next().kind == kind) {
                it.remove();
                return;
            }
        }
    }

    private static void showMiniToast(ServerPlayer player, int rgb, String icon, String text) {
        HudKit.Dock dock = HudKit.dock()
                .pill(rgb)
                    .icon(icon, rgb, "⚡")
                    .gap(3)
                    .text(text, HudKit.WHITE, false)
                .done();
        NucleationHudManager.showToast(player, dock, 35);
    }
}
