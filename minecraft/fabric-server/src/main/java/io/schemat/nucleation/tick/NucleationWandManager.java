package io.schemat.nucleation.tick;

import io.schemat.nucleation.tick.NucleationWandState.WandMode;
import net.minecraft.ChatFormatting;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.TextColor;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;
import net.minecraft.world.InteractionResult;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.CustomData;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.phys.Vec3;

import java.util.Map;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;

/**
 * Unified Nucleation Omni-Wand ({@code /nuc wand}) integrating Auto-Bus pinning,
 * Control Point waypoints + eyedropper block picking, Redstone Probes/Breakpoints,
 * Auto-Stack quick box selection, and Blockpedia Inspect/DRC in one {@code F}-cyclable tool.
 */
public final class NucleationWandManager {
    public static final String WAND_TAG = "nucleation_wand";
    public static final String WAND_MODE_TAG = "nucleation_wand_mode";

    private static final long AIR_CLICK_DEBOUNCE_MS = 140L;
    private static final long BLOCK_CLICK_DEBOUNCE_MS = 110L;
    private static final double AIR_WAYPOINT_DISTANCE = 5.0;

    private static final Map<UUID, StackSelection> STACK_SELECTIONS = new ConcurrentHashMap<>();
    private static final Map<UUID, Long> LAST_AIR_CLICK_MS = new ConcurrentHashMap<>();
    private static final Map<UUID, Long> LAST_BLOCK_CLICK_MS = new ConcurrentHashMap<>();

    private record StackSelection(ResourceKey<Level> dimension, BlockPos pos1, BlockPos pos2) {
        StackSelection withPos1(ResourceKey<Level> dim, BlockPos p) {
            BlockPos nextPos2 = (dimension != null && dimension.equals(dim)) ? pos2 : null;
            return new StackSelection(dim, p.immutable(), nextPos2);
        }

        StackSelection withPos2(ResourceKey<Level> dim, BlockPos p) {
            BlockPos nextPos1 = (dimension != null && dimension.equals(dim)) ? pos1 : null;
            return new StackSelection(dim, nextPos1, p.immutable());
        }

        BoundingBox toBox(ResourceKey<Level> dim) {
            if (dimension == null || !dimension.equals(dim) || pos1 == null || pos2 == null) {
                return null;
            }
            return BoundingBox.fromCorners(pos1, pos2);
        }
    }

    private NucleationWandManager() {}

    /**
     * Recognizes the unified Omni-Wand as well as legacy Auto-Bus and Probe wands
     * so existing items in player inventories keep working seamlessly.
     */
    public static boolean isNucleationWand(ItemStack stack) {
        if (stack == null || stack.isEmpty()) {
            return false;
        }
        CustomData cd = stack.get(DataComponents.CUSTOM_DATA);
        if (cd == null) {
            return false;
        }
        CompoundTag tag = cd.copyTag();
        return tag.getBooleanOr(WAND_TAG, false)
                || tag.getBooleanOr(AutoBusWandManager.AUTOBUS_WAND_TAG, false)
                || tag.getBooleanOr(NucleationTickMod.PROBE_WAND_TAG, false);
    }

    public static WandMode getMode(ItemStack stack) {
        if (stack == null || stack.isEmpty()) {
            return WandMode.BUS;
        }
        CustomData cd = stack.get(DataComponents.CUSTOM_DATA);
        if (cd == null) {
            return WandMode.BUS;
        }
        CompoundTag tag = cd.copyTag();
        String raw = tag.getStringOr(WAND_MODE_TAG, "");
        WandMode parsed = WandMode.fromString(raw);
        if (parsed != null) {
            return parsed;
        }
        if (tag.getBooleanOr(NucleationTickMod.PROBE_WAND_TAG, false)
                && !tag.getBooleanOr(AutoBusWandManager.AUTOBUS_WAND_TAG, false)) {
            return WandMode.PROBE;
        }
        return WandMode.BUS;
    }

    public static void setMode(ItemStack stack, WandMode mode) {
        if (stack == null || stack.isEmpty() || mode == null) {
            return;
        }
        CustomData existing = stack.get(DataComponents.CUSTOM_DATA);
        CompoundTag tag = existing != null ? existing.copyTag() : new CompoundTag();
        tag.putBoolean(WAND_TAG, true);
        tag.putString(WAND_MODE_TAG, mode.id());
        stack.set(DataComponents.CUSTOM_DATA, CustomData.of(tag));
        stack.set(DataComponents.ITEM_MODEL, Identifier.fromNamespaceAndPath("nucleation", mode.itemModelId()));
        stack.set(DataComponents.CUSTOM_NAME, formatWandName(mode));
        stack.set(DataComponents.ENCHANTMENT_GLINT_OVERRIDE, false);
    }

