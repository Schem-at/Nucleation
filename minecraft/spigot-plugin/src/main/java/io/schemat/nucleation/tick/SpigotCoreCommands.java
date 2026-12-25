package io.schemat.nucleation.tick;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.stream.Stream;
import net.md_5.bungee.api.ChatColor;
import net.md_5.bungee.api.chat.ComponentBuilder;
import org.bukkit.Sound;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.command.CommandSender;
import org.bukkit.entity.Player;

/**
 * All 6-pillar Nucleation Core subcommands for Spigot/Paper 1.21+ with 1:1 Fabric parity:
 * Schematic I/O &amp; Normalize, SDF &amp; Shapes, Voxelize &amp; Mesh Export,
 * Blockpedia / OKLab Palette / Recolor, Auto-Stack, Diff, Inspect, DRC, and Auto-Bus.
 */
final class SpigotCoreCommands {
    private record CachedAutoStack(
            World world,
            IntBox box,
            NucleationBlockGrid grid,
            NucleationCoreUi.AutoStackSummary summary
    ) {}

    private static final Map<UUID, CachedAutoStack> STACK_CACHE = new ConcurrentHashMap<>();

    private SpigotCoreCommands() {}

    static void onPlayerQuit(UUID playerId) {
        STACK_CACHE.remove(playerId);
    }

    static void shutdownAll() {
        STACK_CACHE.clear();
    }

    private static boolean requireCore(CommandSender s) {
        if (!NucleationCoreBridge.isAvailable()) {
            s.sendMessage(ChatColor.RED + "[Nucleation] Native core library (libmc_tick_jni) is missing core symbols.");
            return false;
        }
        return true;
    }

    private static Player requirePlayer(CommandSender s) {
        if (s instanceof Player p) return p;
        s.sendMessage(ChatColor.RED + "[Nucleation] This command can only be run by a player.");
        return null;
    }

    // -------------------------------------------------------------------------
    // Directory & File Resolution
    // -------------------------------------------------------------------------

    static Path schematicsWriteDir(NucleationSpigotPlugin plugin) {
        Path shared = plugin.getDataFolder().toPath().getParent().resolve("Nucleation").resolve("schematics");
        if (Files.isDirectory(shared)) return shared;
        return plugin.getDataFolder().toPath().resolve("schematics");
    }

    static Path exportsWriteDir(NucleationSpigotPlugin plugin) {
        return plugin.getDataFolder().toPath().resolve("exports");
    }

    private static Path resolveInputFile(NucleationSpigotPlugin plugin, String rawName, String... extraDirs) {
        if (rawName == null || rawName.isBlank()) return null;
        String clean = sanitizeRelPath(rawName);
        if (clean == null) return null;

        List<Path> roots = new ArrayList<>();
        Path data = plugin.getDataFolder().toPath();
        Path pluginsDir = data.getParent();
        if (pluginsDir != null) {
            roots.add(pluginsDir.resolve("Nucleation").resolve("schematics"));
            for (String ex : extraDirs) {
                roots.add(pluginsDir.resolve("Nucleation").resolve(ex));
            }
            Path serverRoot = pluginsDir.getParent();
            if (serverRoot != null) {
                roots.add(serverRoot.resolve("schematics"));
                for (String ex : extraDirs) {
                    roots.add(serverRoot.resolve(ex));
                }
            }
        }
        roots.add(data.resolve("schematics"));
        for (String ex : extraDirs) {
            roots.add(data.resolve(ex));
        }

        for (Path root : roots) {
            Path cand = root.resolve(clean).normalize();
            if (cand.startsWith(root.normalize()) && Files.isRegularFile(cand)) {
                return cand;
            }
        }
        return null;
    }

    private static List<String> listInputFiles(NucleationSpigotPlugin plugin, String... extensions) {
        List<String> out = new ArrayList<>();
        Path data = plugin.getDataFolder().toPath();
        Path pluginsDir = data.getParent();
        List<Path> dirs = new ArrayList<>();
        dirs.add(data.resolve("schematics"));
        dirs.add(data.resolve("models"));
        if (pluginsDir != null) {
            dirs.add(pluginsDir.resolve("Nucleation").resolve("schematics"));
            dirs.add(pluginsDir.resolve("Nucleation").resolve("models"));
            if (pluginsDir.getParent() != null) {
                dirs.add(pluginsDir.getParent().resolve("schematics"));
                dirs.add(pluginsDir.getParent().resolve("models"));
            }
        }
        for (Path d : dirs) {
            if (!Files.isDirectory(d)) continue;
            try (Stream<Path> st = Files.list(d)) {
                st.filter(Files::isRegularFile).forEach(p -> {
                    String name = p.getFileName().toString();
                    if (extensions.length == 0) {
                        if (!out.contains(name)) out.add(name);
                    } else {
                        String lower = name.toLowerCase(Locale.ROOT);
                        for (String ext : extensions) {
                            if (lower.endsWith(ext) && !out.contains(name)) {
                                out.add(name);
                                break;
                            }
                        }
                    }
                });
            } catch (IOException ignored) {
            }
        }
        return out;
    }

    private static String sanitizeRelPath(String raw) {
        String s = raw.trim().replace('\\', '/');
        if (s.isEmpty() || s.startsWith("/") || s.contains("..")) return null;
        return s;
    }

    private static String sanitizeFileName(String raw) {
        String s = raw.trim().replace('\\', '/');
        int slash = s.lastIndexOf('/');
        if (slash >= 0) s = s.substring(slash + 1);
        s = s.replaceAll("[^a-zA-Z0-9._-]", "_");
        return s.isEmpty() ? "build" : s;
    }

    private static String extOf(String name) {
        int dot = name.lastIndexOf('.');
        return (dot >= 0 && dot < name.length() - 1) ? name.substring(dot + 1).toLowerCase(Locale.ROOT) : "";
    }

    private static String formatBytes(long bytes) {
        if (bytes >= 1_048_576L) return String.format(Locale.ROOT, "%.2f MB", bytes / 1_048_576.0);
        if (bytes >= 1024L) return String.format(Locale.ROOT, "%.1f KB", bytes / 1024.0);
        return bytes + " B";
    }

    // -------------------------------------------------------------------------
    // Pillar 1: Schematic I/O & Normalize
    // -------------------------------------------------------------------------

