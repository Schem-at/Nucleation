package io.schemat.nucleation.tick;

import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.arguments.BoolArgumentType;
import com.mojang.brigadier.arguments.IntegerArgumentType;
import com.mojang.brigadier.arguments.LongArgumentType;
import com.mojang.brigadier.arguments.StringArgumentType;
import com.mojang.brigadier.builder.LiteralArgumentBuilder;
import com.mojang.brigadier.context.CommandContext;
import com.mojang.brigadier.suggestion.SuggestionProvider;
import java.util.List;
import java.util.Locale;
import java.util.UUID;
import net.minecraft.ChatFormatting;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.commands.SharedSuggestionProvider;
import net.minecraft.commands.arguments.coordinates.BlockPosArgument;
import net.minecraft.core.BlockPos;
import net.minecraft.network.chat.ClickEvent;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.HoverEvent;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.level.levelgen.structure.BoundingBox;

/**
 * {@code /nucleation} (and {@code /nuc} short alias) command suite for binding,
 * live autocompile, warping, tick-stepping, checkpoint/rewind, visual filtering,
 * ActionBar/BossBar HUDs, and 3D particle outlines.
 */
public final class NucleationCommand {
    private static final SuggestionProvider<CommandSourceStack> REGION_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(NucleationRegionManager.names(), builder);

    private static final SuggestionProvider<CommandSourceStack> VISUAL_CLASS_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(
                    List.of("wire", "diodes", "torches", "internal", "maponly"), builder);

    private NucleationCommand() {}

    public static void register(CommandDispatcher<CommandSourceStack> dispatcher) {
        dispatcher.register(buildRoot("nucleation"));
        dispatcher.register(buildRoot("nuc"));
    }

