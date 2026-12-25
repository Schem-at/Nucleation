package io.schemat.nucleation.tick;

import com.mojang.math.Transformation;
import net.minecraft.ChatFormatting;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.component.DataComponents;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.TextColor;
import net.minecraft.network.protocol.game.ClientboundAddEntityPacket;
import net.minecraft.network.protocol.game.ClientboundRemoveEntitiesPacket;
import net.minecraft.network.protocol.game.ClientboundSetEntityDataPacket;
import net.minecraft.network.syncher.SynchedEntityData;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;
import net.minecraft.util.Brightness;
import net.minecraft.world.entity.Display;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.CustomData;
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
 * Interactive Auto-Bus pin selection wand and packet-only floating pin marker manager.
 *
 * <ul>
 *   <li><b>Left-click</b>: add source pin {@code S0, S1, ...}</li>
 *   <li><b>Shift + Left-click</b>: auto-scan contiguous horizontal source bus (1- or 2-block pitch, up to 32 pins)</li>
 *   <li><b>Right-click</b>: add destination pin {@code D0, D1, ...}</li>
 *   <li><b>Shift + Right-click</b>: auto-scan contiguous horizontal destination bus</li>
 * </ul>
 */
public final class AutoBusWandManager {
    public static final String AUTOBUS_WAND_TAG = "nucleation_autobus_wand";
    public static final int MAX_BUS_PINS = 32;

    private static final long CLICK_DEBOUNCE_MS = 120L;
    private static final int SRC_COLOR_RGB = 0x26EBFF;
    private static final int DST_COLOR_RGB = 0xFFB829;
    private static final int SRC_BG_ARGB = 0xCC0A2833;
    private static final int DST_BG_ARGB = 0xCC332408;
    private static final Brightness MARKER_BRIGHTNESS = new Brightness(15, 15);
    private static final Quaternionf IDENTITY_ROT = new Quaternionf();
    private static final Vector3f MARKER_SCALE = new Vector3f(1.0f, 1.0f, 1.0f);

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

    private AutoBusWandManager() {}

    private record UndoOp(boolean isSource, int addedCount) {}

