package io.schemat.nucleation.tick;

import com.mojang.brigadier.arguments.BoolArgumentType;
import com.mojang.brigadier.arguments.FloatArgumentType;
import com.mojang.brigadier.arguments.IntegerArgumentType;
import com.mojang.brigadier.arguments.StringArgumentType;
import com.mojang.brigadier.builder.LiteralArgumentBuilder;
import com.mojang.brigadier.context.CommandContext;
import com.mojang.brigadier.suggestion.SuggestionProvider;
import net.fabricmc.loader.api.FabricLoader;
import net.minecraft.ChatFormatting;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.commands.SharedSuggestionProvider;
import net.minecraft.commands.arguments.coordinates.BlockPosArgument;
import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.chat.ClickEvent;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.HoverEvent;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.TextColor;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;
import net.minecraft.world.level.ClipContext;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.Property;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.chunk.LevelChunkSection;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.HitResult;
import net.minecraft.world.phys.Vec3;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.IdentityHashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.stream.Stream;

/**
 * All 6 Nucleation Core pillars exposed as fast, non-blocking {@code /nuc} commands
 * with live 3D ghost previews, clickable chat controls, actionbar progress/telemetry,
 * and subtle audio feedback.
 *
 * <p>Heavy Rust JNI work always runs on {@link #CORE_EXECUTOR} (daemon threads) and
 * bounces back onto {@link MinecraftServer#execute(Runnable)} for world reads, ghost
 * previews, sounds, and chat updates.
 */
final class NucleationCoreCommands {
    static final long MAX_CAPTURE_VOLUME = 67_108_864L;
    static final int MAX_CAPTURE_NON_AIR = 2_000_000;
    private static final String[] MESH_EXTS = { ".glb", ".gltf", ".obj" };

    static final ExecutorService CORE_EXECUTOR = Executors.newFixedThreadPool(2, runnable -> {
        Thread t = new Thread(runnable, "nucleation-core-worker");
        t.setDaemon(true);
        return t;
    });

    private static final Map<UUID, CachedAutoStack> AUTOSTACK_CACHE = new ConcurrentHashMap<>();

    private record CachedAutoStack(
            NucleationBlockGrid grid,
            BlockPos origin,
            String label,
            NucleationCoreUi.AutoStackSummary summary
    ) {}

    record CaptureTarget(ServerLevel level, BoundingBox box, String label) {}

    private static final SuggestionProvider<CommandSourceStack> REGION_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(NucleationRegionManager.names(), builder);

    private static final SuggestionProvider<CommandSourceStack> SDF_PRESET_SUGGESTIONS =
            (ctx, builder) -> {
                List<String> items = new ArrayList<>();
                items.add("list");
                items.addAll(NucleationPresets.listSdfPresetNames());
                return SharedSuggestionProvider.suggest(items, builder);
            };

    private static final SuggestionProvider<CommandSourceStack> SHAPE_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(NucleationPresets.listShapeNames(), builder);

    private static final SuggestionProvider<CommandSourceStack> PALETTE_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(NucleationPresets.listPaletteNames(), builder);

    private static final SuggestionProvider<CommandSourceStack> EXPORT_FORMAT_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(NucleationPresets.listExportFormats(), builder);

    private static final SuggestionProvider<CommandSourceStack> BUS_OPTION_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(
                    List.of("block", "equalize", "margin", "refresh", "staircap", "paintfloor", "antitwist", "analog", "bridge"), builder);

    private static final SuggestionProvider<CommandSourceStack> BUS_VALUE_SUGGESTIONS =
            (ctx, builder) -> {
                String key;
                try {
                    key = StringArgumentType.getString(ctx, "key").toLowerCase(Locale.ROOT);
                } catch (IllegalArgumentException e) {
                    return builder.buildFuture();
                }
                List<String> options = switch (key) {
                    case "block", "support", "supportblock", "support_block", "support-block" -> {
                        List<String> list = new ArrayList<>(NucleationWandState.BusSettings.BLOCK_PRESETS);
                        list.add("rainbow");
                        yield list;
                    }
                    case "equalize", "eq", "antitwist", "anti_twist", "anti-twist", "twist",
                         "analog", "hex", "comparator", "ss", "bridge", "bridges", "3d" ->
                            List.of("true", "false", "on", "off");
                    case "paintfloor", "paint_floor", "paint-floor", "floor" ->
                            List.of("auto", "on", "off", "true", "false");
                    case "margin" -> List.of("4", "8", "12", "16");
                    case "refresh" -> List.of("11", "13", "14");
                    case "staircap", "stair_cap", "stair-cap", "stairs" -> List.of("2", "4", "6");
                    default -> List.of();
                };
                return SharedSuggestionProvider.suggest(options, builder);
            };

    private static final SuggestionProvider<CommandSourceStack> NORMALIZE_PRESET_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(List.of("canonical", "registry_safe"), builder);

    private static final SuggestionProvider<CommandSourceStack> RECOLOR_MODE_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(
                    List.of("structures", "all", "tint:#26ebff", "tint:#ffb829"), builder);

    private static final SuggestionProvider<CommandSourceStack> DIFF_PRESET_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(List.of("canonical", "exact", "palette"), builder);

    private static final SuggestionProvider<CommandSourceStack> DIFF_TARGET_SUGGESTIONS =
            (ctx, builder) -> {
                Set<String> items = new TreeSet<>(String.CASE_INSENSITIVE_ORDER);
                items.addAll(NucleationRegionManager.names());
                items.addAll(SchematicLoader.listAvailableNames());
                return SharedSuggestionProvider.suggest(items, builder);
            };

    private static final SuggestionProvider<CommandSourceStack> MESH_FILE_SUGGESTIONS =
            (ctx, builder) -> SharedSuggestionProvider.suggest(listAvailableMeshes(), builder);

    private static final SuggestionProvider<CommandSourceStack> SAVE_ARG_SUGGESTIONS =
            (ctx, builder) -> {
                Set<String> items = new TreeSet<>(String.CASE_INSENSITIVE_ORDER);
                items.addAll(NucleationRegionManager.names());
                items.add("export.schem");
                items.add("export.litematic");
                items.add("export.nbt");
                items.add("export.mcstructure");
                return SharedSuggestionProvider.suggest(items, builder);
            };

    private NucleationCoreCommands() {}

    static void onPlayerDisconnect(UUID uuid) {
        AUTOSTACK_CACHE.remove(uuid);
    }

    static SuggestionProvider<CommandSourceStack> saveArgSuggestions() {
        return SAVE_ARG_SUGGESTIONS;
    }

    static SuggestionProvider<CommandSourceStack> exportFormatSuggestions() {
        return EXPORT_FORMAT_SUGGESTIONS;
    }

    static SuggestionProvider<CommandSourceStack> regionSuggestions() {
        return REGION_SUGGESTIONS;
    }

    // -------------------------------------------------------------------------
    // Brigadier Tree Registration
    // -------------------------------------------------------------------------

    static void attach(LiteralArgumentBuilder<CommandSourceStack> root) {
        root.then(buildAutoStackSubcommand("autostack"));
        root.then(buildAutoStackSubcommand("stack"));
        root.then(buildRouteSubcommand("route"));
        root.then(buildRouteSubcommand("autobus"));
        root.then(buildRouteSubcommand("bus"));

        root.then(Commands.literal("normalize")
                .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                .executes(ctx -> normalizeCommand(ctx, "canonical", null))
                .then(Commands.argument("preset", StringArgumentType.word())
                        .suggests(NORMALIZE_PRESET_SUGGESTIONS)
                        .executes(ctx -> normalizeCommand(
                                ctx,
                                StringArgumentType.getString(ctx, "preset"),
                                null))
                        .then(Commands.argument("region", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> normalizeCommand(
                                        ctx,
                                        StringArgumentType.getString(ctx, "preset"),
                                        StringArgumentType.getString(ctx, "region"))))));

        root.then(Commands.literal("sdf")
                .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                .executes(NucleationCoreCommands::sdfListCommand)
                .then(Commands.literal("list")
                        .executes(NucleationCoreCommands::sdfListCommand))
                .then(Commands.argument("spec", StringArgumentType.greedyString())
                        .suggests(SDF_PRESET_SUGGESTIONS)
                        .executes(ctx -> sdfCommand(ctx, StringArgumentType.getString(ctx, "spec")))));

        root.then(Commands.literal("shape")
                .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                .then(Commands.argument("type", StringArgumentType.word())
                        .suggests(SHAPE_SUGGESTIONS)
                        .then(Commands.argument("radius", FloatArgumentType.floatArg(1.0f, 96.0f))
                                .executes(ctx -> shapeCommand(
                                        ctx,
                                        StringArgumentType.getString(ctx, "type"),
                                        FloatArgumentType.getFloat(ctx, "radius"),
                                        -1.0f,
                                        false,
                                        "minecraft:stone"))
                                .then(Commands.argument("height", FloatArgumentType.floatArg(1.0f, 192.0f))
                                        .executes(ctx -> shapeCommand(
                                                ctx,
                                                StringArgumentType.getString(ctx, "type"),
                                                FloatArgumentType.getFloat(ctx, "radius"),
                                                FloatArgumentType.getFloat(ctx, "height"),
                                                false,
                                                "minecraft:stone"))
                                        .then(Commands.argument("hollow", BoolArgumentType.bool())
                                                .executes(ctx -> shapeCommand(
                                                        ctx,
                                                        StringArgumentType.getString(ctx, "type"),
                                                        FloatArgumentType.getFloat(ctx, "radius"),
                                                        FloatArgumentType.getFloat(ctx, "height"),
                                                        BoolArgumentType.getBool(ctx, "hollow"),
                                                        "minecraft:stone"))
                                                .then(Commands.argument("material", StringArgumentType.greedyString())
                                                        .executes(ctx -> shapeCommand(
                                                                ctx,
                                                                StringArgumentType.getString(ctx, "type"),
                                                                FloatArgumentType.getFloat(ctx, "radius"),
                                                                FloatArgumentType.getFloat(ctx, "height"),
                                                                BoolArgumentType.getBool(ctx, "hollow"),
                                                                StringArgumentType.getString(ctx, "material")))))))));

        root.then(Commands.literal("voxelize")
                .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                .then(Commands.argument("file", StringArgumentType.string())
                        .suggests(MESH_FILE_SUGGESTIONS)
                        .executes(ctx -> voxelizeCommand(
                                ctx, StringArgumentType.getString(ctx, "file"), 32.0f, "solid", 0.0f))
                        .then(Commands.argument("size", FloatArgumentType.floatArg(4.0f, 192.0f))
                                .executes(ctx -> voxelizeCommand(
                                        ctx,
                                        StringArgumentType.getString(ctx, "file"),
                                        FloatArgumentType.getFloat(ctx, "size"),
                                        "solid",
                                        0.0f))
                                .then(Commands.argument("palette", StringArgumentType.word())
                                        .suggests(PALETTE_SUGGESTIONS)
                                        .executes(ctx -> voxelizeCommand(
                                                ctx,
                                                StringArgumentType.getString(ctx, "file"),
                                                FloatArgumentType.getFloat(ctx, "size"),
                                                StringArgumentType.getString(ctx, "palette"),
                                                0.0f))
                                        .then(Commands.argument("shell", FloatArgumentType.floatArg(0.0f, 16.0f))
                                                .executes(ctx -> voxelizeCommand(
                                                        ctx,
                                                        StringArgumentType.getString(ctx, "file"),
                                                        FloatArgumentType.getFloat(ctx, "size"),
                                                        StringArgumentType.getString(ctx, "palette"),
                                                        FloatArgumentType.getFloat(ctx, "shell"))))))));

        root.then(Commands.literal("export")
                .requires(src -> FabricPermissions.has(src, NucleationPermissions.USE))
                .then(Commands.argument("filename", StringArgumentType.string())
                        .executes(ctx -> exportCommand(
                                ctx, StringArgumentType.getString(ctx, "filename"), null, null))
                        .then(Commands.argument("format", StringArgumentType.word())
                                .suggests(EXPORT_FORMAT_SUGGESTIONS)
                                .executes(ctx -> exportCommand(
                                        ctx,
                                        StringArgumentType.getString(ctx, "filename"),
                                        StringArgumentType.getString(ctx, "format"),
                                        null))
                                .then(Commands.argument("region", StringArgumentType.word())
                                        .suggests(REGION_SUGGESTIONS)
                                        .executes(ctx -> exportCommand(
                                                ctx,
                                                StringArgumentType.getString(ctx, "filename"),
                                                StringArgumentType.getString(ctx, "format"),
                                                StringArgumentType.getString(ctx, "region")))))));

        root.then(Commands.literal("palette")
                .then(Commands.argument("args", StringArgumentType.greedyString())
                        .executes(ctx -> paletteGreedyCommand(ctx, StringArgumentType.getString(ctx, "args")))));

        root.then(Commands.literal("recolor")
                .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                .then(Commands.argument("args", StringArgumentType.greedyString())
                        .suggests(PALETTE_SUGGESTIONS)
                        .executes(ctx -> recolorGreedyCommand(ctx, StringArgumentType.getString(ctx, "args")))));

        root.then(Commands.literal("blockinfo")
                .executes(ctx -> blockInfoCommand(ctx, null))
                .then(Commands.argument("blockId", StringArgumentType.greedyString())
                        .executes(ctx -> blockInfoCommand(ctx, StringArgumentType.getString(ctx, "blockId")))));

        root.then(Commands.literal("diff")
                .then(Commands.argument("targetA", StringArgumentType.string())
                        .suggests(DIFF_TARGET_SUGGESTIONS)
                        .executes(ctx -> diffCommand(
                                ctx, StringArgumentType.getString(ctx, "targetA"), null, "canonical"))
                        .then(Commands.argument("targetB", StringArgumentType.string())
                                .suggests(DIFF_TARGET_SUGGESTIONS)
                                .executes(ctx -> diffCommand(
                                        ctx,
                                        StringArgumentType.getString(ctx, "targetA"),
                                        StringArgumentType.getString(ctx, "targetB"),
                                        "canonical"))
                                .then(Commands.argument("preset", StringArgumentType.word())
                                        .suggests(DIFF_PRESET_SUGGESTIONS)
                                        .executes(ctx -> diffCommand(
                                                ctx,
                                                StringArgumentType.getString(ctx, "targetA"),
                                                StringArgumentType.getString(ctx, "targetB"),
                                                StringArgumentType.getString(ctx, "preset")))))));

        root.then(Commands.literal("inspect")
                .executes(ctx -> inspectCommand(ctx, null))
                .then(Commands.argument("region", StringArgumentType.word())
                        .suggests(REGION_SUGGESTIONS)
                        .executes(ctx -> inspectCommand(ctx, StringArgumentType.getString(ctx, "region")))));

        root.then(Commands.literal("drc")
                .executes(ctx -> drcCommand(ctx, null))
                .then(Commands.argument("region", StringArgumentType.word())
                        .suggests(REGION_SUGGESTIONS)
                        .executes(ctx -> drcCommand(ctx, StringArgumentType.getString(ctx, "region")))));
    }

