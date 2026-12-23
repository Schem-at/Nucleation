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
        return Commands.literal(literal)
                .requires(Commands.hasPermission(Commands.LEVEL_GAMEMASTERS))
                .executes(NucleationCommand::openMenu)
                .then(Commands.literal("list")
                        .executes(NucleationCommand::statusIndex))
                .then(Commands.literal("regions")
                        .executes(NucleationCommand::statusIndex))
                .then(Commands.literal("bind")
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
                .then(Commands.literal("place")
                        .then(Commands.argument("template", IdentifierArgument.id())
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .then(Commands.argument("pos", BlockPosArgument.blockPos())
                                                .executes(ctx -> placeTemplateAndBind(
                                                        ctx,
                                                        IdentifierArgument.getId(ctx, "template"),
                                                        StringArgumentType.getString(ctx, "name"),
                                                        BlockPosArgument.getBlockPos(ctx, "pos")
                                                ))))))
                .then(buildLoadSubcommand("load"))
                .then(buildLoadSubcommand("paste"))
                .then(Commands.literal("confirm")
                        .executes(NucleationCommand::confirmGhost))
                .then(Commands.literal("rotate")
                        .executes(ctx -> rotateGhost(ctx, 1))
                        .then(Commands.argument("degrees", IntegerArgumentType.integer(-270, 270))
                                .executes(ctx -> rotateGhost(ctx, Math.round(IntegerArgumentType.getInteger(ctx, "degrees") / 90.0f)))))
                .then(Commands.literal("lock")
                        .executes(NucleationCommand::toggleGhostLock))
                .then(Commands.literal("nudge")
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
                        .executes(NucleationCommand::cancelGhost))
                .then(Commands.literal("undo")
                        .executes(NucleationCommand::undoPaste))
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
                        .executes(NucleationCommand::statusIndex)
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
                                .executes(NucleationCommand::pushShaderPack)))
                .then(Commands.literal("probe")
                        .executes(ctx -> probeLookingAt(ctx, null))
                        .then(Commands.literal("add")
                                .then(Commands.argument("label", StringArgumentType.word())
                                        .executes(ctx -> probeLookingAt(ctx, StringArgumentType.getString(ctx, "label")))
                                        .then(Commands.argument("pos", BlockPosArgument.blockPos())
                                                .executes(ctx -> probeAtPos(
                                                        ctx,
                                                        BlockPosArgument.getBlockPos(ctx, "pos"),
                                                        StringArgumentType.getString(ctx, "label"))))))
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
                        .then(Commands.argument("pos", BlockPosArgument.blockPos())
                                .executes(ctx -> probeAtPos(ctx, BlockPosArgument.getBlockPos(ctx, "pos"), null))))
                .then(Commands.literal("scope")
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
                                .then(Commands.argument("channel", IntegerArgumentType.integer(1))
                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 0, 0, false, null))
                                        .then(Commands.literal("rising")
                                                .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 0, 0, false, null))
                                                .then(Commands.literal("single")
                                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 0, 0, true, null))
                                                        .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                                .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 0, 0, true, StringArgumentType.getString(ctx, "name")))))
                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 0, 0, false, StringArgumentType.getString(ctx, "name")))))
                                        .then(Commands.literal("falling")
                                                .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 1, 0, false, null))
                                                .then(Commands.literal("single")
                                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 1, 0, true, null))
                                                        .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                                .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 1, 0, true, StringArgumentType.getString(ctx, "name")))))
                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 1, 0, false, StringArgumentType.getString(ctx, "name")))))
                                        .then(Commands.literal("gt")
                                                .then(Commands.argument("threshold", IntegerArgumentType.integer(0, 14))
                                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 2, IntegerArgumentType.getInteger(ctx, "threshold"), false, null))
                                                        .then(Commands.literal("single")
                                                                .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 2, IntegerArgumentType.getInteger(ctx, "threshold"), true, null))
                                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 2, IntegerArgumentType.getInteger(ctx, "threshold"), true, StringArgumentType.getString(ctx, "name")))))))
                                        .then(Commands.literal("lt")
                                                .then(Commands.argument("threshold", IntegerArgumentType.integer(1, 15))
                                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 3, IntegerArgumentType.getInteger(ctx, "threshold"), false, null))
                                                        .then(Commands.literal("single")
                                                                .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 3, IntegerArgumentType.getInteger(ctx, "threshold"), true, null))
                                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 3, IntegerArgumentType.getInteger(ctx, "threshold"), true, StringArgumentType.getString(ctx, "name")))))))
                                        .then(Commands.literal("eq")
                                                .then(Commands.argument("threshold", IntegerArgumentType.integer(0, 15))
                                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 4, IntegerArgumentType.getInteger(ctx, "threshold"), false, null))
                                                        .then(Commands.literal("single")
                                                                .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 4, IntegerArgumentType.getInteger(ctx, "threshold"), true, null))
                                                                .then(Commands.argument("name", StringArgumentType.word()).suggests(REGION_SUGGESTIONS)
                                                                        .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 4, IntegerArgumentType.getInteger(ctx, "threshold"), true, StringArgumentType.getString(ctx, "name")))))))
                                        .then(Commands.literal("single")
                                                .executes(ctx -> scopeTriggerEx(ctx, IntegerArgumentType.getInteger(ctx, "channel"), 0, 0, true, null))
                                                .then(Commands.argument("name", StringArgumentType.word())
                                                        .suggests(REGION_SUGGESTIONS)
                                                        .executes(ctx -> scopeTriggerEx(
                                                                ctx,
                                                                IntegerArgumentType.getInteger(ctx, "channel"),
                                                                0, 0, true,
                                                                StringArgumentType.getString(ctx, "name")))))
                                        .then(Commands.argument("name", StringArgumentType.word())
                                                .suggests(REGION_SUGGESTIONS)
                                                .executes(ctx -> scopeTriggerEx(
                                                        ctx,
                                                        IntegerArgumentType.getInteger(ctx, "channel"),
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
                .then(Commands.literal("stretch")
                        .executes(ctx -> togglePulseStretch(ctx, null, null))
                        .then(Commands.argument("enabled", BoolArgumentType.bool())
                                .executes(ctx -> togglePulseStretch(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> togglePulseStretch(
                                                ctx,
                                                BoolArgumentType.getBool(ctx, "enabled"),
                                                StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> togglePulseStretch(ctx, null, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("follow")
                        .executes(ctx -> toggleAutoFollow(ctx, null, null))
                        .then(Commands.argument("enabled", BoolArgumentType.bool())
                                .executes(ctx -> toggleAutoFollow(ctx, BoolArgumentType.getBool(ctx, "enabled"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> toggleAutoFollow(
                                                ctx,
                                                BoolArgumentType.getBool(ctx, "enabled"),
                                                StringArgumentType.getString(ctx, "name")))))
                        .then(Commands.argument("name", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> toggleAutoFollow(ctx, null, StringArgumentType.getString(ctx, "name")))))
                .then(Commands.literal("help")
                        .executes(NucleationCommand::showHelp))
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
                .then(Commands.literal("record")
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
                        .then(Commands.argument("ticksPerServerTick", DoubleArgumentType.doubleArg(0.0, 100_000.0))
                                .executes(ctx -> setRate(ctx, DoubleArgumentType.getDouble(ctx, "ticksPerServerTick"), null))
                                .then(Commands.argument("name", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> setRate(
                                                ctx,
                                                DoubleArgumentType.getDouble(ctx, "ticksPerServerTick"),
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

    private static LiteralArgumentBuilder<CommandSourceStack> buildLoadSubcommand(String literal) {
        return Commands.literal(literal)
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
        try {
            long t0 = System.nanoTime();
            RegionEngine engine = PlacementGhostManager.confirmGhost(player);
            if (engine == null) {
                ctx.getSource().sendFailure(Component.literal(
                        "[Nucleation] No active placement ghost. Run /nuc load <file> first."));
                return 0;
            }
            double ms = (System.nanoTime() - t0) / 1e6;
            sendPasteSuccess(ctx.getSource(), engine, ms);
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
        BoundingBox b = engine.getBox();
        Component msg = Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Loaded lossless '%s' (%dx%dx%d = %,d blocks) in %.1f ms • Mode: %s ",
                engine.getName(), b.getXSpan(), b.getYSpan(), b.getZSpan(),
                (long) b.getXSpan() * b.getYSpan() * b.getZSpan(),
                ms, engine.getLastStats().modeName()
        )).withStyle(ChatFormatting.GREEN)
                .append(Component.literal("[↩ Undo]").withStyle(s -> s
                        .withColor(ChatFormatting.YELLOW)
                        .withBold(true)
                        .withClickEvent(new ClickEvent.RunCommand("/nuc undo"))
                        .withHoverEvent(new HoverEvent.ShowText(
                                Component.literal("Unbind region & restore original terrain")))));
        source.sendSuccess(() -> msg, false);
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
            sendPasteSuccess(ctx.getSource(), engine, ms);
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
        long t0 = System.nanoTime();
        try {
            RegionEngine region = NucleationRegionManager.bind(name, level, box);
            region.showOutline(8);
            double ms = (System.nanoTime() - t0) / 1e6;
            ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                    Locale.ROOT,
                    "[Nucleation] Bound '%s' (%dx%dx%d = %,d blocks) in %.1f ms • Mode: %s • Speed: %s • Visuals: %s",
                    region.getName(),
                    box.getXSpan(), box.getYSpan(), box.getZSpan(),
                    region.getVolume(),
                    ms,
                    region.getLastStats().modeName(),
                    RegionEngine.formatRate(region.getRate()),
                    region.describeVisualModeFriendly()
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
                    "[Nucleation] Reloaded '%s' from world in %.1f ms • Mode: %s",
                    fresh.getName(), ms, fresh.getLastStats().modeName()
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

    /**
     * Compact, zero-spam root `/nuc` entry point:
     * - If standing inside or looking at a region (or only 1 region exists), shows
     *   ONLY that focused region's tidy 3-line interactive control card.
     * - Otherwise shows a clean 1-line-per-region index with click-to-open buttons.
     */
    private static int openMenu(CommandContext<CommandSourceStack> ctx) {
        var all = NucleationRegionManager.all();
        if (all.isEmpty()) {
            MutableComponent empty = Component.literal("⚡ Nucleation — no bound regions. ")
                    .withStyle(ChatFormatting.GRAY)
                    .append(button("Bind Selection", "/nuc bind ", "Accelerate your WorldEdit selection", ChatFormatting.AQUA))
                    .append(Component.literal(" "))
                    .append(button("Help", "/nuc help", "Show quick command guide", ChatFormatting.YELLOW));
            ctx.getSource().sendSuccess(() -> empty, false);
            return 1;
        }
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player != null) {
            RegionEngine focused = NucleationRegionManager.resolveTarget(null, player);
            if (focused != null) {
                sendStatus(ctx.getSource(), focused);
                return 1;
            }
        }
        if (all.size() == 1) {
            sendStatus(ctx.getSource(), all.iterator().next());
            return 1;
        }
        return statusIndex(ctx);
    }

    /** Compact 1-line-per-region index (no repeated Speed/Tools spam!). */
    private static int statusIndex(CommandContext<CommandSourceStack> ctx) {
        var all = NucleationRegionManager.all();
        if (all.isEmpty()) {
            ctx.getSource().sendSuccess(() -> Component.literal(
                    "⚡ Nucleation — no bound regions. Use /nuc bind <name> with a WorldEdit selection.")
                    .withStyle(ChatFormatting.GRAY), false);
            return 1;
        }
        MutableComponent header = Component.literal("⚡ Nucleation ")
                .withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                .append(Component.literal("(" + all.size() + " region" + (all.size() == 1 ? "" : "s") + ")  ")
                        .withStyle(ChatFormatting.GRAY))
                .append(button("HUD", "/nuc hud", "Toggle live ActionBar HUD", ChatFormatting.YELLOW))
                .append(Component.literal(" "))
                .append(button("Help", "/nuc help", "Show quick command guide", ChatFormatting.GRAY));
        ctx.getSource().sendSuccess(() -> header, false);

        for (RegionEngine r : all) {
            RegionEngine.StepStats st = r.getLastStats();
            ChatFormatting tierColor = switch (st.tier()) {
                case 2 -> ChatFormatting.AQUA;
                case 1 -> ChatFormatting.LIGHT_PURPLE;
                default -> ChatFormatting.GOLD;
            };
            String speed;
            ChatFormatting speedColor;
            if (r.isPaused()) {
                speed = "Paused";
                speedColor = ChatFormatting.RED;
            } else {
                double target = r.getTargetTps();
                double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
                double pct = r.getHoldUpPct();
                speed = String.format(Locale.ROOT, "%s · %s/%s TPS (%.0f%%)",
                        RegionEngine.formatRate(r.getRate()),
                        RegionEngine.formatTps(actual),
                        RegionEngine.formatTps(target),
                        pct);
                speedColor = (r.getRate() < 1.0 && pct >= 90.0) ? ChatFormatting.AQUA : RegionEngine.holdUpColor(pct);
            }
            String n = r.getName();
            MutableComponent row = Component.literal("  • ").withStyle(ChatFormatting.DARK_GRAY)
                    .append(Component.literal(n).withStyle(s -> s
                            .withColor(ChatFormatting.WHITE)
                            .withBold(true)
                            .withClickEvent(new ClickEvent.RunCommand("/nuc status " + n))
                            .withHoverEvent(new HoverEvent.ShowText(Component.literal("Click to open controls for '" + n + "'")))))
                    .append(Component.literal("  " + st.modeName()).withStyle(tierColor))
                    .append(Component.literal("  " + speed + "  ").withStyle(speedColor))
                    .append(button("Open", "/nuc status " + n, "Open controls for '" + n + "'", ChatFormatting.AQUA))
                    .append(Component.literal(" "))
                    .append(r.isPaused()
                            ? button("Play", "/nuc resume " + n, "Resume '" + n + "'", ChatFormatting.GREEN)
                            : button("Pause", "/nuc pause " + n, "Pause '" + n + "'", ChatFormatting.YELLOW))
                    .append(Component.literal(" "))
                    .append(button("Unbind", "/nuc unbind " + n, "Sync blocks and return '" + n + "' to vanilla", ChatFormatting.RED));
            ctx.getSource().sendSuccess(() -> row, false);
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
        double avgSimMs = r.getAvgSimMs();
        double avgFlushMs = r.getAvgFlushMs();
        double targetTps = r.getTargetTps();
        double actualTps = r.hasTpsMeasurement() ? r.getActualTps() : targetTps;
        double holdUpPct = r.getHoldUpPct();
        String bottleneck = r.getBottleneckLabel();
        String refusal = r.getRefusal();
        String warpInfo = r.isWarpActive()
                ? String.format(Locale.ROOT, " • Warping %,d/%,d",
                        r.getWarpExecutedTicks(), r.getWarpRequestedTicks())
                : "";
        int overflow = r.getPendingOverflowBlocks();
        String overflowInfo = overflow > 0 ? " (+" + overflow + " queued)" : "";
        String cpInfo = r.hasCheckpoint() ? " • Saved @" + r.getCheckpointTick() : "";
        int mapCount = r.getOverlappingMapCount();
        String mapInfo = mapCount > 0
                ? String.format(Locale.ROOT, " • %d map%s", mapCount, mapCount == 1 ? "" : "s")
                : "";
        ChatFormatting tierColor = switch (st.tier()) {
            case 2 -> ChatFormatting.AQUA;
            case 1 -> ChatFormatting.LIGHT_PURPLE;
            default -> ChatFormatting.GOLD;
        };
        double rate = r.getRate();
        ChatFormatting healthColor = r.isPaused()
                ? ChatFormatting.RED
                : (rate < 1.0 && holdUpPct >= 90.0 ? ChatFormatting.AQUA : RegionEngine.holdUpColor(holdUpPct));
        String speedText = r.isPaused()
                ? "Paused"
                : String.format(Locale.ROOT, "%s  %s %s/%s TPS (%.0f%%)",
                        RegionEngine.formatRate(rate),
                        RegionEngine.formatHoldUpBar(holdUpPct),
                        RegionEngine.formatTps(actualTps),
                        RegionEngine.formatTps(targetTps),
                        holdUpPct);
        String timingTag = String.format(
                Locale.ROOT, "  sim %.1fms · flush %.1fms%s",
                avgSimMs, avgFlushMs,
                !"holding".equals(bottleneck) ? " [" + bottleneck + "]" : "");

        String techHover = String.format(
                Locale.ROOT,
                "%s (%dx%dx%d)\nTarget TPS: %s • Actual TPS: %s (%.1f%%)\nAvg sim: %.2f ms • Avg flush: %.2f ms (%d updates%s, budget %dms)\nMaps synced: %d (ids=%s, last %d px / %.2f ms)\nTotal simulated: %,d ticks\nVisuals: %s • Shader: %s\nNative code: %,d B • Plans: %d",
                st.technicalTierName(),
                r.getBox().getXSpan(), r.getBox().getYSpan(), r.getBox().getZSpan(),
                RegionEngine.formatTps(targetTps),
                RegionEngine.formatTps(actualTps),
                holdUpPct,
                avgSimMs,
                avgFlushMs,
                r.getLastBlockDeltas(),
                overflowInfo,
                r.getFlushBudgetMs(),
                mapCount,
                r.getOverlappingMapIds(),
                r.getLastMapPixelsUpdated(),
                r.getLastMapSyncNs() / 1e6,
                st.totalTicks(),
                r.describeVisualModeFriendly(),
                r.getShaderStyleName(),
                st.jitCodeBytes(),
                st.compiledCompiles()
        );

        MutableComponent modeBadge = Component.literal(st.modeName()).withStyle(s -> s
                .withColor(tierColor)
                .withBold(true)
                .withHoverEvent(new HoverEvent.ShowText(Component.literal(techHover))));

        int totalRegions = NucleationRegionManager.all().size();
        MutableComponent summary = Component.literal("⚡ ").withStyle(tierColor)
                .append(Component.literal(r.getName()).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal("  ").withStyle(ChatFormatting.DARK_GRAY))
                .append(modeBadge)
                .append(Component.literal("  ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal(speedText).withStyle(healthColor, ChatFormatting.BOLD))
                .append(Component.literal(timingTag).withStyle(!"holding".equals(bottleneck) ? ChatFormatting.RED : ChatFormatting.GRAY))
                .append(Component.literal(mapInfo).withStyle(ChatFormatting.AQUA))
                .append(Component.literal(warpInfo + cpInfo + (refusal != null ? "  ⚠ " + refusal : "")).withStyle(ChatFormatting.LIGHT_PURPLE));
        if (src.getPlayer() != null) {
            summary.append(Component.literal("  "))
                    .append(button("Regions:" + totalRegions, "/nuc list", "Show compact list of all bound regions", ChatFormatting.GRAY))
                    .append(Component.literal(" "))
                    .append(button("?", "/nuc help", "Quick command reference", ChatFormatting.DARK_GRAY));
        }
        src.sendSuccess(() -> summary, false);
        if (src.getPlayer() != null) {
            sendInteractiveControls(src, r);
        }
    }

    private static void sendInteractiveControls(CommandSourceStack src, RegionEngine r) {
        String n = r.getName();
        MutableComponent row1 = Component.literal("  ").withStyle(ChatFormatting.DARK_GRAY);
        if (r.isPaused()) {
            row1.append(button("Play", "/nuc resume " + n, "Resume ticking '" + n + "'", ChatFormatting.GREEN));
        } else {
            row1.append(button("Pause", "/nuc pause " + n, "Pause ticking '" + n + "'", ChatFormatting.YELLOW));
        }
        row1.append(Component.literal(" "))
                .append(button("+1t", "/nuc step 1 " + n, "Advance 1 game tick", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(button("0.1×", "/nuc rate 0.1 " + n, "Slow-mo 0.1× (2 TPS)", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(button("0.25×", "/nuc rate 0.25 " + n, "Slow-mo 0.25× (5 TPS)", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(button("0.5×", "/nuc rate 0.5 " + n, "Half speed 0.5× (10 TPS)", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(button("1×", "/nuc rate 1 " + n, "Vanilla speed (20 TPS)", ChatFormatting.WHITE))
                .append(Component.literal(" "))
                .append(button("10×", "/nuc rate 10 " + n, "10× speed (200 TPS)", ChatFormatting.WHITE))
                .append(Component.literal(" "))
                .append(button("100×", "/nuc rate 100 " + n, "100× speed (2,000 TPS)", ChatFormatting.WHITE))
                .append(Component.literal(" "))
                .append(button("Warp", "/nuc warp 1000 " + n, "Fast-forward 1,000 ticks in background", ChatFormatting.LIGHT_PURPLE));

        String nextVis = nextVisualMode(r.describeVisualMode());
        long[] histInfo = r.getHistoryInfo();
        boolean recOn = histInfo[0] != 0L;
        MutableComponent row2 = Component.literal("  ").withStyle(ChatFormatting.DARK_GRAY)
                .append(button("Save", "/nuc checkpoint " + n, "Save snapshot", ChatFormatting.GREEN))
                .append(Component.literal(" "))
                .append(button("Rewind", "/nuc rewind " + n, "Restore last snapshot", ChatFormatting.GOLD))
                .append(Component.literal(" "))
                .append(button(
                        recOn ? "Rec:ON" : "Rec",
                        (recOn ? "/nuc record off " : "/nuc record on ") + n,
                        recOn ? "Stop recording tick history (" + histInfo[1] + " frames)"
                                : "Start recording tick history for /nuc back & /nuc scrub",
                        recOn ? ChatFormatting.RED : ChatFormatting.GOLD
                ))
                .append(Component.literal(" "))
                .append(button(
                        "Vis:" + r.describeVisualModeFriendly(),
                        "/nuc visual " + nextVis + " " + n,
                        "Cycle visual filter (All -> No Dust -> Displays -> Maps)",
                        ChatFormatting.AQUA
                ))
                .append(Component.literal(" "))
                .append(button(
                        "FX:" + r.getShaderStyleName(),
                        "/nuc shader " + nextShaderStyle(r.getShaderStyle()) + " " + n,
                        "Cycle shader overlay (field -> frame -> grid -> corners -> wavefront -> heatmap -> off)",
                        ChatFormatting.AQUA
                ))
                .append(Component.literal(" "))
                .append(button(
                        r.getProbeCount() > 0 ? "Probes:" + r.getProbeCount() : "Probe",
                        r.getProbeCount() > 0 ? "/nuc probe list " + n : "/nuc probe",
                        "Attach probe to looked-at block or list live signals",
                        ChatFormatting.LIGHT_PURPLE
                ))
                .append(Component.literal(" "))
                .append(button(
                        r.isScopeVisible() ? "Scope:on" : "Scope",
                        r.isScopeVisible() ? "/nuc scope off " + n : "/nuc scope " + n,
                        "Toggle 64-tick floating oscilloscope",
                        r.isScopeVisible() ? ChatFormatting.GREEN : ChatFormatting.AQUA
                ))
                .append(Component.literal(" "))
                .append(button("HUD", "/nuc hud", "Toggle live ActionBar HUD", ChatFormatting.YELLOW))
                .append(Component.literal(" "))
                .append(button("Unbind", "/nuc unbind " + n, "Sync blocks and return region to vanilla", ChatFormatting.RED));

        src.sendSuccess(() -> row1, false);
        src.sendSuccess(() -> row2, false);
    }

    private static String nextVisualMode(String current) {
        return switch (current) {
            case "all" -> "nodust";
            case "nodust" -> "display";
            case "display" -> "map";
            default -> "all";
        };
    }

    private static String nextShaderStyle(int current) {
        return switch (current) {
            case NucleationPackServer.STYLE_FIELD -> "frame";
            case NucleationPackServer.STYLE_FRAME -> "grid";
            case NucleationPackServer.STYLE_GRID -> "corners";
            case NucleationPackServer.STYLE_CORNERS -> "wavefront";
            case NucleationPackServer.STYLE_WAVEFRONT -> "heatmap";
            case NucleationPackServer.STYLE_HEATMAP -> "off";
            default -> "field";
        };
    }

    private static int toggleShaderActivity(CommandContext<CommandSourceStack> ctx, Boolean explicit, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        boolean next = explicit != null ? explicit : !r.isShaderActivityEnabled();
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.setShaderActivityEnabled(level, next);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Live ticking-activity highlight on '" + r.getName() + "' "
                        + (next ? "enabled." : "disabled.")), false);
        return 1;
    }

    private static int showHelp(CommandContext<CommandSourceStack> ctx) {
        ctx.getSource().sendSuccess(() -> Component.literal("⚡ Nucleation Quick Guide").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc bind <name>        - Accelerate your WorldEdit selection").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc rate <0.05..100000> - Set speed (e.g. 0.25 = slow-mo 5 TPS, 10 = 10×)").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc warp <ticks|idle>  - Fast-forward in background (server stays 20 TPS)").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc step [ticks]       - Single-step while paused for debugging").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc save / rewind      - Instant state snapshot & restore").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc record [on|off|clear] [name] - Record tick history for time-travel scrubbing").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc back|fwd [ticks] / scrub <frame> - Step backward/forward through recorded ticks").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc visual <all|nodust|display|map> - Skip heavy visual updates (sim stays exact)").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc shader <field|frame|grid|corners|wavefront|heatmap|activity|off|pack> - Region visual overlay").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc probe [wand|add <label>|list|remove <ch>|clear] - Unlimited signal probes").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc scope [off|export|trigger <ch> <rising|falling|gt|lt|eq>|arm] - 64t Scope").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc fuzz <quick|seeds N|locationality WxHxL|spam csv|replay seed> [door|storage|shulker|farm]").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc evolve [gens] [pop] [fast|door|storage|shulker|repair] / apply [name] - Genetic timing optimizer").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc stretch [true|false] [name] - Stretch fast (>20 TPS) boundary pulses onto vanilla buses").withStyle(ChatFormatting.GRAY), false);
        ctx.getSource().sendSuccess(() -> Component.literal("  /nuc hud                - Toggle live ActionBar status").withStyle(ChatFormatting.GRAY), false);
        return 1;
    }

    // ---- Multimeter Probes & Oscilloscope Commands ----

    private static int probeLookingAt(CommandContext<CommandSourceStack> ctx, String explicitLabel) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Console must pass coordinates: /nuc probe add <label> <x y z>"));
            return 0;
        }
        HitResult hit = player.pick(24.0, 0.0f, false);
        if (hit.getType() != HitResult.Type.BLOCK || !(hit instanceof BlockHitResult bhr)) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Look at a block inside a Nucleation region (within 24 blocks) and run /nuc probe."));
            return 0;
        }
        return probeAtPos(ctx, bhr.getBlockPos(), explicitLabel);
    }

    private static int probeAtPos(CommandContext<CommandSourceStack> ctx, BlockPos pos, String explicitLabel) {
        ServerLevel level = ctx.getSource().getLevel();
        RegionEngine r = NucleationRegionManager.findContaining(level, pos);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Block at " + pos.toShortString() + " is not inside any bound region."));
            return 0;
        }
        String label = explicitLabel;
        if (label == null || label.isBlank()) {
            Identifier blockId = BuiltInRegistries.BLOCK.getKey(level.getBlockState(pos).getBlock());
            label = abbreviateBlockName(blockId.getPath());
        }
        int chId = r.addProbe(level, pos, label);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        TextColor tc = ProbeScopeOverlay.channelTextColor(chId);
        String n = r.getName();
        MutableComponent msg = Component.literal("⚡ ").withStyle(ChatFormatting.AQUA)
                .append(Component.literal("CH" + chId + " " + label).withStyle(s -> s.withColor(tc).withBold(true)))
                .append(Component.literal(" attached at " + pos.toShortString() + " on '" + n + "'  ").withStyle(ChatFormatting.GRAY))
                .append(button("Scope", "/nuc scope " + n, "Place floating oscilloscope in front of you", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(button("Trig", "/nuc scope trigger " + chId + " single " + n,
                        "Arm single-shot rising-edge trigger on CH" + chId, ChatFormatting.YELLOW))
                .append(Component.literal(" "))
                .append(button("List", "/nuc probe list " + n, "Show multimeter readout for all probes", ChatFormatting.GREEN));
        ctx.getSource().sendSuccess(() -> msg, false);
        return 1;
    }

    static String abbreviateBlockName(String path) {
        return switch (path) {
            case "redstone_wire" -> "wire";
            case "redstone_torch", "redstone_wall_torch" -> "torch";
            case "redstone_lamp" -> "lamp";
            case "redstone_block" -> "rblock";
            case "sticky_piston" -> "spiston";
            case "comparator" -> "comp";
            case "repeater" -> "rep";
            case "observer" -> "obs";
            case "target" -> "target";
            case "calibrated_sculk_sensor" -> "sculk";
            default -> path.length() > 12 ? path.substring(0, 12) : path;
        };
    }

    private static int probeRemove(CommandContext<CommandSourceStack> ctx, int chId, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        if (!r.removeProbe(level, chId)) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] No probe CH" + chId + " on region '" + r.getName() + "'."));
            return 0;
        }
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Removed probe CH" + chId + " from '" + r.getName() + "'."), false);
        return 1;
    }

    private static int probeClear(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.clearProbes(level);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Cleared all probes on '" + r.getName() + "'."), false);
        return 1;
    }

    private static int giveProbeWand(CommandContext<CommandSourceStack> ctx) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Only players can receive the Probe Wand."));
            return 0;
        }
        ItemStack wand = new ItemStack(Items.BLAZE_ROD);
        CompoundTag tag = new CompoundTag();
        tag.putBoolean(NucleationTickMod.PROBE_WAND_TAG, true);
        wand.set(DataComponents.CUSTOM_DATA, CustomData.of(tag));
        wand.set(DataComponents.CUSTOM_NAME, Component.literal("⚡ Nucleation Probe Wand")
                .withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD));
        wand.set(DataComponents.ENCHANTMENT_GLINT_OVERRIDE, true);
        player.getInventory().add(wand);
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Given Probe Wand! Right-click any block in a region to attach/detach probes."), false);
        return 1;
    }

    private static int probeList(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        int[] packed = r.fetchProbesPacked();
        int count = packed.length >= ProbeScopeOverlay.PACKED_HEADER_LEN ? packed[0] : 0;
        if (count == 0) {
            ctx.getSource().sendSuccess(() -> Component.literal(
                    "[Nucleation] No probes on '" + r.getName() + "'. Look at a block and run /nuc probe."), false);
            return 1;
        }
        int trigCh = packed[1];
        int trigFlags = packed[3];
        boolean armed = (trigFlags & 1) != 0;
        boolean single = (trigFlags & 2) != 0;
        boolean frozen = (trigFlags & 4) != 0;
        String trigLabel = trigCh == 0
                ? "Free"
                : "CH" + trigCh + (frozen ? " (FROZEN)" : (armed ? (single ? " (SINGLE)" : " (ARMED)") : " (HOLD)"));

        String n = r.getName();
        MutableComponent header = Component.literal("⚡ Probes on ").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                .append(Component.literal(n).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" (" + count + " ch • Trigger: " + trigLabel + ")  ").withStyle(ChatFormatting.GRAY))
                .append(button(r.isScopeVisible() ? "Hide Scope" : "Place Scope",
                        r.isScopeVisible() ? "/nuc scope off " + n : "/nuc scope " + n,
                        "Toggle floating 64-tick oscilloscope", ChatFormatting.AQUA))
                .append(Component.literal(" "))
                .append(button("Clear", "/nuc probe clear " + n, "Remove all probes", ChatFormatting.RED));
        ctx.getSource().sendSuccess(() -> header, false);

        int ox = r.getBox().minX();
        int oy = r.getBox().minY();
        int oz = r.getBox().minZ();
        int refChId = trigCh > 0 ? trigCh : packed[ProbeScopeOverlay.PACKED_HEADER_LEN];
        int refEdgeCol = -1;
        for (int i = 0; i < count; i++) {
            int base = ProbeScopeOverlay.PACKED_HEADER_LEN + i * ProbeScopeOverlay.PACKED_CHANNEL_STRIDE;
            if (base + ProbeScopeOverlay.PACKED_CHANNEL_STRIDE > packed.length) break;
            if (packed[base] == refChId) {
                refEdgeCol = (trigCh == refChId && packed[2] >= 0)
                        ? packed[2]
                        : ProbeScopeOverlay.findRisingEdgeCol(packed, base + ProbeScopeOverlay.PACKED_CHANNEL_META, -1);
                break;
            }
        }
        final String sparks = "▁▂▃▄▅▆▇█";
        for (int i = 0; i < count; i++) {
            int base = ProbeScopeOverlay.PACKED_HEADER_LEN + i * ProbeScopeOverlay.PACKED_CHANNEL_STRIDE;
            if (base + ProbeScopeOverlay.PACKED_CHANNEL_STRIDE > packed.length) {
                break;
            }
            int chId = packed[base];
            int wx = ox + packed[base + 1];
            int wy = oy + packed[base + 2];
            int wz = oz + packed[base + 3];
            int cur = packed[base + 4];
            int edges = packed[base + 7];
            int period = packed[base + 8];
            int pulse = packed[base + 9];
            int dutyX10 = packed[base + 10];
            String label = r.getProbeLabel(chId);

            // Compact 16-tick sparkline + Δt rising-edge skew right in chat!
            int sampleBase = base + ProbeScopeOverlay.PACKED_CHANNEL_META;
            int edgeCol = ProbeScopeOverlay.findRisingEdgeCol(
                    packed, sampleBase, refEdgeCol >= 0 ? Math.max(0, refEdgeCol - 4) : -1);
            String deltaStr = chId == refChId
                    ? (refEdgeCol >= 0 ? "REF" : "DC")
                    : (refEdgeCol >= 0 && edgeCol >= 0
                            ? (edgeCol == refEdgeCol ? "0t" : String.format(Locale.ROOT, "%+dt", edgeCol - refEdgeCol))
                            : "—");

            StringBuilder spark = new StringBuilder(16);
            int sampleEnd = base + ProbeScopeOverlay.PACKED_CHANNEL_STRIDE;
            for (int k = sampleEnd - 16; k < sampleEnd; k++) {
                int v = Math.max(0, Math.min(15, packed[k]));
                spark.append(sparks.charAt((v * 7) / 15));
            }

            String freq = period > 0
                    ? String.format(Locale.ROOT, "%.1fHz", 20.0 / period)
                    : (edges > 0 ? edges + "↑" : "DC");
            TextColor tc = ProbeScopeOverlay.channelTextColor(chId);
            MutableComponent row = Component.literal(String.format(Locale.ROOT, "  CH%-2d ", chId))
                    .withStyle(s -> s.withColor(tc).withBold(true))
                    .append(Component.literal(String.format(Locale.ROOT, "%-10s ", label)).withStyle(ChatFormatting.WHITE))
                    .append(Component.literal(String.format(Locale.ROOT, "val=%2d ", cur))
                            .withStyle(cur > 0 ? ChatFormatting.GREEN : ChatFormatting.DARK_GRAY, ChatFormatting.BOLD))
                    .append(Component.literal(spark.toString()).withStyle(s -> s.withColor(tc)))
                    .append(Component.literal(" Δ" + deltaStr).withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                    .append(Component.literal(String.format(
                            Locale.ROOT, " %s pw=%dt %.0f%% (%d,%d,%d) ",
                            freq, pulse, dutyX10 / 10.0, wx, wy, wz
                    )).withStyle(ChatFormatting.GRAY))
                    .append(button("Trig", "/nuc scope trigger " + chId + " single " + n,
                            "Single-shot rising-edge trigger on CH" + chId, ChatFormatting.YELLOW))
                    .append(Component.literal(" "))
                    .append(button("×", "/nuc probe remove " + chId + " " + n,
                            "Remove CH" + chId, ChatFormatting.RED));
            ctx.getSource().sendSuccess(() -> row, false);
        }
        return 1;
    }

    private static int scopePlaceForPlayer(CommandContext<CommandSourceStack> ctx, String name) {
        ServerPlayer player = ctx.getSource().getPlayer();
        if (player == null) {
            ctx.getSource().sendFailure(Component.literal(
                    "[Nucleation] Console must pass coordinates & yaw: /nuc scope <x y z> <yaw> [region]"));
            return 0;
        }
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
        float yaw = player.getYRot();
        double yawRad = Math.toRadians(yaw);
        Vec3 forward = new Vec3(-Math.sin(yawRad), 0.0, Math.cos(yawRad));
        Vec3 pos = player.getEyePosition().add(forward.scale(3.6));
        // Auto-arm single-shot rising-edge capture on CH1 when placing the Logic Analyzer so fast circuits don't blur!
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
        String n = r.getName();
        String hint = r.getProbeCount() == 0
                ? " Look at blocks and run /nuc probe to attach channels."
                : (autoArmed ? " Armed single-shot capture on CH1 (" + r.getProbeCount() + " ch)."
                        : " Tracking " + r.getProbeCount() + " channel(s).");
        MutableComponent msg = Component.literal("⚡ Logic Analyzer placed for '" + n + "'." + hint + " ")
                .withStyle(ChatFormatting.AQUA)
                .append(button("Re-arm", "/nuc scope arm " + n, "Arm next single-shot edge capture", ChatFormatting.GREEN))
                .append(Component.literal(" "))
                .append(button("Live", "/nuc scope trigger free " + n, "Switch to live scrolling mode", ChatFormatting.YELLOW))
                .append(Component.literal(" "))
                .append(button("VCD", "/nuc scope export " + n, "Export 64-tick waveform to GTKWave .vcd", ChatFormatting.LIGHT_PURPLE))
                .append(Component.literal(" "))
                .append(button("Hide", "/nuc scope off " + n, "Hide Logic Analyzer panel", ChatFormatting.GRAY));
        ctx.getSource().sendSuccess(() -> msg, false);
        return 1;
    }

    private static int scopePlaceAtCoords(
            CommandContext<CommandSourceStack> ctx, BlockPos pos, float yaw, String name) {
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
        r.placeScope(level, Vec3.atCenterOf(pos), yaw);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Placed floating 64-tick oscilloscope for '" + r.getName()
                        + "' at " + pos.toShortString() + " (" + r.getProbeCount() + " ch)."), false);
        return 1;
    }

    private static int scopeHide(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.hideScope(level);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Hidden oscilloscope for '" + r.getName() + "' (probe pins remain active)."), false);
        return 1;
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
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.setProbeTriggerEx(level, channelId, mode, threshold, singleShot);
        if (channelId == 0) {
            ctx.getSource().sendSuccess(() -> Component.literal(
                    "[Nucleation] Scope on '" + r.getName() + "' set to Free-Run mode."), false);
        } else {
            String modeDesc = switch (mode) {
                case 1 -> "falling-edge";
                case 2 -> "analog > " + threshold;
                case 3 -> "analog < " + threshold;
                case 4 -> "analog == " + threshold;
                default -> "rising-edge";
            };
            ctx.getSource().sendSuccess(() -> Component.literal(
                    "[Nucleation] Scope on '" + r.getName() + "' armed for "
                            + (singleShot ? "single-shot " : "auto ")
                            + modeDesc + " trigger on CH" + channelId + "."), false);
        }
        return 1;
    }

    private static int scopeExportVcd(CommandContext<CommandSourceStack> ctx, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        if (r.getProbeCount() == 0) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No probes attached to export."));
            return 0;
        }
        Path dir = ctx.getSource().getServer().getWorldPath(LevelResource.ROOT).resolve("nucleation-traces");
        String file = r.getName() + "-" + Instant.now().getEpochSecond() + ".vcd";
        try {
            Path out = r.exportProbesVcd(dir.resolve(file));
            ctx.getSource().sendSuccess(() -> Component.literal(
                    "[Nucleation] Exported 64-tick VCD waveform (" + r.getProbeCount()
                            + " ch) to " + out.toAbsolutePath()), false);
            return 1;
        } catch (IOException e) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] VCD export failed: " + e.getMessage()));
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
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        boolean next = enabled != null ? enabled : !r.isPulseStretch();
        r.setPulseStretch(next);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Boundary pulse-stretching on '%s' is now %s.",
                r.getName(), next ? "ON (fast >20 TPS pulses latched for vanilla buses)" : "OFF"
        )), false);
        return 1;
    }

    private static int toggleAutoFollow(CommandContext<CommandSourceStack> ctx, Boolean enabled, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        boolean next = enabled != null ? enabled : !r.isAutoFollow();
        r.setAutoFollow(next);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Auto-follow sliding bounds on '%s' is now %s.",
                r.getName(), next ? "ON (region expands/slides with flying machines)" : "OFF"
        )), false);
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
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        ServerLevel level = ctx.getSource().getServer().getLevel(r.getDimension());
        r.rearmProbeTrigger(level);
        ctx.getSource().sendSuccess(() -> Component.literal(
                "[Nucleation] Re-armed scope trigger on '" + r.getName() + "'."), false);
        return 1;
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
                "[Nucleation] Stepped '%s' by %,d tick(s) (tick %,d • %s • %d updates, paused).",
                r.getName(), st.ticksRun(), st.totalTicks(), st.modeName(), r.getLastBlockDeltas()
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
                    "[Nucleation] Rewound '%s' back to tick %,d in %.1f ms (%d blocks restored).",
                    r.getName(), tick, ms, r.getLastBlockDeltas()
            )), true);
            return 1;
        } catch (RuntimeException e) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] Rewind failed: " + e.getMessage()));
            return 0;
        }
    }

    private static int recordHistory(CommandContext<CommandSourceStack> ctx, String action, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        String n = r.getName();
        switch (action) {
            case "clear" -> {
                r.clearHistory();
                ctx.getSource().sendSuccess(() -> Component.literal(
                        "[Nucleation] Cleared recorded tick history on '" + n + "'."), false);
            }
            case "on" -> {
                r.setHistoryRecording(true, RegionEngine.DEFAULT_HISTORY_CAPACITY);
                long[] info = r.getHistoryInfo();
                ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                        Locale.ROOT,
                        "[Nucleation] Recording tick history on '%s' (up to %d ticks, starting at tick %,d). Use /nuc back to scrub.",
                        n, RegionEngine.DEFAULT_HISTORY_CAPACITY, info[3]
                )).withStyle(ChatFormatting.GOLD), false);
            }
            case "off" -> {
                r.setHistoryRecording(false, RegionEngine.DEFAULT_HISTORY_CAPACITY);
                long[] info = r.getHistoryInfo();
                ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                        Locale.ROOT,
                        "[Nucleation] Stopped recording on '%s' (%d frame(s) retained for scrubbing; /nuc record clear to free).",
                        n, info[1]
                )).withStyle(ChatFormatting.YELLOW), false);
            }
            default -> {
                boolean next = !r.isHistoryRecording();
                r.setHistoryRecording(next, RegionEngine.DEFAULT_HISTORY_CAPACITY);
                long[] info = r.getHistoryInfo();
                if (next) {
                    ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                            Locale.ROOT,
                            "[Nucleation] Recording tick history on '%s' (up to %d ticks, starting at tick %,d). Use /nuc back to scrub.",
                            n, RegionEngine.DEFAULT_HISTORY_CAPACITY, info[3]
                    )).withStyle(ChatFormatting.GOLD), false);
                } else {
                    ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                            Locale.ROOT,
                            "[Nucleation] Stopped recording on '%s' (%d frame(s) retained for scrubbing; /nuc record clear to free).",
                            n, info[1]
                    )).withStyle(ChatFormatting.YELLOW), false);
                }
            }
        }
        return 1;
    }

    private static int scrubHistory(CommandContext<CommandSourceStack> ctx, long target, boolean relative, String name) {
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
        long restored = r.scrubHistory(level, target, relative);
        if (restored < 0L) {
            long[] info = r.getHistoryInfo();
            if (info[1] <= 0L) {
                ctx.getSource().sendFailure(Component.literal(
                        "[Nucleation] No recorded tick history on '" + r.getName() + "'. Enable with /nuc record on."));
            } else {
                ctx.getSource().sendFailure(Component.literal(String.format(
                        Locale.ROOT,
                        "[Nucleation] Frame %d out of range 0..%d on '%s'.",
                        target, Math.max(0L, info[1] - 1L), r.getName()
                )));
            }
            return 0;
        }
        sendScrubTimeline(ctx.getSource(), r, restored);
        return 1;
    }

    private static void sendScrubTimeline(CommandSourceStack src, RegionEngine r, long restoredTick) {
        long[] info = r.getHistoryInfo();
        boolean rec = info[0] != 0L;
        long frameCount = info[1];
        long cursor = info[2];
        long maxFrame = Math.max(0L, frameCount - 1L);
        long firstTick = info[3];
        long lastTick = info[4];
        String n = r.getName();

        String hover = String.format(
                Locale.ROOT,
                "Region: %s\nFrames: 0..%d (%d total)\nSim ticks: %,d..%,d\nRecording: %s",
                n, maxFrame, frameCount, firstTick, lastTick, rec ? "ON" : "OFF"
        );
        MutableComponent bar = Component.literal(String.format(
                Locale.ROOT, "⏮ Frame %d/%d (tick %,d)", cursor, maxFrame, restoredTick
        )).withStyle(s -> s
                .withColor(ChatFormatting.GOLD)
                .withBold(true)
                .withHoverEvent(new HoverEvent.ShowText(Component.literal(hover))));

        if (src.getPlayer() != null) {
            bar.append(Component.literal(" "))
                    .append(button("◀-10", "/nuc back 10 " + n, "Scrub back 10 ticks", ChatFormatting.AQUA))
                    .append(Component.literal(" "))
                    .append(button("◀-1", "/nuc back 1 " + n, "Scrub back 1 tick", ChatFormatting.AQUA))
                    .append(Component.literal(" "))
                    .append(button("▶+1", "/nuc fwd 1 " + n, "Scrub forward 1 tick", ChatFormatting.AQUA))
                    .append(Component.literal(" "))
                    .append(button("▶+10", "/nuc fwd 10 " + n, "Scrub forward 10 ticks", ChatFormatting.AQUA))
                    .append(Component.literal(" "))
                    .append(button("Resume", "/nuc resume " + n, "Resume simulation from this tick", ChatFormatting.GREEN));
        }
        src.sendSuccess(() -> bar, false);
    }

    private static int setRate(CommandContext<CommandSourceStack> ctx, double rate, String name) {
        RegionEngine r = resolve(ctx, name);
        if (r == null) {
            ctx.getSource().sendFailure(Component.literal("[Nucleation] No matching region found."));
            return 0;
        }
        r.setRate(rate);
        NucleationRegionManager.saveRegions(ctx.getSource().getServer());
        String targetTps = rate < 1.0
                ? String.format(Locale.ROOT, "%.1f TPS", rate * 20.0)
                : String.format(Locale.ROOT, "%,.0f TPS", rate * 20.0);
        ctx.getSource().sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] '%s' speed set to %s (target %s).",
                r.getName(), RegionEngine.formatRate(r.getRate()), targetTps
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
        long maxWarp = NucleationConfig.get().maxWarpTicks;
        if (ticks > maxWarp) {
            ctx.getSource().sendFailure(Component.literal(String.format(
                    Locale.ROOT, "[Nucleation] Requested %,d ticks exceeds maxWarpTicks (%,d).", ticks, maxWarp)));
            return 0;
        }
        CommandSourceStack src = ctx.getSource();
        UUID initiator = src.getPlayer() != null ? src.getPlayer().getUUID() : null;
        r.startAsyncWarp(ticks, quiescent, initiator, msg -> src.sendSuccess(() -> Component.literal(msg), true));
        src.sendSuccess(() -> Component.literal(String.format(
                Locale.ROOT,
                "[Nucleation] Warping '%s' for up to %,d ticks%s (server stays at 20 TPS; /nuc stop to cancel).",
                r.getName(),
                ticks,
                quiescent ? " until settled" : ""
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
                "[Nucleation] Turbo mode on '" + r.getName() + "' " + (enabled ? "enabled." : "disabled.")), true);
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
                "[Nucleation] Auto-optimize on '" + r.getName() + "' " + (enabled ? "enabled." : "disabled.")), true);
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
