package io.schemat.nucleation.tick;

import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.arguments.BoolArgumentType;
import com.mojang.brigadier.arguments.IntegerArgumentType;
import com.mojang.brigadier.arguments.LongArgumentType;
import com.mojang.brigadier.arguments.StringArgumentType;
import com.mojang.brigadier.context.CommandContext;
import java.util.Locale;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.commands.arguments.coordinates.BlockPosArgument;
import net.minecraft.core.BlockPos;
import net.minecraft.network.chat.Component;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.level.levelgen.structure.BoundingBox;

/**
 * {@code /nucleation} command suite for binding, warping, visual-class filtering,
 * and inspecting regions accelerated by {@code mc-tick} + Cranelift JIT.
 */
public final class NucleationCommand {
    private NucleationCommand() {}

    public static void register(CommandDispatcher<CommandSourceStack> dispatcher) {
        dispatcher.register(
                Commands.literal("nucleation")
                        .requires(Commands.hasPermission(Commands.LEVEL_GAMEMASTERS))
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
                        .then(Commands.literal("unbind")
                                .executes(ctx -> unbind(ctx, null))
                                .then(Commands.literal("all")
                                        .executes(NucleationCommand::unbindAll))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .executes(ctx -> unbind(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("status")
                                .executes(NucleationCommand::statusAll)
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .executes(ctx -> statusOne(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("rate")
                                .then(Commands.argument("ticksPerServerTick", LongArgumentType.longArg(0, 100_000))
                                        .executes(ctx -> setRate(ctx, LongArgumentType.getLong(ctx, "ticksPerServerTick"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .executes(ctx -> setRate(
                                                        ctx,
                                                        LongArgumentType.getLong(ctx, "ticksPerServerTick"),
                                                        StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("flush")
                                .then(Commands.argument("serverTickInterval", IntegerArgumentType.integer(1, 200))
                                        .executes(ctx -> setFlushInterval(
                                                ctx, IntegerArgumentType.getInteger(ctx, "serverTickInterval"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .executes(ctx -> setFlushInterval(
                                                        ctx,
                                                        IntegerArgumentType.getInteger(ctx, "serverTickInterval"),
                                                        StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("budget")
                                .then(Commands.argument("maxFlushMs", IntegerArgumentType.integer(0, 1000))
                                        .executes(ctx -> setFlushBudget(
                                                ctx, IntegerArgumentType.getInteger(ctx, "maxFlushMs"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .executes(ctx -> setFlushBudget(
                                                        ctx,
                                                        IntegerArgumentType.getInteger(ctx, "maxFlushMs"),
                                                        StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("visual")
                                .then(Commands.literal("all")
                                        .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_ALL, "all", null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_ALL, "all", StringArgumentType.getString(ctx, "name")))))
                                .then(Commands.literal("nodust")
                                        .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_NODUST, "nodust", null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_NODUST, "nodust", StringArgumentType.getString(ctx, "name")))))
                                .then(Commands.literal("display")
                                        .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_DISPLAY, "display", null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_DISPLAY, "display", StringArgumentType.getString(ctx, "name")))))
                                .then(Commands.literal("map")
                                        .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_MAP, "map", null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .executes(ctx -> setVisualPreset(ctx, NativeTickBridge.VISUAL_PRESET_MAP, "map", StringArgumentType.getString(ctx, "name")))))
                                .then(Commands.literal("skip")
                                        .then(Commands.argument("blockClass", StringArgumentType.word())
                                                .then(Commands.argument("enabled", BoolArgumentType.bool())
                                                        .executes(ctx -> toggleVisualSkip(
                                                                ctx,
                                                                StringArgumentType.getString(ctx, "blockClass"),
                                                                BoolArgumentType.getBool(ctx, "enabled"),
                                                                null))
                                                        .then(Commands.argument("name", StringArgumentType.word())
                                                                .executes(ctx -> toggleVisualSkip(
                                                                        ctx,
                                                                        StringArgumentType.getString(ctx, "blockClass"),
                                                                        BoolArgumentType.getBool(ctx, "enabled"),
                                                                        StringArgumentType.getString(ctx, "name"))))))))
                        .then(Commands.literal("sync")
                                .executes(ctx -> forceSync(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .executes(ctx -> forceSync(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("warp")
                                .then(Commands.literal("quiescent")
                                        .executes(ctx -> warp(ctx, 100_000L, true, null))
                                        .then(Commands.argument("maxTicks", LongArgumentType.longArg(1, 10_000_000))
                                                .executes(ctx -> warp(ctx, LongArgumentType.getLong(ctx, "maxTicks"), true, null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .executes(ctx -> warp(
                                                                ctx,
                                                                LongArgumentType.getLong(ctx, "maxTicks"),
                                                                true,
                                                                StringArgumentType.getString(ctx, "name"))))))
                                .then(Commands.argument("ticks", LongArgumentType.longArg(1, 10_000_000))
                                        .executes(ctx -> warp(ctx, LongArgumentType.getLong(ctx, "ticks"), false, null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .executes(ctx -> warp(
                                                        ctx,
                                                        LongArgumentType.getLong(ctx, "ticks"),
                                                        false,
                                                        StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("stop")
                                .executes(ctx -> stopWarp(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .executes(ctx -> stopWarp(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("pause")
                                .executes(ctx -> setPaused(ctx, true, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .executes(ctx -> setPaused(ctx, true, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("resume")
                                .executes(ctx -> setPaused(ctx, false, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .executes(ctx -> setPaused(ctx, false, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("jit")
                                .then(Commands.argument("enabled", BoolArgumentType.bool())
                                        .executes(ctx -> setJit(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .executes(ctx -> setJit(
                                                        ctx,
                                                        BoolArgumentType.getBool(ctx, "enabled"),
                                                        StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("fastwire")
                                .then(Commands.argument("enabled", BoolArgumentType.bool())
                                        .executes(ctx -> setFastWire(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .executes(ctx -> setFastWire(
                                                        ctx,
                                                        BoolArgumentType.getBool(ctx, "enabled"),
                                                        StringArgumentType.getString(ctx, "name"))))))
        );
    }

    private static int bindSelection(CommandContext<CommandSourceStack> ctx, String name) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            ctx.getSource().sendFailure(Component.literal(
                    "Console must specify coordinates: /nucleation bind <name> <x1 y1 z1> <x2 y2 z2>"));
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
            double ms = (System.nanoTime() - t0) / 1e6;
            ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                    Locale.ROOT,
                    "[Nucleation] Bound '%s' (%dx%dx%d = %,d cells + 1-block halo) in %.1f ms (rate=%d t/gt, JIT=%s, visual=%s).",
                    region.getName(),
                    box.getXSpan(), box.getYSpan(), box.getZSpan(),
                    region.getVolume(),
                    ms,
                    region.getRate(),
                    region.isJitEnabled() ? "on" : "off",
                    region.describeVisualMode()
            )), true);
            return 1;
        } catch (RuntimeException e) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Bind failed: " + e.getMessage()));
            return 0;
        }
    }

    private static int unbind(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine target = NucleationRegionManager.getSingleOrNamed(name);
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
                    "[Nucleation] No bound regions. Native backend: " + lib), false);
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
        src.sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] '%s' %dx%dx%d | tier=%s | rate=%d t/gt%s%s | visual=%s | flush=every %d gt (%.2f ms, %d Δblk%s, budget=%dms) | total=%,d t | sim=%.2f ms (%,.0f TPS) | JIT=%s (%d B) | plans=%d%s",
                r.getName(),
                r.getBox().getXSpan(), r.getBox().getYSpan(), r.getBox().getZSpan(),
                st.tierName(),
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
                refusal != null ? " | REFUSAL: " + refusal : ""
        )), false);
    }

    private static int setRate(CommandContext<CommandSourceStack> ctx, long rate, String name) {
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setRate(rate);
        String mode = rate > 8 ? "async worker" : "inline";
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Region '%s' rate set to %d ticks/server-tick (target %,d TPS, %s).",
                r.getName(), rate, rate * 20L, mode
        )), true);
        return 1;
    }

    private static int setFlushInterval(CommandContext<CommandSourceStack> ctx, int interval, String name) {
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setFlushInterval(interval);
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Region '%s' visual/map flush interval set to every %d server tick(s) (%.1f Hz).",
                r.getName(), interval, 20.0 / interval
        )), true);
        return 1;
    }

    private static int setFlushBudget(CommandContext<CommandSourceStack> ctx, int budgetMs, String name) {
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setFlushBudgetMs(budgetMs);
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Region '%s' visual flush time budget set to %s.",
                r.getName(), budgetMs == 0 ? "unlimited" : budgetMs + " ms/tick"
        )), true);
        return 1;
    }

    private static int setVisualPreset(CommandContext<CommandSourceStack> ctx, int mask, String label, String name) {
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setVisualSkipMask(mask);
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' visual filter set to '" + label
                        + "' (simulation remains 100% vanilla tick-exact; /nucleation sync to catch up)."), true);
        return 1;
    }

    private static int toggleVisualSkip(
            CommandContext<CommandSourceStack> ctx,
            String blockClass,
            boolean enabled,
            String name
    ) {
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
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
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' visual filter is now '"
                        + r.describeVisualMode() + "'."), true);
        return 1;
    }

    private static int forceSync(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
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
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        CommandSourceStack src = ctx.getSource();
        r.startAsyncWarp(ticks, quiescent, msg -> src.sendSuccess(() -> Component.literal(msg), true));
        src.sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Started async warp on '%s' for up to %,d ticks%s (server stays at 20 TPS; /nucleation stop to cancel).",
                r.getName(),
                ticks,
                quiescent ? " (until quiescent)" : ""
        )), true);
        return 1;
    }

    private static int stopWarp(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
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
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setPaused(paused);
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' " + (paused ? "paused." : "resumed.")), true);
        return 1;
    }

    private static int setJit(CommandContext<CommandSourceStack> ctx, boolean enabled, String name) {
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setJitEnabled(enabled);
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' Cranelift JIT " + (enabled ? "enabled." : "disabled.")), true);
        return 1;
    }

    private static int setFastWire(CommandContext<CommandSourceStack> ctx, boolean enabled, String name) {
        RegionEngine r = NucleationRegionManager.getSingleOrNamed(name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setFastWire(enabled);
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Region '" + r.getName() + "' fast-wire " + (enabled ? "enabled." : "disabled.")), true);
        return 1;
    }
}