    static boolean cmdLoad(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        if (args.length < 2) {
            p.sendMessage(ChatColor.RED + "Usage: /nuc " + args[0] + " <filename>");
            return true;
        }
        String name = args[1];
        Path file = resolveInputFile(plugin, name);
        if (file == null) {
            p.sendMessage(ChatColor.RED + "[Nucleation] Schematic not found: '" + name
                    + "' (searched plugins/Nucleation/schematics/ and schematics/).");
            return true;
        }
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Loading " + file.getFileName() + "…");
        SpigotPlacementManager.runAsync(() -> {
            try {
                long t0 = System.nanoTime();
                byte[] gridBytes = NucleationCoreBridge.nativeLoadSchematic(file.toAbsolutePath().toString());
                NucleationBlockGrid grid = NucleationBlockGrid.decode(gridBytes);
                long ms = (System.nanoTime() - t0) / 1_000_000L;
                SpigotPlacementManager.runOnMain(() -> {
                    SpigotPlacementManager.startGhost(p, file.getFileName().toString(), grid);
                    p.sendMessage(ChatColor.GREEN + "[Nucleation] Loaded '" + file.getFileName() + "' ("
                            + grid.blockCount() + " blks, " + grid.sizeX() + "×" + grid.sizeY() + "×"
                            + grid.sizeZ() + ", " + ms + "ms).");
                });
            } catch (Throwable t) {
                reportError(p, "Load failed", t);
            }
        });
        return true;
    }

    static boolean cmdSave(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        if (args.length < 2) {
            p.sendMessage(ChatColor.RED + "Usage: /nuc save <filename> [format] [region]");
            return true;
        }
        String safeName = sanitizeFileName(args[1]);
        String format = args.length >= 3 ? args[2].toLowerCase(Locale.ROOT) : extOf(safeName);
        if (format.isBlank()) format = "schem";
        if (extOf(safeName).isBlank()) safeName = safeName + "." + format;
        String fileNameFinal = safeName;
        String regionName = args.length >= 4 ? args[3] : null;

        SpigotPlacementManager.CapturedGrid cap;
        try {
            cap = SpigotPlacementManager.captureSelectionOrRegion(p, regionName);
        } catch (IllegalArgumentException e) {
            p.sendMessage(ChatColor.RED + "[Nucleation] " + e.getMessage());
            return true;
        }

        Path outDir = schematicsWriteDir(plugin);
        Path outFile = outDir.resolve(fileNameFinal);
        byte[] gridBytes = cap.grid().encode();
        String fmtFinal = format;
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Saving " + fileNameFinal + "…");

        SpigotPlacementManager.runAsync(() -> {
            try {
                Files.createDirectories(outDir);
                String reportJson = NucleationCoreBridge.nativeSaveSchematic(
                        gridBytes, outFile.toAbsolutePath().toString(), fmtFinal);
                long fileSize = Files.isRegularFile(outFile) ? Files.size(outFile) : 0L;
                SpigotPlacementManager.runOnMain(() -> {
                    SpigotPlacementManager.playSound(p, Sound.ENTITY_EXPERIENCE_ORB_PICKUP, 0.6f, 1.25f);
                    SpigotPlacementManager.sendActionBar(p, ChatColor.GREEN + "✓ Saved " + fileNameFinal
                            + " (" + formatBytes(fileSize) + ")");
                    p.sendMessage(ChatColor.GREEN + "[Nucleation] Saved '" + cap.sourceLabel() + "' ("
                            + cap.grid().blockCount() + " blks) → " + ChatColor.WHITE + outFile
                            + ChatColor.GRAY + " (" + formatBytes(fileSize) + ")");
                    if (reportJson != null && reportJson.contains("error")) {
                        p.sendMessage(ChatColor.YELLOW + "  note: " + reportJson);
                    }
                });
            } catch (Throwable t) {
                reportError(p, "Save failed", t);
            }
        });
        return true;
    }

    static boolean cmdNormalize(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        String preset = "canonical";
        String regionName = null;
        if (args.length >= 2) {
            String tok = args[1].toLowerCase(Locale.ROOT);
            if ("canonical".equals(tok) || "registry_safe".equals(tok)) {
                preset = tok;
                regionName = args.length >= 3 ? args[2] : null;
            } else {
                regionName = args[1];
            }
        }
        SpigotPlacementManager.CapturedGrid cap;
        try {
            cap = SpigotPlacementManager.captureSelectionOrRegion(p, regionName);
        } catch (IllegalArgumentException e) {
            p.sendMessage(ChatColor.RED + "[Nucleation] " + e.getMessage());
            return true;
        }
        byte[] gridBytes = cap.grid().encode();
        String pFinal = preset;
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Normalizing (" + pFinal + ")…");
        SpigotPlacementManager.runAsync(() -> {
            try {
                byte[] out = NucleationCoreBridge.nativeNormalizeGrid(gridBytes, pFinal);
                NucleationBlockGrid normGrid = NucleationBlockGrid.decode(out);
                NucleationCoreUi.NormalizeReport rep = NucleationCoreUi.parseNormalize(normGrid.metaJson());
                SpigotPlacementManager.runOnMain(() -> {
                    SpigotPlacementManager.startGhostAt(
                            p, "normalize:" + pFinal, normGrid, cap.world(),
                            normGrid.originX(), normGrid.originY(), normGrid.originZ(), false);
                    SpigotPlacementManager.sendActionBar(p, ChatColor.GREEN + rep.actionBar());
                    for (String line : rep.chatLines()) {
                        p.sendMessage(ChatColor.GRAY + line);
                    }
                    SpigotPlacementManager.sendConfirmBar(p, ChatColor.AQUA + "Normalize (" + pFinal + ")", false);
                });
            } catch (Throwable t) {
                reportError(p, "Normalize failed", t);
            }
        });
        return true;
    }

    // -------------------------------------------------------------------------
    // Pillar 2: SDF & Procedural Shapes
    // -------------------------------------------------------------------------