    private static LiteralArgumentBuilder<CommandSourceStack> buildAutoStackSubcommand(String literal) {
        return Commands.literal(literal)
                .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                .executes(ctx -> autoStackDetectCommand(ctx, null))
                .then(Commands.literal("detect")
                        .executes(ctx -> autoStackDetectCommand(ctx, null))
                        .then(Commands.argument("region", StringArgumentType.word())
                                .suggests(REGION_SUGGESTIONS)
                                .executes(ctx -> autoStackDetectCommand(
                                        ctx, StringArgumentType.getString(ctx, "region")))))
                .then(Commands.literal("resize")
                        .then(Commands.argument("indexOrUnits", StringArgumentType.word())
                                .executes(ctx -> autoStackResizeCommand(
                                        ctx, null, StringArgumentType.getString(ctx, "indexOrUnits")))
                                .then(Commands.argument("units", StringArgumentType.word())
                                        .executes(ctx -> autoStackResizeCommand(
                                                ctx,
                                                StringArgumentType.getString(ctx, "indexOrUnits"),
                                                StringArgumentType.getString(ctx, "units"))))))
                .then(Commands.argument("region", StringArgumentType.word())
                        .suggests(REGION_SUGGESTIONS)
                        .executes(ctx -> autoStackDetectCommand(
                                ctx, StringArgumentType.getString(ctx, "region"))));
    }

    private static LiteralArgumentBuilder<CommandSourceStack> buildRouteSubcommand(String literal) {
        return Commands.literal(literal)
                .requires(src -> FabricPermissions.has(src, NucleationPermissions.PASTE))
                .executes(ctx -> {
                    ServerPlayer sp = ctx.getSource().getPlayer();
                    if (sp == null) {
                        NucleationUi.fail(ctx.getSource(), "Auto-Bus commands require a player.");
                        return 0;
                    }
                    if (!AutoBusWandManager.getSrcPins(sp.getUUID()).isEmpty()
                            && AutoBusWandManager.getSrcPins(sp.getUUID()).size()
                            == AutoBusWandManager.getDstPins(sp.getUUID()).size()) {
                        AutoBusWandManager.listPins(ctx.getSource(), sp);
                    } else {
                        AutoBusWandManager.giveWand(ctx.getSource(), sp);
                    }
                    return 1;
                })
                .then(Commands.literal("wand")
                        .executes(ctx -> {
                            ServerPlayer sp = ctx.getSource().getPlayer();
                            if (sp == null) {
                                NucleationUi.fail(ctx.getSource(), "Only players can receive the Auto-Bus Wand.");
                                return 0;
                            }
                            AutoBusWandManager.giveWand(ctx.getSource(), sp);
                            return 1;
                        }))
                .then(buildRouteGoSubcommand("go"))
                .then(buildRouteGoSubcommand("run"))
                .then(Commands.literal("clear")
                        .executes(ctx -> {
                            ServerPlayer sp = ctx.getSource().getPlayer();
                            if (sp == null) return 0;
                            AutoBusWandManager.clear(sp, true);
                            return 1;
                        }))
                .then(Commands.literal("undo")
                        .executes(ctx -> {
                            ServerPlayer sp = ctx.getSource().getPlayer();
                            if (sp == null) return 0;
                            AutoBusWandManager.undoLast(ctx.getSource(), sp);
                            return 1;
                        }))
                .then(Commands.literal("list")
                        .executes(ctx -> {
                            ServerPlayer sp = ctx.getSource().getPlayer();
                            if (sp == null) return 0;
                            AutoBusWandManager.listPins(ctx.getSource(), sp);
                            return 1;
                        }))
                .then(Commands.literal("pin")
                        .then(Commands.literal("src")
                                .then(Commands.argument("pos", BlockPosArgument.blockPos())
                                        .executes(ctx -> routePinCommand(ctx, true, BlockPosArgument.getBlockPos(ctx, "pos")))))
                        .then(Commands.literal("dst")
                                .then(Commands.argument("pos", BlockPosArgument.blockPos())
                                        .executes(ctx -> routePinCommand(ctx, false, BlockPosArgument.getBlockPos(ctx, "pos"))))))
                .then(Commands.literal("swap")
                        .executes(ctx -> {
                            ServerPlayer sp = ctx.getSource().getPlayer();
                            if (sp == null) return 0;
                            AutoBusWandManager.swapDest(ctx.getSource(), sp);
                            return 1;
                        }))
                .then(Commands.literal("config")
                        .executes(ctx -> {
                            ServerPlayer sp = ctx.getSource().getPlayer();
                            if (sp == null) return 0;
                            AutoBusWandManager.sendSettingsCard(sp);
                            return 1;
                        }))
                .then(Commands.literal("settings")
                        .executes(ctx -> {
                            ServerPlayer sp = ctx.getSource().getPlayer();
                            if (sp == null) return 0;
                            AutoBusWandManager.sendSettingsCard(sp);
                            return 1;
                        }))
                .then(Commands.literal("set")
                        .then(Commands.argument("key", StringArgumentType.word())
                                .suggests(BUS_OPTION_SUGGESTIONS)
                                .then(Commands.argument("value", StringArgumentType.greedyString())
                                        .suggests(BUS_VALUE_SUGGESTIONS)
                                        .executes(ctx -> {
                                            ServerPlayer sp = ctx.getSource().getPlayer();
                                            if (sp == null) return 0;
                                            AutoBusWandManager.setSetting(
                                                    ctx.getSource(),
                                                    sp,
                                                    StringArgumentType.getString(ctx, "key"),
                                                    StringArgumentType.getString(ctx, "value"));
                                            return 1;
                                        }))))
                .then(Commands.literal("wp")
                        .executes(ctx -> {
                            ServerPlayer sp = ctx.getSource().getPlayer();
                            if (sp == null) return 0;
                            AutoBusWandManager.listWaypoints(ctx.getSource(), sp);
                            return 1;
                        })
                        .then(Commands.literal("list")
                                .executes(ctx -> {
                                    ServerPlayer sp = ctx.getSource().getPlayer();
                                    if (sp == null) return 0;
                                    AutoBusWandManager.listWaypoints(ctx.getSource(), sp);
                                    return 1;
                                }))
                        .then(Commands.literal("add")
                                .executes(ctx -> {
                                    ServerPlayer sp = ctx.getSource().getPlayer();
                                    if (sp == null) return 0;
                                    AutoBusWandManager.addWaypointFromCommand(ctx.getSource(), sp, sp.blockPosition());
                                    return 1;
                                })
                                .then(Commands.argument("pos", BlockPosArgument.blockPos())
                                        .executes(ctx -> {
                                            ServerPlayer sp = ctx.getSource().getPlayer();
                                            if (sp == null) return 0;
                                            AutoBusWandManager.addWaypointFromCommand(
                                                    ctx.getSource(), sp, BlockPosArgument.getBlockPos(ctx, "pos"));
                                            return 1;
                                        })))
                        .then(Commands.literal("pop")
                                .executes(ctx -> {
                                    ServerPlayer sp = ctx.getSource().getPlayer();
                                    if (sp == null) return 0;
                                    AutoBusWandManager.popWaypoint(ctx.getSource(), sp);
                                    return 1;
                                }))
                        .then(Commands.literal("clear")
                                .executes(ctx -> {
                                    ServerPlayer sp = ctx.getSource().getPlayer();
                                    if (sp == null) return 0;
                                    AutoBusWandManager.clearWaypoints(ctx.getSource(), sp);
                                    return 1;
                                })));
    }

    private static LiteralArgumentBuilder<CommandSourceStack> buildRouteGoSubcommand(String literal) {
        return Commands.literal(literal)
                .executes(ctx -> {
                    ServerPlayer sp = requirePlayer(ctx.getSource());
                    if (sp == null) return 0;
                    return runRoute(ctx.getSource(), sp, null, null);
                })
                .then(Commands.argument("margin", IntegerArgumentType.integer(2, 32))
                        .executes(ctx -> {
                            ServerPlayer sp = requirePlayer(ctx.getSource());
                            if (sp == null) return 0;
                            return runRoute(ctx.getSource(), sp, IntegerArgumentType.getInteger(ctx, "margin"), null);
                        })
                        .then(Commands.argument("equalize", BoolArgumentType.bool())
                                .executes(ctx -> {
                                    ServerPlayer sp = requirePlayer(ctx.getSource());
                                    if (sp == null) return 0;
                                    return runRoute(
                                            ctx.getSource(),
                                            sp,
                                            IntegerArgumentType.getInteger(ctx, "margin"),
                                            BoolArgumentType.getBool(ctx, "equalize"));
                                })));
    }

    // -------------------------------------------------------------------------
    // Pillar 1: Save, Export & Normalize
    // -------------------------------------------------------------------------