    private static LiteralArgumentBuilder<CommandSourceStack> buildRoot(String literal) {
        return Commands.literal(literal)
                .requires(Commands.hasPermission(Commands.LEVEL_GAMEMASTERS))
                .executes(NucleationCommand::statusAll)
                .then(Commands.literal("bind")
                        .executes(ctx -> bindSelection(ctx, "default"))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .executes(ctx -> bindSelection(ctx, StringArgumentType.getString(ctx, "name")))
                                .then(Commands.argument("from", BlockPosArgument.blockPos())
                                        .then(Commands.argument("to", BlockPosArgument.blockPos())
                                                .executes(ctx -> bindCoords(
                                                        ctx,
                                                        StringArgumentType.getString(ctx, "name"),
                                                        BlockPosArgument.getLoadedBlockPos(ctx, "from"),
                                                        BlockPosArgument.getLoadedBlockPos(ctx, "to")
                                                ))))))
                .then(Commands.literal("rebind")
                        .executes(ctx -> rebind(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> rebind(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("unbind")
                        .executes(ctx -> unbind(ctx, null))
                        .then(Commands.literal("all")
                                .executes(NucleationCommand::unbindAll))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> unbind(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("status")
                        .executes(NucleationCommand::statusAll)
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> statusOne(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("hud")
                        .executes(ctx -> toggleHud(ctx, null))
                        .then(Commands.argument("enabled", BoolArgumentType.bool())
                                .executes(ctx -> toggleHud(ctx, BoolArgumentType.getBool(ctx, "enabled")))))
                .then(Commands.literal("shader")
                        .then(Commands.literal("field")
                                .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_FIELD, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_FIELD, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("frame")
                                .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_FRAME, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_FRAME, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("grid")
                                .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_GRID, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_GRID, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("off")
                                .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_OFF, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_OFF, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("pack")
                                .executes(NucleationCommand::pushShaderPack)))
                .then(Commands.literal("outline")
                        .executes(ctx -> outline(ctx, 10, null))
                        .then(Commands.argument("seconds", IntegerArgumentType.integer(1, 300))
                                .executes(ctx -> outline(ctx, IntegerArgumentType.getInteger(ctx, "seconds"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> outline(
                                                ctx,
                                                IntegerArgumentType.getInteger(ctx, "seconds"),
                                                StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> outline(ctx, 10, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("step")
                        .executes(ctx -> stepTicks(ctx, 1L, null))
                        .then(Commands.argument("ticks", LongArgumentType.longArg(1, 10_000))
                                .executes(ctx -> stepTicks(ctx, LongArgumentType.getLong(ctx, "ticks"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> stepTicks(
                                                ctx,
                                                LongArgumentType.getLong(ctx, "ticks"),
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("checkpoint")
                        .executes(ctx -> saveCheckpoint(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> saveCheckpoint(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("save")
                        .executes(ctx -> saveCheckpoint(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> saveCheckpoint(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("rewind")
                        .executes(ctx -> rewindCheckpoint(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> rewindCheckpoint(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("reset")
                        .executes(ctx -> rewindCheckpoint(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> rewindCheckpoint(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("rate")
                        .then(Commands.argument("ticksPerServerTick", LongArgumentType.longArg(0, 100_000))
                                .executes(ctx -> setRate(ctx, LongArgumentType.getLong(ctx, "ticksPerServerTick"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setRate(
                                                ctx,
                                                LongArgumentType.getLong(ctx, "ticksPerServerTick"),
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("flush")
                        .then(Commands.argument("serverTickInterval", IntegerArgumentType.integer(1, 200))
                                .executes(ctx -> setFlushInterval(
                                        ctx, IntegerArgumentType.getInteger(ctx, "serverTickInterval"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setFlushInterval(
                                                ctx,
                                                IntegerArgumentType.getInteger(ctx, "serverTickInterval"),
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("budget")
                        .then(Commands.argument("maxFlushMs", IntegerArgumentType.integer(0, 1000))
                                .executes(ctx -> setFlushBudget(
                                        ctx, IntegerArgumentType.getInteger(ctx, "maxFlushMs"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setFlushBudget(
                                                ctx,
                                                IntegerArgumentType.getInteger(ctx, "maxFlushMs"),
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("visual")
                        .then(Commands.literal("all")
                                .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_ALL, "all", null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_ALL, "all", StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("nodust")
                                .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_NODUST, "nodust", null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_NODUST, "nodust", StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("display")
                                .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_DISPLAY, "display", null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_DISPLAY, "display", StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("map")
                                .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_MAP, "map", null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_MAP, "map", StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("skip")
                                .then(Commands.argument("blockClass", StringArgumentType.word())
                                        .suggests(VISUAL_CLASS_SUGGESTIONS)
                                        .then(Commands.argument("enabled", BoolArgumentType.bool())
                                                .executes(ctx -> toggleVisualSkip(
                                                        ctx,
                                                        StringArgumentType.getString(ctx, "blockClass"),
                                                        BoolArgumentType.getBool(ctx, "enabled"),
                                                        null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> toggleVisualSkip(
                                                                ctx,
                                                                StringArgumentType.getString(ctx, "blockClass"),
                                                                BoolArgumentType.getBool(ctx, "enabled"),
                                                                StringArgumentType.getString(ctx, "name"))))))))
                .then(Commands.literal("sync")
                        .executes(ctx -> forceSync(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> forceSync(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("warp")
                        .then(Commands.literal("quiescent")
                                .executes(ctx -> warp(ctx, 100_000L, true, null))
                                .then(Commands.argument("maxTicks", LongArgumentType.longArg(1, 10_000_000))
                                        .executes(ctx -> warp(ctx, LongArgumentType.getLong(ctx, "maxTicks"), true, null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> warp(
                                                        ctx,
                                                        LongArgumentType.getLong(ctx, "maxTicks"),
                                                        true,
                                                        StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.argument("ticks", LongArgumentType.longArg(1, 10_000_000))
                                .executes(ctx -> warp(ctx, LongArgumentType.getLong(ctx, "ticks"), false, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> warp(
                                                ctx,
                                                LongArgumentType.getLong(ctx, "ticks"),
                                                false,
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("stop")
                        .executes(ctx -> stopWarp(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> stopWarp(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("pause")
                        .executes(ctx -> setPaused(ctx, true, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> setPaused(ctx, true, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("resume")
                        .executes(ctx -> setPaused(ctx, false, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> setPaused(ctx, false, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("jit")
                        .then(Commands.argument("enabled", BoolArgumentType.bool())
                                .executes(ctx -> setJit(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setJit(
                                                ctx,
                                                BoolArgumentType.getBool(ctx, "enabled"),
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("fastwire")
                        .then(Commands.argument("enabled", BoolArgumentType.bool())
                                .executes(ctx -> setFastWire(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setFastWire(
                                                ctx,
                                                BoolArgumentType.getBool(ctx, "enabled"),
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("autocompile")
                        .then(Commands.argument("enabled", BoolArgumentType.bool())
                                .executes(ctx -> setAutocompile(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setAutocompile(
                                                ctx,
                                                BoolArgumentType.getBool(ctx, "enabled"),
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("keeploaded")
                        .then(Commands.argument("enabled", BoolArgumentType.bool())
                                .executes(ctx -> setKeepLoaded(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setKeepLoaded(
                                                ctx,
                                                BoolArgumentType.getBool(ctx, "enabled"),
                                                StringArgumentType.getString(ctx, "name"))))));
    }

    private static RegionEngine resolve(CommandContext<CommandSourceStack> ctx, String name) {
        return NucleationRegionManager.resolveTarget(name, ctx.getSource().getPlayer());
    }

    private static MutableComponent button(String label, String command, String hover, ChatFormatting color) {
        return Component.literal("[" + label + "]").withStyle(s -> s
                .withColor(color)
                .withBold(true)
                .withClickEvent(new ClickEvent.RunCommand(command))
                .withHoverEvent(new HoverEvent.ShowText(Component.literal(hover))));
    }

    private static int bindSelection(CommandContext<CommandSourceStack> ctx, String name) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            ctx.getSource().sendFailure(Component.literal(
                    "Console must specify coordinates: /nuc bind <name> <x1 y1 z1> <x2 y2 z2>"));
            return 0;
        }
        BoundingBox sel = WorldEditSelectionHelper.getSelection(player);
        if (sel == null) {
            ctx.getSource().sendFailure(Component.literal(
                    "No WorldEdit selection found. Select a region with //pos1 & //pos2 or pass coordinates."));
            return 0;
        }
        return bindBox(ctx, name, player.level(), sel);
    }

    private static int bindCoords(CommandContext<CommandSourceStack> ctx, String name, BlockPos from, BlockPos to) {
        BoundingBox box = BoundingBox.fromCorners(from, to);
        return bindBox(ctx, name, ctx.getSource().getLevel(), box);
    }

    private static int bindBox(CommandContext<CommandSourceStack> ctx, String name, ServerLevel level, BoundingBox box) {
        long t0 = System.nanoTime();
        try {
            RegionEngine region = NucleationRegionManager.bind(name, level, box);
            region.showOutline(8);
            double ms = (System.nanoTime() - t0) / 1e6;
            ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                    Locale.ROOT,
                    "[Nucleation] Bound '%s' (%dx%dx%d = %,d cells + 1-block halo) in %.1f ms (rate=%d t/gt, JIT=%s, autocompile=%s, visual=%s).",
                    region.getName(),
                    box.getXSpan(), box.getYSpan(), box.getZSpan(),
                    region.getVolume(),
                    ms,
                    region.getRate(),
                    region.isJitEnabled() ? "on" : "off",
                    region.isAutocompileEnabled() ? "on" : "off",
                    region.describeVisualMode()
            )), true);
            if (ctx.getSource().getPlayer() != null) {
                sendInteractiveControls(ctx.getSource(), region);
            }
            return 1;
        } catch (RuntimeException e) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Bind failed: " + e.getMessage()));
            return 0;
        }
    }

    private static int rebind(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine target = resolve(ctx, name);
        if (target == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        long t0 = System.nanoTime();
        try {
            RegionEngine fresh = NucleationRegionManager.rebind(target.getName(), ctx.getSource().getServer());
            fresh.showOutline(6);
            double ms = (System.nanoTime() - t0) / 1e6;
            ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                    Locale.ROOT,
                    "[Nucleation] Rebound '%s' from world in %.1f ms (tier=%s, autocompile=%s).",
                    fresh.getName(), ms, fresh.getLastStats().tierName(),
                    fresh.isAutocompileEnabled() ? "on" : "off"
            )), true);
            return 1;
        } catch (RuntimeException e) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Rebind failed: " + e.getMessage()));
            return 0;
        }
    }

    private static int unbind(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine target = resolve(ctx, name);
        if (target == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        NucleationRegionManager.unbind(target.getName(), ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Unbound '" + target.getName()
                        + "', synced all blocks, and handed pending ticks back to vanilla."), true);
        return 1;
    }

    private static int unbindAll(CommandContext<CommandSourceStack> ctx) {
        int count = NucleationRegionManager.unbindAll(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Unbound " + count + " region(s)."), true);
        return count;
    }

    private static int statusAll(CommandContext<CommandSourceStack> ctx) {
        var all = NucleationRegionManager.all();
        if (all.isEmpty()) {
            String lib = NativeTickBridge.isLoaded()
                    ? "loaded (" + NativeTickBridge.getLoadedFrom() + ")"
                    : "not loaded yet";
            ctx.getSource().sendSuccess(() -> Component.literal(
                    "[Nucleation] No bound regions. Use /nuc bind <name> with a WorldEdit selection. Native backend: " + lib), false);
            return 1;
        }
        for (RegionEngine r : all) {
            sendStatus(ctx.getSource(), r);
        }
        return all.size();
    }

    private static int statusOne(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = NucleationRegionManager.get(name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Unknown region '" + name + "'."));
            return 0;
        }
        sendStatus(ctx.getSource(), r);
        return 1;
    }

    private static void sendStatus(CommandSourceStack src, RegionEngine r) {
        RegionEngine.StepStats st = r.getLastStats();
        double simMs = st.elapsedNs() / 1e6;
        double flushMs = r.getLastFlushNs() / 1e6;
        double tps = st.elapsedNs() > 0 ? (st.ticksRun() * 1e9 / st.elapsedNs()) : 0.0;
        String refusal = r.getRefusal();
        String warpInfo = r.isWarpActive()
                ? String.format(Locale.ROOT, " [WARPING %,d/%,d]",
                        r.getWarpExecutedTicks(), r.getWarpRequestedTicks())
                : "";
        int overflow = r.getPendingOverflowBlocks();
        String overflowInfo = overflow > 0 ? " (+" + overflow + " queued)" : "";
        String cpInfo = r.hasCheckpoint() ? " | cp=t" + r.getCheckpointTick() : "";
        ChatFormatting tierColor = switch (st.tier()) {
            case 2 -> ChatFormatting.AQUA;
            case 1 -> ChatFormatting.LIGHT_PURPLE;
            default -> ChatFormatting.GOLD;
        };
        MutableComponent summary = Component.literal("[Nucleation] ").withStyle(ChatFormatting.GRAY)
                .append(Component.literal("'" + r.getName() + "' ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(String.format(
                        Locale.ROOT, "%dx%dx%d | tier=",
                        r.getBox().getXSpan(), r.getBox().getYSpan(), r.getBox().getZSpan()
                )).withStyle(ChatFormatting.GRAY))
                .append(Component.literal(st.tierName()).withStyle(tierColor, ChatFormatting.BOLD))
                .append(Component.literal(String.format(
                        Locale.ROOT,
                        " | rate=%d t/gt%s%s | visual=%s | flush=every %d gt (%.2f ms, %d Δblk%s, budget=%dms) | total=%,d t | sim=%.2f ms (%,.0f TPS) | JIT=%s (%d B) | plans=%d | auto=%s%s%s",
                        r.getRate(),
                        r.isPaused() ? " [PAUSED]" : "",
                        warpInfo,
                        r.describeVisualMode(),
                        r.getFlushInterval(),
                        flushMs,
                        r.getLastBlockDeltas(),
                        overflowInfo,
                        r.getFlushBudgetMs(),
                        st.totalTicks(),
                        simMs,
                        tps,
                        r.isJitEnabled() ? "on" : "off",
                        st.jitCodeBytes(),
                        st.compiledCompiles(),
                        r.isAutocompileEnabled() ? "on" : "off",
                        cpInfo,
                        refusal != null ? " | REFUSAL: " + refusal : ""
                )).withStyle(ChatFormatting.GRAY));
        src.sendSuccess(() -> summary, false);
        if (src.getPlayer() != null) {
            sendInteractiveControls(src, r);
        }
    }

    private static void sendInteractiveControls(CommandSourceStack src, RegionEngine r) {
        String n = r.getName();
        MutableComponent row1 = Component.literal("  Controls: ").withStyle(ChatFormatting.DARK_GRAY);
        if (r.isPaused()) {
            row1.append(button("Resume", "/nuc resume " + n, "Resume ticking '" + n + "'", ChatFormatting.GREEN));
        } else {
            row1.append(button("Pause", "/nuc pause " + n, "Pause ticking '" + n + "'", ChatFormatting.YELLOW));
        }
        row1.append(Component.literal(" "))
                .append(button("+1t", "/nuc step 1 " + n, "Step 1 game tick (pauses region)", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(button("+10t", "/nuc step 10 " + n, "Step 10 game ticks", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(button("1x", "/nuc rate 1 " + n, "Set rate to 1x (20 TPS)", ChatFormatting.WHITE))
                .append(Component.literal(" "))
                .append(button("10x", "/nuc rate 10 " + n, "Set rate to 10x (200 TPS)", ChatFormatting.WHITE))
                .append(Component.literal(" "))
                .append(button("100x", "/nuc rate 100 " + n, "Set rate to 100x (2,000 TPS)", ChatFormatting.WHITE))
                .append(Component.literal(" "))
                .append(button("Warp 1k", "/nuc warp 1000 " + n, "Async warp 1,000 ticks", ChatFormatting.LIGHT_PURPLE));

        MutableComponent row2 = Component.literal("  Tools:    ").withStyle(ChatFormatting.DARK_GRAY)
                .append(button("Save", "/nuc checkpoint " + n, "Save full-state checkpoint (blocks, shulkers, ticks)", ChatFormatting.GREEN))
                .append(Component.literal(" "))
                .append(button("Rewind", "/nuc rewind " + n, "Instantly rewind to last checkpoint", ChatFormatting.GOLD))
                .append(Component.literal(" "))
                .append(button("nodust", "/nuc visual nodust " + n, "Skip dust visuals (100% exact sim)", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(button("all", "/nuc visual all " + n, "Show all block visuals", ChatFormatting.GRAY))
                .append(Component.literal(" "))
                .append(button("Sync", "/nuc sync " + n, "Flush deferred visual changes now", ChatFormatting.WHITE))
                .append(Component.literal(" "))
                .append(button("Outline", "/nuc outline 15 " + n, "Show 3D tier-colored particle boundary (15s)", ChatFormatting.LIGHT_PURPLE))
                .append(Component.literal(" "))
                .append(button(
                        "Shader:" + r.getShaderStyleName(),
                        "/nuc shader " + nextShaderStyle(r.getShaderStyle()) + " " + n,
                        "Cycle GLSL containment shader (field -> frame -> grid -> off)",
                        ChatFormatting.AQUA
                ))
                .append(Component.literal(" "))
                .append(button("HUD", "/nuc hud", "Toggle live ActionBar HUD", ChatFormatting.YELLOW))
                .append(Component.literal(" "))
                .append(button("Unbind", "/nuc unbind " + n, "Sync and return region to vanilla", ChatFormatting.RED));

        src.sendSuccess(() -> row1, false);
        src.sendSuccess(() -> row2, false);
    }

    private static String nextShaderStyle(int current) {
        return switch (current) {
            case NucleationPackServer.STYLE_FIELD -> "frame";
            case NucleationPackServer.STYLE_FRAME -> "grid";
            case NucleationPackServer.STYLE_GRID -> "off";
            default -> "field";
        };
    }

    private static int setShaderStyle(CommandContext<CommandSourceStack> ctx, int style, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.setShaderStyle(level, style);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' containment shader set to '" + r.getShaderStyleName() + "'."), false);
        return 1;
    }

    private static int pushShaderPack(CommandContext<CommandSourceStack> ctx) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Only players can receive the shader pack."));
            return 0;
        }
        if (!NucleationPackServer.isReady()) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Shader pack HTTP server is not running."));
            return 0;
        }
        NucleationPackServer.pushToPlayer(player);
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Pushed shader resource pack (" + NucleationPackServer.getPackUrl() + ")."), false);
        return 1;
    }

    private static int toggleHud(CommandContext<CommandSourceStack> ctx, Boolean explicit) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] HUD can only be toggled by a player."));
            return 0;
        }
        boolean now;
        if (explicit == null) {
            now = NucleationRegionManager.toggleHud(player.getUUID());
        } else {
            NucleationRegionManager.setHud(player.getUUID(), explicit);
            now = explicit;
        }
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Live ActionBar HUD " + (now ? "enabled." : "disabled.")), false);
        return 1;
    }

    private static int outline(CommandContext<CommandSourceStack> ctx, int seconds, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.showOutline(seconds);
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Showing 3D outline for '%s' (%s) for %ds.",
                r.getName(), r.getLastStats().tierName(), seconds
        )), false);
        return 1;
    }

    private static int stepTicks(CommandContext<CommandSourceStack> ctx, long ticks, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Target dimension not loaded."));
            return 0;
        }
        RegionEngine.StepStats st = r.stepWhilePaused(level, ticks);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Stepped '%s' by %,d tick(s) (total=%,d t, tier=%s, %.2f ms, %d Δblk, paused).",
                r.getName(), st.ticksRun(), st.totalTicks(), st.tierName(),
                st.elapsedNs() / 1e6, r.getLastBlockDeltas()
        )), false);
        return 1;
    }

    private static int saveCheckpoint(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        long t0 = System.nanoTime();
        long tick = r.saveCheckpoint();
        double ms = (System.nanoTime() - t0) / 1e6;
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Saved checkpoint on '%s' at tick %,d (%.2f ms). Use /nuc rewind %s to restore.",
                r.getName(), tick, ms, r.getName()
        )), true);
        return 1;
    }

    private static int rewindCheckpoint(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Target dimension not loaded."));
            return 0;
        }
        long t0 = System.nanoTime();
        try {
            long tick = r.rewindCheckpoint(level);
            double ms = (System.nanoTime() - t0) / 1e6;
            ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                    Locale.ROOT,
                    "[Nucleation] Rewound '%s' back to checkpoint tick %,d (%.2f ms, %d Δblk restored).",
                    r.getName(), tick, ms, r.getLastBlockDeltas()
            )), true);
            return 1;
        } catch (RuntimeException e) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Rewind failed: " + e.getMessage()));
            return 0;
        }
    }

    private static int setRate(CommandContext<CommandSourceStack> ctx, long rate, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setRate(rate);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        String mode = rate > 8 ? "async worker" : "inline";
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Region '%s' rate set to %d ticks/server-tick (target %,d TPS, %s).",
                r.getName(), rate, rate * 20L, mode
        )), true);
        return 1;
    }

    private static int setFlushInterval(CommandContext<CommandSourceStack> ctx, int interval, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setFlushInterval(interval);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Region '%s' visual/map flush interval set to every %d server tick(s) (%.1f Hz).",
                r.getName(), interval, 20.0 / interval
        )), true);
        return 1;
    }

    private static int setFlushBudget(CommandContext<CommandSourceStack> ctx, int budgetMs, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setFlushBudgetMs(budgetMs);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Region '%s' visual flush time budget set to %s.",
                r.getName(), budgetMs == 0 ? "unlimited" : budgetMs + " ms/tick"
        )), true);
        return 1;
    }

    private static int setVisualPreset(CommandContext<CommandSourceStack> ctx, int mask, String label, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setVisualSkipMask(mask);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' visual filter set to '" + label
                        + "' (simulation remains 100% vanilla tick-exact; /nuc sync to catch up)."), true);
        return 1;
    }

    private static int toggleVisualSkip(
            CommandContext<CommandSourceStack> ctx,
            String blockClass,
            boolean enabled,
            String name
    ) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        int bit = switch (blockClass.toLowerCase(Locale.ROOT)) {
            case "wire", "dust", "redstone" -> NativeTickBridge.VISUAL_SKIP_WIRE;
            case "diodes", "repeaters", "comparators" -> NativeTickBridge.VISUAL_SKIP_DIODES;
            case "torches", "torch" -> NativeTickBridge.VISUAL_SKIP_TORCHES;
            case "internal", "guts" -> NativeTickBridge.VISUAL_SKIP_INTERNAL;
            case "maponly", "map" -> NativeTickBridge.VISUAL_MAP_ONLY;
            default -> 0;
        };
        if (bit == 0) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Unknown visual class '" + blockClass
                            + "'. Valid: wire, diodes, torches, internal, maponly."));
            return 0;
        }
        int cur = r.getVisualSkipMask();
        int next = enabled ? (cur | bit) : (cur & ~bit);
        r.setVisualSkipMask(next);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' visual filter is now '"
                        + r.describeVisualMode() + "'."), true);
        return 1;
    }

    private static int forceSync(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Target dimension not loaded."));
            return 0;
        }
        long t0 = System.nanoTime();
        int synced = r.forceSync(level);
        double ms = (System.nanoTime() - t0) / 1e6;
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Synced '%s': flushed %,d deferred block(s) in %.2f ms.",
                r.getName(), synced, ms
        )), true);
        return 1;
    }

    private static int warp(CommandContext<CommandSourceStack> ctx, long ticks, boolean quiescent, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        CommandSourceStack src = ctx.getSource();
        UUID initiator = src.getPlayer() != null ? src.getPlayer().getUUID() : null;
        r.startAsyncWarp(ticks, quiescent, initiator, msg -> src.sendSuccess(() -> Component.literal(msg), true));
        src.sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Started async warp on '%s' for up to %,d ticks%s (server stays at 20 TPS; /nuc stop to cancel).",
                r.getName(),
                ticks,
                quiescent ? " (until quiescent)" : ""
        )), true);
        return 1;
    }

    private static int stopWarp(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        if (r.cancelWarp()) {
            ctx.getSource().sendSuccess(() -> Component.literal(
                    "[Nucleation] Cancelled active warp on '" + r.getName() + "'."), true);
            return 1;
        }
        ctx.getSource().sendFailure(Component.literal(
                "[Nucleation] No active warp on '" + r.getName() + "'."));
        return 0;
    }

    private static int setPaused(CommandContext<CommandSourceStack> ctx, boolean paused, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setPaused(paused);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' " + (paused ? "paused." : "resumed.")), true);
        return 1;
    }

    private static int setJit(CommandContext<CommandSourceStack> ctx, boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setJitEnabled(enabled);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' Cranelift JIT " + (enabled ? "enabled." : "disabled.")), true);
        return 1;
    }

    private static int setFastWire(CommandContext<CommandSourceStack> ctx, boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setFastWire(enabled);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' fast-wire " + (enabled ? "enabled." : "disabled.")), true);
        return 1;
    }

    private static int setAutocompile(CommandContext<CommandSourceStack> ctx, boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setAutocompile(enabled);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' live autocompile " + (enabled ? "enabled." : "disabled.")), true);
        return 1;
    }

    private static int setKeepLoaded(CommandContext<CommandSourceStack> ctx, boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.setKeepLoaded(level, enabled);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' chunk keep-loaded " + (enabled ? "enabled." : "disabled.")), true);
        return 1;
    }
}