    static boolean cmdSdf(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        if (args.length >= 2 && "list".equalsIgnoreCase(args[1])) {
            s.sendMessage(ChatColor.AQUA + "" + ChatColor.BOLD + "✦ Nucleation SDF Presets "
                    + ChatColor.GRAY + "(" + NucleationPresets.listSdfPresets().size() + " — click to spawn)");
            for (NucleationPresets.SdfPreset pr : NucleationPresets.listSdfPresets()) {
                if (s instanceof Player p) {
                    ComponentBuilder cb = new ComponentBuilder("  • ").color(ChatColor.DARK_GRAY)
                            .append(SpigotPlacementManager.clickBtn(
                                    pr.name(),
                                    "/nuc sdf " + pr.name() + " " + pr.defaultRadius(),
                                    pr.description() + "\nDefault radius: " + pr.defaultRadius(),
                                    ChatColor.AQUA))
                            .append(" [" + pr.category() + "] ").color(ChatColor.DARK_AQUA)
                            .append(pr.description()).color(ChatColor.GRAY);
                    p.spigot().sendMessage(cb.create());
                } else {
                    s.sendMessage("  • " + pr.name() + " [" + pr.category() + "] r=" + pr.defaultRadius()
                            + " — " + pr.description());
                }
            }
            return true;
        }
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        if (args.length < 2) {
            p.sendMessage(ChatColor.RED + "Usage: /nuc sdf <list|preset|expr> [radius] [material]");
            return true;
        }
        String rawSpec = args[1];
        Optional<NucleationPresets.SdfPreset> presetOpt = NucleationPresets.findSdfPreset(rawSpec);
        String expr = presetOpt.map(NucleationPresets.SdfPreset::expr).orElse(rawSpec);
        int radius = presetOpt.map(NucleationPresets.SdfPreset::defaultRadius).orElse(16);
        String materialJson = presetOpt.map(NucleationPresets.SdfPreset::defaultMaterialJson).orElse("minecraft:stone");
        String label = presetOpt.map(p0 -> "sdf:" + p0.name()).orElse("sdf:custom");

        if (args.length >= 3) {
            try {
                radius = Math.max(2, Math.min(64, Integer.parseInt(args[2])));
            } catch (NumberFormatException e) {
                p.sendMessage(ChatColor.RED + "[Nucleation] Invalid radius '" + args[2] + "' (expected 2..64).");
                return true;
            }
        }
        if (args.length >= 4) {
            materialJson = NucleationPresets.resolveMaterialJson(String.join(" ", Arrays.copyOfRange(args, 3, args.length)));
        }

        int[] bounds = {-radius, -radius, -radius, radius, radius, radius};
        String matFinal = materialJson;
        String exprFinal = expr;
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Generating " + label + " (r=" + radius + ")…");
        SpigotPlacementManager.runAsync(() -> {
            try {
                byte[] out = NucleationCoreBridge.nativeGenerateSdf(exprFinal, bounds, matFinal);
                NucleationBlockGrid grid = NucleationBlockGrid.decode(out);
                SpigotPlacementManager.runOnMain(() -> SpigotPlacementManager.startGhost(p, label, grid));
            } catch (Throwable t) {
                reportError(p, "SDF generation failed", t);
            }
        });
        return true;
    }

    static boolean cmdShape(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        if (args.length < 3) {
            p.sendMessage(ChatColor.RED + "Usage: /nuc shape <"
                    + String.join("|", NucleationPresets.listShapeNames())
                    + "> <radius> [height] [hollow] [material]");
            return true;
        }
        String shape = args[1].toLowerCase(Locale.ROOT);
        double radius;
        try {
            radius = Math.max(1.0, Math.min(64.0, Double.parseDouble(args[2])));
        } catch (NumberFormatException e) {
            p.sendMessage(ChatColor.RED + "[Nucleation] Invalid radius '" + args[2] + "'.");
            return true;
        }
        double height = args.length >= 4 ? tryParseDouble(args[3], radius * 1.5) : radius * 1.5;
        boolean hollow = args.length >= 5 && ("true".equalsIgnoreCase(args[4])
                || "hollow".equalsIgnoreCase(args[4]) || "1".equals(args[4]));
        String matRaw = args.length >= 6
                ? String.join(" ", Arrays.copyOfRange(args, 5, args.length))
                : (args.length == 5 && !isBoolToken(args[4]) ? args[4] : "minecraft:stone");

        String specJson = buildShapeSpecJson(shape, radius, height, hollow, matRaw);
        String label = "shape:" + shape;
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Generating " + label + "…");
        SpigotPlacementManager.runAsync(() -> {
            try {
                byte[] out = NucleationCoreBridge.nativeGenerateShape(specJson);
                NucleationBlockGrid grid = NucleationBlockGrid.decode(out);
                SpigotPlacementManager.runOnMain(() -> SpigotPlacementManager.startGhost(p, label, grid));
            } catch (Throwable t) {
                reportError(p, "Shape generation failed", t);
            }
        });
        return true;
    }

    static String buildShapeSpecJson(String shape, double radius, double height, boolean hollow, String material) {
        int r = Math.max(1, (int) Math.round(radius));
        int h = Math.max(1, (int) Math.round(height));
        StringBuilder sb = new StringBuilder(256);
        sb.append("{\"shape\":\"").append(NucleationPresets.jsonEscape(shape)).append('"');
        switch (shape) {
            case "sphere" -> sb.append(",\"radius\":").append(radius);
            case "cuboid", "box" -> sb.append(",\"min\":[").append(-r).append(",0,").append(-r)
                    .append("],\"max\":[").append(r).append(',').append(h).append(',').append(r).append(']');
            case "ellipsoid" -> sb.append(",\"radii\":[").append(radius).append(',')
                    .append(Math.max(1.0, height * 0.5)).append(',').append(radius).append(']');
            case "cylinder", "cone" -> sb.append(",\"radius\":").append(radius)
                    .append(",\"height\":").append(height);
            case "torus" -> sb.append(",\"major_radius\":").append(radius)
                    .append(",\"minor_radius\":").append(Math.max(1.0, radius * 0.3));
            case "pyramid" -> sb.append(",\"half_size\":").append(radius)
                    .append(",\"height\":").append(height);
            case "disk" -> sb.append(",\"radius\":").append(radius)
                    .append(",\"thickness\":").append(Math.max(1.0, Math.min(8.0, height)));
            case "line" -> sb.append(",\"start\":[").append(-r).append(",0,0],\"end\":[")
                    .append(r).append(',').append(h).append(",0],\"thickness\":1.2");
            case "bezier" -> sb.append(",\"points\":[[").append(-r).append(",0,0],[0,")
                    .append(h).append(',').append(r / 2).append("],[").append(r).append(",0,0]],\"thickness\":1.5");
            default -> sb.append(",\"radius\":").append(radius);
        }
        if (hollow) sb.append(",\"hollow\":true");
        String normMat = material == null || material.isBlank() ? "minecraft:stone" : material.trim();
        if (normMat.startsWith("#")) {
            String hex = NucleationPresets.normalizeHexColor(normMat);
            if (hex != null) {
                int rr = Integer.parseInt(hex.substring(1, 3), 16);
                int gg = Integer.parseInt(hex.substring(3, 5), 16);
                int bb = Integer.parseInt(hex.substring(5, 7), 16);
                sb.append(",\"brush\":{\"kind\":\"shaded\",\"rgb\":[").append(rr).append(',')
                        .append(gg).append(',').append(bb).append("],\"palette\":\"solid\"}");
            } else {
                sb.append(",\"block\":\"minecraft:stone\"");
            }
        } else {
            sb.append(",\"block\":\"").append(NucleationPresets.jsonEscape(NucleationPresets.normalizeBlockId(normMat))).append('"');
        }
        sb.append('}');
        return sb.toString();
    }