    public static ItemStack createWand(WandMode mode) {
        WandMode eff = mode != null ? mode : WandMode.BUS;
        ItemStack wand = new ItemStack(Items.AMETHYST_SHARD);
        CompoundTag tag = new CompoundTag();
        tag.putBoolean(WAND_TAG, true);
        tag.putString(WAND_MODE_TAG, eff.id());
        wand.set(DataComponents.CUSTOM_DATA, CustomData.of(tag));
        wand.set(DataComponents.ITEM_MODEL, Identifier.fromNamespaceAndPath("nucleation", eff.itemModelId()));
        wand.set(DataComponents.CUSTOM_NAME, formatWandName(eff));
        wand.set(DataComponents.ENCHANTMENT_GLINT_OVERRIDE, false);
        return wand;
    }

    private static Component formatWandName(WandMode mode) {
        return Component.literal("⚡ Nucleation Wand · " + mode.label())
                .withStyle(s -> s
                        .withColor(TextColor.fromRgb(mode.color()))
                        .withBold(true)
                        .withItalic(false));
    }

    /**
     * Gives the Omni-Wand in {@code requestedMode} (default {@link WandMode#BUS}),
     * or switches the mode in-place when the player is already holding one.
     */
    public static void giveOrSwitch(CommandSourceStack src, ServerPlayer player, WandMode requestedMode) {
        ItemStack held = player.getMainHandItem();
        if (isNucleationWand(held)) {
            WandMode target = requestedMode != null ? requestedMode : getMode(held);
            if (requestedMode != null) {
                setMode(held, target);
                playModeChime(player, target, false);
                NucleationHudManager.refreshWandToolbar(player);
            }
            sendCheatSheet(src, target, requestedMode != null);
            return;
        }
        WandMode target = requestedMode != null ? requestedMode : WandMode.BUS;
        player.getInventory().add(createWand(target));
        playModeChime(player, target, false);
        sendCheatSheet(src, target, false);
        NucleationHudManager.refreshWandToolbar(player);
    }

    /** Cycles the held Omni-Wand mode ({@code F} forward, {@code Shift+F} backward). */
    public static void cycleMode(ServerPlayer player, boolean reverse) {
        if (player == null) {
            return;
        }
        ItemStack held = player.getMainHandItem();
        if (!isNucleationWand(held)) {
            return;
        }
        WandMode next = reverse ? getMode(held).prev() : getMode(held).next();
        setMode(held, next);
        playModeChime(player, next, reverse);
        NucleationHudManager.refreshWandToolbar(player);
    }

    private static void playModeChime(ServerPlayer player, WandMode mode, boolean reverse) {
        float base = reverse ? 1.18f : 1.02f;
        float step = reverse ? -0.06f : 0.06f;
        float pitch = Math.max(0.65f, Math.min(1.85f, base + step * mode.ordinal()));
        player.level().playSound(null, player.blockPosition(),
                SoundEvents.AMETHYST_BLOCK_CHIME, SoundSource.PLAYERS, 0.55f, pitch);
    }