    static final class PinState {
        ResourceKey<Level> dimension;
        final List<BlockPos> srcPins = new ArrayList<>();
        final List<BlockPos> dstPins = new ArrayList<>();
        final Deque<UndoOp> history = new ArrayDeque<>();
        final List<Integer> markerIds = new ArrayList<>();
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
        ItemStack wand = new ItemStack(Items.AMETHYST_SHARD);
        CompoundTag tag = new CompoundTag();
        tag.putBoolean(AUTOBUS_WAND_TAG, true);
        wand.set(DataComponents.CUSTOM_DATA, CustomData.of(tag));
        wand.set(DataComponents.CUSTOM_NAME, Component.literal("⚡ Nucleation Auto-Bus Wand")
                .withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD));
        wand.set(DataComponents.ENCHANTMENT_GLINT_OVERRIDE, true);
        return wand;
    }

    public static void giveWand(CommandSourceStack src, ServerPlayer player) {
        player.getInventory().add(createWand());
        player.level().playSound(null, player.blockPosition(),
                SoundEvents.AMETHYST_BLOCK_CHIME, SoundSource.PLAYERS, 0.6f, 1.35f);
        NucleationUi.ok(src, "Auto-Bus Wand ready!");
        src.sendSuccess(() -> Component.literal("  ")
                .append(Component.literal("Left").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                .append(Component.literal(": S pin · ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal("Shift+Left").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                .append(Component.literal(": scan S bus · ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal("Right").withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD))
                .append(Component.literal(": D pin · ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal("Shift+Right").withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD))
                .append(Component.literal(": scan D bus").withStyle(ChatFormatting.GRAY)), false);
        src.sendSuccess(() -> Component.literal("  ")
                .append(NucleationUi.pill("⚡ Route", "/nuc route go", "Route pins with equalized delay", ChatFormatting.GREEN))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("⇄ Swap D", "/nuc route swap", "Reverse destination pin order", ChatFormatting.YELLOW))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Undo", "/nuc route undo", "Pop last pin or scanned bus", ChatFormatting.GRAY))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Clear", "/nuc route clear", "Clear all pins & markers", ChatFormatting.RED)), false);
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
                    Locale.ROOT, "Pinned %s%d at (%s) · %dS / %dD",
                    prefix, idx, pos.toShortString(), st.srcPins.size(), st.dstPins.size()));
            return true;
        }
        return false;
    }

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
        ChatFormatting col = isSource ? ChatFormatting.AQUA : ChatFormatting.GOLD;

        if (target.contains(pos)) {
            player.sendOverlayMessage(Component.literal(
                    "Pin " + prefix + target.indexOf(pos) + " already set at " + pos.toShortString())
                    .withStyle(ChatFormatting.YELLOW));
            return;
        }
        if (target.size() >= MAX_BUS_PINS) {
            player.sendOverlayMessage(Component.literal(
                    "Auto-Bus pin limit reached (" + MAX_BUS_PINS + ")")
                    .withStyle(ChatFormatting.RED));
            level.playSound(null, pos, SoundEvents.VILLAGER_NO, SoundSource.PLAYERS, 0.5f, 1.0f);
            return;
        }

        BlockPos immutable = pos.immutable();
        target.add(immutable);
        st.history.push(new UndoOp(isSource, 1));
        redrawMarkers(player, level, st);

        int idx = target.size() - 1;
        float pitch = 0.9f + Math.min(idx, 12) * 0.06f;
        level.playSound(null, pos, SoundEvents.EXPERIENCE_ORB_PICKUP, SoundSource.PLAYERS, 0.5f, pitch);
        player.sendOverlayMessage(Component.literal(String.format(
                Locale.ROOT, "⚡ %s%d set (%s) · %dS / %dD",
                prefix, idx, pos.toShortString(), st.srcPins.size(), st.dstPins.size()))
                .withStyle(col, ChatFormatting.BOLD));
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

        // Prefer the horizontal axis perpendicular to where the player is looking.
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
            st.history.push(new UndoOp(isSource, added));
        }
        redrawMarkers(player, level, st);

        String side = isSource ? "source" : "dest";
        ChatFormatting col = isSource ? ChatFormatting.AQUA : ChatFormatting.GOLD;
        if (added > 0) {
            level.playSound(null, origin, SoundEvents.AMETHYST_BLOCK_CHIME, SoundSource.PLAYERS, 0.7f, 1.3f);
            player.sendOverlayMessage(Component.literal(String.format(
                    Locale.ROOT, "⚡ Auto-Bus: scanned %d %s pin%s (pitch %d) · %dS / %dD",
                    added, side, added == 1 ? "" : "s", best.pitch, st.srcPins.size(), st.dstPins.size()))
                    .withStyle(col, ChatFormatting.BOLD));
        } else {
            player.sendOverlayMessage(Component.literal(
                    "Auto-Bus: no new matching " + side + " pins found here")
                    .withStyle(ChatFormatting.YELLOW));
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
        // Prefer pitch 2 when it finds >= 2 pins and pitch 1 doesn't strictly beat it with contiguous non-empty matches
        // (pitch 2 is the canonical redstone bus lane spacing!).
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

        // Scan positive direction
        for (int step = 1; step < MAX_BUS_PINS; step++) {
            BlockPos p = origin.offset(dx * step, 0, dz * step);
            if (!matchesBusPin(level.getBlockState(p), seedBlock, seedIsPin)) {
                break;
            }
            found.add(p.immutable());
        }
        // Scan negative direction
        for (int step = 1; step < MAX_BUS_PINS && found.size() < MAX_BUS_PINS; step++) {
            BlockPos p = origin.offset(-dx * step, 0, -dz * step);
            if (!matchesBusPin(level.getBlockState(p), seedBlock, seedIsPin)) {
                break;
            }
            found.add(p.immutable());
        }
        // Deterministic spatial ordering along the scan axis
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

    public static List<BlockPos> getSrcPins(UUID playerUuid) {
        PinState st = STATES.get(playerUuid);
        return st == null ? List.of() : List.copyOf(st.srcPins);
    }

    public static List<BlockPos> getDstPins(UUID playerUuid) {
        PinState st = STATES.get(playerUuid);
        return st == null ? List.of() : List.copyOf(st.dstPins);
    }

    public static ResourceKey<Level> getDimension(UUID playerUuid) {
        PinState st = STATES.get(playerUuid);
        return st == null ? null : st.dimension;
    }

    public static void clear(ServerPlayer player, boolean notify) {
        PinState st = STATES.remove(player.getUUID());
        if (st != null) {
            destroyMarkers(player, st);
        }
        if (notify) {
            player.level().playSound(null, player.blockPosition(),
                    SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 0.8f);
            NucleationUi.ok(player.createCommandSourceStack(), "Cleared all Auto-Bus pins & markers.");
        }
    }

    public static void undoLast(CommandSourceStack src, ServerPlayer player) {
        PinState st = STATES.get(player.getUUID());
        if (st == null || st.history.isEmpty()) {
            NucleationUi.fail(src, "No Auto-Bus pins to undo.");
            return;
        }
        UndoOp op = st.history.pop();
        List<BlockPos> list = op.isSource ? st.srcPins : st.dstPins;
        int removed = 0;
        for (int i = 0; i < op.addedCount && !list.isEmpty(); i++) {
            list.remove(list.size() - 1);
            removed++;
        }
        redrawMarkers(player, player.level(), st);
        player.level().playSound(null, player.blockPosition(),
                SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 0.9f);
        NucleationUi.ok(src, String.format(
                Locale.ROOT, "Removed %d %s pin%s (%dS / %dD remaining).",
                removed, op.isSource ? "source" : "dest", removed == 1 ? "" : "s",
                st.srcPins.size(), st.dstPins.size()));
    }

    public static void swapDest(CommandSourceStack src, ServerPlayer player) {
        PinState st = STATES.get(player.getUUID());
        if (st == null || st.dstPins.size() < 2) {
            NucleationUi.fail(src, "Need at least 2 destination pins to swap order.");
            return;
        }
        Collections.reverse(st.dstPins);
        redrawMarkers(player, player.level(), st);
        player.level().playSound(null, player.blockPosition(),
                SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.45f, 1.25f);
        NucleationUi.ok(src, "Reversed destination pin order (D0 ↔ D" + (st.dstPins.size() - 1) + ") to untwist bus.");
    }

    public static void listPins(CommandSourceStack src, ServerPlayer player) {
        PinState st = STATES.get(player.getUUID());
        if (st == null || (st.srcPins.isEmpty() && st.dstPins.isEmpty())) {
            src.sendSuccess(() -> NucleationUi.brand()
                    .append(Component.literal("No Auto-Bus pins placed yet.  ").withStyle(ChatFormatting.GRAY))
                    .append(NucleationUi.primaryPill("Wand", "/nuc route wand", "Get the Auto-Bus Wand", ChatFormatting.GOLD)), false);
            return;
        }
        MutableComponent head = NucleationUi.brand()
                .append(Component.literal("Auto-Bus Pins ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(st.srcPins.size() + "S").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                .append(Component.literal(" → ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal(st.dstPins.size() + "D  ").withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD))
                .append(NucleationUi.primaryPill("⚡ Route", "/nuc route go", "Route bus with equalized delay", ChatFormatting.GREEN))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("⇄ Swap D", "/nuc route swap", "Reverse destination order", ChatFormatting.YELLOW))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Undo", "/nuc route undo", "Pop last pin/scan", ChatFormatting.GRAY))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Clear", "/nuc route clear", "Clear all pins", ChatFormatting.RED));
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
    }

    public static void onPlayerDisconnect(UUID uuid) {
        STATES.remove(uuid);
    }

    private static void redrawMarkers(ServerPlayer player, ServerLevel level, PinState st) {
        destroyMarkers(player, st);
        for (int i = 0; i < st.srcPins.size(); i++) {
            spawnMarker(player, level, st, st.srcPins.get(i), "S" + i, SRC_COLOR_RGB, SRC_BG_ARGB);
        }
        for (int i = 0; i < st.dstPins.size(); i++) {
            spawnMarker(player, level, st, st.dstPins.get(i), "D" + i, DST_COLOR_RGB, DST_BG_ARGB);
        }
    }

    private static void spawnMarker(
            ServerPlayer player,
            ServerLevel level,
            PinState st,
            BlockPos pos,
            String label,
            int rgb,
            int bgArgb
    ) {
        Display.TextDisplay td = new Display.TextDisplay(EntityTypes.TEXT_DISPLAY, level);
        td.setPos(pos.getX() + 0.5, pos.getY() + 1.35, pos.getZ() + 0.5);
        td.setBillboardConstraints(Display.BillboardConstraints.CENTER);
        td.setBrightnessOverride(MARKER_BRIGHTNESS);
        td.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                IDENTITY_ROT,
                MARKER_SCALE,
                IDENTITY_ROT
        ));
        td.setLineWidth(120);
        td.setBackgroundColor(bgArgb);
        td.setViewRange(8.0f);
        td.setWidth(0.0f);
        td.setHeight(0.0f);
        td.setShadowRadius(0.0f);
        td.setShadowStrength(0.0f);
        td.setText(Component.literal(label).withStyle(s -> s.withColor(TextColor.fromRgb(rgb)).withBold(true)));
        player.connection.send(new ClientboundAddEntityPacket(
                td.getId(),
                td.getUUID(),
                td.getX(),
                td.getY(),
                td.getZ(),
                0.0f,
                0.0f,
                td.getType(),
                0,
                Vec3.ZERO,
                0.0
        ));
        List<SynchedEntityData.DataValue<?>> all = td.getEntityData().getNonDefaultValues();
        if (all != null && !all.isEmpty()) {
            player.connection.send(new ClientboundSetEntityDataPacket(td.getId(), all));
        }
        st.markerIds.add(td.getId());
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
}