    // -------------------------------------------------------------------------
    // Pillar 3: 3D Mesh Voxelizer & Export (GLB/USDZ + Schematics)
    // -------------------------------------------------------------------------

    static boolean cmdVoxelize(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        if (args.length < 2) {
            p.sendMessage(ChatColor.RED + "Usage: /nuc voxelize <file.glb|.obj> [size] [palette] [shell]");
            return true;
        }
        Path file = resolveInputFile(plugin, args[1], "models");
        if (file == null) {
            p.sendMessage(ChatColor.RED + "[Nucleation] 3D model not found: '" + args[1]
                    + "' (searched schematics/ and models/).");
            return true;
        }
        float size = args.length >= 3 ? (float) Math.max(4.0, Math.min(160.0, tryParseDouble(args[2], 48.0))) : 48.0f;
        String palette = args.length >= 4 ? args[3] : "solid";
        float shell = args.length >= 5 ? (float) Math.max(0.0, tryParseDouble(args[4], 0.0)) : 0.0f;
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Voxelizing " + file.getFileName() + "…");
        SpigotPlacementManager.runAsync(() -> {
            try {
                byte[] out = NucleationCoreBridge.nativeVoxelizeMesh(
                        file.toAbsolutePath().toString(), size, palette, "", shell);
                NucleationBlockGrid grid = NucleationBlockGrid.decode(out);
                SpigotPlacementManager.runOnMain(() ->
                        SpigotPlacementManager.startGhost(p, "vox:" + file.getFileName(), grid));
            } catch (Throwable t) {
                reportError(p, "Voxelization failed", t);
            }
        });
        return true;
    }

    static boolean cmdExport(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        if (args.length < 2) {
            p.sendMessage(ChatColor.RED + "Usage: /nuc export <filename> ["
                    + String.join("|", NucleationPresets.listExportFormats()) + "] [region]");
            return true;
        }
        String safeName = sanitizeFileName(args[1]);
        String format = args.length >= 3 ? args[2].toLowerCase(Locale.ROOT) : extOf(safeName);
        if (format.isBlank()) format = "glb";
        if (extOf(safeName).isBlank()) safeName = safeName + "." + format;
        String fileNameFinal = safeName;
        String regionName = args.length >= 4 ? args[3] : null;

        SpigotPlacementManager.CapturedGrid cap;
        try {
            cap = SpigotPlacementManager.captureSelectionOrRegion(p, regionName);
        } catch (IllegalArgumentException e) {
            p.sendMessage(ChatColor.RED + "[Nucleation] " + e.getMessage());
            return true;
        }
        Path outDir = exportsWriteDir(plugin);
        Path outFile = outDir.resolve(fileNameFinal);
        byte[] gridBytes = cap.grid().encode();
        String fmtFinal = format;
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Exporting " + fileNameFinal + "…");

        SpigotPlacementManager.runAsync(() -> {
            try {
                Files.createDirectories(outDir);
                boolean isMesh = "glb".equals(fmtFinal) || "gltf".equals(fmtFinal) || "usdz".equals(fmtFinal);
                byte[] bytes = isMesh
                        ? NucleationCoreBridge.nativeExportMeshBytes(gridBytes, fmtFinal, "{}")
                        : NucleationCoreBridge.nativeExportSchematicBytes(gridBytes, fmtFinal);
                Files.write(outFile, bytes);
                SpigotPlacementManager.runOnMain(() -> {
                    SpigotPlacementManager.playSound(p, Sound.ENTITY_EXPERIENCE_ORB_PICKUP, 0.65f, 1.25f);
                    SpigotPlacementManager.sendActionBar(p, ChatColor.GREEN + "✓ Exported " + fileNameFinal
                            + " (" + formatBytes(bytes.length) + ")");
                    p.sendMessage(ChatColor.GREEN + "[Nucleation] Exported '" + cap.sourceLabel() + "' → "
                            + ChatColor.WHITE + outFile + ChatColor.GRAY + " (" + formatBytes(bytes.length) + ")");
                });
            } catch (Throwable t) {
                reportError(p, "Export failed", t);
            }
        });
        return true;
    }

    // -------------------------------------------------------------------------
    // Pillar 4: Blockpedia, OKLab Palettes & Selection Recoloring
    // -------------------------------------------------------------------------

    static boolean cmdPalette(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        if (!requireCore(s)) return true;
        if (args.length < 3) {
            s.sendMessage(ChatColor.RED + "Usage: /nuc palette <from> <to> [steps] [palette] [distinct]");
            return true;
        }
        String from = args[1];
        String to = args[2];
        int steps = args.length >= 4 ? Math.max(2, Math.min(24, (int) tryParseDouble(args[3], 7))) : 7;
        String palette = args.length >= 5 ? args[4] : "solid";
        boolean distinct = args.length >= 6 && ("true".equalsIgnoreCase(args[5]) || "distinct".equalsIgnoreCase(args[5]));

        SpigotPlacementManager.runAsync(() -> {
            try {
                String json = NucleationCoreBridge.nativePaletteGradient(from, to, steps, palette, distinct);
                NucleationCoreUi.PaletteGradientReport rep = NucleationCoreUi.parsePaletteGradient(json);
                SpigotPlacementManager.runOnMain(() -> {
                    if (!rep.ok()) {
                        s.sendMessage(ChatColor.RED + "[Nucleation] Palette error: " + rep.error());
                        return;
                    }
                    s.sendMessage(ChatColor.AQUA + "" + ChatColor.BOLD + "Palette '" + rep.palette() + "' "
                            + ChatColor.GRAY + "(" + rep.fromHex() + " → " + rep.toHex() + ", "
                            + rep.entries().size() + " stops" + (distinct ? ", distinct" : "") + ")");
                    for (int i = 0; i < rep.entries().size(); i++) {
                        NucleationCoreUi.PaletteEntry e = rep.entries().get(i);
                        ChatColor swatch = safeChatColor(e.hex());
                        s.sendMessage(ChatColor.DARK_GRAY + "  " + (i + 1) + ". "
                                + swatch + "████ " + ChatColor.WHITE + e.hex()
                                + ChatColor.GRAY + "  " + NucleationCoreUi.shortBlock(e.block()));
                    }
                    if (s instanceof Player p && !rep.entries().isEmpty()) {
                        String cmd = rep.recolorCommand();
                        ComponentBuilder cb = new ComponentBuilder("  ").append(
                                SpigotPlacementManager.clickBtn("Apply Recolor", cmd, "Run: " + cmd, ChatColor.GREEN));
                        p.spigot().sendMessage(cb.create());
                    }
                });
            } catch (Throwable t) {
                reportError(s, "Palette error", t);
            }
        });
        return true;
    }