    private static void sendCheatSheet(CommandSourceStack src, WandMode active, boolean switched) {
        String verb = switched ? "Switched to " : "Nucleation Wand ready · ";
        MutableComponent line1 = NucleationUi.brand()
                .append(Component.literal(verb).withStyle(ChatFormatting.GRAY))
                .append(Component.literal(active.label())
                        .withStyle(s -> s.withColor(TextColor.fromRgb(active.color())).withBold(true)))
                .append(Component.literal("  ·  ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal(active.hint()).withStyle(ChatFormatting.WHITE));
        src.sendSuccess(() -> line1, false);

        MutableComponent line2 = Component.literal("  ")
                .append(Component.literal("F").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                .append(Component.literal("/").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal("Shift+F").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                .append(Component.literal(": cycle  ").withStyle(ChatFormatting.GRAY));
        for (WandMode m : WandMode.values()) {
            boolean isCur = m == active;
            line2.append(NucleationUi.pill(
                    m.shortLabel(),
                    "/nuc wand " + m.id(),
                    m.label() + " — " + m.hint(),
                    isCur ? modeFormatting(m) : ChatFormatting.DARK_GRAY))
                    .append(NucleationUi.sp());
        }
        line2.append(NucleationUi.pill("⚙ Config", "/nuc bus config", "Auto-Bus settings & waypoints", ChatFormatting.GOLD));
        src.sendSuccess(() -> line2, false);
    }

    private static ChatFormatting modeFormatting(WandMode mode) {
        return switch (mode) {
            case BUS -> ChatFormatting.AQUA;
            case PATH -> ChatFormatting.LIGHT_PURPLE;
            case PROBE -> ChatFormatting.GREEN;
            case STACK -> ChatFormatting.GOLD;
            case INSPECT -> ChatFormatting.WHITE;
        };
    }

    // -------------------------------------------------------------------------
    // Per-Mode Interaction Dispatch
    // -------------------------------------------------------------------------

    public static void handleLeftClickBlock(ServerPlayer player, ServerLevel level, BlockPos pos, Direction face) {
        WandMode mode = getMode(player.getMainHandItem());
        switch (mode) {
            case BUS -> AutoBusWandManager.handleLeftClick(player, level, pos, face);
            case PATH -> {
                if (debounceBlock(player.getUUID())) return;
                AutoBusWandManager.handleWaypointAdd(player, level, pos, face);
            }
            case PROBE -> {
                if (debounceBlock(player.getUUID())) return;
                handleProbeClick(player, level, pos);
            }
            case STACK -> {
                if (debounceBlock(player.getUUID())) return;
                setStackPos(player, level, pos, true);
            }
            case INSPECT -> {
                if (debounceBlock(player.getUUID())) return;
                NucleationCoreCommands.inspectBlockAt(player, level, pos);
            }
        }
    }

    public static void handleRightClickBlock(ServerPlayer player, ServerLevel level, BlockPos pos, Direction face) {
        WandMode mode = getMode(player.getMainHandItem());
        switch (mode) {
            case BUS -> AutoBusWandManager.handleRightClick(player, level, pos, face);
            case PATH -> {
                if (debounceBlock(player.getUUID())) return;
                if (player.isShiftKeyDown()) {
                    AutoBusWandManager.eyedropperPickBlock(player, level, pos);
                } else {
                    AutoBusWandManager.popWaypoint(player);
                }
            }
            case PROBE -> {
                if (debounceBlock(player.getUUID())) return;
                handleProbeClick(player, level, pos);
            }
            case STACK -> {
                if (debounceBlock(player.getUUID())) return;
                setStackPos(player, level, pos, false);
            }
            case INSPECT -> {
                if (debounceBlock(player.getUUID())) return;
                NucleationCoreCommands.inspectAndDrcForWand(player);
            }
        }
    }

    public static InteractionResult handleRightClickAir(ServerPlayer player, ServerLevel level) {
        WandMode mode = getMode(player.getMainHandItem());
        if (mode == WandMode.PROBE) {
            return InteractionResult.PASS;
        }
        long now = System.currentTimeMillis();
        Long prev = LAST_AIR_CLICK_MS.put(player.getUUID(), now);
        if (prev != null && now - prev < AIR_CLICK_DEBOUNCE_MS) {
            return InteractionResult.SUCCESS;
        }
        switch (mode) {
            case BUS -> {
                if (player.isShiftKeyDown()) {
                    AutoBusWandManager.sendSettingsCard(player);
                } else {
                    NucleationCoreCommands.triggerRouteFromWand(player);
                }
            }
            case PATH -> {
                Vec3 ahead = player.getEyePosition().add(player.getLookAngle().scale(AIR_WAYPOINT_DISTANCE));
                BlockPos wp = BlockPos.containing(ahead);
                AutoBusWandManager.addWaypointExact(player, level, wp);
            }
            case STACK -> NucleationCoreCommands.triggerAutoStackFromWand(player, getStackSelection(player));
            case INSPECT -> NucleationCoreCommands.inspectAndDrcForWand(player);
            default -> {
                return InteractionResult.PASS;
            }
        }
        return InteractionResult.SUCCESS;
    }

    /** Shared Probe / Breakpoint click logic (used by both legacy probe wand and Omni-Wand PROBE mode). */
    public static void handleProbeClick(ServerPlayer sp, ServerLevel level, BlockPos pos) {
        RegionEngine r = NucleationRegionManager.findContaining(level, pos);
        if (r == null) {
            HudKit.Dock dock = HudKit.dock()
                    .pill(HudKit.AMBER)
                        .icon(NucleationHudAssets.ICON_WARN, HudKit.AMBER, "⚠")
                        .gap(3)
                        .text("Outside any bound region", HudKit.AMBER, false)
                    .done();
            NucleationHudManager.showToast(sp, dock, 45);
            return;
        }
        int existing = r.findProbeChannelAt(pos);
        if (sp.isShiftKeyDown()) {
            int ch = existing;
            if (ch <= 0) {
                String path = BuiltInRegistries.BLOCK.getKey(level.getBlockState(pos).getBlock()).getPath();
                String label = ProbeScopeModel.abbreviateBlockName(path);
                ch = r.addProbe(level, pos, label);
            }
            if (r.isBreakpointArmed() && r.getBreakpointChannel() == ch) {
                r.clearBreakpoint(level);
                level.playSound(null, pos, SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.5f, 0.75f);
                HudKit.Dock dock = HudKit.dock()
                        .pill(HudKit.AMBER)
                            .icon(NucleationHudAssets.ICON_PAUSE, HudKit.AMBER, "🎯")
                            .gap(3)
                            .text("Break OFF", HudKit.AMBER, true)
                            .gap(4)
                            .text("CH" + ch, ProbeScopeOverlay.channelColorRgb(ch), true)
                        .done();
                NucleationHudManager.showToast(sp, dock, 45);
            } else {
                String sum = r.armBreakpoint(level, ch, ProbeScopeModel.MODE_RISING, 0);
                NucleationRegionManager.saveRegions(level.getServer());
                level.playSound(null, pos, SoundEvents.AMETHYST_BLOCK_CHIME, SoundSource.PLAYERS, 0.7f, 1.35f);
                HudKit.Dock dock = HudKit.dock()
                        .pill(HudKit.EMERALD)
                            .icon(NucleationHudAssets.ICON_PAUSE, HudKit.AMBER, "🎯")
                            .gap(3)
                            .text("ARMED", HudKit.EMERALD, true)
                            .gap(4)
                            .text(sum, HudKit.WHITE, false)
                        .done();
                NucleationHudManager.showToast(sp, dock, 55);
            }
            return;
        }
        if (existing > 0) {
            String oldLabel = r.getProbeLabel(existing);
            r.removeProbe(level, existing);
            NucleationRegionManager.saveRegions(level.getServer());
            level.playSound(null, pos, SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.5f, 0.7f);
            NucleationHudManager.showProbeToast(sp, existing, oldLabel, false);
        } else {
            String path = BuiltInRegistries.BLOCK.getKey(level.getBlockState(pos).getBlock()).getPath();
            String label = ProbeScopeModel.abbreviateBlockName(path);
            int ch = r.addProbe(level, pos, label);
            NucleationRegionManager.saveRegions(level.getServer());
            level.playSound(null, pos, SoundEvents.EXPERIENCE_ORB_PICKUP, SoundSource.PLAYERS, 0.5f, 1.4f);
            NucleationHudManager.showProbeToast(sp, ch, label, true);
        }
    }

    // -------------------------------------------------------------------------
    // Quick Auto-Stack Selection State
    // -------------------------------------------------------------------------

    private static void setStackPos(ServerPlayer player, ServerLevel level, BlockPos pos, boolean isPos1) {
        ResourceKey<Level> dim = level.dimension();
        STACK_SELECTIONS.compute(player.getUUID(), (k, old) -> {
            StackSelection base = old != null ? old : new StackSelection(dim, null, null);
            return isPos1 ? base.withPos1(dim, pos) : base.withPos2(dim, pos);
        });
        float pitch = isPos1 ? 1.15f : 1.32f;
        level.playSound(null, pos, SoundEvents.EXPERIENCE_ORB_PICKUP, SoundSource.PLAYERS, 0.45f, pitch);
        NucleationHudManager.refreshWandToolbar(player);
    }

    public static BoundingBox getStackSelection(ServerPlayer player) {
        if (player == null) {
            return null;
        }
        StackSelection sel = STACK_SELECTIONS.get(player.getUUID());
        return sel == null ? null : sel.toBox(player.level().dimension());
    }

    public static String formatStackToolbarSummary(ServerPlayer player) {
        if (player == null) {
            return "L:Pos1 R:Pos2 · R-Air:Detect";
        }
        StackSelection sel = STACK_SELECTIONS.get(player.getUUID());
        if (sel == null || sel.dimension() == null || !sel.dimension().equals(player.level().dimension())) {
            return "L:Pos1 R:Pos2 · R-Air:Detect";
        }
        BoundingBox box = sel.toBox(player.level().dimension());
        if (box != null) {
            return box.getXSpan() + "×" + box.getYSpan() + "×" + box.getZSpan() + " · R-Air:Detect";
        }
        if (sel.pos1() != null) {
            return "P1(" + sel.pos1().toShortString() + ") · R:Pos2";
        }
        if (sel.pos2() != null) {
            return "P2(" + sel.pos2().toShortString() + ") · L:Pos1";
        }
        return "L:Pos1 R:Pos2 · R-Air:Detect";
    }

    public static void onPlayerDisconnect(UUID uuid) {
        STACK_SELECTIONS.remove(uuid);
        LAST_AIR_CLICK_MS.remove(uuid);
        LAST_BLOCK_CLICK_MS.remove(uuid);
    }

    private static boolean debounceBlock(UUID uuid) {
        long now = System.currentTimeMillis();
        Long prev = LAST_BLOCK_CLICK_MS.put(uuid, now);
        return prev != null && now - prev < BLOCK_CLICK_DEBOUNCE_MS;
    }
}