    static int saveSchematicCommand(
            CommandContext<CommandSourceStack> ctx,
            String filename,
            String formatArg,
            String regionName
    ) {
        if (!ensureCoreAvailable(ctx.getSource())) return 0;
        CaptureTarget target = resolveCaptureTarget(ctx.getSource(), regionName);
        if (target == null) return 0;
        if (!isSafeRelativeFilename(filename)) {
            NucleationUi.fail(ctx.getSource(), "Invalid filename '" + filename + "'.");
            return 0;
        }
        String fmt = normalizeSaveFormat(filename, formatArg);
        String outName = ensureExtension(filename, fmt);
        Path outPath = schematicsDir().resolve(outName);
        ServerPlayer player = ctx.getSource().getPlayer();
        MinecraftServer server = ctx.getSource().getServer();
        sendWorking(player, "Saving " + outName + "…");

        final NucleationBlockGrid grid;
        try {
            grid = captureBox(target.level(), target.box());
        } catch (RuntimeException e) {
            failWithSound(ctx.getSource(), player, "Capture failed: " + e.getMessage());
            return 0;
        }
        byte[] gridBytes = grid.encode();
        CORE_EXECUTOR.execute(() -> {
            try {
                Files.createDirectories(outPath.getParent());
                String resJson = NucleationCoreBridge.nativeSaveSchematic(
                        gridBytes, outPath.toAbsolutePath().toString(), fmt);
                Map<String, Object> info = asMap(NucleationCoreUi.parseJson(resJson));
                long bytes = getLong(info, 0L, "bytes");
                int blocks = getInt(info, grid.blockCount(), "blocks");
                server.execute(() -> {
                    playSuccess(player);
                    sendActionBar(player, "✓ Saved " + outName + " · " + blocks + " blks · " + formatBytes(bytes), ChatFormatting.GREEN);
                    okToCaller(ctx.getSource(), String.format(
                            Locale.ROOT, "Saved %s (%s, %,d non-air blocks, %s) → schematics/%s",
                            outName, fmt, blocks, formatBytes(bytes), outName));
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(ctx.getSource(), player, "Save failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    private static int exportCommand(
            CommandContext<CommandSourceStack> ctx,
            String filename,
            String formatArg,
            String regionName
    ) {
        if (!ensureCoreAvailable(ctx.getSource())) return 0;
        CaptureTarget target = resolveCaptureTarget(ctx.getSource(), regionName);
        if (target == null) return 0;
        if (!isSafeRelativeFilename(filename)) {
            NucleationUi.fail(ctx.getSource(), "Invalid filename '" + filename + "'.");
            return 0;
        }
        String fmt = normalizeExportFormat(filename, formatArg);
        String outName = ensureExtension(filename, fmt);
        Path outPath = schematicsDir().resolve(outName);
        ServerPlayer player = ctx.getSource().getPlayer();
        MinecraftServer server = ctx.getSource().getServer();
        sendWorking(player, "Exporting " + outName + "…");

        final NucleationBlockGrid grid;
        try {
            grid = captureBox(target.level(), target.box());
        } catch (RuntimeException e) {
            failWithSound(ctx.getSource(), player, "Capture failed: " + e.getMessage());
            return 0;
        }
        byte[] gridBytes = grid.encode();
        boolean isMesh = "glb".equals(fmt) || "usdz".equals(fmt);
        String dlHint = target.label() != null && NucleationRegionManager.get(target.label()) != null
                ? "/api/v1/core/export?region=" + target.label() + "&format=" + fmt
                : null;

        CORE_EXECUTOR.execute(() -> {
            try {
                Files.createDirectories(outPath.getParent());
                long byteLen;
                if (isMesh) {
                    byte[] meshBytes = NucleationCoreBridge.nativeExportMeshBytes(gridBytes, fmt, "{}");
                    Files.write(outPath, meshBytes);
                    byteLen = meshBytes.length;
                } else {
                    String resJson = NucleationCoreBridge.nativeSaveSchematic(
                            gridBytes, outPath.toAbsolutePath().toString(), fmt);
                    Map<String, Object> info = asMap(NucleationCoreUi.parseJson(resJson));
                    byteLen = getLong(info, 0L, "bytes");
                }
                final long finalBytes = byteLen;
                server.execute(() -> {
                    playSuccess(player);
                    sendActionBar(player, "✓ Exported " + outName + " · " + formatBytes(finalBytes), ChatFormatting.GREEN);
                    okToCaller(ctx.getSource(), String.format(
                            Locale.ROOT, "Exported %s (%s, %,d non-air blocks, %s) → schematics/%s",
                            outName, fmt.toUpperCase(Locale.ROOT), grid.blockCount(), formatBytes(finalBytes), outName));
                    if (dlHint != null) {
                        sendToCaller(ctx.getSource(), Component.literal("  Web download: ")
                                .withStyle(ChatFormatting.DARK_GRAY)
                                .append(Component.literal(dlHint).withStyle(ChatFormatting.AQUA)));
                    }
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(ctx.getSource(), player, "Export failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    private static int normalizeCommand(CommandContext<CommandSourceStack> ctx, String preset, String regionName) {
        ServerPlayer player = requirePlayer(ctx.getSource());
        if (player == null || !ensureCoreAvailable(ctx.getSource())) return 0;
        CaptureTarget target = resolveCaptureTarget(ctx.getSource(), regionName);
        if (target == null) return 0;
        String normPreset = (preset == null || preset.isBlank()) ? "canonical" : preset.trim().toLowerCase(Locale.ROOT);
        MinecraftServer server = ctx.getSource().getServer();
        sendWorking(player, "Normalizing (" + normPreset + ")…");

        final NucleationBlockGrid grid;
        try {
            grid = captureBox(target.level(), target.box());
        } catch (RuntimeException e) {
            failWithSound(ctx.getSource(), player, "Capture failed: " + e.getMessage());
            return 0;
        }
        byte[] gridBytes = grid.encode();
        CORE_EXECUTOR.execute(() -> {
            try {
                byte[] outBytes = NucleationCoreBridge.nativeNormalizeGrid(gridBytes, normPreset);
                NucleationBlockGrid outGrid = NucleationBlockGrid.decode(outBytes);
                NucleationCoreUi.NormalizeReport report = NucleationCoreUi.parseNormalize(outGrid.metaJson());
                SchematicLoader.LoadedSchematic schem =
                        SchematicLoader.fromCoreGrid(target.level(), "norm_" + normPreset, outGrid);
                BlockPos origin = new BlockPos(outGrid.originX(), outGrid.originY(), outGrid.originZ());
                server.execute(() -> {
                    playSuccess(player);
                    sendActionBar(player, report.actionBar(), ChatFormatting.GREEN);
                    for (String line : report.chatLines()) {
                        sendToCaller(ctx.getSource(), NucleationUi.brand()
                                .append(Component.literal(line).withStyle(ChatFormatting.GRAY)));
                    }
                    PlacementGhostManager.startGhostAt(player, schem, "norm_" + sanitizeLabel(target.label()), origin, false, false);
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(ctx.getSource(), player, "Normalize failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    // -------------------------------------------------------------------------
    // Pillar 2: SDF & Procedural Shapes
    // -------------------------------------------------------------------------

    private static int sdfListCommand(CommandContext<CommandSourceStack> ctx) {
        CommandSourceStack src = ctx.getSource();
        src.sendSuccess(() -> NucleationUi.brand()
                .append(Component.literal("SDF Presets (").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(String.valueOf(NucleationPresets.listSdfPresets().size())).withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                .append(Component.literal(")  click to spawn ghost:").withStyle(ChatFormatting.GRAY)), false);
        for (NucleationPresets.SdfPreset p : NucleationPresets.listSdfPresets()) {
            src.sendSuccess(() -> Component.literal("  ")
                    .append(NucleationUi.primaryPill(p.name(), "/nuc sdf " + p.name(), p.description(), ChatFormatting.AQUA))
                    .append(Component.literal(" [" + p.category() + ", r=" + p.defaultRadius() + "] ").withStyle(ChatFormatting.DARK_GRAY))
                    .append(Component.literal(p.description()).withStyle(ChatFormatting.GRAY)), false);
        }
        return 1;
    }

    private static int sdfCommand(CommandContext<CommandSourceStack> ctx, String rawSpec) {
        ServerPlayer player = requirePlayer(ctx.getSource());
        if (player == null || !ensureCoreAvailable(ctx.getSource())) return 0;
        List<String> tokens = splitArgs(rawSpec);
        if (tokens.isEmpty()) {
            return sdfListCommand(ctx);
        }
        String first = tokens.get(0);
        if ("list".equalsIgnoreCase(first) && tokens.size() == 1) {
            return sdfListCommand(ctx);
        }

        Optional<NucleationPresets.SdfPreset> presetOpt = NucleationPresets.findSdfPreset(first);
        String expr;
        int radius;
        String materialJson;
        String label;
        if (presetOpt.isPresent()) {
            NucleationPresets.SdfPreset p = presetOpt.get();
            expr = p.expr();
            radius = p.defaultRadius();
            materialJson = p.defaultMaterialJson();
            label = "sdf_" + p.name();
            if (tokens.size() >= 2) {
                Integer parsedR = tryParseInt(tokens.get(1));
                if (parsedR != null) {
                    radius = clampRadius(parsedR);
                    if (tokens.size() >= 3) {
                        materialJson = NucleationPresets.resolveMaterialJson(String.join(" ", tokens.subList(2, tokens.size())));
                    }
                } else {
                    materialJson = NucleationPresets.resolveMaterialJson(String.join(" ", tokens.subList(1, tokens.size())));
                }
            }
        } else {
            expr = first;
            radius = 16;
            materialJson = "minecraft:stone";
            label = "sdf_custom";
            if (tokens.size() >= 2) {
                Integer parsedR = tryParseInt(tokens.get(1));
                if (parsedR != null) {
                    radius = clampRadius(parsedR);
                    if (tokens.size() >= 3) {
                        materialJson = NucleationPresets.resolveMaterialJson(String.join(" ", tokens.subList(2, tokens.size())));
                    }
                } else {
                    // Unquoted expression containing spaces
                    expr = rawSpec.trim();
                }
            }
        }

        int[] bounds = { -radius, -radius, -radius, radius, radius, radius };
        final String finalExpr = expr;
        final String finalMat = materialJson;
        final String finalLabel = label;
        final int finalRadius = radius;
        MinecraftServer server = ctx.getSource().getServer();
        sendWorking(player, "Generating SDF " + finalLabel + " (r=" + finalRadius + ")…");

        CORE_EXECUTOR.execute(() -> {
            try {
                byte[] outBytes = NucleationCoreBridge.nativeGenerateSdf(finalExpr, bounds, finalMat);
                NucleationBlockGrid grid = NucleationBlockGrid.decode(outBytes);
                double elapsedMs = extractElapsedMs(grid.metaJson());
                SchematicLoader.LoadedSchematic schem =
                        SchematicLoader.fromCoreGrid(player.level(), finalLabel, grid);
                server.execute(() -> {
                    playSuccess(player);
                    sendActionBar(player, String.format(
                            Locale.ROOT, "✓ %s · %,d blks · %dx%dx%d · %.0fms",
                            finalLabel, grid.blockCount(), grid.sizeX(), grid.sizeY(), grid.sizeZ(), elapsedMs),
                            ChatFormatting.AQUA);
                    PlacementGhostManager.startGhost(player, schem, finalLabel);
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(ctx.getSource(), player, "SDF failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    private static int shapeCommand(
            CommandContext<CommandSourceStack> ctx,
            String shapeType,
            float radius,
            float heightArg,
            boolean hollow,
            String materialRaw
    ) {
        ServerPlayer player = requirePlayer(ctx.getSource());
        if (player == null || !ensureCoreAvailable(ctx.getSource())) return 0;
        String specJson = buildShapeSpecJson(shapeType, radius, heightArg, hollow, materialRaw);
        String label = "shape_" + shapeType.toLowerCase(Locale.ROOT);
        MinecraftServer server = ctx.getSource().getServer();
        sendWorking(player, "Generating " + shapeType + " (r=" + (int) Math.round(radius) + ")…");

        CORE_EXECUTOR.execute(() -> {
            try {
                byte[] outBytes = NucleationCoreBridge.nativeGenerateShape(specJson);
                NucleationBlockGrid grid = NucleationBlockGrid.decode(outBytes);
                double elapsedMs = extractElapsedMs(grid.metaJson());
                SchematicLoader.LoadedSchematic schem =
                        SchematicLoader.fromCoreGrid(player.level(), label, grid);
                server.execute(() -> {
                    playSuccess(player);
                    sendActionBar(player, String.format(
                            Locale.ROOT, "✓ %s · %,d blks · %dx%dx%d · %.0fms",
                            label, grid.blockCount(), grid.sizeX(), grid.sizeY(), grid.sizeZ(), elapsedMs),
                            ChatFormatting.AQUA);
                    PlacementGhostManager.startGhost(player, schem, label);
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(ctx.getSource(), player, "Shape failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    /** Shared shape JSON builder reused by both {@code /nuc shape} and {@link LiveBridgeApi}. */
    static String buildShapeSpecJson(
            String shapeRaw,
            float radius,
            float heightArg,
            boolean hollow,
            String materialRaw
    ) {
        String kind = shapeRaw == null ? "sphere" : shapeRaw.trim().toLowerCase(Locale.ROOT);
        float r = Math.max(1.0f, radius);
        float h = heightArg > 0.0f ? heightArg : Math.max(2.0f, r * 1.5f);
        int ri = Math.max(1, Math.round(r));
        int hi = Math.max(1, Math.round(h));

        StringBuilder sb = new StringBuilder();
        sb.append("{\"shape\":\"").append(NucleationPresets.jsonEscape(kind)).append('"');
        switch (kind) {
            case "sphere" -> sb.append(",\"center\":[0,0,0],\"radius\":").append(r);
            case "ellipsoid" -> sb.append(",\"center\":[0,0,0],\"radii\":[")
                    .append(r).append(',').append(Math.max(1.0f, h * 0.5f)).append(',').append(r).append(']');
            case "cylinder" -> sb.append(",\"center\":[0,0,0],\"radius\":").append(r).append(",\"height\":").append(h);
            case "cone" -> sb.append(",\"center\":[0,").append(h).append(",0],\"radius\":").append(r).append(",\"height\":").append(h);
            case "torus" -> {
                float minor = heightArg > 0.0f
                        ? Math.max(1.0f, Math.min(r * 0.8f, heightArg * 0.5f))
                        : Math.max(1.5f, r * 0.3f);
                sb.append(",\"center\":[0,0,0],\"major_radius\":").append(r).append(",\"minor_radius\":").append(minor);
            }
            case "pyramid" -> sb.append(",\"center\":[0,0,0],\"half_size\":").append(r).append(",\"height\":").append(h);
            case "disk" -> {
                float thickness = heightArg > 0.0f ? heightArg : 1.0f;
                sb.append(",\"center\":[0,0,0],\"radius\":").append(r).append(",\"thickness\":").append(thickness);
            }
            case "box", "cuboid" -> sb.append(",\"min\":[").append(-ri).append(",0,").append(-ri)
                    .append("],\"max\":[").append(ri).append(',').append(hi - 1).append(',').append(ri).append(']');
            case "line" -> sb.append(",\"start\":[0,0,0],\"end\":[").append(ri).append(',').append(hi)
                    .append(",0],\"thickness\":1.5");
            case "bezier" -> sb.append(",\"points\":[[0,0,0],[").append(r * 0.5f).append(',').append(h).append(",0],[")
                    .append(r).append(",0,").append(r).append("]],\"thickness\":1.5");
            default -> sb.append(",\"center\":[0,0,0],\"radius\":").append(r);
        }
        if (hollow) {
            sb.append(",\"hollow\":1");
        }
        String mat = (materialRaw == null || materialRaw.isBlank()) ? "minecraft:stone" : materialRaw.trim();
        if (mat.startsWith("{")) {
            sb.append(",\"brush\":").append(mat);
        } else if (mat.startsWith("#")) {
            String hex = NucleationPresets.normalizeHexColor(mat);
            if (hex != null) {
                sb.append(",\"brush\":{\"kind\":\"shaded\",\"rgb\":\"").append(hex).append("\",\"palette\":\"solid\"}");
            } else {
                sb.append(",\"block\":\"minecraft:stone\"");
            }
        } else {
            sb.append(",\"block\":\"").append(NucleationPresets.jsonEscape(NucleationPresets.normalizeBlockId(mat))).append('"');
        }
        sb.append('}');
        return sb.toString();
    }

    // -------------------------------------------------------------------------
    // Pillar 3: 3D Mesh Voxelizer
    // -------------------------------------------------------------------------

    private static int voxelizeCommand(
            CommandContext<CommandSourceStack> ctx,
            String fileName,
            float size,
            String palette,
            float shell
    ) {
        ServerPlayer player = requirePlayer(ctx.getSource());
        if (player == null || !ensureCoreAvailable(ctx.getSource())) return 0;
        Path mesh = resolveMeshFile(fileName);
        if (mesh == null) {
            NucleationUi.fail(ctx.getSource(),
                    "Mesh not found: '" + fileName + "' (checked meshes/, schematics/, config/nucleation/meshes/, config/nucleation/structures/)");
            return 0;
        }
        String label = "vox_" + sanitizeLabel(mesh.getFileName().toString().replaceFirst("\\.[^.]+$", ""));
        MinecraftServer server = ctx.getSource().getServer();
        sendWorking(player, "Voxelizing " + mesh.getFileName() + " (size=" + (int) size + ")…");

        CORE_EXECUTOR.execute(() -> {
            try {
                byte[] outBytes = NucleationCoreBridge.nativeVoxelizeMesh(
                        mesh.toAbsolutePath().toString(), size, palette, "", shell);
                NucleationBlockGrid grid = NucleationBlockGrid.decode(outBytes);
                double elapsedMs = extractElapsedMs(grid.metaJson());
                SchematicLoader.LoadedSchematic schem =
                        SchematicLoader.fromCoreGrid(player.level(), label, grid);
                server.execute(() -> {
                    playSuccess(player);
                    sendActionBar(player, String.format(
                            Locale.ROOT, "✓ %s · %,d blks · %dx%dx%d · %.0fms",
                            mesh.getFileName(), grid.blockCount(), grid.sizeX(), grid.sizeY(), grid.sizeZ(), elapsedMs),
                            ChatFormatting.AQUA);
                    PlacementGhostManager.startGhost(player, schem, label);
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(ctx.getSource(), player, "Voxelize failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    // -------------------------------------------------------------------------
    // Pillar 4: Blockpedia, OKLab Palettes & Recolor
    // -------------------------------------------------------------------------

    private static int paletteGreedyCommand(CommandContext<CommandSourceStack> ctx, String rawArgs) {
        List<String> tokens = splitArgs(rawArgs);
        if (tokens.size() < 2) {
            NucleationUi.fail(ctx.getSource(),
                    "Usage: /nuc palette <from> <to> [steps=7] [palette=solid] [distinct=false] (e.g. /nuc palette #2b5876 #ff9a44 6 solid true)");
            return 0;
        }
        String fromSpec = tokens.get(0);
        String toSpec = tokens.get(1);
        int steps = 7;
        String paletteName = "solid";
        boolean distinct = false;
        if (tokens.size() >= 3) {
            Integer parsedSteps = tryParseInt(tokens.get(2));
            if (parsedSteps == null || parsedSteps < 2 || parsedSteps > 24) {
                NucleationUi.fail(ctx.getSource(),
                        "Invalid steps '" + tokens.get(2) + "' (expected integer 2..24).");
                return 0;
            }
            steps = parsedSteps;
        }
        if (tokens.size() >= 4) {
            paletteName = tokens.get(3);
        }
        if (tokens.size() >= 5) {
            String d = tokens.get(4).toLowerCase(Locale.ROOT);
            if ("true".equals(d) || "false".equals(d)) {
                distinct = Boolean.parseBoolean(d);
            } else {
                NucleationUi.fail(ctx.getSource(),
                        "Invalid distinct flag '" + tokens.get(4) + "' (expected true or false).");
                return 0;
            }
        }
        return paletteCommand(ctx, fromSpec, toSpec, steps, paletteName, distinct);
    }

    private static int recolorGreedyCommand(CommandContext<CommandSourceStack> ctx, String rawArgs) {
        List<String> tokens = splitArgs(rawArgs);
        if (tokens.isEmpty()) {
            NucleationUi.fail(ctx.getSource(),
                    "Usage: /nuc recolor <palette|blocks> [mode=structures] [region]");
            return 0;
        }
        String paletteOrBlocks = tokens.get(0);
        String mode = tokens.size() >= 2 ? tokens.get(1) : "structures";
        String regionName = tokens.size() >= 3 ? tokens.get(2) : null;
        return recolorCommand(ctx, paletteOrBlocks, mode, regionName);
    }

    private static int paletteCommand(
            CommandContext<CommandSourceStack> ctx,
            String fromSpec,
            String toSpec,
            int steps,
            String paletteName,
            boolean distinct
    ) {
        if (!ensureCoreAvailable(ctx.getSource())) return 0;
        ServerPlayer player = ctx.getSource().getPlayer();
        MinecraftServer server = ctx.getSource().getServer();
        sendWorking(player, "Computing OKLab gradient…");

        CORE_EXECUTOR.execute(() -> {
            try {
                String json = NucleationCoreBridge.nativePaletteGradient(
                        fromSpec, toSpec, steps, paletteName, distinct);
                NucleationCoreUi.PaletteGradientReport report = NucleationCoreUi.parsePaletteGradient(json);
                server.execute(() -> {
                    if (!report.ok()) {
                        failWithSound(ctx.getSource(), player, report.error());
                        return;
                    }
                    playSuccess(player);
                    sendActionBar(player, report.actionBar(), ChatFormatting.AQUA);
                    MutableComponent head = NucleationUi.brand()
                            .append(Component.literal("Palette '" + report.palette() + "' ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                            .append(Component.literal(report.fromHex() + " → " + report.toHex() + " (" + report.entries().size() + " stops)  ")
                                    .withStyle(ChatFormatting.GRAY));
                    String recolorCmd = report.recolorCommand();
                    if (!recolorCmd.isEmpty()) {
                        head.append(NucleationUi.primaryPill("Apply Recolor", recolorCmd,
                                "Recolor your selection with this gradient", ChatFormatting.GREEN));
                    }
                    sendToCaller(ctx.getSource(), head);

                    MutableComponent swatches = Component.literal("  ");
                    for (NucleationCoreUi.PaletteEntry e : report.entries()) {
                        int rgb = (e.r() << 16) | (e.g() << 8) | e.b();
                        String shortName = NucleationCoreUi.shortBlock(e.block());
                        swatches.append(Component.literal("██").withStyle(s -> s
                                .withColor(TextColor.fromRgb(rgb))
                                .withHoverEvent(new HoverEvent.ShowText(Component.literal(e.hex() + " · " + shortName)))
                                .withClickEvent(new ClickEvent.SuggestCommand(shortName))))
                                .append(Component.literal(" "));
                    }
                    sendToCaller(ctx.getSource(), swatches);

                    for (NucleationCoreUi.PaletteEntry e : report.entries()) {
                        int rgb = (e.r() << 16) | (e.g() << 8) | e.b();
                        sendToCaller(ctx.getSource(), Component.literal("  ")
                                .append(Component.literal("■ ").withStyle(s -> s.withColor(TextColor.fromRgb(rgb))))
                                .append(Component.literal(e.hex() + " ").withStyle(ChatFormatting.DARK_GRAY))
                                .append(Component.literal(NucleationCoreUi.shortBlock(e.block())).withStyle(ChatFormatting.WHITE)));
                    }
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(ctx.getSource(), player, "Palette failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    private static int recolorCommand(
            CommandContext<CommandSourceStack> ctx,
            String paletteOrBlocks,
            String mode,
            String regionName
    ) {
        ServerPlayer player = requirePlayer(ctx.getSource());
        if (player == null || !ensureCoreAvailable(ctx.getSource())) return 0;
        CaptureTarget target = resolveCaptureTarget(ctx.getSource(), regionName);
        if (target == null) return 0;
        MinecraftServer server = ctx.getSource().getServer();
        String effMode = (mode == null || mode.isBlank()) ? "structures" : mode.trim();
        sendWorking(player, "Recoloring (" + paletteOrBlocks + ", " + effMode + ")…");

        final NucleationBlockGrid grid;
        try {
            grid = captureBox(target.level(), target.box());
        } catch (RuntimeException e) {
            failWithSound(ctx.getSource(), player, "Capture failed: " + e.getMessage());
            return 0;
        }
        byte[] gridBytes = grid.encode();
        CORE_EXECUTOR.execute(() -> {
            try {
                byte[] outBytes = NucleationCoreBridge.nativeRecolorGrid(gridBytes, paletteOrBlocks, effMode);
                NucleationBlockGrid outGrid = NucleationBlockGrid.decode(outBytes);
                Map<String, Object> meta = asMap(NucleationCoreUi.parseJson(outGrid.metaJson()));
                int remapped = getInt(meta, 0, "remappedBlocks");
                int unique = getInt(meta, 0, "uniqueMappings");
                double elapsedMs = getDouble(meta, 0.0, "elapsedMs");
                SchematicLoader.LoadedSchematic schem =
                        SchematicLoader.fromCoreGrid(target.level(), "recolor", outGrid);
                BlockPos origin = new BlockPos(outGrid.originX(), outGrid.originY(), outGrid.originZ());
                server.execute(() -> {
                    playSuccess(player);
                    sendActionBar(player, String.format(
                            Locale.ROOT, "✓ Recolored %,d blks (%d swaps) · %.0fms",
                            remapped, unique, elapsedMs), ChatFormatting.AQUA);
                    okToCaller(ctx.getSource(), String.format(
                            Locale.ROOT, "Recolor preview ready: %,d block%s changed (%d material swaps, %.0fms). Confirm to apply in-place.",
                            remapped, remapped == 1 ? "" : "s", unique, elapsedMs));
                    PlacementGhostManager.startGhostAt(
                            player, schem, "recolor_" + sanitizeLabel(target.label()), origin, false, false);
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(ctx.getSource(), player, "Recolor failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    private static int blockInfoCommand(CommandContext<CommandSourceStack> ctx, String rawBlockId) {
        if (!ensureCoreAvailable(ctx.getSource())) return 0;
        ServerPlayer player = ctx.getSource().getPlayer();
        String blockId = rawBlockId;
        if (blockId == null || blockId.isBlank()) {
            if (player == null) {
                NucleationUi.fail(ctx.getSource(), "Console must specify a block ID: /nuc blockinfo <blockId>");
                return 0;
            }
            Vec3 eye = player.getEyePosition();
            Vec3 end = eye.add(player.getLookAngle().scale(12.0));
            BlockHitResult hit = player.level().clip(new ClipContext(
                    eye, end, ClipContext.Block.OUTLINE, ClipContext.Fluid.NONE, player));
            if (hit.getType() != HitResult.Type.BLOCK) {
                NucleationUi.fail(ctx.getSource(), "Look at a block or pass /nuc blockinfo <blockId>.");
                return 0;
            }
            blockId = BuiltInRegistries.BLOCK.getKey(player.level().getBlockState(hit.getBlockPos()).getBlock()).toString();
        }
        final String query = blockId.trim();
        return runBlockInfo(ctx.getSource(), player, query);
    }

    static void inspectBlockAt(ServerPlayer player, ServerLevel level, BlockPos pos) {
        if (player == null || !ensureCoreAvailable(player.createCommandSourceStack())) return;
        String blockId = BuiltInRegistries.BLOCK.getKey(level.getBlockState(pos).getBlock()).toString();
        runBlockInfo(player.createCommandSourceStack(), player, blockId);
    }

    private static int runBlockInfo(CommandSourceStack src, ServerPlayer player, String query) {
        MinecraftServer server = src.getServer();
        CORE_EXECUTOR.execute(() -> {
            try {
                String json = NucleationCoreBridge.nativeBlockInfo(query);
                Map<String, Object> m = asMap(NucleationCoreUi.parseJson(json));
                server.execute(() -> {
                    String id = getString(m, query, "id");
                    String hex = getString(m, null, "hex");
                    String kind = getString(m, "—", "kind");
                    boolean transparent = getBool(m, false, "transparent");
                    boolean conductor = getBool(m, false, "redstone_conductor");
                    boolean support = getBool(m, false, "requires_support");
                    boolean fullCube = getBool(m, false, "is_full_cube");
                    int light = getInt(m, 0, "emit_light");

                    MutableComponent head = NucleationUi.brand();
                    if (hex != null && hex.startsWith("#") && hex.length() == 7) {
                        int rgb = Integer.parseInt(hex.substring(1), 16);
                        head.append(Component.literal("██ ").withStyle(s -> s.withColor(TextColor.fromRgb(rgb))));
                    }
                    head.append(Component.literal(id).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD));
                    if (hex != null) {
                        head.append(Component.literal("  " + hex).withStyle(ChatFormatting.GRAY));
                    }
                    sendToCaller(src, head);
                    sendToCaller(src, Component.literal(String.format(
                            Locale.ROOT, "  kind=%s · cube=%s · transparent=%s · conductor=%s · support=%s · light=%d",
                            kind, fullCube, transparent, conductor, support, light))
                            .withStyle(ChatFormatting.GRAY));
                    if (m.get("properties") instanceof Map<?, ?> props && !props.isEmpty()) {
                        sendToCaller(src, Component.literal("  props: " + String.join(", ",
                                props.keySet().stream().map(String::valueOf).toList()))
                                .withStyle(ChatFormatting.DARK_GRAY));
                    }
                    playSuccess(player);
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(src, player, "Block info failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    // -------------------------------------------------------------------------
    // Pillar 5: Auto-Stack, Diff & Inspect
    // -------------------------------------------------------------------------

    private static int autoStackDetectCommand(CommandContext<CommandSourceStack> ctx, String regionName) {
        ServerPlayer player = requirePlayer(ctx.getSource());
        if (player == null || !ensureCoreAvailable(ctx.getSource())) return 0;
        CaptureTarget target = resolveCaptureTarget(ctx.getSource(), regionName);
        if (target == null) return 0;
        return runAutoStackDetect(ctx.getSource(), player, target);
    }

    static void triggerAutoStackFromWand(ServerPlayer player, BoundingBox quickBox) {
        CommandSourceStack src = player.createCommandSourceStack();
        if (!ensureCoreAvailable(src)) return;
        CaptureTarget target = quickBox != null
                ? new CaptureTarget(player.level(), quickBox, "wand-selection")
                : resolveCaptureTarget(src, null);
        if (target == null) return;
        runAutoStackDetect(src, player, target);
    }

    private static int runAutoStackDetect(CommandSourceStack src, ServerPlayer player, CaptureTarget target) {
        MinecraftServer server = src.getServer();
        sendWorking(player, "Scanning " + target.label() + " for repeating cells…");

        final NucleationBlockGrid grid;
        try {
            grid = captureBox(target.level(), target.box());
        } catch (RuntimeException e) {
            failWithSound(src, player, "Capture failed: " + e.getMessage());
            return 0;
        }
        BlockPos origin = new BlockPos(target.box().minX(), target.box().minY(), target.box().minZ());
        byte[] gridBytes = grid.encode();

        CORE_EXECUTOR.execute(() -> {
            try {
                String json = NucleationCoreBridge.nativeDetectAutoStack(gridBytes);
                NucleationCoreUi.AutoStackSummary summary = NucleationCoreUi.parseAutoStack(json);
                AUTOSTACK_CACHE.put(player.getUUID(), new CachedAutoStack(grid, origin, target.label(), summary));
                server.execute(() -> {
                    if (!summary.ok()) {
                        failWithSound(src, player, summary.error());
                        return;
                    }
                    playSuccess(player);
                    sendActionBar(player, summary.actionBar(),
                            summary.candidates().isEmpty() ? ChatFormatting.YELLOW : ChatFormatting.AQUA);
                    if (summary.candidates().isEmpty()) {
                        okToCaller(src, "Auto-Stack found no repeating lattice structures in " + target.label() + ".");
                        return;
                    }
                    sendToCaller(src, NucleationUi.brand()
                            .append(Component.literal("Auto-Stack ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                            .append(Component.literal(summary.candidates().size() + " match"
                                    + (summary.candidates().size() == 1 ? "" : "es")
                                    + " in " + target.label()
                                    + (summary.elapsedMs() > 0 ? " (" + summary.elapsedMs() + "ms)" : ""))
                                    .withStyle(ChatFormatting.GRAY)));

                    for (NucleationCoreUi.AutoStackCandidate c : summary.candidates()) {
                        String cur = (c.currentUnits() != null && c.currentUnits().length > 0)
                                ? NucleationPresets.formatUnits(c.currentUnits()) + "u"
                                : "?";
                        sendToCaller(src, Component.literal("  #" + c.index() + " ")
                                .withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                                .append(Component.literal("[" + c.mode().toUpperCase(Locale.ROOT) + "] ")
                                        .withStyle(ChatFormatting.GOLD))
                                .append(Component.literal(c.label()).withStyle(ChatFormatting.WHITE))
                                .append(Component.literal(" · cur=" + cur + " · vec=" + c.vectorsDisplay())
                                        .withStyle(ChatFormatting.DARK_GRAY)));

                        MutableComponent pills = Component.literal("     resize → ").withStyle(ChatFormatting.DARK_GRAY);
                        List<String> targets = new ArrayList<>(c.suggestedTargets());
                        if (targets.isEmpty()) {
                            targets = "2d".equalsIgnoreCase(c.mode())
                                    ? List.of("4x4", "8x4", "8x8")
                                    : List.of("4", "8", "16", "32");
                        }
                        for (int i = 0; i < Math.min(targets.size(), 6); i++) {
                            if (i > 0) pills.append(NucleationUi.sp());
                            String t = targets.get(i);
                            pills.append(NucleationUi.primaryPill(
                                    "×" + t,
                                    "/nuc autostack resize " + c.index() + " " + t,
                                    "Preview " + c.label() + " resized to " + t + " units",
                                    ChatFormatting.GREEN));
                        }
                        sendToCaller(src, pills);
                    }
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(src, player, "Auto-Stack failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    private static int autoStackResizeCommand(
            CommandContext<CommandSourceStack> ctx,
            String indexArg,
            String unitsArg
    ) {
        ServerPlayer player = requirePlayer(ctx.getSource());
        if (player == null || !ensureCoreAvailable(ctx.getSource())) return 0;

        int index = 0;
        if (indexArg != null && !indexArg.isBlank()) {
            Integer parsed = tryParseInt(indexArg);
            if (parsed == null || parsed < 0) {
                NucleationUi.fail(ctx.getSource(), "Invalid candidate index '" + indexArg + "'.");
                return 0;
            }
            index = parsed;
        }
        final int[] units;
        try {
            units = NucleationPresets.parseStackUnits(unitsArg);
        } catch (IllegalArgumentException e) {
            NucleationUi.fail(ctx.getSource(), e.getMessage());
            return 0;
        }

        CachedAutoStack cached = AUTOSTACK_CACHE.get(player.getUUID());
        final NucleationBlockGrid grid;
        final String structureJson;
        final String baseLabel;
        if (cached != null) {
            grid = cached.grid();
            baseLabel = cached.label();
            List<NucleationCoreUi.AutoStackCandidate> list = cached.summary().candidates();
            structureJson = (index < list.size()) ? list.get(index).rawJson() : "";
        } else {
            CaptureTarget target = resolveCaptureTarget(ctx.getSource(), null);
            if (target == null) return 0;
            try {
                grid = captureBox(target.level(), target.box());
            } catch (RuntimeException e) {
                failWithSound(ctx.getSource(), player, "Capture failed: " + e.getMessage());
                return 0;
            }
            baseLabel = target.label();
            structureJson = "";
        }

        String unitsLabel = NucleationPresets.formatUnits(units);
        MinecraftServer server = ctx.getSource().getServer();
        sendWorking(player, "Auto-Stack resizing to " + unitsLabel + "u…");
        byte[] gridBytes = grid.encode();

        CORE_EXECUTOR.execute(() -> {
            try {
                byte[] outBytes = NucleationCoreBridge.nativeResizeAutoStack(gridBytes, structureJson, units);
                NucleationBlockGrid outGrid = NucleationBlockGrid.decode(outBytes);
                Map<String, Object> meta = asMap(NucleationCoreUi.parseJson(outGrid.metaJson()));
                int oldBlocks = getInt(meta, grid.blockCount(), "oldBlocks");
                int newBlocks = getInt(meta, outGrid.blockCount(), "newBlocks");
                double elapsedMs = getDouble(meta, 0.0, "elapsedMs");
                String ghostName = "stack_" + sanitizeLabel(baseLabel) + "_" + unitsLabel;
                SchematicLoader.LoadedSchematic schem =
                        SchematicLoader.fromCoreGrid(player.level(), ghostName, outGrid);
                BlockPos pinnedOrigin = new BlockPos(outGrid.originX(), outGrid.originY(), outGrid.originZ());

                server.execute(() -> {
                    playSuccess(player);
                    String bar = String.format(
                            Locale.ROOT, "✓ Auto-Stack %su · %,d→%,d blks · %.0fms",
                            unitsLabel, oldBlocks, newBlocks, elapsedMs);
                    sendActionBar(player, bar, ChatFormatting.GREEN);
                    PlacementGhostManager.startGhostAt(player, schem, ghostName, pinnedOrigin, false, false);
                    sendToCaller(ctx.getSource(), Component.literal("  ")
                            .append(NucleationUi.primaryPill("✓ Confirm", "/nuc confirm",
                                    "Apply resized structure in-place (with /nuc undo)", ChatFormatting.GREEN))
                            .append(NucleationUi.sp())
                            .append(NucleationUi.pill("✕ Cancel", "/nuc cancel",
                                    "Dismiss preview", ChatFormatting.RED)));
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(ctx.getSource(), player, "Auto-Stack resize failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    private static int diffCommand(
            CommandContext<CommandSourceStack> ctx,
            String targetA,
            String targetB,
            String preset
    ) {
        ServerPlayer player = requirePlayer(ctx.getSource());
        if (player == null || !ensureCoreAvailable(ctx.getSource())) return 0;
        MinecraftServer server = ctx.getSource().getServer();
        String effPreset = (preset == null || preset.isBlank()) ? "canonical" : preset.trim().toLowerCase(Locale.ROOT);

        final NucleationBlockGrid gridA;
        final NucleationBlockGrid gridB;
        final String labelA;
        final String labelB;
        try {
            if (targetB == null || targetB.isBlank()) {
                // Single-arg: compare WE selection/current region against targetA
                CaptureTarget sel = resolveCaptureTarget(ctx.getSource(), null);
                if (sel == null) return 0;
                gridA = captureBox(sel.level(), sel.box());
                labelA = sel.label();
                gridB = loadGridSource(player.level(), targetA);
                labelB = targetA;
            } else {
                gridA = loadGridSource(player.level(), targetA);
                labelA = targetA;
                gridB = loadGridSource(player.level(), targetB);
                labelB = targetB;
            }
        } catch (Exception e) {
            failWithSound(ctx.getSource(), player, "Diff load failed: " + errMsg(e));
            return 0;
        }
        sendWorking(player, "Diffing " + labelA + " vs " + labelB + "…");
        byte[] aBytes = gridA.encode();
        byte[] bBytes = gridB.encode();

        CORE_EXECUTOR.execute(() -> {
            try {
                byte[] diffBytes = NucleationCoreBridge.nativeDiffGrids(aBytes, bBytes, effPreset, false);
                NucleationBlockGrid diffGrid = NucleationBlockGrid.decode(diffBytes);
                Map<String, Object> meta = asMap(NucleationCoreUi.parseJson(diffGrid.metaJson()));
                long added = getLong(meta, 0L, "added");
                long removed = getLong(meta, 0L, "removed");
                long changed = getLong(meta, 0L, "changed");
                long swapped = getLong(meta, 0L, "swapped");
                long total = added + removed + changed + swapped;
                double elapsedMs = getDouble(meta, 0.0, "elapsedMs");

                SchematicLoader.LoadedSchematic schem = diffGrid.blockCount() > 0
                        ? SchematicLoader.fromCoreGrid(player.level(), "diff_overlay", diffGrid)
                        : null;
                BlockPos origin = new BlockPos(diffGrid.originX(), diffGrid.originY(), diffGrid.originZ());

                server.execute(() -> {
                    playSuccess(player);
                    if (total == 0L) {
                        sendActionBar(player, "✓ Diff: identical · " + Math.round(elapsedMs) + "ms", ChatFormatting.GREEN);
                        okToCaller(ctx.getSource(), String.format(
                                Locale.ROOT, "Diff (%s): %s and %s are identical (%.0fms).",
                                effPreset, labelA, labelB, elapsedMs));
                        return;
                    }
                    sendActionBar(player, String.format(
                            Locale.ROOT, "Diff: %d Δ (+%d -%d ~%d) · %.0fms",
                            total, added, removed, changed, elapsedMs), ChatFormatting.GOLD);
                    sendToCaller(ctx.getSource(), NucleationUi.brand()
                            .append(Component.literal("Diff (" + effPreset + ") ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                            .append(Component.literal("+" + added + " ").withStyle(ChatFormatting.GREEN))
                            .append(Component.literal("-" + removed + " ").withStyle(ChatFormatting.RED))
                            .append(Component.literal("~" + changed + " ").withStyle(ChatFormatting.GOLD))
                            .append(swapped > 0
                                    ? Component.literal("⇄" + swapped + " ").withStyle(ChatFormatting.AQUA)
                                    : Component.empty())
                            .append(Component.literal(String.format(Locale.ROOT, "(%.0fms)", elapsedMs))
                                    .withStyle(ChatFormatting.DARK_GRAY)));

                    if (meta.get("sampleChanges") instanceof List<?> samples) {
                        int limit = Math.min(samples.size(), 10);
                        for (int i = 0; i < limit; i++) {
                            Map<String, Object> sm = asMap(samples.get(i));
                            String kind = getString(sm, "changed", "kind");
                            String posStr = formatPosField(sm);
                            String from = NucleationCoreUi.shortBlock(getString(sm, "air", "from"));
                            String to = NucleationCoreUi.shortBlock(getString(sm, "air", "to"));
                            ChatFormatting kc = switch (kind) {
                                case "added" -> ChatFormatting.GREEN;
                                case "removed" -> ChatFormatting.RED;
                                default -> ChatFormatting.GOLD;
                            };
                            sendToCaller(ctx.getSource(), Component.literal("  [" + kind + "] ")
                                    .withStyle(kc)
                                    .append(Component.literal(posStr + " ").withStyle(ChatFormatting.GRAY))
                                    .append(Component.literal(from + " → " + to).withStyle(ChatFormatting.WHITE)));
                        }
                    }
                    if (schem != null) {
                        PlacementGhostManager.startGhostAt(player, schem, "diff_overlay", origin, true, false);
                    }
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(ctx.getSource(), player, "Diff failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    private static int inspectCommand(CommandContext<CommandSourceStack> ctx, String regionName) {
        if (!ensureCoreAvailable(ctx.getSource())) return 0;
        CaptureTarget target = resolveCaptureTarget(ctx.getSource(), regionName);
        if (target == null) return 0;
        return runInspect(ctx.getSource(), ctx.getSource().getPlayer(), target);
    }

    static void inspectAndDrcForWand(ServerPlayer player) {
        CommandSourceStack src = player.createCommandSourceStack();
        if (!ensureCoreAvailable(src)) return;
        CaptureTarget target = resolveCaptureTarget(src, null);
        if (target == null) return;
        runInspect(src, player, target);
        runDrc(src, player, target);
    }

    private static int runInspect(CommandSourceStack src, ServerPlayer player, CaptureTarget target) {
        MinecraftServer server = src.getServer();
        sendWorking(player, "Inspecting " + target.label() + "…");

        final NucleationBlockGrid grid;
        try {
            grid = captureBox(target.level(), target.box());
        } catch (RuntimeException e) {
            failWithSound(src, player, "Capture failed: " + e.getMessage());
            return 0;
        }
        byte[] gridBytes = grid.encode();
        CORE_EXECUTOR.execute(() -> {
            try {
                String json = NucleationCoreBridge.nativeInspectGrid(gridBytes);
                Map<String, Object> m = asMap(NucleationCoreUi.parseJson(json));
                server.execute(() -> {
                    playSuccess(player);
                    String fp = getString(m, "—", "fingerprint");
                    String fpShort = fp.length() > 16 ? fp.substring(0, 16) + "…" : fp;
                    int blocks = getInt(m, grid.blockCount(), "blocks");
                    int palCount = getInt(m, grid.paletteSize(), "paletteCount");
                    int components = getInt(m, 0, "connectedComponents");
                    double elapsedMs = getDouble(m, 0.0, "elapsedMs");

                    sendActionBar(player, String.format(
                            Locale.ROOT, "Inspect %dx%dx%d · %,d blks · %d types · %d comp",
                            grid.sizeX(), grid.sizeY(), grid.sizeZ(), blocks, palCount, components),
                            ChatFormatting.AQUA);
                    sendToCaller(src, NucleationUi.brand()
                            .append(Component.literal("Inspect '" + target.label() + "' ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                            .append(Component.literal(String.format(
                                    Locale.ROOT, "%dx%dx%d · %,d non-air blks · %d types · %d comp · %.0fms",
                                    grid.sizeX(), grid.sizeY(), grid.sizeZ(), blocks, palCount, components, elapsedMs))
                                    .withStyle(ChatFormatting.GRAY)));
                    sendToCaller(src, Component.literal("  fp=" + fpShort)
                            .withStyle(ChatFormatting.DARK_GRAY));

                    if (m.get("redstone") instanceof Map<?, ?> rs) {
                        sendToCaller(src, Component.literal(String.format(
                                Locale.ROOT, "  redstone: %d wire · %d rep · %d cmp · %d torch · %d piston · %d obs · %d lamp",
                                getInt(rs, 0, "wires"),
                                getInt(rs, 0, "repeaters"),
                                getInt(rs, 0, "comparators"),
                                getInt(rs, 0, "torches"),
                                getInt(rs, 0, "pistons"),
                                getInt(rs, 0, "observers"),
                                getInt(rs, 0, "lamps")))
                                .withStyle(ChatFormatting.GOLD));
                    }
                    if (m.get("topBlocks") instanceof List<?> top && !top.isEmpty()) {
                        List<String> parts = new ArrayList<>();
                        for (int i = 0; i < Math.min(top.size(), 8); i++) {
                            Map<String, Object> tm = asMap(top.get(i));
                            parts.add(NucleationCoreUi.shortBlock(getString(tm, "?", "id")) + "(" + getInt(tm, 0, "count") + ")");
                        }
                        sendToCaller(src, Component.literal("  top: " + String.join(", ", parts))
                                .withStyle(ChatFormatting.GRAY));
                    }
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(src, player, "Inspect failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    // -------------------------------------------------------------------------
    // Pillar 6: Auto-Bus Router & DRC
    // -------------------------------------------------------------------------

    private static int routePinCommand(CommandContext<CommandSourceStack> ctx, boolean isSource, BlockPos pos) {
        ServerPlayer player = requirePlayer(ctx.getSource());
        if (player == null) return 0;
        return AutoBusWandManager.addPinAt(ctx.getSource(), player, isSource, pos) ? 1 : 0;
    }

    static int triggerRouteFromWand(ServerPlayer player) {
        return runRoute(player.createCommandSourceStack(), player, null, null);
    }

    private static int runRoute(
            CommandSourceStack src,
            ServerPlayer player,
            Integer marginOverride,
            Boolean equalizeOverride
    ) {
        if (player == null || !ensureCoreAvailable(src)) return 0;

        List<BlockPos> srcPins = AutoBusWandManager.getSrcPins(player.getUUID());
        List<BlockPos> dstPins = AutoBusWandManager.getDstPins(player.getUUID());
        if (srcPins.isEmpty() || dstPins.isEmpty()) {
            NucleationUi.fail(src, "Place source (Left) & dest (Right) pins first with /nuc wand bus.");
            return 0;
        }
        if (srcPins.size() != dstPins.size()) {
            NucleationUi.fail(src, String.format(
                    Locale.ROOT, "Pin count mismatch: %d source vs %d dest. Use /nuc bus undo or add matching pins.",
                    srcPins.size(), dstPins.size()));
            return 0;
        }

        NucleationWandState.BusSettings settings = AutoBusWandManager.getSettings(player.getUUID()).copy();
        if (marginOverride != null) {
            settings.margin = Math.max(
                    NucleationWandState.BusSettings.MIN_MARGIN,
                    Math.min(NucleationWandState.BusSettings.MAX_MARGIN, marginOverride));
        }
        if (equalizeOverride != null) {
            settings.equalize = equalizeOverride;
        }
        List<BlockPos> waypoints = AutoBusWandManager.getWaypoints(player.getUUID());
        List<int[]> wpArrays = AutoBusWandManager.getWaypointArrays(player.getUUID());

        int bits = srcPins.size();
        int[] srcArr = flattenPins(srcPins);
        int[] dstArr = flattenPins(dstPins);
        BoundingBox obsBox = expandPinsBox(srcPins, dstPins, waypoints, settings.margin);
        ServerLevel level = player.level();
        MinecraftServer server = src.getServer();
        sendWorking(player, "Auto-Bus routing " + bits + " bit" + (bits == 1 ? "" : "s")
                + (waypoints.isEmpty() ? "" : " via " + waypoints.size() + " WP") + "…");

        final NucleationBlockGrid obstacles;
        try {
            obstacles = captureBox(level, obsBox);
        } catch (RuntimeException e) {
            failWithSound(src, player, "Obstacle capture failed: " + e.getMessage());
            return 0;
        }
        byte[] obsBytes = obstacles.encode();
        String optsJson = settings.toRouteOptsJson("bus", wpArrays);

        CORE_EXECUTOR.execute(() -> {
            try {
                byte[] deltaBytes = (bits == 1)
                        ? NucleationCoreBridge.nativeRouteNet(
                                obsBytes,
                                Arrays.copyOfRange(srcArr, 0, 3),
                                Arrays.copyOfRange(dstArr, 0, 3),
                                "net",
                                optsJson)
                        : NucleationCoreBridge.nativeRouteBus(obsBytes, srcArr, dstArr, optsJson);

                NucleationBlockGrid deltaGrid = NucleationBlockGrid.decode(deltaBytes);
                NucleationCoreUi.AutoBusReport report = parseAutoBusReportAccurate(deltaGrid.metaJson(), bits);
                List<NucleationCoreUi.FailedPin> failedPins = NucleationCoreUi.parseFailedPins(deltaGrid.metaJson());
                Map<String, Object> rawMeta = asMap(NucleationCoreUi.parseJson(deltaGrid.metaJson()));
                boolean twisted = getBool(rawMeta, false, "twisted");
                boolean untwisted = getBool(rawMeta, false, "untwisted");
                SchematicLoader.LoadedSchematic schem = deltaGrid.blockCount() > 0
                        ? SchematicLoader.fromCoreGrid(level, "autobus", deltaGrid)
                        : null;
                BlockPos pinnedOrigin = new BlockPos(deltaGrid.originX(), deltaGrid.originY(), deltaGrid.originZ());

                server.execute(() -> {
                    if (!failedPins.isEmpty()) {
                        AutoBusWandManager.setFailedPins(player, level, failedPins);
                    } else {
                        AutoBusWandManager.clearFailedPins(player);
                    }
                    if (report.failedBits() == bits || schem == null) {
                        playError(player);
                        sendActionBar(player, report.actionBar(), ChatFormatting.RED);
                        for (String line : report.chatLines()) {
                            sendToCaller(src, Component.literal("  " + line).withStyle(ChatFormatting.RED));
                        }
                        for (NucleationCoreUi.FailedPin fp : failedPins) {
                            sendToCaller(src, Component.literal("  " + fp.shortBadgeText() + " ")
                                    .withStyle(ChatFormatting.RED)
                                    .append(NucleationUi.pill("TP", "/tp @s " + fp.x() + " " + (fp.y() + 1) + " " + fp.z(),
                                            "Teleport to failed pin (" + fp.x() + "," + fp.y() + "," + fp.z() + ")", ChatFormatting.YELLOW)));
                        }
                        sendToCaller(src, Component.literal("  ")
                                .append(NucleationUi.pill("⇄ Swap D", "/nuc bus swap", "Try untwisting pin order", ChatFormatting.YELLOW))
                                .append(NucleationUi.sp())
                                .append(NucleationUi.pill("⚙ Config", "/nuc bus config", "Tune margin, carrier block, or waypoints", ChatFormatting.GOLD))
                                .append(NucleationUi.sp())
                                .append(NucleationUi.pill("Clear Pins", "/nuc bus clear", "Clear all pins", ChatFormatting.RED)));
                        return;
                    }
                    playSuccess(player);
                    sendActionBar(player, report.actionBar(),
                            report.failedBits() > 0 || report.drcCount() > 0 ? ChatFormatting.GOLD : ChatFormatting.GREEN);
                    for (String line : report.chatLines()) {
                        sendToCaller(src, NucleationUi.brand()
                                .append(Component.literal(line).withStyle(ChatFormatting.GRAY)));
                    }
                    if (twisted && !untwisted) {
                        sendToCaller(src, Component.literal("  ⚠ Bus pins appear crossed — ")
                                .withStyle(ChatFormatting.YELLOW)
                                .append(NucleationUi.pill("⇄ Swap D", "/nuc bus swap", "Reverse destination order to untwist", ChatFormatting.GOLD))
                                .append(NucleationUi.sp())
                                .append(NucleationUi.pill("Anti-Twist ON", "/nuc bus set antitwist on", "Auto-align crossed bus lanes", ChatFormatting.AQUA)));
                    } else if (untwisted) {
                        sendToCaller(src, Component.literal("  ✓ Auto-untwisted crossed destination pins for flat routing.")
                                .withStyle(ChatFormatting.AQUA));
                    }
                    PlacementGhostManager.startGhostAt(player, schem, "autobus_" + bits + "b", pinnedOrigin, true, false);
                    sendToCaller(src, Component.literal("  ")
                            .append(NucleationUi.primaryPill("✓ Confirm", "/nuc confirm",
                                    "Place routed bus (keeps existing blocks & supports /nuc undo)", ChatFormatting.GREEN))
                            .append(NucleationUi.sp())
                            .append(NucleationUi.pill("✕ Cancel", "/nuc cancel",
                                    "Dismiss preview", ChatFormatting.RED))
                            .append(NucleationUi.sp())
                            .append(NucleationUi.pill("↩ Undo", "/nuc undo",
                                    "Revert last committed paste cleanly", ChatFormatting.YELLOW))
                            .append(NucleationUi.sp())
                            .append(NucleationUi.pill("⚙ Config", "/nuc bus config",
                                    "Auto-Bus settings & waypoints", ChatFormatting.GOLD))
                            .append(NucleationUi.sp())
                            .append(NucleationUi.pill("Clear Pins", "/nuc bus clear",
                                    "Remove floating S/W/D pin markers", ChatFormatting.GRAY)));
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(src, player, "Auto-Bus failed: " + formatRouteError(errMsg(t))));
            }
        });
        return 1;
    }

    private static int drcCommand(CommandContext<CommandSourceStack> ctx, String regionName) {
        if (!ensureCoreAvailable(ctx.getSource())) return 0;
        CaptureTarget target = resolveCaptureTarget(ctx.getSource(), regionName);
        if (target == null) return 0;
        return runDrc(ctx.getSource(), ctx.getSource().getPlayer(), target);
    }

    private static int runDrc(CommandSourceStack src, ServerPlayer player, CaptureTarget target) {
        MinecraftServer server = src.getServer();
        sendWorking(player, "Running redstone DRC on " + target.label() + "…");

        final NucleationBlockGrid grid;
        try {
            grid = captureBox(target.level(), target.box());
        } catch (RuntimeException e) {
            failWithSound(src, player, "Capture failed: " + e.getMessage());
            return 0;
        }
        byte[] gridBytes = grid.encode();
        CORE_EXECUTOR.execute(() -> {
            try {
                String json = NucleationCoreBridge.nativeRunDrc(gridBytes);
                NucleationCoreUi.DrcReport report = NucleationCoreUi.parseDrc(json);
                server.execute(() -> {
                    if (!report.ok()) {
                        failWithSound(src, player, report.error());
                        return;
                    }
                    if (report.clean()) {
                        playSuccess(player);
                        sendActionBar(player, report.actionBar(), ChatFormatting.GREEN);
                        okToCaller(src, "DRC clean on '" + target.label() + "' — 0 violations ("
                                + report.elapsedMs() + "ms).");
                        return;
                    }
                    playError(player);
                    sendActionBar(player, report.actionBar(), ChatFormatting.GOLD);
                    sendToCaller(src, NucleationUi.brand()
                            .append(Component.literal("DRC '" + target.label() + "' ").withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                            .append(Component.literal(report.count() + " violation" + (report.count() == 1 ? "" : "s")
                                    + (report.elapsedMs() > 0 ? " (" + report.elapsedMs() + "ms)" : ""))
                                    .withStyle(ChatFormatting.GOLD)));

                    int limit = Math.min(report.issues().size(), 15);
                    for (int i = 0; i < limit; i++) {
                        NucleationCoreUi.DrcIssue iss = report.issues().get(i);
                        sendToCaller(src, Component.literal("  ")
                                .append(NucleationUi.pill("TP", iss.tpCommand(),
                                        "Teleport to (" + iss.x() + ", " + iss.y() + ", " + iss.z() + ")", ChatFormatting.AQUA))
                                .append(Component.literal(" [" + iss.kind() + "] ").withStyle(ChatFormatting.RED))
                                .append(Component.literal("(" + iss.x() + "," + iss.y() + "," + iss.z() + ") ").withStyle(ChatFormatting.DARK_GRAY))
                                .append(Component.literal(iss.detail()).withStyle(ChatFormatting.GRAY)));
                    }
                    if (report.issues().size() > limit) {
                        sendToCaller(src, Component.literal(
                                "  … and " + (report.issues().size() - limit) + " more.")
                                .withStyle(ChatFormatting.DARK_GRAY));
                    }
                });
            } catch (Throwable t) {
                server.execute(() -> failWithSound(src, player, "DRC failed: " + errMsg(t)));
            }
        });
        return 1;
    }

    // -------------------------------------------------------------------------
    // Fast World Capture (chunk-cached, palette-deduplicated, air-skipping)
    // -------------------------------------------------------------------------

    static NucleationBlockGrid captureBox(ServerLevel level, BoundingBox box) {
        int minX = box.minX();
        int minY = box.minY();
        int minZ = box.minZ();
        int sx = box.getXSpan();
        int sy = box.getYSpan();
        int sz = box.getZSpan();
        long volume = (long) sx * (long) sy * (long) sz;
        if (volume <= 0) {
            throw new IllegalArgumentException("Selection volume is empty");
        }
        if (volume > MAX_CAPTURE_VOLUME) {
            throw new IllegalArgumentException(String.format(
                    Locale.ROOT, "Selection volume (%,d blocks) exceeds cap (%,d blocks)",
                    volume, MAX_CAPTURE_VOLUME));
        }

        IdentityHashMap<BlockState, Integer> palMap = new IdentityHashMap<>(64);
        List<String> palette = new ArrayList<>(64);
        int initialInts = (int) Math.min(Math.max(volume / 16L, 256L), 65_536L) * 4;
        int[] blocks = new int[initialInts];
        int outPos = 0;

        int maxX = box.maxX();
        int maxY = box.maxY();
        int maxZ = box.maxZ();
        int minCx = minX >> 4;
        int maxCx = maxX >> 4;
        int minCz = minZ >> 4;
        int maxCz = maxZ >> 4;
        int worldMinY = level.getMinY();
        int minSectionY = Math.max(worldMinY, minY) >> 4;
        int maxSectionY = Math.min(level.getMaxY(), maxY) >> 4;

        for (int cx = minCx; cx <= maxCx; cx++) {
            int bxStart = Math.max(minX, cx << 4);
            int bxEnd = Math.min(maxX, (cx << 4) + 15);
            for (int cz = minCz; cz <= maxCz; cz++) {
                int bzStart = Math.max(minZ, cz << 4);
                int bzEnd = Math.min(maxZ, (cz << 4) + 15);
                LevelChunk chunk = level.getChunk(cx, cz);
                LevelChunkSection[] sections = chunk.getSections();
                for (int syIdx = minSectionY; syIdx <= maxSectionY; syIdx++) {
                    int arrIdx = chunk.getSectionIndexFromSectionY(syIdx);
                    if (arrIdx < 0 || arrIdx >= sections.length) continue;
                    LevelChunkSection section = sections[arrIdx];
                    if (section == null || section.hasOnlyAir()) continue;
                    int byStart = Math.max(minY, syIdx << 4);
                    int byEnd = Math.min(maxY, (syIdx << 4) + 15);
                    for (int wy = byStart; wy <= byEnd; wy++) {
                        int ly = wy & 15;
                        int ry = wy - minY;
                        for (int wz = bzStart; wz <= bzEnd; wz++) {
                            int lz = wz & 15;
                            int rz = wz - minZ;
                            for (int wx = bxStart; wx <= bxEnd; wx++) {
                                BlockState state = section.getBlockState(wx & 15, ly, lz);
                                if (state.isAir()) {
                                    continue;
                                }
                                if ((outPos >> 2) >= MAX_CAPTURE_NON_AIR) {
                                    throw new IllegalArgumentException(String.format(
                                            Locale.ROOT, "Non-air block count exceeded cap (%,d blocks)",
                                            MAX_CAPTURE_NON_AIR));
                                }
                                Integer idx = palMap.get(state);
                                if (idx == null) {
                                    idx = palette.size();
                                    palMap.put(state, idx);
                                    palette.add(serializeBlockState(state));
                                }
                                if (outPos + 4 > blocks.length) {
                                    blocks = Arrays.copyOf(blocks, blocks.length * 2);
                                }
                                blocks[outPos++] = wx - minX;
                                blocks[outPos++] = ry;
                                blocks[outPos++] = rz;
                                blocks[outPos++] = idx;
                            }
                        }
                    }
                }
            }
        }

        if (outPos != blocks.length) {
            blocks = Arrays.copyOf(blocks, outPos);
        }
        return NucleationBlockGrid.fromBlocks(
                minX, minY, minZ, sx, sy, sz,
                palette.toArray(new String[0]),
                blocks,
                "{}"
        );
    }

    private static String serializeBlockState(BlockState state) {
        String id = BuiltInRegistries.BLOCK.getKey(state.getBlock()).toString();
        if (state.getProperties().isEmpty()) {
            return id;
        }
        TreeMap<String, String> sorted = new TreeMap<>();
        for (Property<?> prop : state.getProperties()) {
            sorted.put(prop.getName(), formatPropertyValue(state, prop));
        }
        StringBuilder sb = new StringBuilder(id).append('[');
        boolean first = true;
        for (Map.Entry<String, String> e : sorted.entrySet()) {
            if (!first) sb.append(',');
            first = false;
            sb.append(e.getKey()).append('=').append(e.getValue());
        }
        return sb.append(']').toString();
    }

    private static <T extends Comparable<T>> String formatPropertyValue(BlockState state, Property<T> prop) {
        return prop.getName(state.getValue(prop));
    }

    private static NucleationBlockGrid loadGridSource(ServerLevel level, String spec) throws IOException {
        RegionEngine region = NucleationRegionManager.get(spec);
        if (region != null) {
            ServerLevel rl = level.getServer().getLevel(region.getDimension());
            return captureBox(rl != null ? rl : level, region.getBox());
        }
        Path file = SchematicLoader.resolveFile(spec);
        if (file == null) {
            throw new IOException("No bound region or schematic file found for '" + spec + "'");
        }
        if (NucleationCoreBridge.isAvailable()) {
            byte[] gridBytes = NucleationCoreBridge.nativeLoadSchematic(file.toAbsolutePath().toString());
            return NucleationBlockGrid.decode(gridBytes);
        }
        throw new IOException("Native core library unavailable to load '" + spec + "'");
    }

    // -------------------------------------------------------------------------
    // Helpers
    // -------------------------------------------------------------------------

    static Path schematicsDir() {
        return FabricLoader.getInstance().getGameDir().resolve("schematics");
    }

    private static List<String> listAvailableMeshes() {
        Set<String> names = new TreeSet<>(String.CASE_INSENSITIVE_ORDER);
        for (Path dir : meshDirectories()) {
            if (!Files.isDirectory(dir)) continue;
            try (Stream<Path> stream = Files.list(dir)) {
                stream.filter(Files::isRegularFile).forEach(p -> {
                    String fn = p.getFileName().toString();
                    String lower = fn.toLowerCase(Locale.ROOT);
                    for (String ext : MESH_EXTS) {
                        if (lower.endsWith(ext)) {
                            names.add(fn);
                            break;
                        }
                    }
                });
            } catch (IOException ignored) {}
        }
        return new ArrayList<>(names);
    }

    private static List<Path> meshDirectories() {
        Path cfg = FabricLoader.getInstance().getConfigDir();
        Path game = FabricLoader.getInstance().getGameDir();
        return List.of(
                game.resolve("meshes"),
                game.resolve("schematics"),
                cfg.resolve("nucleation").resolve("meshes"),
                cfg.resolve("nucleation").resolve("structures"),
                cfg.resolve("worldedit").resolve("schematics")
        );
    }

    private static Path resolveMeshFile(String query) {
        if (query == null || query.isBlank() || query.contains("..")) {
            return null;
        }
        String clean = query.trim();
        for (Path dir : meshDirectories()) {
            if (!Files.isDirectory(dir)) continue;
            Path exact = dir.resolve(clean);
            if (Files.isRegularFile(exact)) return exact;
            for (String ext : MESH_EXTS) {
                Path withExt = dir.resolve(clean + ext);
                if (Files.isRegularFile(withExt)) return withExt;
            }
        }
        return null;
    }

    private static CaptureTarget resolveCaptureTarget(CommandSourceStack src, String regionName) {
        if (regionName != null && !regionName.isBlank()) {
            RegionEngine r = NucleationRegionManager.get(regionName);
            if (r == null) {
                NucleationUi.fail(src, "Region not found: '" + regionName + "'.");
                return null;
            }
            ServerLevel rl = src.getServer().getLevel(r.getDimension());
            if (rl == null) {
                NucleationUi.fail(src, "Dimension not loaded for region '" + regionName + "'.");
                return null;
            }
            return new CaptureTarget(rl, r.getBox(), r.getName());
        }
        ServerPlayer player = src.getPlayer();
        if (player == null) {
            NucleationUi.fail(src, "Console must specify a bound <region> name.");
            return null;
        }
        BoundingBox we = WorldEditSelectionHelper.getSelection(player);
        if (we != null) {
            return new CaptureTarget(player.level(), we, "selection");
        }
        RegionEngine current = NucleationRegionManager.findForPlayer(player);
        if (current != null) {
            ServerLevel rl = src.getServer().getLevel(current.getDimension());
            return new CaptureTarget(rl != null ? rl : player.level(), current.getBox(), current.getName());
        }
        NucleationUi.fail(src, "Select a region with WorldEdit (//pos1, //pos2) or pass a bound <region> name.");
        return null;
    }

    private static NucleationCoreUi.AutoBusReport parseAutoBusReportAccurate(String metaJson, int expectedBits) {
        if (expectedBits == 1) {
            Map<String, Object> m = asMap(NucleationCoreUi.parseJson(metaJson));
            boolean routed = getBool(m, false, "routed");
            int blocksPlaced = getInt(m, 0, "blocksPlaced");
            int delay = getInt(m, 0, "delayTicks");
            int length = getInt(m, 0, "wireLength");
            long elapsedMs = Math.round(getDouble(m, 0.0, "elapsedMs"));
            String error = formatRouteError(getString(m, null, "error"));
            int drcCount = countDrcViolations(m.get("drcViolations"));
            List<NucleationCoreUi.AutoBusLane> lanes = List.of(
                    new NucleationCoreUi.AutoBusLane(0, routed, delay, length, error));
            return new NucleationCoreUi.AutoBusReport(
                    1, routed ? 1 : 0, routed ? 0 : 1, blocksPlaced,
                    delay, delay, 0, true, drcCount, lanes, elapsedMs, null);
        }
        NucleationCoreUi.AutoBusReport base = NucleationCoreUi.parseAutoBus(metaJson);
        Map<String, Object> m = asMap(NucleationCoreUi.parseJson(metaJson));
        int drcCount = countDrcViolations(m.get("drcViolations"));
        List<NucleationCoreUi.AutoBusLane> friendlyLanes = new ArrayList<>(base.lanes().size());
        for (NucleationCoreUi.AutoBusLane lane : base.lanes()) {
            friendlyLanes.add(new NucleationCoreUi.AutoBusLane(
                    lane.bit(), lane.routed(), lane.delayRt(), lane.length(), formatRouteError(lane.error())));
        }
        return new NucleationCoreUi.AutoBusReport(
                base.bits(), base.routedBits(), base.failedBits(), base.blocksPlaced(),
                base.minDelayRt(), base.maxDelayRt(), base.skewRt(), base.equalized(),
                drcCount, friendlyLanes, base.elapsedMs(), formatRouteError(base.error()));
    }

    static String formatRouteError(String raw) {
        if (raw == null || raw.isBlank()) {
            return raw;
        }
        if (raw.contains("NoPath")) {
            return "No clear redstone path between pins — try widening margin (/nuc route go 16), swapping dest order (/nuc route swap), or clicking the top face of a solid floor block so pins sit in open air.";
        }
        if (raw.contains("Congestion") || raw.contains("congestion:")) {
            return "Routes congested or crossed — try increasing margin (/nuc route go 16) or reversing destination order (/nuc route swap).";
        }
        if (raw.contains("NoSpace") || raw.toLowerCase(Locale.ROOT).contains("out of bounds")) {
            return "Not enough clear routing space around the pins — try increasing margin (/nuc route go 16) or clearing nearby blocks.";
        }
        if (raw.contains("Emit(") || raw.contains("Collision")) {
            return "Route was blocked by an existing solid block — clear obstacles between pins or increase margin (/nuc route go 16).";
        }
        if (raw.startsWith("Bus(") && raw.endsWith(")")) {
            String inner = raw.substring(4, raw.length() - 1).trim();
            return inner.replaceAll("^\"|\"$", "");
        }
        return raw;
    }

    private static int countDrcViolations(Object val) {
        if (val instanceof List<?> list) return list.size();
        if (val instanceof Number n) return n.intValue();
        return 0;
    }

    private static int[] flattenPins(List<BlockPos> pins) {
        int[] out = new int[pins.size() * 3];
        for (int i = 0; i < pins.size(); i++) {
            BlockPos p = pins.get(i);
            out[i * 3] = p.getX();
            out[i * 3 + 1] = p.getY();
            out[i * 3 + 2] = p.getZ();
        }
        return out;
    }

    private static BoundingBox expandPinsBox(List<BlockPos> a, List<BlockPos> b, List<BlockPos> waypoints, int margin) {
        int minX = Integer.MAX_VALUE, minY = Integer.MAX_VALUE, minZ = Integer.MAX_VALUE;
        int maxX = Integer.MIN_VALUE, maxY = Integer.MIN_VALUE, maxZ = Integer.MIN_VALUE;
        for (BlockPos p : a) {
            minX = Math.min(minX, p.getX()); minY = Math.min(minY, p.getY()); minZ = Math.min(minZ, p.getZ());
            maxX = Math.max(maxX, p.getX()); maxY = Math.max(maxY, p.getY()); maxZ = Math.max(maxZ, p.getZ());
        }
        for (BlockPos p : b) {
            minX = Math.min(minX, p.getX()); minY = Math.min(minY, p.getY()); minZ = Math.min(minZ, p.getZ());
            maxX = Math.max(maxX, p.getX()); maxY = Math.max(maxY, p.getY()); maxZ = Math.max(maxZ, p.getZ());
        }
        if (waypoints != null) {
            for (BlockPos p : waypoints) {
                minX = Math.min(minX, p.getX()); minY = Math.min(minY, p.getY()); minZ = Math.min(minZ, p.getZ());
                maxX = Math.max(maxX, p.getX()); maxY = Math.max(maxY, p.getY()); maxZ = Math.max(maxZ, p.getZ());
            }
        }
        return new BoundingBox(
                minX - margin, minY - Math.max(4, margin / 2), minZ - margin,
                maxX + margin, maxY + Math.max(8, margin), maxZ + margin);
    }

    private static boolean ensureCoreAvailable(CommandSourceStack src) {
        if (!NucleationCoreBridge.isAvailable()) {
            NucleationUi.fail(src, "Nucleation Core native library (libmc_tick_jni) is not loaded.");
            return false;
        }
        return true;
    }

    private static ServerPlayer requirePlayer(CommandSourceStack src) {
        ServerPlayer sp = src.getPlayer();
        if (sp == null) {
            NucleationUi.fail(src, "This command must be run by an in-game player.");
        }
        return sp;
    }

    private static void sendWorking(ServerPlayer player, String msg) {
        if (player != null) {
            NucleationHudManager.deferActionBar(player.getUUID(), 40);
            player.sendOverlayMessage(Component.literal("⏳ " + msg).withStyle(ChatFormatting.AQUA));
        }
    }

    private static void sendActionBar(ServerPlayer player, String msg, ChatFormatting color) {
        if (player != null) {
            NucleationHudManager.deferActionBar(player.getUUID(), 60);
            player.sendOverlayMessage(Component.literal(msg).withStyle(color));
        }
    }

    private static void playSuccess(ServerPlayer player) {
        if (player != null) {
            player.level().playSound(null, player.blockPosition(),
                    SoundEvents.EXPERIENCE_ORB_PICKUP, SoundSource.PLAYERS, 0.5f, 1.25f);
        }
    }

    private static void playError(ServerPlayer player) {
        if (player != null) {
            player.level().playSound(null, player.blockPosition(),
                    SoundEvents.VILLAGER_NO, SoundSource.PLAYERS, 0.5f, 1.0f);
        }
    }

    static void sendToCaller(CommandSourceStack src, Component msg) {
        ServerPlayer sp = src.getPlayer();
        if (sp != null) {
            sp.sendSystemMessage(msg);
        } else {
            src.sendSuccess(() -> msg, false);
        }
    }

    private static void okToCaller(CommandSourceStack src, String message) {
        sendToCaller(src, NucleationUi.brand().append(Component.literal(message).withStyle(ChatFormatting.GRAY)));
    }

    private static void failWithSound(CommandSourceStack src, ServerPlayer player, String msg) {
        playError(player);
        sendActionBar(player, "✖ " + msg, ChatFormatting.RED);
        if (player != null) {
            player.sendSystemMessage(Component.literal("✖ " + msg).withStyle(ChatFormatting.RED));
        } else {
            NucleationUi.fail(src, msg);
        }
    }

    private static List<String> splitArgs(String raw) {
        List<String> out = new ArrayList<>();
        if (raw == null || raw.isBlank()) return out;
        StringBuilder cur = new StringBuilder();
        boolean inQuotes = false;
        char quoteChar = 0;
        for (int i = 0; i < raw.length(); i++) {
            char c = raw.charAt(i);
            if (inQuotes) {
                if (c == '\\' && i + 1 < raw.length()) {
                    cur.append(raw.charAt(++i));
                } else if (c == quoteChar) {
                    inQuotes = false;
                } else {
                    cur.append(c);
                }
            } else if (c == '"' || c == '\'') {
                inQuotes = true;
                quoteChar = c;
            } else if (Character.isWhitespace(c)) {
                if (cur.length() > 0) {
                    out.add(cur.toString());
                    cur.setLength(0);
                }
            } else {
                cur.append(c);
            }
        }
        if (cur.length() > 0) {
            out.add(cur.toString());
        }
        return out;
    }

    private static boolean isSafeRelativeFilename(String name) {
        if (name == null || name.isBlank()) return false;
        String s = name.trim();
        return !s.contains("..") && !s.startsWith("/") && !s.startsWith("\\") && !s.contains("\0");
    }

    private static String normalizeSaveFormat(String filename, String formatArg) {
        if (formatArg != null && !formatArg.isBlank()) {
            return formatArg.trim().toLowerCase(Locale.ROOT).replaceFirst("^\\.", "");
        }
        int dot = filename.lastIndexOf('.');
        if (dot > 0 && dot < filename.length() - 1) {
            return filename.substring(dot + 1).toLowerCase(Locale.ROOT);
        }
        return "schem";
    }

    private static String normalizeExportFormat(String filename, String formatArg) {
        String fmt = normalizeSaveFormat(filename, formatArg);
        return switch (fmt) {
            case "glb", "gltf" -> "glb";
            case "usdz" -> "usdz";
            case "litematic", "nbt", "snbt", "mcstructure", "schem", "schematic" -> fmt;
            default -> fmt;
        };
    }

    private static String ensureExtension(String filename, String fmt) {
        String trimmed = filename.trim();
        String lower = trimmed.toLowerCase(Locale.ROOT);
        if (lower.endsWith("." + fmt)) {
            return trimmed;
        }
        if (trimmed.contains(".")) {
            return trimmed;
        }
        return trimmed + "." + fmt;
    }

    private static String sanitizeLabel(String s) {
        if (s == null || s.isBlank()) return "core";
        String clean = s.toLowerCase(Locale.ROOT).replaceAll("[^a-z0-9_]+", "_").replaceAll("^_+|_+$", "");
        return clean.isEmpty() ? "core" : clean.substring(0, Math.min(clean.length(), 20));
    }

    private static int clampRadius(int r) {
        return Math.max(2, Math.min(96, r));
    }

    private static Integer tryParseInt(String s) {
        try {
            return Integer.parseInt(s.trim());
        } catch (NumberFormatException ignored) {
            return null;
        }
    }

    private static String formatBytes(long b) {
        if (b >= 1_048_576L) return String.format(Locale.ROOT, "%.2f MB", b / 1_048_576.0);
        if (b >= 1024L) return String.format(Locale.ROOT, "%.1f KB", b / 1024.0);
        return b + " B";
    }

    private static String errMsg(Throwable t) {
        return t.getMessage() != null && !t.getMessage().isBlank() ? t.getMessage() : t.getClass().getSimpleName();
    }

    private static double extractElapsedMs(String metaJson) {
        try {
            Map<String, Object> m = asMap(NucleationCoreUi.parseJson(metaJson));
            return getDouble(m, 0.0, "elapsedMs");
        } catch (Throwable ignored) {
            return 0.0;
        }
    }

    private static String formatPosField(Map<String, Object> m) {
        Object pos = m.get("pos");
        if (pos instanceof List<?> list && list.size() >= 3) {
            return "(" + list.get(0) + "," + list.get(1) + "," + list.get(2) + ")";
        }
        return "(" + getInt(m, 0, "x") + "," + getInt(m, 0, "y") + "," + getInt(m, 0, "z") + ")";
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> asMap(Object obj) {
        return obj instanceof Map<?, ?> m ? (Map<String, Object>) m : new LinkedHashMap<>();
    }

    private static String getString(Map<?, ?> m, String def, String key) {
        Object v = m.get(key);
        return v == null ? def : String.valueOf(v);
    }

    private static int getInt(Map<?, ?> m, int def, String key) {
        Object v = m.get(key);
        return v instanceof Number n ? n.intValue() : def;
    }

    private static long getLong(Map<?, ?> m, long def, String key) {
        Object v = m.get(key);
        return v instanceof Number n ? n.longValue() : def;
    }

    private static double getDouble(Map<?, ?> m, double def, String key) {
        Object v = m.get(key);
        return v instanceof Number n ? n.doubleValue() : def;
    }

    private static boolean getBool(Map<?, ?> m, boolean def, String key) {
        Object v = m.get(key);
        return v instanceof Boolean b ? b : def;
    }
}