    static boolean cmdRecolor(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        if (args.length < 2) {
            p.sendMessage(ChatColor.RED + "Usage: /nuc recolor <paletteOrBlocks> [structures|all|tint:#hex]");
            return true;
        }
        String targetPalette = args[1];
        String mode = args.length >= 3 ? args[2] : "structures";
        SpigotPlacementManager.CapturedGrid cap;
        try {
            cap = SpigotPlacementManager.captureSelectionOrRegion(p, null);
        } catch (IllegalArgumentException e) {
            p.sendMessage(ChatColor.RED + "[Nucleation] " + e.getMessage());
            return true;
        }
        byte[] gridBytes = cap.grid().encode();
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Recoloring (" + targetPalette + ", " + mode + ")…");
        SpigotPlacementManager.runAsync(() -> {
            try {
                byte[] out = NucleationCoreBridge.nativeRecolorGrid(gridBytes, targetPalette, mode);
                NucleationBlockGrid grid = NucleationBlockGrid.decode(out);
                SpigotPlacementManager.runOnMain(() -> {
                    SpigotPlacementManager.startGhostAt(
                            p, "recolor:" + mode, grid, cap.world(),
                            grid.originX(), grid.originY(), grid.originZ(), false);
                    SpigotPlacementManager.sendConfirmBar(
                            p, ChatColor.AQUA + "Recolor (" + targetPalette + ", " + grid.blockCount() + " blks)", false);
                });
            } catch (Throwable t) {
                reportError(p, "Recolor failed", t);
            }
        });
        return true;
    }

    static boolean cmdBlockInfo(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        if (!requireCore(s)) return true;
        String blockId;
        if (args.length >= 2) {
            blockId = args[1];
        } else {
            Player p = requirePlayer(s);
            if (p == null) return true;
            Block target = p.getTargetBlockExact(64);
            if (target == null) {
                p.sendMessage(ChatColor.YELLOW + "[Nucleation] Look at a block within 64 blocks or pass /nuc blockinfo <blockId>.");
                return true;
            }
            blockId = target.getType().getKey().toString();
        }
        String idFinal = blockId;
        SpigotPlacementManager.runAsync(() -> {
            try {
                String json = NucleationCoreBridge.nativeBlockInfo(idFinal);
                Object root = NucleationCoreUi.parseJson(json);
                SpigotPlacementManager.runOnMain(() -> {
                    if (!(root instanceof Map<?, ?> m)) {
                        s.sendMessage(ChatColor.GRAY + json);
                        return;
                    }
                    String hex = m.get("hex") != null ? String.valueOf(m.get("hex")) : "#808080";
                    ChatColor sw = safeChatColor(hex);
                    s.sendMessage(sw + "████ " + ChatColor.WHITE + ChatColor.BOLD + m.get("id")
                            + ChatColor.GRAY + " (" + hex + ")");
                    s.sendMessage(ChatColor.GRAY + "  kind=" + ChatColor.WHITE + m.get("kind")
                            + ChatColor.GRAY + " · light=" + ChatColor.YELLOW + m.get("emit_light")
                            + ChatColor.GRAY + " · full=" + m.get("is_full_cube")
                            + ChatColor.GRAY + " · transp=" + m.get("transparent")
                            + ChatColor.GRAY + " · conductor=" + m.get("redstone_conductor")
                            + ChatColor.GRAY + " · support=" + m.get("requires_support"));
                    if (m.get("tags") instanceof List<?> tags && !tags.isEmpty()) {
                        s.sendMessage(ChatColor.DARK_GRAY + "  tags: " + tags);
                    }
                });
            } catch (Throwable t) {
                reportError(s, "blockinfo failed", t);
            }
        });
        return true;
    }

    // -------------------------------------------------------------------------
    // Pillar 5: Auto-Stack, Diff & Inspect
    // -------------------------------------------------------------------------

    static boolean cmdAutoStack(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;

        String action = args.length >= 2 ? args[1].toLowerCase(Locale.ROOT) : "detect";
        if ("resize".equals(action)) {
            CachedAutoStack cached = STACK_CACHE.get(p.getUniqueId());
            if (cached == null || cached.summary().candidates().isEmpty()) {
                p.sendMessage(ChatColor.YELLOW + "[Nucleation] Run /nuc autostack detect first.");
                return true;
            }
            int idx = 0;
            String unitsSpec;
            if (args.length >= 4) {
                idx = (int) tryParseDouble(args[2], 0);
                unitsSpec = args[3];
            } else if (args.length >= 3) {
                unitsSpec = args[2];
            } else {
                p.sendMessage(ChatColor.RED + "Usage: /nuc autostack resize [index] <units> (e.g. 16 or 8x4)");
                return true;
            }
            if (idx < 0 || idx >= cached.summary().candidates().size()) {
                p.sendMessage(ChatColor.RED + "[Nucleation] Invalid candidate index #" + idx + ".");
                return true;
            }
            int[] units;
            try {
                units = NucleationPresets.parseStackUnits(unitsSpec);
            } catch (IllegalArgumentException e) {
                p.sendMessage(ChatColor.RED + "[Nucleation] " + e.getMessage());
                return true;
            }
            NucleationCoreUi.AutoStackCandidate cand = cached.summary().candidates().get(idx);
            byte[] gridBytes = cached.grid().encode();
            String label = "autostack:" + NucleationPresets.formatUnits(units) + "u";
            SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Resizing structure #" + idx
                    + " → " + NucleationPresets.formatUnits(units) + "u…");

            SpigotPlacementManager.runAsync(() -> {
                try {
                    byte[] out = NucleationCoreBridge.nativeResizeAutoStack(gridBytes, cand.rawJson(), units);
                    NucleationBlockGrid resized = NucleationBlockGrid.decode(out);
                    SpigotPlacementManager.runOnMain(() -> {
                        SpigotPlacementManager.startGhostAt(
                                p, label, resized, cached.world(),
                                resized.originX(), resized.originY(), resized.originZ(), false);
                        SpigotPlacementManager.sendConfirmBar(
                                p, ChatColor.AQUA + "⚡ Auto-Stack " + NucleationPresets.formatUnits(units)
                                        + "u (" + resized.blockCount() + " blks)", false);
                    });
                } catch (Throwable t) {
                    reportError(p, "Auto-Stack resize failed", t);
                }
            });
            return true;
        }

