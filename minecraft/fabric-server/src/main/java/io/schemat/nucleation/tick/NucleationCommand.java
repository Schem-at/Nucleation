package io.schemat.nucleation.tick;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.arguments.BoolArgumentType;
import com.mojang.brigadier.arguments.DoubleArgumentType;
import com.mojang.brigadier.arguments.FloatArgumentType;
import com.mojang.brigadier.arguments.IntegerArgumentType;
import com.mojang.brigadier.arguments.LongArgumentType;
import com.mojang.brigadier.arguments.StringArgumentType;
import com.mojang.brigadier.builder.LiteralArgumentBuilder;
import com.mojang.brigadier.context.CommandContext;
import com.mojang.brigadier.suggestion.SuggestionProvider;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import net.fabricmc.loader.api.FabricLoader;
import java.time.Instant;
import java.util.List;
import java.util.Locale;
import java.util.UUID;
import net.minecraft.ChatFormatting;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.commands.SharedSuggestionProvider;
import net.minecraft.commands.arguments.IdentifierArgument;
import net.minecraft.commands.arguments.coordinates.BlockPosArgument;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Vec3i;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.network.chat.ClickEvent;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.HoverEvent;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.TextColor;
import net.minecraft.resources.Identifier;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.CustomData;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructurePlaceSettings;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplate;
import net.minecraft.world.level.storage.LevelResource;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.HitResult;
import net.minecraft.world.phys.Vec3;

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

    private static final SuggestionProvider<CommandSourceStack> FUZZ_PRESET_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(
                    List.of("door", "storage", "shulker", "farm"), builder);

    private static final SuggestionProvider<CommandSourceStack> EVOLVE_PRESET_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(
                    List.of("fast", "door", "storage", "shulker", "repair"), builder);

    private static final SuggestionProvider<CommandSourceStack> HELP_TOPIC_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(
                    List.of("basics", "paste", "time", "visuals", "debug", "tools", "build", "core", "config"), builder);

    private static final SuggestionProvider<CommandSourceStack> UI_TAB_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(
                    List.of("speed", "time", "visuals", "debug", "tools", "config"), builder);

    private static final List<String> HUD_PRESET_SUGGESTIONS =
            List.of("compact", "minimal", "cockpit", "perf", "probes", "timing", "debug", "off");

    private static final List<String> PIN_PRESET_SUGGESTIONS =
            List.of("compact", "minimal", "cockpit", "perf", "probes", "timing", "debug");

    private static final SuggestionProvider<CommandSourceStack> STRUCTURE_FILE_SUGGESTIONS =
            (ctx, builder) -> {
                for (String fn : SchematicLoader.listAvailableNames()) {
                    String suggestion = fn.contains(" ") ? ("\"" + fn + "\"") : fn;
                    if (suggestion.toLowerCase(Locale.ROOT).startsWith(builder.getRemainingLowerCase())
                            || fn.toLowerCase(Locale.ROOT).startsWith(builder.getRemainingLowerCase())) {
                        builder.suggest(suggestion);
                    }
                }
                return builder.buildFuture();
            };

    private NucleationCommand() {}

    public static void register(CommandDispatcher<CommandSourceStack> dispatcher) {
        dispatcher.register(buildRoot("nucleation"));
        dispatcher.register(buildRoot("nuc"));
        // When G4mespeed is not installed on the server, expose G4mespeed's /tps
        // command directly for per-region TPS control with Brigadier tab-completion.
        if (!G4mespeedBridge.G4MESPEED_SERVER_LOADED) {
            dispatcher.register(Commands.literal("tps")
                    .requires(Commands.hasPermission(Commands.LEVEL_GAMEMASTERS))
                    .executes(ctx -> {
                        if (G4mespeedBridge.tryHandleTpsCommand(ctx.getSource(), "tps")) {
                            return 1;
                        }
                        ctx.getSource().sendFailure(Component.literal(
                                "Step inside a bound Nucleation region to use /tps per-region (or use /nuc speed)."));
                        return 0;
                    })
                    .then(Commands.literal("reset")
                            .executes(ctx -> {
                                if (G4mespeedBridge.tryHandleTpsCommand(ctx.getSource(), "tps reset")) {
                                    return 1;
                                }
                                ctx.getSource().sendFailure(Component.literal(
                                        "Step inside a bound Nucleation region to use /tps reset."));
                                return 0;
                            }))
                    .then(Commands.argument("newTps", FloatArgumentType.floatArg(0.2f, 2_000_000.0f))
                            .executes(ctx -> {
                                float val = FloatArgumentType.getFloat(ctx, "newTps");
                                if (G4mespeedBridge.tryHandleTpsCommand(ctx.getSource(), "tps " + val)) {
                                    return 1;
                                }
                                ctx.getSource().sendFailure(Component.literal(
                                        "Step inside a bound Nucleation region to use /tps <rate>."));
                                return 0;
                            })));
        }
    }

    private static LiteralArgumentBuilder<CommandSourceStack> buildRoot(String literal) {
        LiteralArgumentBuilder<CommandSourceStack> root = Commands.literal(literal)
                .requires(src -> FabricPermissions.has(src, NucleationPermissions.USE))
                .executes(NucleationCommand::openMenu)
                .then(Commands.literal("list")
                        .executes(NucleationCommand::statusIndex))
                .then(Commands.literal("status")
                        .executes(NucleationCommand::statusIndex)
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> statusOne(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("ui")
                        .then(Commands.argument("tab", StringArgumentType.word())
                                .suggests(UI_TAB_SUGGESTIONS)
                                .executes(ctx -> openTab(ctx, StringArgumentType.getString(ctx, "tab"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> openTab(
                                                ctx,
                                                StringArgumentType.getString(ctx, "tab"),
                                                StringArgumentType.getString(ctx, "name")
                                        )))))
                .then(Commands.literal("bind")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.BIND))
                        .executes(ctx -> bindSelection(ctx, "default"))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .executes(ctx -> bindSelection(ctx, StringArgumentType.getString(ctx, "name")))
                                .then(Commands.argument("from", BlockPosArgument.blockPos())
                                        .then(Commands.argument("to", BlockPosArgument.blockPos())
                                                .executes(ctx -> bindCoords(
                                                        ctx,
                                                        StringArgumentType.getString(ctx, "name"),
                                                        BlockPosArgument.getBlockPos(ctx, "from"),
                                                        BlockPosArgument.getBlockPos(ctx, "to")
                                                ))))))
                .then(Commands.literal("unbind")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.BIND))
                        .executes(ctx -> unbind(ctx, null))
                        .then(Commands.literal("all")
                                .requires(src -> FabricPermissions.has(src, NucleationPermissions.ADMIN))
                                .executes(NucleationCommand::unbindAll))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> unbind(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(buildLoadSubcommand("paste"))
                .then(buildLoadSubcommand("load"))
                .then(Commands.literal("confirm")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                        .executes(NucleationCommand::confirmGhost))
                .then(Commands.literal("rotate")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                        .executes(ctx -> rotateGhost(ctx, 1))
                        .then(Commands.argument("degrees", IntegerArgumentType.integer(-270, 270))
                                .executes(ctx -> rotateGhost(ctx, Math.round(IntegerArgumentType.getInteger(ctx, "degrees") / 90.0f)))))
                .then(Commands.literal("lock")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                        .executes(NucleationCommand::toggleGhostLock))
                .then(Commands.literal("nudge")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                        .then(Commands.argument("dx", IntegerArgumentType.integer(-64, 64))
                                .then(Commands.argument("dy", IntegerArgumentType.integer(-64, 64))
                                        .then(Commands.argument("dz", IntegerArgumentType.integer(-64, 64))
                                                .executes(ctx -> nudgeGhost(
                                                        ctx,
                                                        IntegerArgumentType.getInteger(ctx, "dx"),
                                                        IntegerArgumentType.getInteger(ctx, "dy"),
                                                        IntegerArgumentType.getInteger(ctx, "dz")
                                                ))))))
                .then(Commands.literal("cancel")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                        .executes(NucleationCommand::cancelGhost))
                .then(Commands.literal("undo")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                        .executes(NucleationCommand::undoPaste))
                .then(Commands.literal("tps")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.SPEED))
                        .then(Commands.literal("reset")
                                .executes(ctx -> setRate(ctx, 1.0, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setRate(ctx, 1.0, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.argument("targetTps", DoubleArgumentType.doubleArg(0.2, 2_000_000.0))
                                .executes(ctx -> setRate(ctx, DoubleArgumentType.getDouble(ctx, "targetTps") / 20.0, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setRate(
                                                ctx,
                                                DoubleArgumentType.getDouble(ctx, "targetTps") / 20.0,
                                                StringArgumentType.getString(ctx, "name")
                                        )))))
                .then(Commands.literal("worker")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.WORKER))
                        .executes(NucleationCommand::workerStatus)
                        .then(Commands.literal("status")
                                .executes(NucleationCommand::workerStatus))
                        .then(Commands.literal("local")
                                .executes(NucleationCommand::workerUseLocal))
                        .then(Commands.literal("disconnect")
                                .executes(NucleationCommand::workerDisconnect))
                        .then(Commands.literal("connect")
                                .then(Commands.argument("endpoint", StringArgumentType.greedyString())
                                        .executes(ctx -> workerConnectGreedy(ctx, StringArgumentType.getString(ctx, "endpoint")))))
                        .then(Commands.literal("migrate")
                                .then(Commands.literal("remote")
                                        .executes(ctx -> workerMigrate(ctx, null, true))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> workerMigrate(ctx, StringArgumentType.getString(ctx, "name"), true))))
                                .then(Commands.literal("local")
                                        .executes(ctx -> workerMigrate(ctx, null, false))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> workerMigrate(ctx, StringArgumentType.getString(ctx, "name"), false))))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .then(Commands.literal("remote")
                                                .executes(ctx -> workerMigrate(ctx, StringArgumentType.getString(ctx, "name"), true)))
                                        .then(Commands.literal("local")
                                                .executes(ctx -> workerMigrate(ctx, StringArgumentType.getString(ctx, "name"), false))))))
                .then(Commands.literal("hud")
                        .executes(ctx -> setHudMode(ctx, null))
                        .then(Commands.literal("compact")
                                .executes(ctx -> setHudPreset(ctx, "compact")))
                        .then(Commands.literal("minimal")
                                .executes(ctx -> setHudPreset(ctx, "compact")))
                        .then(Commands.literal("cockpit")
                                .executes(ctx -> setHudPreset(ctx, "cockpit")))
                        .then(Commands.literal("bar")
                                .executes(ctx -> setHudPreset(ctx, "cockpit")))
                        .then(Commands.literal("perf")
                                .executes(ctx -> setHudPreset(ctx, "perf")))
                        .then(Commands.literal("debug")
                                .executes(ctx -> setHudPreset(ctx, "debug")))
                        .then(Commands.literal("full")
                                .executes(ctx -> setHudPreset(ctx, "debug")))
                        .then(Commands.literal("probes")
                                .executes(ctx -> setHudPreset(ctx, "probes")))
                        .then(Commands.literal("timing")
                                .executes(ctx -> setHudPreset(ctx, "timing")))
                        .then(Commands.literal("preset")
                                .then(Commands.argument("preset", StringArgumentType.word())
                                        .suggests((c, b) -> SharedSuggestionProvider.suggest(HUD_PRESET_SUGGESTIONS, b))
                                        .executes(ctx -> setHudPreset(ctx, StringArgumentType.getString(ctx, "preset")))))
                        .then(Commands.literal("widget")
                                .then(Commands.argument("widget", StringArgumentType.word())
                                        .suggests((c, b) -> SharedSuggestionProvider.suggest(HudProfile.WIDGET_NAMES, b))
                                        .executes(ctx -> setHudWidget(ctx, StringArgumentType.getString(ctx, "widget"), null))
                                        .then(Commands.literal("on")
                                                .executes(ctx -> setHudWidget(ctx, StringArgumentType.getString(ctx, "widget"), Boolean.TRUE)))
                                        .then(Commands.literal("off")
                                                .executes(ctx -> setHudWidget(ctx, StringArgumentType.getString(ctx, "widget"), Boolean.FALSE)))
                                        .then(Commands.argument("enabled", BoolArgumentType.bool())
                                                .executes(ctx -> setHudWidget(ctx, StringArgumentType.getString(ctx, "widget"), BoolArgumentType.getBool(ctx, "enabled"))))))
                        .then(Commands.literal("sidebar")
                                .executes(ctx -> setHudMode(ctx, NucleationHudManager.HudMode.SIDEBAR)))
                        .then(Commands.literal("boss")
                                .executes(ctx -> setHudMode(ctx, NucleationHudManager.HudMode.BOSS)))
                        .then(Commands.literal("off")
                                .executes(ctx -> setHudMode(ctx, NucleationHudManager.HudMode.OFF)))
                        .then(Commands.literal("on")
                                .executes(ctx -> setHudMode(ctx, NucleationHudManager.HudMode.COMPACT)))
                        .then(Commands.literal("pins")
                                .executes(ctx -> listPinnedHuds(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> listPinnedHuds(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("pin")
                                .executes(ctx -> pinHudSurface(ctx, null, "cockpit", null))
                                .then(Commands.literal("here")
                                        .executes(ctx -> pinHudWorld(ctx, "cockpit", null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> pinHudWorld(ctx, "cockpit", StringArgumentType.getString(ctx, "name")))))
                                .then(Commands.literal("cycle")
                                        .executes(ctx -> cyclePinnedHudPreset(ctx, null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> cyclePinnedHudPreset(ctx, StringArgumentType.getString(ctx, "name")))))
                                .then(Commands.literal("remove")
                                        .then(Commands.argument("index", IntegerArgumentType.integer(1, 32))
                                                .executes(ctx -> removePinnedHudAt(ctx, IntegerArgumentType.getInteger(ctx, "index"), null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> removePinnedHudAt(
                                                                ctx,
                                                                IntegerArgumentType.getInteger(ctx, "index"),
                                                                StringArgumentType.getString(ctx, "name"))))))
                                .then(Commands.literal("preset")
                                        .then(Commands.argument("preset", StringArgumentType.word())
                                                .suggests((c, b) -> SharedSuggestionProvider.suggest(PIN_PRESET_SUGGESTIONS, b))
                                                .executes(ctx -> setPinnedHudPreset(ctx, StringArgumentType.getString(ctx, "preset"), null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> setPinnedHudPreset(
                                                                ctx,
                                                                StringArgumentType.getString(ctx, "preset"),
                                                                StringArgumentType.getString(ctx, "name"))))))
                                .then(Commands.literal("widget")
                                        .then(Commands.argument("widget", StringArgumentType.word())
                                                .suggests((c, b) -> SharedSuggestionProvider.suggest(HudProfile.WIDGET_NAMES, b))
                                                .executes(ctx -> setPinnedHudWidget(ctx, StringArgumentType.getString(ctx, "widget"), null, null))
                                                .then(Commands.literal("on")
                                                        .executes(ctx -> setPinnedHudWidget(ctx, StringArgumentType.getString(ctx, "widget"), Boolean.TRUE, null))
                                                        .then(Commands.argument("name", StringArgumentType.word())
                                                                .suggests(REGION_SUGGESTIONS)
                                                                .executes(ctx -> setPinnedHudWidget(ctx, StringArgumentType.getString(ctx, "widget"), Boolean.TRUE, StringArgumentType.getString(ctx, "name")))))
                                                .then(Commands.literal("off")
                                                        .executes(ctx -> setPinnedHudWidget(ctx, StringArgumentType.getString(ctx, "widget"), Boolean.FALSE, null))
                                                        .then(Commands.argument("name", StringArgumentType.word())
                                                                .suggests(REGION_SUGGESTIONS)
                                                                .executes(ctx -> setPinnedHudWidget(ctx, StringArgumentType.getString(ctx, "widget"), Boolean.FALSE, StringArgumentType.getString(ctx, "name")))))))
                                .then(Commands.literal("face")
                                        .then(Commands.argument("dir", StringArgumentType.word())
                                                .suggests((c, b) -> SharedSuggestionProvider.suggest(
                                                        List.of("north", "south", "east", "west", "up"), b))
                                                .executes(ctx -> pinHudSurface(ctx, StringArgumentType.getString(ctx, "dir"), "cockpit", null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> pinHudSurface(
                                                                ctx,
                                                                StringArgumentType.getString(ctx, "dir"),
                                                                "cockpit",
                                                                StringArgumentType.getString(ctx, "name"))))))
                                .then(Commands.literal("scale")
                                        .then(Commands.argument("scale", FloatArgumentType.floatArg(0.5f, 4.0f))
                                                .executes(ctx -> setPinnedHudScale(ctx, FloatArgumentType.getFloat(ctx, "scale"), null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> setPinnedHudScale(
                                                                ctx,
                                                                FloatArgumentType.getFloat(ctx, "scale"),
                                                                StringArgumentType.getString(ctx, "name"))))))
                                .then(Commands.literal("off")
                                        .executes(ctx -> unpinHud(ctx, null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> unpinHud(ctx, StringArgumentType.getString(ctx, "name")))))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> pinHudSurface(ctx, null, "cockpit", StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("unpin")
                                .executes(ctx -> unpinHud(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> unpinHud(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.argument("enabled", BoolArgumentType.bool())
                                .executes(ctx -> setHudMode(ctx, BoolArgumentType.getBool(ctx, "enabled")
                                        ? NucleationHudManager.HudMode.COMPACT
                                        : NucleationHudManager.HudMode.OFF))))
                .then(Commands.literal("debug")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.DEBUG))
                        .executes(ctx -> openDebugDashboard(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> openDebugDashboard(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("break")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.DEBUG))
                        .executes(ctx -> breakpointStatus(ctx, null))
                        .then(Commands.literal("here")
                                .executes(ctx -> breakpointLookingAt(ctx, 0, 0))
                                .then(Commands.literal("rising")
                                        .executes(ctx -> breakpointLookingAt(ctx, 0, 0)))
                                .then(Commands.literal("falling")
                                        .executes(ctx -> breakpointLookingAt(ctx, 1, 0)))
                                .then(Commands.literal("gt")
                                        .then(Commands.argument("threshold", IntegerArgumentType.integer(0, 14))
                                                .executes(ctx -> breakpointLookingAt(ctx, 2, IntegerArgumentType.getInteger(ctx, "threshold")))))
                                .then(Commands.literal("lt")
                                        .then(Commands.argument("threshold", IntegerArgumentType.integer(1, 15))
                                                .executes(ctx -> breakpointLookingAt(ctx, 3, IntegerArgumentType.getInteger(ctx, "threshold")))))
                                .then(Commands.literal("eq")
                                        .then(Commands.argument("threshold", IntegerArgumentType.integer(0, 15))
                                                .executes(ctx -> breakpointLookingAt(ctx, 4, IntegerArgumentType.getInteger(ctx, "threshold"))))))
                        .then(Commands.literal("arm")
                                .executes(ctx -> breakpointRearm(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> breakpointRearm(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("clear")
                                .executes(ctx -> breakpointClear(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> breakpointClear(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("off")
                                .executes(ctx -> breakpointClear(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> breakpointClear(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.argument("target", StringArgumentType.word())
                                .executes(ctx -> breakpointTargetOrStatus(ctx, StringArgumentType.getString(ctx, "target")))
                                .then(Commands.literal("rising")
                                        .executes(ctx -> breakpointSetByToken(ctx, StringArgumentType.getString(ctx, "target"), 0, 0, null))
                                        .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> breakpointSetByToken(ctx, StringArgumentType.getString(ctx, "target"), 0, 0, StringArgumentType.getString(ctx, "name")))))
                                .then(Commands.literal("falling")
                                        .executes(ctx -> breakpointSetByToken(ctx, StringArgumentType.getString(ctx, "target"), 1, 0, null))
                                        .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> breakpointSetByToken(ctx, StringArgumentType.getString(ctx, "target"), 1, 0, StringArgumentType.getString(ctx, "name")))))
                                .then(Commands.literal("gt")
                                        .then(Commands.argument("threshold", IntegerArgumentType.integer(0, 14))
                                                .executes(ctx -> breakpointSetByToken(ctx, StringArgumentType.getString(ctx, "target"), 2, IntegerArgumentType.getInteger(ctx, "threshold"), null))
                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> breakpointSetByToken(ctx, StringArgumentType.getString(ctx, "target"), 2, IntegerArgumentType.getInteger(ctx, "threshold"), StringArgumentType.getString(ctx, "name"))))))
                                .then(Commands.literal("lt")
                                        .then(Commands.argument("threshold", IntegerArgumentType.integer(1, 15))
                                                .executes(ctx -> breakpointSetByToken(ctx, StringArgumentType.getString(ctx, "target"), 3, IntegerArgumentType.getInteger(ctx, "threshold"), null))
                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> breakpointSetByToken(ctx, StringArgumentType.getString(ctx, "target"), 3, IntegerArgumentType.getInteger(ctx, "threshold"), StringArgumentType.getString(ctx, "name"))))))
                                .then(Commands.literal("eq")
                                        .then(Commands.argument("threshold", IntegerArgumentType.integer(0, 15))
                                                .executes(ctx -> breakpointSetByToken(ctx, StringArgumentType.getString(ctx, "target"), 4, IntegerArgumentType.getInteger(ctx, "threshold"), null))
                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> breakpointSetByToken(ctx, StringArgumentType.getString(ctx, "target"), 4, IntegerArgumentType.getInteger(ctx, "threshold"), StringArgumentType.getString(ctx, "name"))))))))
                .then(Commands.literal("update")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.UPDATE))
                        .executes(ctx -> { NucleationFabricUpdater.checkAsync(ctx.getSource(), false); return 1; })
                        .then(Commands.literal("check")
                                .executes(ctx -> { NucleationFabricUpdater.checkAsync(ctx.getSource(), false); return 1; }))
                        .then(Commands.literal("ci")
                                .executes(ctx -> { NucleationFabricUpdater.checkAsync(ctx.getSource(), true); return 1; }))
                        .then(Commands.literal("apply")
                                .executes(ctx -> { NucleationFabricUpdater.applyAsync(ctx.getSource(), false); return 1; })
                                .then(Commands.literal("ci")
                                        .executes(ctx -> { NucleationFabricUpdater.applyAsync(ctx.getSource(), true); return 1; }))))
                .then(Commands.literal("shader")
                        .executes(NucleationCommand::showShaderStatus)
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
                        .then(Commands.literal("corners")
                                .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_CORNERS, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_CORNERS, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("wavefront")
                                .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_WAVEFRONT, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_WAVEFRONT, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("heatmap")
                                .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_HEATMAP, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_HEATMAP, StringArgumentType.getString(ctx, "name")))))
                        .then(shaderStyleNode("optics", NucleationPackServer.STYLE_OPTICS))
                        .then(shaderStyleNode("plasma", NucleationPackServer.STYLE_PLASMA))
                        .then(shaderStyleNode("crystal", NucleationPackServer.STYLE_CRYSTAL))
                        .then(shaderStyleNode("singularity", NucleationPackServer.STYLE_SINGULARITY))
                        .then(shaderStyleNode("mandelbulb", NucleationPackServer.STYLE_MANDELBULB))
                        .then(Commands.literal("demo").executes(NucleationCommand::nextShaderDemo))
                        .then(Commands.literal("off")
                                .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_OFF, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setShaderStyle(ctx, NucleationPackServer.STYLE_OFF, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("activity")
                                .executes(ctx -> toggleShaderActivity(ctx, null, null))
                                .then(Commands.argument("enabled", BoolArgumentType.bool())
                                        .executes(ctx -> toggleShaderActivity(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> toggleShaderActivity(
                                                        ctx,
                                                        BoolArgumentType.getBool(ctx, "enabled"),
                                                        StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("pack")
                                .executes(NucleationCommand::pushShaderPack))
                        .then(Commands.argument("style", StringArgumentType.word())
                                .executes(ctx -> invalidShaderStyle(ctx, StringArgumentType.getString(ctx, "style")))))
                .then(Commands.literal("probe")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.DEBUG))
                        .executes(ctx -> probeLookingAt(ctx, null))
                        .then(Commands.literal("add")
                                .then(Commands.argument("label", StringArgumentType.word())
                                        .executes(ctx -> probeLookingAt(ctx, StringArgumentType.getString(ctx, "label")))
                                        .then(Commands.argument("pos", BlockPosArgument.blockPos())
                                                .executes(ctx -> probeAtPos(
                                                        ctx,
                                                        BlockPosArgument.getBlockPos(ctx, "pos"),
                                                        StringArgumentType.getString(ctx, "label"))))))
                        .then(Commands.literal("rename")
                                .then(Commands.argument("channel", IntegerArgumentType.integer(1))
                                        .then(Commands.argument("label", StringArgumentType.word())
                                                .executes(ctx -> probeRename(
                                                        ctx,
                                                        IntegerArgumentType.getInteger(ctx, "channel"),
                                                        StringArgumentType.getString(ctx, "label"),
                                                        null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> probeRename(
                                                                ctx,
                                                                IntegerArgumentType.getInteger(ctx, "channel"),
                                                                StringArgumentType.getString(ctx, "label"),
                                                                StringArgumentType.getString(ctx, "name")))))))
                        .then(Commands.literal("remove")
                                .then(Commands.argument("channel", IntegerArgumentType.integer(1))
                                        .executes(ctx -> probeRemove(ctx, IntegerArgumentType.getInteger(ctx, "channel"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> probeRemove(
                                                        ctx,
                                                        IntegerArgumentType.getInteger(ctx, "channel"),
                                                        StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("clear")
                                .executes(ctx -> probeClear(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> probeClear(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("list")
                                .executes(ctx -> probeList(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> probeList(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("wand")
                                .executes(NucleationCommand::giveProbeWand))
                        .then(Commands.literal("bus")
                                .then(Commands.argument("label", StringArgumentType.word())
                                        .executes(ctx -> probeBusLookingAt(ctx, StringArgumentType.getString(ctx, "label"), 8))
                                        .then(Commands.argument("bits", IntegerArgumentType.integer(1, 16))
                                                .executes(ctx -> probeBusLookingAt(
                                                        ctx,
                                                        StringArgumentType.getString(ctx, "label"),
                                                        IntegerArgumentType.getInteger(ctx, "bits"))))))
                        .then(Commands.argument("pos", BlockPosArgument.blockPos())
                                .executes(ctx -> probeAtPos(ctx, BlockPosArgument.getBlockPos(ctx, "pos"), null))))
                .then(Commands.literal("scope")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.DEBUG))
                        .executes(ctx -> scopePlaceForPlayer(ctx, null))
                        .then(Commands.literal("off")
                                .executes(ctx -> scopeHide(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> scopeHide(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("arm")
                                .executes(ctx -> scopeArm(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> scopeArm(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("export")
                                .executes(ctx -> scopeExportVcd(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> scopeExportVcd(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("trigger")
                                .then(Commands.literal("free")
                                        .executes(ctx -> scopeTriggerEx(ctx, 0, 0, 0, false, null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> scopeTriggerEx(ctx, 0, 0, 0, false, StringArgumentType.getString(ctx, "name")))))
                                .then(Commands.argument("target", StringArgumentType.word())
                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 0, 0, false, null))
                                        .then(Commands.literal("rising")
                                                .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 0, 0, false, null))
                                                .then(Commands.literal("single")
                                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 0, 0, true, null))
                                                        .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                                .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 0, 0, true, StringArgumentType.getString(ctx, "name")))))
                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 0, 0, false, StringArgumentType.getString(ctx, "name")))))
                                        .then(Commands.literal("falling")
                                                .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 1, 0, false, null))
                                                .then(Commands.literal("single")
                                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 1, 0, true, null))
                                                        .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                                .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 1, 0, true, StringArgumentType.getString(ctx, "name")))))
                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 1, 0, false, StringArgumentType.getString(ctx, "name")))))
                                        .then(Commands.literal("gt")
                                                .then(Commands.argument("threshold", IntegerArgumentType.integer(0, 14))
                                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 2, IntegerArgumentType.getInteger(ctx, "threshold"), false, null))
                                                        .then(Commands.literal("single")
                                                                .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 2, IntegerArgumentType.getInteger(ctx, "threshold"), true, null))
                                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 2, IntegerArgumentType.getInteger(ctx, "threshold"), true, StringArgumentType.getString(ctx, "name")))))))
                                        .then(Commands.literal("lt")
                                                .then(Commands.argument("threshold", IntegerArgumentType.integer(1, 15))
                                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 3, IntegerArgumentType.getInteger(ctx, "threshold"), false, null))
                                                        .then(Commands.literal("single")
                                                                .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 3, IntegerArgumentType.getInteger(ctx, "threshold"), true, null))
                                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 3, IntegerArgumentType.getInteger(ctx, "threshold"), true, StringArgumentType.getString(ctx, "name")))))))
                                        .then(Commands.literal("eq")
                                                .then(Commands.argument("threshold", IntegerArgumentType.integer(0, 15))
                                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 4, IntegerArgumentType.getInteger(ctx, "threshold"), false, null))
                                                        .then(Commands.literal("single")
                                                                .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 4, IntegerArgumentType.getInteger(ctx, "threshold"), true, null))
                                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                                        .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 4, IntegerArgumentType.getInteger(ctx, "threshold"), true, StringArgumentType.getString(ctx, "name")))))))
                                        .then(Commands.literal("single")
                                                .executes(ctx -> scopeTriggerByToken(ctx, StringArgumentType.getString(ctx, "target"), 0, 0, true, null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> scopeTriggerByToken(
                                                                ctx,
                                                                StringArgumentType.getString(ctx, "target"),
                                                                0, 0, true,
                                                                StringArgumentType.getString(ctx, "name")))))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> scopeTriggerByToken(
                                                        ctx,
                                                        StringArgumentType.getString(ctx, "target"),
                                                        0, 0, false,
                                                        StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.argument("pos", BlockPosArgument.blockPos())
                                .then(Commands.argument("yaw", FloatArgumentType.floatArg(-360f, 360f))
                                        .executes(ctx -> scopePlaceAtCoords(
                                                ctx,
                                                BlockPosArgument.getBlockPos(ctx, "pos"),
                                                FloatArgumentType.getFloat(ctx, "yaw"),
                                                null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> scopePlaceAtCoords(
                                                        ctx,
                                                        BlockPosArgument.getBlockPos(ctx, "pos"),
                                                        FloatArgumentType.getFloat(ctx, "yaw"),
                                                        StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> scopePlaceForPlayer(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("fuzz")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.LAB))
                        .then(Commands.literal("quick")
                                .executes(ctx -> launchFuzz(ctx, "door", 64, 0L, 1, 1, 1, new int[0], true, null))
                                .then(Commands.argument("preset", StringArgumentType.word())
                                        .suggests(FUZZ_PRESET_SUGGESTIONS)
                                        .executes(ctx -> launchFuzz(ctx, StringArgumentType.getString(ctx, "preset"), 64, 0L, 1, 1, 1, new int[0], true, null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> launchFuzz(ctx, StringArgumentType.getString(ctx, "preset"), 64, 0L, 1, 1, 1, new int[0], true, StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("seeds")
                                .then(Commands.argument("count", IntegerArgumentType.integer(1, 1_000_000))
                                        .executes(ctx -> runFuzzSeeds(ctx, IntegerArgumentType.getInteger(ctx, "count"), "door", null))
                                        .then(Commands.argument("preset", StringArgumentType.word())
                                                .suggests(FUZZ_PRESET_SUGGESTIONS)
                                                .executes(ctx -> runFuzzSeeds(ctx, IntegerArgumentType.getInteger(ctx, "count"), StringArgumentType.getString(ctx, "preset"), null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> runFuzzSeeds(ctx, IntegerArgumentType.getInteger(ctx, "count"), StringArgumentType.getString(ctx, "preset"), StringArgumentType.getString(ctx, "name")))))))
                        .then(Commands.literal("locationality")
                                .then(Commands.argument("grid", StringArgumentType.word())
                                        .executes(ctx -> runFuzzLocationality(ctx, StringArgumentType.getString(ctx, "grid"), "door", null))
                                        .then(Commands.argument("preset", StringArgumentType.word())
                                                .suggests(FUZZ_PRESET_SUGGESTIONS)
                                                .executes(ctx -> runFuzzLocationality(ctx, StringArgumentType.getString(ctx, "grid"), StringArgumentType.getString(ctx, "preset"), null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> runFuzzLocationality(ctx, StringArgumentType.getString(ctx, "grid"), StringArgumentType.getString(ctx, "preset"), StringArgumentType.getString(ctx, "name")))))))
                        .then(Commands.literal("spam")
                                .then(Commands.argument("delays", StringArgumentType.word())
                                        .executes(ctx -> runFuzzSpam(ctx, StringArgumentType.getString(ctx, "delays"), "door", null))
                                        .then(Commands.argument("preset", StringArgumentType.word())
                                                .suggests(FUZZ_PRESET_SUGGESTIONS)
                                                .executes(ctx -> runFuzzSpam(ctx, StringArgumentType.getString(ctx, "delays"), StringArgumentType.getString(ctx, "preset"), null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> runFuzzSpam(ctx, StringArgumentType.getString(ctx, "delays"), StringArgumentType.getString(ctx, "preset"), StringArgumentType.getString(ctx, "name")))))))
                        .then(Commands.literal("replay")
                                .then(Commands.argument("seed", LongArgumentType.longArg())
                                        .executes(ctx -> replayFuzzSeed(ctx, LongArgumentType.getLong(ctx, "seed"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> replayFuzzSeed(ctx, LongArgumentType.getLong(ctx, "seed"), StringArgumentType.getString(ctx, "name")))))))
                .then(Commands.literal("evolve")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.LAB))
                        .executes(ctx -> launchEvolve(ctx, 20, 32, "fast", null))
                        .then(Commands.literal("apply")
                                .executes(ctx -> applyEvolveWinner(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> applyEvolveWinner(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.argument("generations", IntegerArgumentType.integer(1, 200))
                                .executes(ctx -> launchEvolve(ctx, IntegerArgumentType.getInteger(ctx, "generations"), 32, "fast", null))
                                .then(Commands.argument("population", IntegerArgumentType.integer(4, 256))
                                        .executes(ctx -> launchEvolve(ctx, IntegerArgumentType.getInteger(ctx, "generations"), IntegerArgumentType.getInteger(ctx, "population"), "fast", null))
                                        .then(Commands.argument("preset", StringArgumentType.word())
                                                .suggests(EVOLVE_PRESET_SUGGESTIONS)
                                                .executes(ctx -> launchEvolve(
                                                        ctx,
                                                        IntegerArgumentType.getInteger(ctx, "generations"),
                                                        IntegerArgumentType.getInteger(ctx, "population"),
                                                        StringArgumentType.getString(ctx, "preset"),
                                                        null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> launchEvolve(
                                                                ctx,
                                                                IntegerArgumentType.getInteger(ctx, "generations"),
                                                                IntegerArgumentType.getInteger(ctx, "population"),
                                                                StringArgumentType.getString(ctx, "preset"),
                                                                StringArgumentType.getString(ctx, "name"))))))))
                .then(Commands.literal("help")
                        .executes(ctx -> showHelp(ctx, "basics"))
                        .then(Commands.argument("topic", StringArgumentType.word())
                                .suggests(HELP_TOPIC_SUGGESTIONS)
                                .executes(ctx -> showHelp(ctx, StringArgumentType.getString(ctx, "topic")))))
                .then(Commands.literal("step")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.SPEED))
                        .executes(ctx -> stepTicks(ctx, 1L, null))
                        .then(Commands.argument("ticks", LongArgumentType.longArg(1, 10_000))
                                .executes(ctx -> stepTicks(ctx, LongArgumentType.getLong(ctx, "ticks"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> stepTicks(
                                                ctx,
                                                LongArgumentType.getLong(ctx, "ticks"),
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("save")
                        .executes(ctx -> saveCheckpoint(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.string())
                                .suggests(NucleationCoreCommands.saveArgSuggestions())
                                .executes(ctx -> {
                                    String arg = StringArgumentType.getString(ctx, "name");
                                    if (!arg.contains(".") && NucleationRegionManager.get(arg) != null) {
                                        return saveCheckpoint(ctx, arg);
                                    }
                                    return NucleationCoreCommands.saveSchematicCommand(ctx, arg, null, null);
                                })
                                .then(Commands.argument("format", StringArgumentType.word())
                                        .suggests(NucleationCoreCommands.exportFormatSuggestions())
                                        .executes(ctx -> NucleationCoreCommands.saveSchematicCommand(
                                                ctx,
                                                StringArgumentType.getString(ctx, "name"),
                                                StringArgumentType.getString(ctx, "format"),
                                                null))
                                        .then(Commands.argument("region", StringArgumentType.word())
                                                .suggests(NucleationCoreCommands.regionSuggestions())
                                                .executes(ctx -> NucleationCoreCommands.saveSchematicCommand(
                                                        ctx,
                                                        StringArgumentType.getString(ctx, "name"),
                                                        StringArgumentType.getString(ctx, "format"),
                                                        StringArgumentType.getString(ctx, "region")))))))
                .then(Commands.literal("rewind")
                        .executes(ctx -> rewindCheckpoint(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> rewindCheckpoint(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("record")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.DEBUG))
                        .executes(ctx -> recordHistory(ctx, "toggle", null))
                        .then(Commands.literal("on")
                                .executes(ctx -> recordHistory(ctx, "on", null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> recordHistory(ctx, "on", StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("off")
                                .executes(ctx -> recordHistory(ctx, "off", null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> recordHistory(ctx, "off", StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("clear")
                                .executes(ctx -> recordHistory(ctx, "clear", null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> recordHistory(ctx, "clear", StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("back")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.DEBUG))
                        .executes(ctx -> scrubHistory(ctx, -1L, true, null))
                        .then(Commands.argument("ticks", LongArgumentType.longArg(1, 4096))
                                .executes(ctx -> scrubHistory(ctx, -LongArgumentType.getLong(ctx, "ticks"), true, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> scrubHistory(
                                                ctx,
                                                -LongArgumentType.getLong(ctx, "ticks"),
                                                true,
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("fwd")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.DEBUG))
                        .executes(ctx -> scrubHistory(ctx, 1L, true, null))
                        .then(Commands.argument("ticks", LongArgumentType.longArg(1, 4096))
                                .executes(ctx -> scrubHistory(ctx, LongArgumentType.getLong(ctx, "ticks"), true, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> scrubHistory(
                                                ctx,
                                                LongArgumentType.getLong(ctx, "ticks"),
                                                true,
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("scrub")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.DEBUG))
                        .executes(ctx -> openScrubOrDebug(ctx, null))
                        .then(Commands.argument("frameIndex", LongArgumentType.longArg(0, 4095))
                                .executes(ctx -> scrubHistory(ctx, LongArgumentType.getLong(ctx, "frameIndex"), false, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> scrubHistory(
                                                ctx,
                                                LongArgumentType.getLong(ctx, "frameIndex"),
                                                false,
                                                StringArgumentType.getString(ctx, "name"))))))
                .then(Commands.literal("rate")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.SPEED))
                        .then(Commands.argument("ticksPerServerTick", DoubleArgumentType.doubleArg(0.0, 100_000.0))
                                .executes(ctx -> setRate(ctx, DoubleArgumentType.getDouble(ctx, "ticksPerServerTick"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setRate(
                                                ctx,
                                                DoubleArgumentType.getDouble(ctx, "ticksPerServerTick"),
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
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.SPEED))
                        .then(Commands.literal("idle")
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
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.SPEED))
                        .executes(ctx -> stopWarp(ctx, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> stopWarp(ctx, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("pause")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.SPEED))
                        .executes(ctx -> setPaused(ctx, true, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> setPaused(ctx, true, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("resume")
                        .requires(src -> FabricPermissions.has(src, NucleationPermissions.SPEED))
                        .executes(ctx -> setPaused(ctx, false, null))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> setPaused(ctx, false, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("set")
                        .then(Commands.literal("jit")
                                .then(Commands.argument("enabled", BoolArgumentType.bool())
                                        .executes(ctx -> setJit(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> setJit(ctx, BoolArgumentType.getBool(ctx, "enabled"), StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("autocompile")
                                .then(Commands.argument("enabled", BoolArgumentType.bool())
                                        .executes(ctx -> setAutocompile(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> setAutocompile(ctx, BoolArgumentType.getBool(ctx, "enabled"), StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("follow")
                                .executes(ctx -> toggleAutoFollow(ctx, null, null))
                                .then(Commands.argument("enabled", BoolArgumentType.bool())
                                        .executes(ctx -> toggleAutoFollow(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> toggleAutoFollow(ctx, BoolArgumentType.getBool(ctx, "enabled"), StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("stretch")
                                .executes(ctx -> togglePulseStretch(ctx, null, null))
                                .then(Commands.argument("enabled", BoolArgumentType.bool())
                                        .executes(ctx -> togglePulseStretch(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> togglePulseStretch(ctx, BoolArgumentType.getBool(ctx, "enabled"), StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("keeploaded")
                                .then(Commands.argument("enabled", BoolArgumentType.bool())
                                        .executes(ctx -> setKeepLoaded(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> setKeepLoaded(ctx, BoolArgumentType.getBool(ctx, "enabled"), StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("fastwire")
                                .then(Commands.argument("enabled", BoolArgumentType.bool())
                                        .executes(ctx -> setFastWire(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> setFastWire(ctx, BoolArgumentType.getBool(ctx, "enabled"), StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("flush")
                                .then(Commands.argument("serverTickInterval", IntegerArgumentType.integer(1, 200))
                                        .executes(ctx -> setFlushInterval(ctx, IntegerArgumentType.getInteger(ctx, "serverTickInterval"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> setFlushInterval(ctx, IntegerArgumentType.getInteger(ctx, "serverTickInterval"), StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("budget")
                                .then(Commands.argument("maxFlushMs", IntegerArgumentType.integer(0, 1000))
                                        .executes(ctx -> setFlushBudget(ctx, IntegerArgumentType.getInteger(ctx, "maxFlushMs"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> setFlushBudget(ctx, IntegerArgumentType.getInteger(ctx, "maxFlushMs"), StringArgumentType.getString(ctx, "name"))))))
                        .then(Commands.literal("reload")
                                .executes(ctx -> rebind(ctx, null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> rebind(ctx, StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.literal("outline")
                                .executes(ctx -> outline(ctx, 10, null))
                                .then(Commands.argument("seconds", IntegerArgumentType.integer(1, 300))
                                        .executes(ctx -> outline(ctx, IntegerArgumentType.getInteger(ctx, "seconds"), null))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> outline(ctx, IntegerArgumentType.getInteger(ctx, "seconds"), StringArgumentType.getString(ctx, "name")))))))
                .then(Commands.literal("wand")
                        .executes(ctx -> giveOmniWand(ctx, null))
                        .then(Commands.argument("mode", StringArgumentType.word())
                                .suggests((c, b) -> SharedSuggestionProvider.suggest(
                                        List.of("bus", "path", "wp", "probe", "stack", "inspect"), b))
                                .executes(ctx -> giveOmniWand(ctx, StringArgumentType.getString(ctx, "mode")))));
        NucleationCoreCommands.attach(root);
        return root;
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

    private static LiteralArgumentBuilder<CommandSourceStack> buildLoadSubcommand(String literal) {
        return Commands.literal(literal)
                .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                .then(Commands.argument("file", StringArgumentType.string())
                        .suggests(STRUCTURE_FILE_SUGGESTIONS)
                        .executes(ctx -> startPlacementGhost(
                                ctx,
                                StringArgumentType.getString(ctx, "file"),
                                null
                        ))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .executes(ctx -> startPlacementGhost(
                                        ctx,
                                        StringArgumentType.getString(ctx, "file"),
                                        StringArgumentType.getString(ctx, "name")
                                ))
                                .then(Commands.argument("pos", BlockPosArgument.blockPos())
                                        .executes(ctx -> loadStructureAndBind(
                                                ctx,
                                                StringArgumentType.getString(ctx, "file"),
                                                StringArgumentType.getString(ctx, "name"),
                                                BlockPosArgument.getBlockPos(ctx, "pos")
                                        )))));
    }

    private static int startPlacementGhost(
            CommandContext<CommandSourceStack> ctx,
            String fileName,
            String explicitName
    ) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            ctx.getSource().sendFailure(Component.literal(
                    "Console must specify name and coordinates: /nuc load <file> <name> <x y z>"));
            return 0;
        }
        Path file = SchematicLoader.resolveFile(fileName);
        if (file == null) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Schematic not found: '" + fileName
                            + "' (checked config/nucleation/structures/ & config/worldedit/schematics/)"));
            return 0;
        }
        String regionName = (explicitName != null && !explicitName.isBlank())
                ? explicitName
                : SchematicLoader.defaultRegionNameFor(file);
        try {
            SchematicLoader.LoadedSchematic schem = SchematicLoader.load(player.level(), file);
            PlacementGhostManager.startGhost(player, schem, regionName);
            return 1;
        } catch (Exception ex) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Failed to load '" + fileName + "': " + ex.getMessage()));
            return 0;
        }
    }

    private static int confirmGhost(CommandContext<CommandSourceStack> ctx) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            return 0;
        }
        if (!PlacementGhostManager.hasActiveGhost(player.getUUID())) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] No active placement ghost. Run /nuc load <file> first."));
            return 0;
        }
        try {
            long t0 = System.nanoTime();
            List<String> overlaps = PlacementGhostManager.getActiveGhostOverlappingRegions(player);
            int nonAirCount = PlacementGhostManager.getActiveGhostNonAirCount(player.getUUID());
            RegionEngine engine = PlacementGhostManager.confirmGhost(player);
            double ms = (System.nanoTime() - t0) / 1e6;
            if (engine == null) {
                ctx.getSource().sendSuccess(() -> NucleationUi.brand()
                        .append(Component.literal(String.format(
                                Locale.ROOT, "Applied in-place (%,d non-air blocks) in %.1f ms  ",
                                nonAirCount, ms))
                                .withStyle(ChatFormatting.GREEN))
                        .append(NucleationUi.pill("↩ Undo", "/nuc undo",
                                "Restore every original block", ChatFormatting.GOLD)), false);
                if (!overlaps.isEmpty()) {
                    String joined = String.join(", ", overlaps);
                    String first = overlaps.get(0);
                    ctx.getSource().sendSuccess(() -> Component.literal("  ")
                            .append(Component.literal("Modified blocks inside '" + joined
                                    + "'; run /nuc set reload " + first + " or re-select if bounds expanded. ")
                                    .withStyle(ChatFormatting.YELLOW))
                            .append(NucleationUi.pill("Reload " + first, "/nuc set reload " + first,
                                    "Reload '" + first + "' from world blocks", ChatFormatting.AQUA)), false);
                }
                return 1;
            }
            sendPasteSuccess(ctx.getSource(), engine, ms, nonAirCount);
            return 1;
        } catch (Exception ex) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Paste failed: " + ex.getMessage()));
            return 0;
        }
    }

    private static int rotateGhost(CommandContext<CommandSourceStack> ctx, int quarterTurns) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null || !PlacementGhostManager.rotateGhost(player, quarterTurns == 0 ? 1 : quarterTurns)) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] No active placement ghost to rotate."));
            return 0;
        }
        return 1;
    }

    private static int toggleGhostLock(CommandContext<CommandSourceStack> ctx) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null || !PlacementGhostManager.toggleLock(player)) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] No active placement ghost to lock."));
            return 0;
        }
        return 1;
    }

    private static int nudgeGhost(CommandContext<CommandSourceStack> ctx, int dx, int dy, int dz) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null || !PlacementGhostManager.nudgeGhost(player, dx, dy, dz)) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] No active placement ghost to nudge."));
            return 0;
        }
        return 1;
    }

    private static int cancelGhost(CommandContext<CommandSourceStack> ctx) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null || !PlacementGhostManager.cancelGhost(player, true)) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] No active placement ghost to cancel."));
            return 0;
        }
        return 1;
    }

    private static int undoPaste(CommandContext<CommandSourceStack> ctx) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] /nuc undo is player-only."));
            return 0;
        }
        return PlacementGhostManager.undoLastPaste(player);
    }

    private static void sendPasteSuccess(CommandSourceStack source, RegionEngine engine, double ms) {
        sendPasteSuccess(source, engine, ms, -1);
    }

    private static void sendPasteSuccess(CommandSourceStack source, RegionEngine engine, double ms, int nonAirBlocks) {
        BoundingBox b = engine.getBox();
        long vol = (long) b.getXSpan() * b.getYSpan() * b.getZSpan();
        String countText = nonAirBlocks >= 0
                ? String.format(Locale.ROOT, "%,d non-air blocks", nonAirBlocks)
                : String.format(Locale.ROOT, "%,d vol", vol);
        Component body = Component.literal(String.format(
                Locale.ROOT,
                "Pasted %dx%dx%d (%s) in %.1f ms · %s  ",
                b.getXSpan(), b.getYSpan(), b.getZSpan(),
                countText,
                ms, engine.getLastStats().modeName()
        )).withStyle(ChatFormatting.GREEN)
                .append(NucleationUi.pill("↩ Undo", "/nuc undo",
                        "Unbind region & restore original terrain", ChatFormatting.YELLOW))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Open", "/nuc ui speed " + engine.getName(),
                        "Open region dashboard", ChatFormatting.AQUA));
        NucleationUi.okRegion(source, engine.getName(), body);
    }

    /**
     * Silently places any supported structure ({@code .snbt}, {@code .schem},
     * {@code .litematic}, {@code .nbt}) with zero neighbor updates, records an
     * undo snapshot, and binds it immediately with a clean tick-0 checkpoint.
     */
    private static int loadStructureAndBind(
            CommandContext<CommandSourceStack> ctx,
            String fileName,
            String name,
            BlockPos origin
    ) {
        Path file = SchematicLoader.resolveFile(fileName);
        if (file == null) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Schematic not found: '" + fileName
                            + "' (checked config/nucleation/structures/ & config/worldedit/schematics/)"));
            return 0;
        }
        ServerLevel level = ctx.getSource().getLevel();
        ServerPlayer player = ctx.getSource().getPlayer();
        try {
            long t0 = System.nanoTime();
            SchematicLoader.LoadedSchematic schem = SchematicLoader.load(level, file);
            RegionEngine engine = PlacementGhostManager.pasteAndBind(level, player, schem, name, origin, 0);
            double ms = (System.nanoTime() - t0) / 1e6;
            sendPasteSuccess(ctx.getSource(), engine, ms, schem.nonAirCount());
            return 1;
        } catch (Exception ex) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Failed to load '" + fileName + "': " + ex.getMessage()));
            return 0;
        }
    }

    private static int placeTemplateAndBind(
            CommandContext<CommandSourceStack> ctx,
            Identifier templateId,
            String name,
            BlockPos origin
    ) {
        ServerLevel level = ctx.getSource().getLevel();
        StructureTemplate template = level.getStructureTemplateManager().get(templateId).orElse(null);
        if (template == null) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Unknown structure template '" + templateId + "'."));
            return 0;
        }
        Vec3i sz = template.getSize();
        if (sz.getX() <= 0 || sz.getY() <= 0 || sz.getZ() <= 0) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Template '" + templateId + "' is empty."));
            return 0;
        }
        // Unbind existing region with same name before clearing/placing.
        NucleationRegionManager.unbind(name, ctx.getSource().getServer());

        BoundingBox box = new BoundingBox(
                origin.getX() - 1, origin.getY(), origin.getZ() - 1,
                origin.getX() + sz.getX(), origin.getY() + sz.getY(), origin.getZ() + sz.getZ()
        );
        int silentFlags = Block.UPDATE_CLIENTS
                | Block.UPDATE_KNOWN_SHAPE
                | Block.UPDATE_SUPPRESS_DROPS
                | Block.UPDATE_SKIP_ON_PLACE;

        // Clear target volume silently (air with no neighbor triggers).
        BlockPos.MutableBlockPos mp = new BlockPos.MutableBlockPos();
        for (int y = box.minY(); y <= box.maxY(); y++) {
            for (int z = box.minZ(); z <= box.maxZ(); z++) {
                for (int x = box.minX(); x <= box.maxX(); x++) {
                    mp.set(x, y, z);
                    if (!level.getBlockState(mp).isAir()) {
                        level.setBlock(mp, Blocks.AIR.defaultBlockState(), silentFlags);
                    }
                }
            }
        }

        StructurePlaceSettings settings = new StructurePlaceSettings().setKnownShape(true);
        template.placeInWorld(level, origin, origin, settings, level.getRandom(), silentFlags);
        level.getBlockTicks().clearArea(box);
        level.clearBlockEvents(box);

        int res = bindBox(ctx, name, level, box);
        if (res > 0) {
            RegionEngine r = NucleationRegionManager.get(name);
            if (r != null) {
                r.saveCheckpoint();
            }
        }
        return res;
    }

    private static int bindBox(CommandContext<CommandSourceStack> ctx, String name, ServerLevel level, BoundingBox box) {
        long vol = (long) box.getXSpan() * box.getYSpan() * box.getZSpan();
        long maxVol = FabricPermissions.maxVolume(ctx.getSource());
        if (vol > maxVol) {
            NucleationUi.fail(ctx.getSource(), String.format(
                    Locale.ROOT, "Region volume (%,d blocks) exceeds your rank limit (%,d blocks).", vol, maxVol));
            return 0;
        }
        long t0 = System.nanoTime();
        try {
            RegionEngine region = NucleationRegionManager.bind(name, level, box);
            ServerPlayer sp = ctx.getSource().getPlayer();
            boolean hasShader = region.getShaderStyle() != NucleationPackServer.STYLE_OFF
                    && sp != null && NucleationPackServer.hasPackLoaded(sp.getUUID());
            if (!hasShader) {
                region.showOutline(8);
            }
            double ms = (System.nanoTime() - t0) / 1e6;
            NucleationUi.okRegion(ctx.getSource(), region, String.format(
                    Locale.ROOT,
                    "Bound %dx%dx%d (%,d blocks) in %.1f ms",
                    box.getXSpan(), box.getYSpan(), box.getZSpan(), region.getVolume(), ms));
            if (ctx.getSource().getPlayer() != null) {
                NucleationUi.sendDashboard(ctx.getSource(), region, NucleationUi.TAB_SPEED);
            }
            return 1;
        } catch (RuntimeException e) {
            NucleationUi.fail(ctx.getSource(), "Bind failed: " + e.getMessage());
            return 0;
        }
    }

    private static int rebind(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine target = resolve(ctx, name);
        if (target == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        long t0 = System.nanoTime();
        try {
            RegionEngine fresh = NucleationRegionManager.rebind(target.getName(), ctx.getSource().getServer());
            ServerPlayer sp = ctx.getSource().getPlayer();
            boolean hasShader = fresh.getShaderStyle() != NucleationPackServer.STYLE_OFF
                    && sp != null && NucleationPackServer.hasPackLoaded(sp.getUUID());
            if (!hasShader) {
                fresh.showOutline(6);
            }
            double ms = (System.nanoTime() - t0) / 1e6;
            NucleationUi.okRegion(ctx.getSource(), fresh, String.format(
                    Locale.ROOT, "Reloaded from world in %.1f ms · %s",
                    ms, fresh.getLastStats().modeName()));
            return 1;
        } catch (RuntimeException e) {
            NucleationUi.fail(ctx.getSource(), "Reload failed: " + e.getMessage());
            return 0;
        }
    }

    private static int unbind(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine target = resolve(ctx, name);
        if (target == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        NucleationRegionManager.unbind(target.getName(), ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), target, "Unbound · blocks synced back to vanilla");
        return 1;
    }

    private static int unbindAll(CommandContext<CommandSourceStack> ctx) {
        int count = NucleationRegionManager.unbindAll(ctx.getSource().getServer());
        NucleationUi.ok(ctx.getSource(), "Unbound " + count + " region(s)");
        return count;
    }

    private static int openMenu(CommandContext<CommandSourceStack> ctx) {
        var all = NucleationRegionManager.all();
        if (all.isEmpty()) {
            NucleationUi.sendEmptyMenu(ctx.getSource());
            return 1;
        }
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player != null) {
            RegionEngine focused = NucleationRegionManager.resolveTarget(null, player);
            if (focused != null) {
                NucleationUi.sendDashboard(ctx.getSource(), focused, NucleationUi.TAB_SPEED);
                return 1;
            }
        }
        if (all.size() == 1) {
            NucleationUi.sendDashboard(ctx.getSource(), all.iterator().next(), NucleationUi.TAB_SPEED);
            return 1;
        }
        NucleationUi.sendRegionList(ctx.getSource());
        return all.size();
    }

    private static int openTab(CommandContext<CommandSourceStack> ctx, String tab, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        NucleationUi.sendDashboard(ctx.getSource(), r, tab);
        return 1;
    }

    private static int statusIndex(CommandContext<CommandSourceStack> ctx) {
        NucleationUi.sendRegionList(ctx.getSource());
        return Math.max(1, NucleationRegionManager.all().size());
    }

    private static int statusOne(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = NucleationRegionManager.get(name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "Unknown region '" + name + "'.");
            return 0;
        }
        NucleationUi.sendDashboard(ctx.getSource(), r, NucleationUi.TAB_SPEED);
        return 1;
    }

    private static int toggleShaderActivity(CommandContext<CommandSourceStack> ctx, Boolean explicit, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        boolean next = explicit != null ? explicit : !r.isShaderActivityEnabled();
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.setShaderActivityEnabled(level, next);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Activity highlight → " + (next ? "ON" : "OFF"));
        return 1;
    }

    private static int showHelp(CommandContext<CommandSourceStack> ctx, String topic) {
        NucleationUi.sendHelp(ctx.getSource(), topic);
        return 1;
    }

    // ---- Multimeter Probes & Oscilloscope Commands ----

    private static int probeLookingAt(CommandContext<CommandSourceStack> ctx, String explicitLabel) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "Console must pass coordinates: /nuc probe add <label> <x y z>");
            return 0;
        }
        HitResult hit = player.pick(24.0, 0.0f, false);
        if (hit.getType() != HitResult.Type.BLOCK || !(hit instanceof BlockHitResult bhr)) {
            NucleationUi.fail(ctx.getSource(), "Look at a block inside a Nucleation region (within 24 blocks).");
            return 0;
        }
        return probeAtPos(ctx, bhr.getBlockPos(), explicitLabel);
    }

    private static int probeAtPos(CommandContext<CommandSourceStack> ctx, BlockPos pos, String explicitLabel) {
        ServerLevel level = ctx.getSource().getLevel();
        RegionEngine r = NucleationRegionManager.findContaining(level, pos);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "Block at " + pos.toShortString() + " is outside any bound region.");
            return 0;
        }
        String label = explicitLabel;
        if (label == null || label.isBlank()) {
            Identifier blockId = BuiltInRegistries.BLOCK.getKey(level.getBlockState(pos).getBlock());
            label = ProbeScopeModel.abbreviateBlockName(blockId.getPath());
        }
        int chId = r.addProbe(level, pos, label);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        TextColor tc = ProbeScopeOverlay.channelTextColor(chId);
        String n = r.getName();
        MutableComponent body = Component.literal("CH" + chId + " " + label).withStyle(s -> s.withColor(tc).withBold(true))
                .append(Component.literal(" attached @ " + pos.toShortString() + "  ").withStyle(ChatFormatting.GRAY))
                .append(NucleationUi.pill("🎯 Break", "/nuc break " + chId + " rising " + n,
                        "Arm rising-edge hardware breakpoint on CH" + chId, ChatFormatting.GOLD))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Scope", "/nuc scope " + n, "Place floating 3D Logic Analyzer", ChatFormatting.AQUA))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("List", "/nuc probe list " + n, "Show multimeter table", ChatFormatting.GREEN))
                .append(NucleationUi.sp())
                .append(NucleationUi.pill("Debug", "/nuc debug " + n, "Open unified debugger panel", ChatFormatting.GRAY));
        NucleationUi.okRegion(ctx.getSource(), n, body);
        return 1;
    }

    static String abbreviateBlockName(String path) {
        return ProbeScopeModel.abbreviateBlockName(path);
    }

    private static int probeRename(CommandContext<CommandSourceStack> ctx, int chId, String label, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (!r.renameProbe(level, chId, label)) {
            NucleationUi.fail(ctx.getSource(), "No probe CH" + chId + " on '" + r.getName() + "'.");
            return 0;
        }
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Renamed CH" + chId + " → " + label);
        return 1;
    }

    private static int probeRemove(CommandContext<CommandSourceStack> ctx, int chId, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (!r.removeProbe(level, chId)) {
            NucleationUi.fail(ctx.getSource(), "No probe CH" + chId + " on '" + r.getName() + "'.");
            return 0;
        }
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Removed probe CH" + chId);
        return 1;
    }

    private static int probeClear(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.clearProbes(level);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Cleared all probes & disarmed breakpoint");
        return 1;
    }

    private static int giveOmniWand(CommandContext<CommandSourceStack> ctx, String rawMode) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "Only players can receive the Nucleation Wand.");
            return 0;
        }
        NucleationWandState.WandMode mode = null;
        if (rawMode != null && !rawMode.isBlank()) {
            mode = NucleationWandState.WandMode.fromString(rawMode);
            if (mode == null) {
                NucleationUi.fail(ctx.getSource(), "Unknown wand mode '" + rawMode + "'. Choose: bus, path, wp, probe, stack, inspect.");
                return 0;
            }
        }
        NucleationWandManager.giveOrSwitch(ctx.getSource(), player, mode);
        return 1;
    }

    private static int giveProbeWand(CommandContext<CommandSourceStack> ctx) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "Only players can receive the Probe Wand.");
            return 0;
        }
        NucleationWandManager.giveOrSwitch(ctx.getSource(), player, NucleationWandState.WandMode.PROBE);
        return 1;
    }

    private static int probeList(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        NucleationUi.sendProbeList(ctx.getSource(), r, r.fetchProbesPacked());
        return 1;
    }

    private static int scopePlaceForPlayer(CommandContext<CommandSourceStack> ctx, String name) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "Console must pass coordinates & yaw: /nuc scope <x y z> <yaw> [region]");
            return 0;
        }
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            NucleationUi.fail(ctx.getSource(), "Target dimension not loaded.");
            return 0;
        }
        float yaw = player.getYRot();
        double yawRad = Math.toRadians(yaw);
        Vec3 forward = new Vec3(-Math.sin(yawRad), 0.0, Math.cos(yawRad));
        Vec3 pos = player.getEyePosition().add(forward.scale(3.6));
        int[] packed = r.fetchProbesPacked();
        boolean autoArmed = false;
        if (packed.length >= ProbeScopeOverlay.PACKED_HEADER_LEN + ProbeScopeOverlay.PACKED_CHANNEL_STRIDE
                && packed[0] > 0 && packed[1] == 0) {
            int firstCh = packed[ProbeScopeOverlay.PACKED_HEADER_LEN];
            r.setProbeTriggerEx(level, firstCh, 0, 0, true);
            autoArmed = true;
        }
        r.placeScope(level, pos, yaw);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        String headline = r.getProbeCount() == 0
                ? "Scope placed (no probes yet — click blocks with Probe Wand)"
                : (autoArmed ? "Scope placed · armed CH1 (" + r.getProbeCount() + " ch)"
                        : "Scope placed (" + r.getProbeCount() + " ch)");
        NucleationUi.sendScopeControls(ctx.getSource(), r, headline);
        return 1;
    }

    private static int scopePlaceAtCoords(
            CommandContext<CommandSourceStack> ctx, BlockPos pos, float yaw, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            NucleationUi.fail(ctx.getSource(), "Target dimension not loaded.");
            return 0;
        }
        r.placeScope(level, Vec3.atCenterOf(pos), yaw);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.sendScopeControls(ctx.getSource(), r,
                "Scope placed @ " + pos.toShortString() + " (" + r.getProbeCount() + " ch)");
        return 1;
    }

    private static int scopeHide(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.hideScope(level);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Scope hidden (probe pins remain active)");
        return 1;
    }

    private static int scopeTriggerByToken(
            CommandContext<CommandSourceStack> ctx,
            String targetToken,
            int mode,
            int threshold,
            boolean singleShot,
            String name
    ) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        int ch = r.resolveProbeChannel(targetToken);
        if (ch <= 0) {
            NucleationUi.fail(ctx.getSource(), "No probe '" + targetToken + "' on '" + r.getName() + "' — run /nuc probe list.");
            return 0;
        }
        return scopeTriggerEx(ctx, ch, mode, threshold, singleShot, r.getName());
    }

    private static int scopeTriggerEx(
            CommandContext<CommandSourceStack> ctx,
            int channelId,
            int mode,
            int threshold,
            boolean singleShot,
            String name
    ) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        if (channelId > 0 && !r.hasProbeChannel(channelId)) {
            NucleationUi.fail(ctx.getSource(), "No probe CH" + channelId + " on '" + r.getName() + "'.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.setProbeTriggerEx(level, channelId, mode, threshold, singleShot);
        if (channelId == 0) {
            NucleationUi.sendScopeControls(ctx.getSource(), r, "Scope → LIVE (free-run)");
        } else {
            String desc = (singleShot ? "single-shot " : "auto ")
                    + ProbeScopeModel.formatConditionWord(mode, threshold)
                    + " on CH" + channelId + " (" + r.getProbeLabel(channelId) + ")";
            NucleationUi.sendScopeControls(ctx.getSource(), r, "Trigger armed: " + desc);
        }
        return 1;
    }

    private static int scopeExportVcd(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        if (r.getProbeCount() == 0) {
            NucleationUi.fail(ctx.getSource(), "No probes attached to export.");
            return 0;
        }
        Path dir = ctx.getSource().getServer().getWorldPath(LevelResource.ROOT).resolve("nucleation-traces");
        String file = AtomicFiles.safeName(r.getName()) + "-" + Instant.now().getEpochSecond() + ".vcd";
        try {
            Path out = r.exportProbesVcd(dir.resolve(file));
            NucleationUi.okRegion(ctx.getSource(), r,
                    "Exported 64-tick VCD (" + r.getProbeCount() + " ch) → " + out.getFileName());
            return 1;
        } catch (IOException e) {
            NucleationUi.fail(ctx.getSource(), "VCD export failed: " + e.getMessage());
            return 0;
        }
    }

    // ---- In-Game Multi-Core mc-lab Fuzzing & Deterministic Seed Replay ----

    private static int runFuzzSeeds(CommandContext<CommandSourceStack> ctx, int count, String preset, String name) {
        return launchFuzz(ctx, preset, count, 0L, 1, 1, 1, new int[0], false, name);
    }

    private static int runFuzzLocationality(CommandContext<CommandSourceStack> ctx, String gridSpec, String preset, String name) {
        String[] parts = gridSpec.toLowerCase(Locale.ROOT).split("x");
        if (parts.length != 3) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Grid must be WxHxL (e.g. 4x1x4)."));
            return 0;
        }
        int ox = Math.max(1, Integer.parseInt(parts[0]));
        int oy = Math.max(1, Integer.parseInt(parts[1]));
        int oz = Math.max(1, Integer.parseInt(parts[2]));
        return launchFuzz(ctx, preset, 1, 0L, ox, oy, oz, new int[0], false, name);
    }

    private static int runFuzzSpam(CommandContext<CommandSourceStack> ctx, String csv, String preset, String name) {
        String[] parts = csv.split(",");
        int[] delays = new int[parts.length];
        for (int i = 0; i < parts.length; i++) {
            delays[i] = Math.max(1, Integer.parseInt(parts[i].trim()));
        }
        return launchFuzz(ctx, preset, 1, 0L, 1, 1, 1, delays, false, name);
    }

    private static int launchFuzz(
            CommandContext<CommandSourceStack> ctx,
            String preset,
            int seeds,
            long seedStart,
            int ox, int oy, int oz,
            int[] spamDelays,
            boolean stopFirst,
            String name
    ) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Dimension not loaded."));
            return 0;
        }
        String lower = preset == null ? "door" : preset.toLowerCase(Locale.ROOT);
        String cleanPreset = switch (lower) {
            case "storage", "shulker", "farm" -> lower;
            default -> "door";
        };
        int uses = ("storage".equals(cleanPreset) || "shulker".equals(cleanPreset) || "farm".equals(cleanPreset)) ? 1 : 2;
        CommandSourceStack src = ctx.getSource();
        UUID init = src.getPlayer() != null ? src.getPlayer().getUUID() : null;
        try {
            r.startAsyncFuzz(level, cleanPreset, seeds, seedStart, ox, oy, oz, spamDelays,
                    null, uses, 40L, 120L, stopFirst, init, obj -> sendFuzzReport(src, r.getName(), cleanPreset, obj));
            src.sendSuccess(() -> Component.literal(String.format(
                    Locale.ROOT,
                    "[Nucleation] Fuzzing '%s' (%s preset: %d seed(s), %dx%dx%d origins%s) across all CPU cores...",
                    r.getName(), cleanPreset, seeds, ox, oy, oz, stopFirst ? ", stop-on-first" : ""
            )), false);
            return 1;
        } catch (RuntimeException e) {
            src.sendFailure(Component.literal("[Nucleation] Fuzz failed: " + e.getMessage()));
            return 0;
        }
    }

    private static int togglePulseStretch(CommandContext<CommandSourceStack> ctx, Boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        boolean next = enabled != null ? enabled : !r.isPulseStretch();
        r.setPulseStretch(next);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Pulse-Stretch → " + (next ? "ON" : "OFF"));
        return 1;
    }

    private static int toggleAutoFollow(CommandContext<CommandSourceStack> ctx, Boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        boolean next = enabled != null ? enabled : !r.isAutoFollow();
        r.setAutoFollow(next);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Auto-Follow → " + (next ? "ON" : "OFF"));
        return 1;
    }

    private static void sendFuzzReport(CommandSourceStack src, String regionName, String preset, JsonObject obj) {
        int total = obj.has("totalRuns") ? obj.get("totalRuns").getAsInt() : 0;
        int passed = obj.has("passed") ? obj.get("passed").getAsInt() : 0;
        int failed = obj.has("failed") ? obj.get("failed").getAsInt() : 0;
        double failureRate = obj.has("failureRate") ? obj.get("failureRate").getAsDouble()
                : (total > 0 ? (double) failed / total : 0.0);
        double wilsonLow = obj.has("wilsonLow") ? obj.get("wilsonLow").getAsDouble() : 0.0;
        double wilsonHigh = obj.has("wilsonHigh") ? obj.get("wilsonHigh").getAsDouble() : 0.0;
        double ms = obj.has("elapsedMs") ? obj.get("elapsedMs").getAsDouble() : 0.0;
        double rps = obj.has("runsPerSec") ? obj.get("runsPerSec").getAsDouble() : 0.0;

        ChatFormatting statusCol = failed == 0 ? ChatFormatting.GREEN : ChatFormatting.RED;
        String ciText = "";
        if (total >= 32) {
            if (failed == 0) {
                ciText = String.format(Locale.ROOT, "  •  0 failures [95%% CI < %.2f%%]", wilsonHigh * 100.0);
            } else {
                ciText = String.format(
                        Locale.ROOT,
                        "  •  fail rate %.2f%% [95%% CI: %.2f%%–%.2f%%]",
                        failureRate * 100.0, wilsonLow * 100.0, wilsonHigh * 100.0
                );
            }
        }
        final String finalCiText = ciText;
        src.sendSuccess(() -> Component.literal("⚡ Fuzz Report: ").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                .append(Component.literal(regionName).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" (" + preset + ")  •  ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal(passed + "/" + total + " passed").withStyle(statusCol, ChatFormatting.BOLD))
                .append(Component.literal(finalCiText).withStyle(failed == 0 ? ChatFormatting.GREEN : ChatFormatting.GOLD))
                .append(Component.literal(String.format(Locale.ROOT, "  •  %.0f ms (%.1f runs/s)", ms, rps))
                        .withStyle(ChatFormatting.GRAY)), true);

        if (failed > 0 && obj.has("clusters") && obj.get("clusters").isJsonArray()) {
            JsonArray clusters = obj.getAsJsonArray("clusters");
            for (int i = 0; i < clusters.size(); i++) {
                JsonObject c = clusters.get(i).getAsJsonObject();
                String sig = c.has("signature") ? c.get("signature").getAsString() : "failure";
                int cnt = c.has("count") ? c.get("count").getAsInt() : 1;
                long seed = (c.has("seed") && !c.get("seed").isJsonNull()) ? c.get("seed").getAsLong() : 0L;
                String msg = c.has("message") ? c.get("message").getAsString() : "";
                MutableComponent row = Component.literal("  • [" + cnt + "×] " + sig + ": ").withStyle(ChatFormatting.RED)
                        .append(Component.literal(msg.length() > 80 ? msg.substring(0, 77) + "..." : msg).withStyle(ChatFormatting.GRAY))
                        .append(Component.literal(" "))
                        .append(button(
                                "Replay Seed " + seed,
                                "/nuc fuzz replay " + seed + " " + regionName,
                                "Rewind region, load exact failing RNG seed " + seed + ", and trigger live!",
                                ChatFormatting.GOLD
                        ));
                src.sendSuccess(() -> row, false);
            }
        }
    }

    private static int replayFuzzSeed(CommandContext<CommandSourceStack> ctx, long seed, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Dimension not loaded."));
            return 0;
        }
        BlockPos fired = r.replayFuzzSeed(level, seed, true);
        String suffix = fired != null ? " and triggered input at " + fired.toShortString() : "";
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Rewound '" + r.getName() + "', loaded deterministic RNG seed " + seed + suffix + "."), false);
        return 1;
    }

    // ---- In-Game Genetic Circuit Optimizer (/nuc evolve) ----

    private static int launchEvolve(
            CommandContext<CommandSourceStack> ctx,
            int generations,
            int population,
            String preset,
            String name
    ) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Dimension not loaded."));
            return 0;
        }
        String lower = preset == null ? "fast" : preset.toLowerCase(Locale.ROOT);
        String cleanPreset = switch (lower) {
            case "door", "storage", "shulker", "repair" -> lower;
            default -> "fast";
        };
        CommandSourceStack src = ctx.getSource();
        UUID init = src.getPlayer() != null ? src.getPlayer().getUUID() : null;
        try {
            r.startAsyncEvolve(level, cleanPreset, generations, population, 0L, null, init,
                    obj -> sendEvolveReport(src, r.getName(), cleanPreset, obj));
            src.sendSuccess(() -> Component.literal(String.format(
                    Locale.ROOT,
                    "[Nucleation] Evolving '%s' (%s preset: %d generations × %d pop) across all CPU cores...",
                    r.getName(), cleanPreset, generations, population
            )), false);
            return 1;
        } catch (RuntimeException e) {
            src.sendFailure(Component.literal("[Nucleation] Evolve failed: " + e.getMessage()));
            return 0;
        }
    }

    private static void sendEvolveReport(
            CommandSourceStack src, String regionName, String preset, JsonObject obj
    ) {
        int geneCount = obj.has("geneCount") ? obj.get("geneCount").getAsInt() : 0;
        int gens = obj.has("generations") ? obj.get("generations").getAsInt() : 0;
        int evals = obj.has("totalEvaluations") ? obj.get("totalEvaluations").getAsInt() : 0;
        double ms = obj.has("elapsedMs") ? obj.get("elapsedMs").getAsDouble() : 0.0;
        double eps = obj.has("evalsPerSec") ? obj.get("evalsPerSec").getAsDouble() : 0.0;
        String backend = obj.has("backend") ? obj.get("backend").getAsString() : "Pooled-mc-tick";
        long baseTicks = obj.has("baselineSettleTicks") ? obj.get("baselineSettleTicks").getAsLong() : 0L;
        long bestTicks = obj.has("bestSettleTicks") ? obj.get("bestSettleTicks").getAsLong() : 0L;
        int baseDelay = obj.has("baselineDelaySum") ? obj.get("baselineDelaySum").getAsInt() : 0;
        int bestDelay = obj.has("bestDelaySum") ? obj.get("bestDelaySum").getAsInt() : 0;
        boolean basePass = !obj.has("baselinePassed") || obj.get("baselinePassed").getAsBoolean();
        boolean bestPass = !obj.has("bestPassed") || obj.get("bestPassed").getAsBoolean();
        JsonArray changes = (obj.has("changedBlocks") && obj.get("changedBlocks").isJsonArray())
                ? obj.getAsJsonArray("changedBlocks")
                : new JsonArray();

        src.sendSuccess(() -> Component.literal("🧬 Evolve Report: ").withStyle(ChatFormatting.LIGHT_PURPLE, ChatFormatting.BOLD)
                .append(Component.literal(regionName).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" (" + preset + " • " + backend + ")  •  ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal(String.format(Locale.ROOT, "%dg / %d evals • %.0f ms (%.0f evals/s)", gens, evals, ms, eps))
                        .withStyle(ChatFormatting.GRAY)), true);

        if (geneCount == 0) {
            src.sendSuccess(() -> Component.literal("  No tunable repeaters or comparators found in region.")
                    .withStyle(ChatFormatting.YELLOW), false);
            return;
        }

        String tickSummary;
        if (bestTicks < baseTicks && baseTicks > 0) {
            double pct = ((double) (baseTicks - bestTicks) / (double) baseTicks) * 100.0;
            tickSummary = String.format(Locale.ROOT, "%dt → %dt (-%.0f%%)", baseTicks, bestTicks, pct);
        } else {
            tickSummary = baseTicks + "t → " + bestTicks + "t";
        }
        String delaySummary = baseDelay + " → " + bestDelay;
        String statusTag = (!basePass && bestPass) ? "REPAIRED! " : (bestPass ? "" : "UNRESOLVED ");

        MutableComponent summaryRow = Component.literal("  • ").withStyle(ChatFormatting.GRAY);
        if (!statusTag.isEmpty()) {
            summaryRow.append(Component.literal(statusTag).withStyle(
                    bestPass ? ChatFormatting.GREEN : ChatFormatting.RED, ChatFormatting.BOLD));
        }
        summaryRow.append(Component.literal("Settle: ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal(tickSummary).withStyle(
                        bestTicks < baseTicks ? ChatFormatting.GREEN : ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal("  •  Delay sum: ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal(delaySummary).withStyle(
                        bestDelay < baseDelay ? ChatFormatting.AQUA : ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal("  •  " + changes.size() + " edit(s) ").withStyle(ChatFormatting.GRAY));

        if (!changes.isEmpty()) {
            summaryRow.append(button(
                    "Apply Winner",
                    "/nuc evolve apply " + regionName,
                    "Save a checkpoint and apply all " + changes.size() + " optimized block state(s) live!",
                    ChatFormatting.GREEN
            ));
            summaryRow.append(Component.literal(" "));
        }
        summaryRow.append(button(
                "Rewind",
                "/nuc rewind " + regionName,
                "Restore the checkpoint saved before applying changes",
                ChatFormatting.GOLD
        ));
        src.sendSuccess(() -> summaryRow, false);

        int preview = Math.min(changes.size(), 5);
        for (int i = 0; i < preview; i++) {
            JsonObject c = changes.get(i).getAsJsonObject();
            int x = c.get("x").getAsInt();
            int y = c.get("y").getAsInt();
            int z = c.get("z").getAsInt();
            String from = summarizeBlockStateDiff(c.has("from") ? c.get("from").getAsString() : "");
            String to = summarizeBlockStateDiff(c.has("to") ? c.get("to").getAsString() : "");
            src.sendSuccess(() -> Component.literal(String.format(
                    Locale.ROOT, "    (%d,%d,%d): %s → %s", x, y, z, from, to
            )).withStyle(ChatFormatting.DARK_GRAY), false);
        }
        if (changes.size() > preview) {
            int rem = changes.size() - preview;
            src.sendSuccess(() -> Component.literal("    ... and " + rem + " more block edit(s)")
                    .withStyle(ChatFormatting.DARK_GRAY), false);
        }
    }

    private static String summarizeBlockStateDiff(String desc) {
        if (desc.startsWith("minecraft:repeater")) {
            int idx = desc.indexOf("delay=");
            if (idx >= 0 && idx + 6 < desc.length()) {
                return "repeater[delay=" + desc.charAt(idx + 6) + "]";
            }
        } else if (desc.startsWith("minecraft:comparator")) {
            if (desc.contains("mode=subtract")) return "comparator[subtract]";
            if (desc.contains("mode=compare")) return "comparator[compare]";
        }
        return desc.replace("minecraft:", "");
    }

    private static int applyEvolveWinner(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Dimension not loaded."));
            return 0;
        }
        try {
            int applied = r.applyEvolveWinner(level);
            if (applied == 0) {
                ctx.getSource().sendFailure(Component.literal(
                        "[Nucleation] No pending evolved edits on '" + r.getName() + "'. Run /nuc evolve first."));
                return 0;
            }
            ctx.getSource().sendSuccess(() -> Component.literal(
                    "[Nucleation] Saved checkpoint and applied " + applied + " evolved block edit(s) live to '"
                            + r.getName() + "'. ").withStyle(ChatFormatting.GREEN)
                    .append(button(
                            "Rewind",
                            "/nuc rewind " + r.getName(),
                            "Undo applied changes and restore the pre-apply checkpoint",
                            ChatFormatting.GOLD
                    )), true);
            return 1;
        } catch (RuntimeException e) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Apply failed: " + e.getMessage()));
            return 0;
        }
    }

    private static int scopeArm(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.rearmProbeTrigger(level);
        NucleationUi.sendScopeControls(ctx.getSource(), r, "Re-armed scope trigger");
        return 1;
    }

    private static com.mojang.brigadier.builder.LiteralArgumentBuilder<CommandSourceStack> shaderStyleNode(String key, int style) {
        return Commands.literal(key)
                .executes(ctx -> setShaderStyle(ctx, style, null))
                .then(Commands.argument("name", StringArgumentType.word())
                        .suggests(REGION_SUGGESTIONS)
                        .executes(ctx -> setShaderStyle(ctx, style, StringArgumentType.getString(ctx, "name"))));
    }

    private static final String[] SHADER_STYLES = {
            "field", "frame", "grid", "corners", "wavefront", "heatmap",
            "optics", "plasma", "crystal", "singularity", "mandelbulb", "off"
    };

    private static int showShaderStatus(CommandContext<CommandSourceStack> ctx) {
        RegionEngine r = resolve(ctx, null);
        String cur = r != null ? r.getShaderStyleName() : NucleationConfig.get().defaultShaderStyle;
        String suffix = r != null ? (" " + r.getName()) : "";
        MutableComponent head = NucleationUi.brand()
                .append(Component.literal("Shader: ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal(cur).withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                .append(Component.literal(r != null ? (" (" + r.getName() + ")") : " (default)")
                        .withStyle(ChatFormatting.DARK_GRAY));
        ctx.getSource().sendSuccess(() -> head, false);
        MutableComponent list = Component.literal("  ").withStyle(ChatFormatting.GRAY);
        for (int i = 0; i < SHADER_STYLES.length; i++) {
            String s = SHADER_STYLES[i];
            if (i > 0) list.append(NucleationUi.sp());
            boolean active = s.equalsIgnoreCase(cur);
            list.append(active
                    ? NucleationUi.primaryPill(s, "/nuc shader " + s + suffix, "Current shader style", ChatFormatting.AQUA)
                    : NucleationUi.pill(s, "/nuc shader " + s + suffix, "Set shader style to " + s, ChatFormatting.WHITE));
        }
        ctx.getSource().sendSuccess(() -> list, false);
        return 1;
    }

    private static int invalidShaderStyle(CommandContext<CommandSourceStack> ctx, String badStyle) {
        NucleationUi.fail(ctx.getSource(), "Unknown shader style '" + badStyle
                + "'. Valid styles: " + String.join(", ", SHADER_STYLES)
                + " (plus: demo, activity, pack).");
        return 0;
    }

    /** Step through the tech demo set. */
    private static int nextShaderDemo(CommandContext<CommandSourceStack> ctx) {
        RegionEngine r = resolve(ctx, null);
        int cur = r != null ? r.getShaderStyle() : NucleationPackServer.STYLE_OFF;
        int next = NucleationShaderSource.isDemoStyle(cur) && cur != NucleationPackServer.STYLE_MANDELBULB
                ? cur + 1
                : NucleationPackServer.STYLE_OPTICS;
        return setShaderStyle(ctx, next, null);
    }
    private static int setShaderStyle(CommandContext<CommandSourceStack> ctx, int style, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.setShaderStyle(level, style);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Shader → " + r.getShaderStyleName());
        return 1;
    }

    private static int pushShaderPack(CommandContext<CommandSourceStack> ctx) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "Only players can receive the shader pack.");
            return 0;
        }
        if (!NucleationPackServer.isReady()) {
            NucleationUi.fail(ctx.getSource(), "Shader pack HTTP server is not running.");
            return 0;
        }
        NucleationPackServer.pushToPlayer(player);
        NucleationUi.ok(ctx.getSource(), "Pushed shader resource pack");
        return 1;
    }

    private static int workerConnectGreedy(CommandContext<CommandSourceStack> ctx, String raw) {
        String trimmed = raw.trim();
        String hostPort = trimmed;
        String token = null;
        int sp = trimmed.indexOf(' ');
        if (sp > 0) {
            hostPort = trimmed.substring(0, sp).trim();
            token = trimmed.substring(sp + 1).trim();
        }
        return workerConnect(ctx, hostPort, token);
    }

    private static int workerConnect(CommandContext<CommandSourceStack> ctx, String hostPort, String token) {
        try {
            RemoteWorkerBackend.PingResult p = NucleationWorkerManager.connect(hostPort, token);
            NucleationUi.ok(ctx.getSource(), String.format(
                    Locale.ROOT,
                    "Connected to remote worker %s (%s, %d cores, %.2f ms RTT) — new binds run off-machine",
                    NucleationWorkerManager.getEndpointLabel(), p.platform(), p.cores(), p.rttMs()));
            return 1;
        } catch (Exception e) {
            NucleationUi.fail(ctx.getSource(), "Worker connect failed: " + e.getMessage());
            return 0;
        }
    }

    private static int workerUseLocal(CommandContext<CommandSourceStack> ctx) {
        NucleationWorkerManager.useLocalDefault();
        NucleationUi.ok(ctx.getSource(), "Default region backend → local JNI (existing remote regions keep running)");
        return 1;
    }

    private static int workerDisconnect(CommandContext<CommandSourceStack> ctx) {
        int migrated = 0;
        for (RegionEngine r : new java.util.ArrayList<>(NucleationRegionManager.all())) {
            if (r.isRemoteBackend()) {
                try {
                    NucleationRegionManager.reloadWithBackend(
                            r.getName(), ctx.getSource().getServer(), LocalJniBackend.INSTANCE);
                    migrated++;
                } catch (Exception e) {
                    NucleationUi.fail(ctx.getSource(), "Failed to migrate '" + r.getName() + "' back to local: " + e.getMessage());
                }
            }
        }
        String prev = NucleationWorkerManager.getEndpointLabel();
        NucleationWorkerManager.disconnect();
        NucleationUi.ok(ctx.getSource(), migrated > 0
                ? String.format(Locale.ROOT, "Disconnected from worker %s (migrated %d region%s back to local JNI)",
                        prev, migrated, migrated == 1 ? "" : "s")
                : "Disconnected from remote worker — running local JNI only");
        return 1;
    }

    private static int workerStatus(CommandContext<CommandSourceStack> ctx) {
        int remoteCount = 0;
        int localCount = 0;
        for (RegionEngine r : NucleationRegionManager.all()) {
            if (r.isRemoteBackend()) remoteCount++;
            else localCount++;
        }
        if (!NucleationWorkerManager.isConfigured()) {
            NucleationUi.ok(ctx.getSource(), String.format(
                    Locale.ROOT, "Worker: local JNI only (%d local region%s) — run /nuc worker connect <host:port>",
                    localCount, localCount == 1 ? "" : "s"));
            return 1;
        }
        try {
            RemoteWorkerBackend.WorkerStats st = NucleationWorkerManager.fetchStats();
            NucleationUi.ok(ctx.getSource(), String.format(
                    Locale.ROOT,
                    "Worker %s (%s, %d cores, %.2f ms RTT) · default=%s · %d remote / %d local · %,d sim ticks served",
                    NucleationWorkerManager.getEndpointLabel(), st.platform(), st.cores(), st.rttMs(),
                    NucleationWorkerManager.isDefaultRemote() ? "remote" : "local",
                    remoteCount, localCount, st.totalSimTicks()));
            return 1;
        } catch (Exception e) {
            NucleationUi.fail(ctx.getSource(), "Worker " + NucleationWorkerManager.getEndpointLabel()
                    + " unreachable: " + e.getMessage());
            return 0;
        }
    }

    private static int workerMigrate(CommandContext<CommandSourceStack> ctx, String name, boolean toRemote) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        try {
            RegionBackend target = toRemote
                    ? NucleationWorkerManager.openRemoteBackend()
                    : LocalJniBackend.INSTANCE;
            long t0 = System.nanoTime();
            RegionEngine migrated = NucleationRegionManager.reloadWithBackend(
                    r.getName(), ctx.getSource().getServer(), target);
            double ms = (System.nanoTime() - t0) / 1e6;
            NucleationUi.okRegion(ctx.getSource(), migrated, String.format(
                    Locale.ROOT, "Migrated → %s (%.1f ms)", migrated.getBackendDescription(), ms));
            return 1;
        } catch (Exception e) {
            NucleationUi.fail(ctx.getSource(), "Migration failed: " + e.getMessage());
            return 0;
        }
    }

    private static int setHudMode(CommandContext<CommandSourceStack> ctx, NucleationHudManager.HudMode explicit) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "HUD can only be configured by a player.");
            return 0;
        }
        NucleationHudManager.HudMode active = (explicit == null)
                ? NucleationHudManager.toggle(player)
                : NucleationHudManager.setMode(player, explicit);
        NucleationUi.sendHudStatus(ctx.getSource(), active, NucleationHudManager.getWidgetMask(player.getUUID()));
        return 1;
    }

    private static int setHudPreset(CommandContext<CommandSourceStack> ctx, String preset) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "HUD can only be configured by a player.");
            return 0;
        }
        int mask = NucleationHudManager.setPreset(player, preset);
        NucleationUi.sendHudStatus(ctx.getSource(), NucleationHudManager.getMode(player.getUUID()), mask);
        return 1;
    }

    private static int setHudWidget(CommandContext<CommandSourceStack> ctx, String widgetName, Boolean explicit) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "HUD can only be configured by a player.");
            return 0;
        }
        int bit = HudProfile.parseWidgetBit(widgetName);
        if (bit == 0) {
            NucleationUi.fail(ctx.getSource(), "Unknown HUD widget '" + widgetName + "' (use: speed, scope, probes, timing, status).");
            return 0;
        }
        int mask = NucleationHudManager.setWidget(player, bit, explicit);
        NucleationUi.sendHudStatus(ctx.getSource(), NucleationHudManager.getMode(player.getUUID()), mask);
        return 1;
    }

    private static int pinHudSurface(CommandContext<CommandSourceStack> ctx, String faceArg, String preset, String name) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "HUD pinning can only be run by a player.");
            return 0;
        }
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            NucleationUi.fail(ctx.getSource(), "Region dimension is not loaded.");
            return 0;
        }
        net.minecraft.core.Direction explicitFace = faceArg != null ? PinnedHudOverlay.parseFace(faceArg) : null;
        PinnedHudOverlay.SavedPin pin = r.pinHudSurface(level, player, explicitFace, -1.0f, preset);
        NucleationRegionManager.saveRegions(level.getServer());
        NucleationUi.sendPinnedHudControls(ctx.getSource(), r.getName(),
                String.format(Locale.ROOT, "Pinned 3D HUD (%s, %.1f×)", pin.face, pin.scale),
                pin.effectiveWidgetMask(), pin.scale);
        return 1;
    }

    private static int pinHudWorld(CommandContext<CommandSourceStack> ctx, String preset, String name) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "HUD pinning can only be run by a player.");
            return 0;
        }
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            NucleationUi.fail(ctx.getSource(), "Region dimension is not loaded.");
            return 0;
        }
        PinnedHudOverlay.SavedPin pin = r.pinHudWorld(level, player, -1.0f, preset);
        NucleationRegionManager.saveRegions(level.getServer());
        NucleationUi.sendPinnedHudControls(ctx.getSource(), r.getName(),
                String.format(Locale.ROOT, "Pinned floating 3D HUD (%.1f×)", pin.scale),
                pin.effectiveWidgetMask(), pin.scale);
        return 1;
    }

    private static int listPinnedHuds(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        NucleationUi.sendPinnedHudList(ctx.getSource(), r);
        return 1;
    }

    private static int cyclePinnedHudPreset(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        if (r.getPinnedHudCount() == 0) {
            NucleationUi.fail(ctx.getSource(), "No pinned 3D HUD on '" + r.getName() + "' — run /nuc hud pin first.");
            return 0;
        }
        String current = HudProfile.presetLabelForMask(r.getPinnedHudEffectiveMask());
        String next = PinnedHudOverlay.nextPreset(current);
        return setPinnedHudPreset(ctx, next, r.getName());
    }

    private static int removePinnedHudAt(CommandContext<CommandSourceStack> ctx, int oneBasedIndex, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        List<PinnedHudOverlay.SavedPin> current = new java.util.ArrayList<>(r.exportPinnedHuds());
        if (oneBasedIndex < 1 || oneBasedIndex > current.size()) {
            NucleationUi.fail(ctx.getSource(), "No pin #" + oneBasedIndex + " on '" + r.getName()
                    + "' (active: " + current.size() + ").");
            return 0;
        }
        current.remove(oneBasedIndex - 1);
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.restorePinnedHuds(level, current);
        if (!current.isEmpty()) {
            // Trigger immediate visual refresh via scale re-apply
            r.setPinnedHudScale(level, current.get(0).scale);
        }
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.sendPinnedHudList(ctx.getSource(), r);
        return 1;
    }

    private static float currentPinnedScale(RegionEngine r) {
        List<PinnedHudOverlay.SavedPin> pins = r.exportPinnedHuds();
        return pins.isEmpty() ? 1.6f : pins.get(0).scale;
    }

    private static int setPinnedHudPreset(CommandContext<CommandSourceStack> ctx, String preset, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        int n = r.setPinnedHudPreset(level, preset);
        if (n == 0) {
            NucleationUi.fail(ctx.getSource(), "No pinned 3D HUD on '" + r.getName() + "' — run /nuc hud pin first.");
            return 0;
        }
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        String display = PinnedHudOverlay.displayPresetName(preset);
        NucleationUi.sendPinnedHudControls(ctx.getSource(), r.getName(),
                "Pinned HUD → " + display, r.getPinnedHudEffectiveMask(), currentPinnedScale(r));
        return 1;
    }

    private static int setPinnedHudWidget(CommandContext<CommandSourceStack> ctx, String widgetName, Boolean explicit, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        int bit = HudProfile.parseWidgetBit(widgetName);
        if (bit == 0) {
            NucleationUi.fail(ctx.getSource(), "Unknown HUD widget '" + widgetName + "' (use: speed, scope, probes, timing, status).");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        int n = r.setPinnedHudWidget(level, bit, explicit);
        if (n == 0) {
            NucleationUi.fail(ctx.getSource(), "No pinned 3D HUD on '" + r.getName() + "' — run /nuc hud pin first.");
            return 0;
        }
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        int mask = r.getPinnedHudEffectiveMask();
        NucleationUi.sendPinnedHudControls(ctx.getSource(), r.getName(),
                "Pinned widgets: " + HudProfile.describeWidgets(mask), mask, currentPinnedScale(r));
        return 1;
    }

    private static int openDebugDashboard(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        NucleationUi.sendDebugDashboard(ctx.getSource(), r);
        return 1;
    }

    private static int openScrubOrDebug(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        long[] info = r.getHistoryInfo();
        if (info[1] > 0L) {
            NucleationUi.sendScrubTimeline(ctx.getSource(), r, r.getLastStats().totalTicks());
        } else {
            NucleationUi.sendDebugDashboard(ctx.getSource(), r);
        }
        return 1;
    }

    private static int breakpointStatus(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        NucleationUi.sendBreakpointPanel(ctx.getSource(), r);
        return 1;
    }

    private static int breakpointTargetOrStatus(CommandContext<CommandSourceStack> ctx, String token) {
        RegionEngine focused = resolve(ctx, null);
        if (focused != null && focused.resolveProbeChannel(token) > 0) {
            return breakpointSetByToken(ctx, token, 0, 0, focused.getName());
        }
        RegionEngine byRegion = NucleationRegionManager.get(token);
        if (byRegion != null) {
            NucleationUi.sendBreakpointPanel(ctx.getSource(), byRegion);
            return 1;
        }
        return breakpointSetByToken(ctx, token, 0, 0, null);
    }

    private static int breakpointLookingAt(CommandContext<CommandSourceStack> ctx, int mode, int threshold) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "Look-at breakpoint requires a player.");
            return 0;
        }
        HitResult hit = player.pick(24.0, 0.0f, false);
        if (hit.getType() != HitResult.Type.BLOCK || !(hit instanceof BlockHitResult bhr)) {
            NucleationUi.fail(ctx.getSource(), "Look at a block inside a bound region (within 24 blocks).");
            return 0;
        }
        BlockPos pos = bhr.getBlockPos();
        ServerLevel level = player.level();
        RegionEngine r = NucleationRegionManager.findContaining(level, pos);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "Block at " + pos.toShortString() + " is outside any bound region.");
            return 0;
        }
        int ch = r.findProbeChannelAt(pos);
        if (ch <= 0) {
            Identifier blockId = BuiltInRegistries.BLOCK.getKey(level.getBlockState(pos).getBlock());
            ch = r.addProbe(level, pos, ProbeScopeModel.abbreviateBlockName(blockId.getPath()));
            NucleationRegionManager.saveRegions(level.getServer());
        }
        return breakpointSet(ctx, ch, mode, threshold, r.getName());
    }

    private static int breakpointSetByToken(CommandContext<CommandSourceStack> ctx, String token, int mode, int threshold, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        int ch = r.resolveProbeChannel(token);
        if (ch <= 0) {
            NucleationUi.fail(ctx.getSource(), "No probe '" + token + "' on '" + r.getName()
                    + "' — attach a probe first or run /nuc break here.");
            return 0;
        }
        return breakpointSet(ctx, ch, mode, threshold, r.getName());
    }

    private static int breakpointSet(CommandContext<CommandSourceStack> ctx, int channel, int mode, int threshold, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        String summary = r.armBreakpoint(level, channel, mode, threshold);
        if (summary == null) {
            NucleationUi.fail(ctx.getSource(), "No probe CH" + channel + " on '" + r.getName() + "' — run /nuc probe list.");
            return 0;
        }
        NucleationUi.sendBreakpointPanel(ctx.getSource(), r);
        return 1;
    }

    private static int breakpointRearm(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (!r.rearmBreakpoint(level)) {
            NucleationUi.fail(ctx.getSource(), "No active probe breakpoint on '" + r.getName() + "' — run /nuc break <ch|label> first.");
            return 0;
        }
        NucleationUi.okRegion(ctx.getSource(), r, "🎯 Re-armed " + r.getBreakpointSummary() + " & resumed");
        return 1;
    }

    private static int breakpointClear(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.clearBreakpoint(level);
        NucleationUi.okRegion(ctx.getSource(), r, "Breakpoint disarmed");
        return 1;
    }

    private static int probeBusLookingAt(CommandContext<CommandSourceStack> ctx, String label, int bits) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            NucleationUi.fail(ctx.getSource(), "Bus probing requires a player.");
            return 0;
        }
        HitResult hit = player.pick(12.0, 0.0f, false);
        if (!(hit instanceof BlockHitResult bhr) || hit.getType() != HitResult.Type.BLOCK) {
            NucleationUi.fail(ctx.getSource(), "Look directly at the first block of the bus (within 12 blocks).");
            return 0;
        }
        BlockPos start = bhr.getBlockPos();
        ServerLevel level = player.level();
        RegionEngine r = NucleationRegionManager.findContaining(level, start);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "Block " + start.toShortString() + " is outside any bound region.");
            return 0;
        }
        // Step rightward perpendicular to the player's horizontal facing
        net.minecraft.core.Direction rightDir = player.getDirection().getClockWise();
        List<Integer> channels = r.addBusProbes(level, start, rightDir, label, bits);
        if (channels.isEmpty()) {
            NucleationUi.fail(ctx.getSource(), "No non-air blocks found along bus direction " + rightDir.getName() + ".");
            return 0;
        }
        NucleationRegionManager.saveRegions(level.getServer());
        NucleationUi.okRegion(ctx.getSource(), r, String.format(
                Locale.ROOT, "Attached %d-bit bus '%s' (CH%d..CH%d along %s)",
                channels.size(), label, channels.get(0), channels.get(channels.size() - 1), rightDir.getName()));
        return 1;
    }

    private static int setPinnedHudScale(CommandContext<CommandSourceStack> ctx, float scale, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        int n = r.setPinnedHudScale(level, scale);
        if (n == 0) {
            NucleationUi.fail(ctx.getSource(), "No pinned 3D HUD on '" + r.getName() + "' — run /nuc hud pin first.");
            return 0;
        }
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.sendPinnedHudControls(ctx.getSource(), r.getName(),
                String.format(Locale.ROOT, "Pinned HUD scale → %.1f×", scale),
                r.getPinnedHudEffectiveMask(), scale);
        return 1;
    }

    private static int unpinHud(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        int removed = r.clearPinnedHuds(level);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        if (removed == 0) {
            NucleationUi.fail(ctx.getSource(), "No pinned 3D HUDs on '" + r.getName() + "'.");
            return 0;
        }
        NucleationUi.okRegion(ctx.getSource(), r, "Unpinned " + removed + " 3D HUD(s)");
        return 1;
    }

    private static int outline(CommandContext<CommandSourceStack> ctx, int seconds, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        r.showOutline(seconds);
        NucleationUi.okRegion(ctx.getSource(), r, "Showing 3D outline for " + seconds + "s");
        return 1;
    }

    private static int stepTicks(CommandContext<CommandSourceStack> ctx, long ticks, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            NucleationUi.fail(ctx.getSource(), "Target dimension not loaded.");
            return 0;
        }
        RegionEngine.StepStats st = r.stepWhilePaused(level, ticks);
        int stepped = (int) Math.max(1L, Math.min(Integer.MAX_VALUE, st.ticksRun()));
        NucleationClientSync.sendRegionBeat(level, r, stepped, true);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        String n = r.getName();
        MutableComponent body = Component.literal(String.format(
                Locale.ROOT, "Stepped +%,dt (#%,d · %d Δ)  ",
                st.ticksRun(), st.totalTicks(), r.getLastBlockDeltas())).withStyle(ChatFormatting.GRAY);
        if (ctx.getSource().getPlayer() != null) {
            if (r.getCachedHistoryFrames() > 0L) {
                body.append(NucleationUi.pill("◀ -1t", "/nuc back 1 " + n, "Scrub back 1 tick", ChatFormatting.AQUA))
                        .append(NucleationUi.sp());
            }
            body.append(NucleationUi.primaryPill("Step +1t", "/nuc step 1 " + n, "Step forward 1 tick", ChatFormatting.GREEN))
                    .append(NucleationUi.sp())
                    .append(NucleationUi.pill("Continue", "/nuc resume " + n, "Resume ticking", ChatFormatting.AQUA));
            if (r.isBreakpointHit()) {
                body.append(NucleationUi.sp())
                        .append(NucleationUi.pill("Re-arm", "/nuc break arm " + n, "Re-arm breakpoint & resume", ChatFormatting.GOLD))
                        .append(NucleationUi.sp())
                        .append(NucleationUi.pill("Disarm", "/nuc break clear " + n, "Disarm breakpoint", ChatFormatting.RED));
            }
        }
        NucleationUi.okRegion(ctx.getSource(), n, body);
        return 1;
    }

    private static int saveCheckpoint(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        long t0 = System.nanoTime();
        long tick = r.saveCheckpoint();
        double ms = (System.nanoTime() - t0) / 1e6;
        if (ctx.getSource().getPlayer() != null) {
            NucleationHudManager.showCheckpointToast(ctx.getSource().getPlayer(), r.getName(), tick, false);
        }
        NucleationUi.okRegion(ctx.getSource(), r.getName(),
                Component.literal(String.format(Locale.ROOT, "Saved @tick %,d (%.1f ms)  ", tick, ms))
                        .withStyle(ChatFormatting.GREEN)
                        .append(NucleationUi.pill("↩ Rewind", "/nuc rewind " + r.getName(),
                                "Restore this checkpoint", ChatFormatting.GOLD)));
        return 1;
    }

    private static int rewindCheckpoint(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            NucleationUi.fail(ctx.getSource(), "Target dimension not loaded.");
            return 0;
        }
        long t0 = System.nanoTime();
        try {
            long tick = r.rewindCheckpoint(level);
            double ms = (System.nanoTime() - t0) / 1e6;
            if (ctx.getSource().getPlayer() != null) {
                NucleationHudManager.showCheckpointToast(ctx.getSource().getPlayer(), r.getName(), tick, true);
            }
            NucleationUi.okRegion(ctx.getSource(), r, String.format(
                    Locale.ROOT, "Rewound to tick %,d in %.1f ms (%d blocks)",
                    tick, ms, r.getLastBlockDeltas()));
            return 1;
        } catch (RuntimeException e) {
            NucleationUi.fail(ctx.getSource(), "Rewind failed: " + e.getMessage());
            return 0;
        }
    }

    private static int recordHistory(CommandContext<CommandSourceStack> ctx, String action, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        String n = r.getName();
        switch (action) {
            case "clear" -> {
                r.clearHistory();
                NucleationUi.okRegion(ctx.getSource(), r, "Cleared recorded tick history");
            }
            case "on" -> {
                r.setHistoryRecording(true, RegionEngine.DEFAULT_HISTORY_CAPACITY);
                long[] info = r.getHistoryInfo();
                NucleationUi.okRegion(ctx.getSource(), n,
                        Component.literal(String.format(Locale.ROOT,
                                "● Recording history (up to %dt, from #%,d)  ",
                                RegionEngine.DEFAULT_HISTORY_CAPACITY, info[3])).withStyle(ChatFormatting.GOLD)
                                .append(NucleationUi.pill("◀ -1t", "/nuc back 1 " + n, "Scrub back 1 tick", ChatFormatting.AQUA))
                                .append(NucleationUi.sp())
                                .append(NucleationUi.pill("■ Stop", "/nuc record off " + n, "Stop recording", ChatFormatting.YELLOW)));
            }
            case "off" -> {
                r.setHistoryRecording(false, RegionEngine.DEFAULT_HISTORY_CAPACITY);
                long[] info = r.getHistoryInfo();
                NucleationUi.okRegion(ctx.getSource(), n,
                        Component.literal(String.format(Locale.ROOT,
                                "Stopped recording (%d frame(s) kept)  ", info[1])).withStyle(ChatFormatting.YELLOW)
                                .append(NucleationUi.pill("Clear", "/nuc record clear " + n, "Free recorded frames", ChatFormatting.GRAY)));
            }
            default -> {
                boolean next = !r.isHistoryRecording();
                return recordHistory(ctx, next ? "on" : "off", name);
            }
        }
        return 1;
    }

    private static int scrubHistory(CommandContext<CommandSourceStack> ctx, long target, boolean relative, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            NucleationUi.fail(ctx.getSource(), "Target dimension not loaded.");
            return 0;
        }
        long restored = r.scrubHistory(level, target, relative);
        if (restored < 0L) {
            long[] info = r.getHistoryInfo();
            if (info[1] <= 0L) {
                NucleationUi.fail(ctx.getSource(), "No recorded history on '" + r.getName() + "' — run /nuc record on (or arm a breakpoint).");
            } else {
                NucleationUi.fail(ctx.getSource(), String.format(
                        Locale.ROOT, "Frame %d out of range 0..%d on '%s'.",
                        target, Math.max(0L, info[1] - 1L), r.getName()));
            }
            return 0;
        }
        sendScrubTimeline(ctx.getSource(), r, restored);
        return 1;
    }

    private static void sendScrubTimeline(CommandSourceStack src, RegionEngine r, long restoredTick) {
        NucleationUi.sendScrubTimeline(src, r, restoredTick);
    }

    private static int setRate(CommandContext<CommandSourceStack> ctx, double rate, String name) {
        double maxTps = FabricPermissions.maxTps(ctx.getSource());
        if (rate * 20.0 > maxTps + 1e-6) {
            NucleationUi.fail(ctx.getSource(), String.format(
                    Locale.ROOT, "Target %s TPS exceeds your rank limit (%s TPS).",
                    RegionEngine.formatTps(rate * 20.0), RegionEngine.formatTps(maxTps)));
            return 0;
        }
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        r.setRate(rate);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        String targetTps = rate < 1.0
                ? String.format(Locale.ROOT, "%.1f TPS", rate * 20.0)
                : String.format(Locale.ROOT, "%,.0f TPS", rate * 20.0);
        NucleationUi.okRegion(ctx.getSource(), r.getName(),
                Component.literal(targetTps).withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                        .append(Component.literal(" (" + RegionEngine.formatRate(r.getRate()) + ")")
                                .withStyle(ChatFormatting.GRAY)));
        return 1;
    }

    private static int setFlushInterval(CommandContext<CommandSourceStack> ctx, int interval, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        r.setFlushInterval(interval);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, String.format(
                Locale.ROOT, "Flush interval → every %d tick(s) (%.1f Hz)", interval, 20.0 / interval));
        return 1;
    }

    private static int setFlushBudget(CommandContext<CommandSourceStack> ctx, int budgetMs, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        r.setFlushBudgetMs(budgetMs);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Flush budget → " + (budgetMs == 0 ? "unlimited" : budgetMs + " ms/t"));
        return 1;
    }

    private static int setVisualPreset(CommandContext<CommandSourceStack> ctx, int mask, String label, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        r.setVisualSkipMask(mask);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Visual filter → " + r.describeVisualModeFriendly());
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
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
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
            NucleationUi.fail(ctx.getSource(), "Unknown visual class '" + blockClass
                    + "'. Valid: wire, diodes, torches, internal, maponly.");
            return 0;
        }
        int cur = r.getVisualSkipMask();
        int next = enabled ? (cur | bit) : (cur & ~bit);
        r.setVisualSkipMask(next);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Visual filter → " + r.describeVisualMode());
        return 1;
    }

    private static int forceSync(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (level == null) {
            NucleationUi.fail(ctx.getSource(), "Target dimension not loaded.");
            return 0;
        }
        long t0 = System.nanoTime();
        int synced = r.forceSync(level);
        double ms = (System.nanoTime() - t0) / 1e6;
        NucleationUi.okRegion(ctx.getSource(), r, String.format(
                Locale.ROOT, "Synced %,d deferred block(s) in %.2f ms", synced, ms));
        return 1;
    }

    private static int warp(CommandContext<CommandSourceStack> ctx, long ticks, boolean quiescent, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        long maxWarp = Math.min(NucleationConfig.get().maxWarpTicks, FabricPermissions.maxWarpTicks(ctx.getSource()));
        if (ticks > maxWarp) {
            NucleationUi.fail(ctx.getSource(), String.format(
                    Locale.ROOT, "Requested %,d ticks exceeds your rank warp limit (%,d).", ticks, maxWarp));
            return 0;
        }
        CommandSourceStack src = ctx.getSource();
        UUID initiator = src.getPlayer() != null ? src.getPlayer().getUUID() : null;
        r.startAsyncWarp(ticks, quiescent, initiator, msg -> NucleationUi.ok(src, msg.replaceFirst("^\\[Nucleation\\]\\s*", "")));
        NucleationUi.okRegion(src, r.getName(),
                Component.literal(String.format(
                        Locale.ROOT, "Warping up to %,d ticks%s  ",
                        ticks, quiescent ? " until settled" : "")).withStyle(ChatFormatting.LIGHT_PURPLE)
                        .append(NucleationUi.pill("■ Stop", "/nuc stop " + r.getName(),
                                "Cancel active warp", ChatFormatting.RED)));
        return 1;
    }

    private static int stopWarp(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        if (r.cancelWarp()) {
            NucleationUi.okRegion(ctx.getSource(), r, "Warp cancelled");
            return 1;
        }
        NucleationUi.fail(ctx.getSource(), "No active warp on '" + r.getName() + "'.");
        return 0;
    }

    private static int setPaused(CommandContext<CommandSourceStack> ctx, boolean paused, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        r.setPaused(paused);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        String n = r.getName();
        MutableComponent body = Component.literal(paused ? "Paused" : "Resumed")
                .withStyle(paused ? ChatFormatting.YELLOW : ChatFormatting.GREEN, ChatFormatting.BOLD);
        if (ctx.getSource().getPlayer() != null) {
            body.append(Component.literal("  "));
            if (paused) {
                body.append(NucleationUi.pill("Step +1t", "/nuc step 1 " + n, "Step forward 1 tick", ChatFormatting.GREEN))
                        .append(NucleationUi.sp())
                        .append(NucleationUi.primaryPill("Continue", "/nuc resume " + n, "Resume ticking", ChatFormatting.AQUA))
                        .append(NucleationUi.sp())
                        .append(NucleationUi.pill("Debug", "/nuc debug " + n, "Open unified debugger panel", ChatFormatting.GRAY));
            } else {
                body.append(NucleationUi.pill("⏸ Pause", "/nuc pause " + n, "Pause ticking", ChatFormatting.YELLOW));
            }
        }
        NucleationUi.okRegion(ctx.getSource(), n, body);
        return 1;
    }

    private static int setJit(CommandContext<CommandSourceStack> ctx, boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        r.setJitEnabled(enabled);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Turbo (JIT) → " + (enabled ? "ON" : "OFF"));
        return 1;
    }

    private static int setFastWire(CommandContext<CommandSourceStack> ctx, boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        r.setFastWire(enabled);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "FastWire → " + (enabled ? "ON" : "OFF"));
        return 1;
    }

    private static int setAutocompile(CommandContext<CommandSourceStack> ctx, boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        r.setAutocompile(enabled);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Auto-Optimize → " + (enabled ? "ON" : "OFF"));
        return 1;
    }

    private static int setKeepLoaded(CommandContext<CommandSourceStack> ctx, boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            NucleationUi.fail(ctx.getSource(), "No matching region found.");
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.setKeepLoaded(level, enabled);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        NucleationUi.okRegion(ctx.getSource(), r, "Keep-Loaded → " + (enabled ? "ON" : "OFF"));
        return 1;
    }
}