        // detect [region]
        String regionName = "detect".equals(action) ? (args.length >= 3 ? args[2] : null) : args[1];
        SpigotPlacementManager.CapturedGrid cap;
        try {
            cap = SpigotPlacementManager.captureSelectionOrRegion(p, regionName);
        } catch (IllegalArgumentException e) {
            p.sendMessage(ChatColor.RED + "[Nucleation] " + e.getMessage());
            return true;
        }
        byte[] gridBytes = cap.grid().encode();
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Scanning '" + cap.sourceLabel() + "' for repeats…");
        SpigotPlacementManager.runAsync(() -> {
            try {
                String json = NucleationCoreBridge.nativeDetectAutoStack(gridBytes);
                NucleationCoreUi.AutoStackSummary summary = NucleationCoreUi.parseAutoStack(json);
                SpigotPlacementManager.runOnMain(() -> {
                    STACK_CACHE.put(p.getUniqueId(), new CachedAutoStack(cap.world(), cap.box(), cap.grid(), summary));
                    SpigotPlacementManager.sendActionBar(p,
                            (summary.ok() && !summary.candidates().isEmpty() ? ChatColor.GREEN : ChatColor.YELLOW)
                                    + summary.actionBar());
                    if (!summary.ok() || summary.candidates().isEmpty()) {
                        for (String line : summary.chatLines()) {
                            p.sendMessage(ChatColor.YELLOW + line);
                        }
                        return;
                    }
                    SpigotPlacementManager.playSound(p, Sound.BLOCK_NOTE_BLOCK_CHIME, 0.6f, 1.3f);
                    p.sendMessage(ChatColor.AQUA + "" + ChatColor.BOLD + "⚡ Auto-Stack detected "
                            + summary.candidates().size() + " match(es) "
                            + ChatColor.GRAY + "(" + summary.elapsedMs() + "ms) — click a size to preview:");
                    for (NucleationCoreUi.AutoStackCandidate c : summary.candidates()) {
                        String cur = (c.currentUnits() != null && c.currentUnits().length > 0)
                                ? " cur=" + NucleationPresets.formatUnits(c.currentUnits())
                                : "";
                        ComponentBuilder cb = new ComponentBuilder("  #" + c.index() + " ").color(ChatColor.DARK_GRAY)
                                .append("[" + c.mode().toUpperCase(Locale.ROOT) + "] ").color(ChatColor.AQUA).bold(true)
                                .append(c.label()).bold(false).color(ChatColor.WHITE)
                                .append(" (" + String.format(Locale.ROOT, "%.0f%%", c.coveragePct()) + cur + ") ").color(ChatColor.GRAY);
                        int shown = 0;
                        for (String t : c.suggestedTargets()) {
                            if (shown++ >= 5) break;
                            cb.append(" ").append(SpigotPlacementManager.clickBtn(
                                    "×" + t,
                                    "/nuc autostack resize " + c.index() + " " + t,
                                    "Preview resized to " + t + " units",
                                    ChatColor.GREEN));
                        }
                        p.spigot().sendMessage(cb.create());
                    }
                });
            } catch (Throwable t) {
                reportError(p, "Auto-Stack detect failed", t);
            }
        });
        return true;
    }

    static boolean cmdDiff(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        if (args.length < 2) {
            p.sendMessage(ChatColor.RED + "Usage: /nuc diff <regionOrFileA> [regionOrFileB] [canonical|exact|palette]");
            return true;
        }
        String srcA = args[1];
        String srcB = args.length >= 3 ? args[2] : null;
        String preset = args.length >= 4 ? args[3] : "canonical";

        // Capture any live regions/selections on main thread first
        final World world = p.getWorld();
        final SpigotPlacementManager.CapturedGrid capA = tryCaptureIfRegionOrSel(p, srcA);
        final SpigotPlacementManager.CapturedGrid capB = srcB != null
                ? tryCaptureIfRegionOrSel(p, srcB)
                : tryCaptureIfRegionOrSel(p, "sel");
        final Path fileA = capA == null ? resolveInputFile(plugin, srcA) : null;
        final Path fileB = (srcB != null && capB == null) ? resolveInputFile(plugin, srcB) : null;

        if (capA == null && fileA == null) {
            p.sendMessage(ChatColor.RED + "[Nucleation] Source A not found (region/selection/file): " + srcA);
            return true;
        }
        if (capB == null && fileB == null) {
            p.sendMessage(ChatColor.RED + "[Nucleation] Source B not found (pass a second region/file or make a WorldEdit selection).");
            return true;
        }

        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Computing diff (" + preset + ")…");
        SpigotPlacementManager.runAsync(() -> {
            try {
                byte[] bytesA = capA != null
                        ? capA.grid().encode()
                        : NucleationCoreBridge.nativeLoadSchematic(fileA.toAbsolutePath().toString());
                byte[] bytesB = capB != null
                        ? capB.grid().encode()
                        : NucleationCoreBridge.nativeLoadSchematic(fileB.toAbsolutePath().toString());
                byte[] overlayBytes = NucleationCoreBridge.nativeDiffGrids(bytesA, bytesB, preset, false);
                NucleationBlockGrid overlay = NucleationBlockGrid.decode(overlayBytes);
                NucleationCoreUi.DiffReport rep = NucleationCoreUi.parseDiff(overlay.metaJson());
                SpigotPlacementManager.runOnMain(() -> {
                    SpigotPlacementManager.sendActionBar(p,
                            (rep.identical() ? ChatColor.GREEN : ChatColor.GOLD) + rep.actionBar());
                    for (String line : rep.chatLines()) {
                        p.sendMessage(ChatColor.GRAY + line);
                    }
                    if (overlay.blockCount() > 0) {
                        SpigotPlacementManager.startGhostAt(
                                p, "diff:" + preset, overlay, world,
                                overlay.originX(), overlay.originY(), overlay.originZ(), true);
                        SpigotPlacementManager.sendConfirmBar(
                                p, ChatColor.GOLD + "Diff overlay (" + overlay.blockCount() + " Δ)", true);
                    }
                });
            } catch (Throwable t) {
                reportError(p, "Diff failed", t);
            }
        });
        return true;
    }

    private static SpigotPlacementManager.CapturedGrid tryCaptureIfRegionOrSel(Player p, String name) {
        if (name == null || name.isBlank()) return null;
        if ("sel".equalsIgnoreCase(name) || "selection".equalsIgnoreCase(name)) {
            IntBox sel = WorldEditHook.isPresent() ? WorldEditHook.getSelection(p) : null;
            return sel != null ? SpigotPlacementManager.captureBox(p.getWorld(), sel, "selection") : null;
        }
        SpigotRegionEngine r = SpigotRegionManager.get(name);
        return r != null ? SpigotPlacementManager.captureRegion(r) : null;
    }

    static boolean cmdInspect(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        SpigotPlacementManager.CapturedGrid cap;
        try {
            cap = SpigotPlacementManager.captureSelectionOrRegion(p, args.length >= 2 ? args[1] : null);
        } catch (IllegalArgumentException e) {
            p.sendMessage(ChatColor.RED + "[Nucleation] " + e.getMessage());
            return true;
        }
        byte[] gridBytes = cap.grid().encode();
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Inspecting '" + cap.sourceLabel() + "'…");
        SpigotPlacementManager.runAsync(() -> {
            try {
                String json = NucleationCoreBridge.nativeInspectGrid(gridBytes);
                NucleationCoreUi.InspectReport rep = NucleationCoreUi.parseInspect(json);
                SpigotPlacementManager.runOnMain(() -> {
                    SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + rep.actionBar());
                    for (String line : rep.chatLines()) {
                        p.sendMessage(ChatColor.GRAY + line);
                    }
                    try {
                        if (NucleationCoreUi.parseJson(json) instanceof Map<?, ?> m) {
                            if (m.get("fingerprint") != null) {
                                p.sendMessage(ChatColor.DARK_GRAY + "  fp: " + m.get("fingerprint")
                                        + " · components: " + m.get("connectedComponents"));
                            }
                            if (m.get("redstone") instanceof Map<?, ?> rs) {
                                p.sendMessage(ChatColor.RED + "  redstone: " + ChatColor.GRAY
                                        + "wire=" + rs.get("wires") + " rep=" + rs.get("repeaters")
                                        + " cmp=" + rs.get("comparators") + " torch=" + rs.get("torches")
                                        + " pis=" + rs.get("pistons") + " obs=" + rs.get("observers")
                                        + " lamp=" + rs.get("lamps"));
                            }
                        }
                    } catch (IllegalArgumentException ignored) {
                    }
                });
            } catch (Throwable t) {
                reportError(p, "Inspect failed", t);
            }
        });
        return true;
    }

    // -------------------------------------------------------------------------
    // Pillar 6: DRC & Auto-Bus Router
    // -------------------------------------------------------------------------

    static boolean cmdDrc(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null || !requireCore(s)) return true;
        SpigotPlacementManager.CapturedGrid cap;
        try {
            cap = SpigotPlacementManager.captureSelectionOrRegion(p, args.length >= 2 ? args[1] : null);
        } catch (IllegalArgumentException e) {
            p.sendMessage(ChatColor.RED + "[Nucleation] " + e.getMessage());
            return true;
        }
        byte[] gridBytes = cap.grid().encode();
        SpigotPlacementManager.sendActionBar(p, ChatColor.AQUA + "Running DRC on '" + cap.sourceLabel() + "'…");
        SpigotPlacementManager.runAsync(() -> {
            try {
                String json = NucleationCoreBridge.nativeRunDrc(gridBytes);
                NucleationCoreUi.DrcReport rep = NucleationCoreUi.parseDrc(json);
                SpigotPlacementManager.runOnMain(() -> {
                    SpigotPlacementManager.sendActionBar(p,
                            (rep.clean() ? ChatColor.GREEN : ChatColor.RED) + rep.actionBar());
                    if (rep.clean()) {
                        SpigotPlacementManager.playSound(p, Sound.ENTITY_EXPERIENCE_ORB_PICKUP, 0.55f, 1.35f);
                        p.sendMessage(ChatColor.GREEN + "✓ DRC clean on '" + cap.sourceLabel()
                                + "' (" + rep.elapsedMs() + "ms).");
                        return;
                    }
                    SpigotPlacementManager.playSound(p, Sound.ENTITY_VILLAGER_NO, 0.45f, 1.0f);
                    p.sendMessage(ChatColor.RED + "⚠ DRC found " + Math.max(rep.count(), rep.issues().size())
                            + " issue(s) on '" + cap.sourceLabel() + "' (" + rep.elapsedMs() + "ms):");
                    int limit = Math.min(rep.issues().size(), 15);
                    for (int i = 0; i < limit; i++) {
                        NucleationCoreUi.DrcIssue iss = rep.issues().get(i);
                        ComponentBuilder cb = new ComponentBuilder("  [" + iss.kind() + "] ").color(ChatColor.RED)
                                .append("(" + iss.x() + "," + iss.y() + "," + iss.z() + ") ").color(ChatColor.WHITE)
                                .append(iss.detail() + " ").color(ChatColor.GRAY)
                                .append(SpigotPlacementManager.clickBtn(
                                        "TP", iss.tpCommand(), "Teleport to violation", ChatColor.AQUA));
                        p.spigot().sendMessage(cb.create());
                    }
                    if (rep.issues().size() > limit) {
                        p.sendMessage(ChatColor.DARK_GRAY + "  … and " + (rep.issues().size() - limit) + " more.");
                    }
                });
            } catch (Throwable t) {
                reportError(p, "DRC failed", t);
            }
        });
        return true;
    }

    static boolean cmdRoute(NucleationSpigotPlugin plugin, CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null) return true;
        String action = args.length >= 2 ? args[1].toLowerCase(Locale.ROOT) : "wand";
        switch (action) {
            case "wand" -> SpigotAutoBusWand.giveWand(p);
            case "clear" -> SpigotAutoBusWand.cmdClear(p);
            case "undo" -> SpigotAutoBusWand.cmdUndo(p);
            case "list" -> SpigotAutoBusWand.cmdList(p);
            case "swap" -> SpigotAutoBusWand.cmdSwap(p);
            case "go" -> {
                int margin = 8;
                boolean equalize = true;
                for (int i = 2; i < args.length; i++) {
                    String tok = args[i].toLowerCase(Locale.ROOT);
                    if (tok.startsWith("equalize:")) {
                        equalize = !"false".equals(tok.substring("equalize:".length()));
                    } else if (tok.startsWith("eq:")) {
                        equalize = !"false".equals(tok.substring("eq:".length()));
                    } else {
                        try {
                            margin = Integer.parseInt(tok);
                        } catch (NumberFormatException ignored) {
                        }
                    }
                }
                SpigotAutoBusWand.cmdGo(p, margin, equalize);
            }
            default -> p.sendMessage(ChatColor.RED + "Usage: /nuc route <wand|go [margin] [equalize:true|false]|clear|undo|list|swap>");
        }
        return true;
    }

    // -------------------------------------------------------------------------
    // Ghost Controls
    // -------------------------------------------------------------------------

    static boolean cmdRotate(CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null) return true;
        int deg = args.length >= 2 ? (int) tryParseDouble(args[1], 90) : 90;
        SpigotPlacementManager.rotate(p, deg);
        return true;
    }

    static boolean cmdNudge(CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null) return true;
        if (args.length < 4) {
            p.sendMessage(ChatColor.RED + "Usage: /nuc nudge <dx> <dy> <dz>");
            return true;
        }
        SpigotPlacementManager.nudge(p,
                Integer.parseInt(args[1]),
                Integer.parseInt(args[2]),
                Integer.parseInt(args[3]));
        return true;
    }

    static boolean cmdLock(CommandSender s) {
        Player p = requirePlayer(s);
        if (p == null) return true;
        SpigotPlacementManager.toggleLock(p);
        return true;
    }

    static boolean cmdConfirm(CommandSender s, String[] args) {
        Player p = requirePlayer(s);
        if (p == null) return true;
        boolean force = args.length >= 2 && "force".equalsIgnoreCase(args[1]);
        SpigotPlacementManager.confirm(p, force);
        return true;
    }

    static boolean cmdCancel(CommandSender s) {
        Player p = requirePlayer(s);
        if (p == null) return true;
        SpigotPlacementManager.cancel(p);
        return true;
    }

    static boolean cmdUndo(CommandSender s) {
        Player p = requirePlayer(s);
        if (p == null) return true;
        SpigotPlacementManager.undo(p);
        return true;
    }

    // -------------------------------------------------------------------------
    // Tab Completion & Helpers
    // -------------------------------------------------------------------------

    static List<String> tabComplete(NucleationSpigotPlugin plugin, String sub, String[] args) {
        return switch (sub) {
            case "load", "paste" -> args.length == 2 ? listInputFiles(plugin, ".schem", ".litematic", ".nbt", ".snbt", ".mcstructure", ".schematic") : List.of();
            case "voxelize" -> switch (args.length) {
                case 2 -> listInputFiles(plugin, ".glb", ".obj");
                case 3 -> List.of("24", "32", "48", "64", "96");
                case 4 -> NucleationPresets.listPaletteNames();
                case 5 -> List.of("0", "1", "2");
                default -> List.of();
            };
            case "save" -> switch (args.length) {
                case 2 -> List.of("build.schem", "build.litematic", "build.nbt");
                case 3 -> List.of("schem", "litematic", "nbt", "snbt", "mcstructure");
                default -> SpigotRegionManager.names();
            };
            case "export" -> switch (args.length) {
                case 2 -> List.of("build.glb", "build.usdz", "build.schem", "build.litematic");
                case 3 -> NucleationPresets.listExportFormats();
                default -> SpigotRegionManager.names();
            };
            case "normalize" -> args.length == 2 ? List.of("canonical", "registry_safe") : SpigotRegionManager.names();
            case "sdf" -> {
                if (args.length == 2) {
                    List<String> opts = new ArrayList<>();
                    opts.add("list");
                    opts.addAll(NucleationPresets.listSdfPresetNames());
                    yield opts;
                }
                if (args.length == 3) yield List.of("12", "16", "20", "24", "32");
                yield List.of();
            }
            case "shape" -> switch (args.length) {
                case 2 -> NucleationPresets.listShapeNames();
                case 3 -> List.of("6", "10", "16", "24");
                case 4 -> List.of("8", "12", "16", "24");
                case 5 -> List.of("false", "true");
                default -> List.of("quartz_block", "stone_bricks", "#26ebff");
            };
            case "palette" -> switch (args.length) {
                case 2 -> List.of("#1a2a6c", "#26ebff", "#ff5c6c", "obsidian");
                case 3 -> List.of("#26ebff", "#ffffff", "#ffb829", "prismarine");
                case 4 -> List.of("5", "7", "9", "12");
                case 5 -> NucleationPresets.listPaletteNames();
                case 6 -> List.of("true", "false");
                default -> List.of();
            };
            case "recolor" -> args.length == 2 ? NucleationPresets.listPaletteNames() : List.of("structures", "all", "tint:#26ebff");
            case "autostack", "stack" -> switch (args.length) {
                case 2 -> List.of("detect", "resize");
                case 3 -> "resize".equalsIgnoreCase(args[1]) ? List.of("0", "1", "2") : SpigotRegionManager.names();
                case 4 -> List.of("4", "8", "16", "32", "4x4", "8x4");
                default -> List.of();
            };
            case "diff" -> switch (args.length) {
                case 2, 3 -> {
                    List<String> opts = new ArrayList<>(SpigotRegionManager.names());
                    opts.add("sel");
                    opts.addAll(listInputFiles(plugin, ".schem", ".litematic", ".nbt"));
                    yield opts;
                }
                case 4 -> List.of("canonical", "exact", "palette");
                default -> List.of();
            };
            case "route", "autobus", "bus" -> SpigotAutoBusWand.tabComplete(args);
            case "rotate" -> List.of("90", "180", "270");
            case "confirm" -> List.of("force");
            case "inspect", "drc" -> SpigotRegionManager.names();
            default -> List.of();
        };
    }

    private static boolean isBoolToken(String s) {
        return "true".equalsIgnoreCase(s) || "false".equalsIgnoreCase(s) || "hollow".equalsIgnoreCase(s);
    }

    private static double tryParseDouble(String s, double def) {
        try {
            return Double.parseDouble(s);
        } catch (NumberFormatException e) {
            return def;
        }
    }

    private static ChatColor safeChatColor(String hex) {
        String norm = NucleationPresets.normalizeHexColor(hex);
        if (norm == null) return ChatColor.GRAY;
        try {
            return ChatColor.of(norm);
        } catch (IllegalArgumentException e) {
            return ChatColor.GRAY;
        }
    }

    private static void reportError(CommandSender s, String prefix, Throwable t) {
        String msg = t.getMessage() != null ? t.getMessage() : t.toString();
        SpigotPlacementManager.runOnMain(() -> {
            if (s instanceof Player p && p.isOnline()) {
                SpigotPlacementManager.sendActionBar(p, ChatColor.RED + prefix);
                SpigotPlacementManager.playSound(p, Sound.ENTITY_VILLAGER_NO, 0.5f, 1.0f);
            }
            s.sendMessage(ChatColor.RED + "[Nucleation] " + prefix + ": " + msg);
        });
    }
}
