package io.schemat.nucleation.tick;

import com.mojang.brigadier.exceptions.CommandSyntaxException;
import net.fabricmc.loader.api.FabricLoader;
import net.minecraft.commands.arguments.blocks.BlockStateParser;
import net.minecraft.core.BlockPos;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.DoubleTag;
import net.minecraft.nbt.FloatTag;
import net.minecraft.nbt.IntTag;
import net.minecraft.nbt.ListTag;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.NbtIo;
import net.minecraft.nbt.Tag;
import net.minecraft.nbt.TagParser;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.Rotation;
import net.minecraft.world.level.block.state.BlockState;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.TreeSet;
import java.util.stream.Stream;

/**
 * Multi-format lossless schematic loader for Minecraft 26.3 Fabric servers.
 *
 * <p>Reads {@code .snbt}, {@code .nbt} (vanilla Structure Block),
 * {@code .schem} (Sponge Schematic v2 &amp; v3), and {@code .litematic}
 * (Litematica) files from both {@code config/nucleation/structures/} and
 * {@code config/worldedit/schematics/}, with native MC 26.3 block-state
 * rotation ({@link BlockState#rotate(Rotation)}) and preview block sampling.
 */
public final class SchematicLoader {
    private static final String[] SUPPORTED_EXTS = {
            ".snbt", ".schem", ".schematic", ".litematic", ".nbt", ".mcstructure"
    };

    private SchematicLoader() {}

    public record BlockEntitySpec(int x, int y, int z, CompoundTag nbt) {}

    public record EntitySpec(double x, double y, double z, CompoundTag nbt) {}

    public record PreviewBlock(int x, int y, int z, BlockState state) {}

    public record LoadedSchematic(
            String displayName,
            Path sourcePath,
            boolean isSnbt,
            int sizeX,
            int sizeY,
            int sizeZ,
            BlockState[] states, // flat index: (y * sizeZ + z) * sizeX + x
            int nonAirCount,
            List<BlockEntitySpec> blockEntities,
            List<EntitySpec> entities
    ) {
        public BlockState stateAt(int x, int y, int z) {
            return states[(y * sizeZ + z) * sizeX + x];
        }

        public LoadedSchematic rotated(int quarterTurnsCW) {
            int q = Math.floorMod(quarterTurnsCW, 4);
            if (q == 0) {
                return this;
            }
            Rotation rot = switch (q) {
                case 1 -> Rotation.CLOCKWISE_90;
                case 2 -> Rotation.CLOCKWISE_180;
                case 3 -> Rotation.COUNTERCLOCKWISE_90;
                default -> Rotation.NONE;
            };
            int newSx = (q == 1 || q == 3) ? sizeZ : sizeX;
            int newSy = sizeY;
            int newSz = (q == 1 || q == 3) ? sizeX : sizeZ;
            BlockState[] out = new BlockState[newSx * newSy * newSz];
            for (int y = 0; y < sizeY; y++) {
                for (int z = 0; z < sizeZ; z++) {
                    for (int x = 0; x < sizeX; x++) {
                        BlockState st = states[(y * sizeZ + z) * sizeX + x];
                        int nx = rotateX(x, z, sizeX, sizeZ, q);
                        int nz = rotateZ(x, z, sizeX, sizeZ, q);
                        out[(y * newSz + nz) * newSx + nx] = st.isAir() ? st : st.rotate(rot);
                    }
                }
            }
            List<BlockEntitySpec> rotBes = new ArrayList<>(blockEntities.size());
            for (BlockEntitySpec be : blockEntities) {
                int nx = rotateX(be.x(), be.z(), sizeX, sizeZ, q);
                int nz = rotateZ(be.x(), be.z(), sizeX, sizeZ, q);
                rotBes.add(new BlockEntitySpec(nx, be.y(), nz, be.nbt().copy()));
            }
            List<EntitySpec> rotEnts = new ArrayList<>(entities.size());
            for (EntitySpec ent : entities) {
                double nx = rotateDoubleX(ent.x(), ent.z(), sizeX, sizeZ, q);
                double nz = rotateDoubleZ(ent.x(), ent.z(), sizeX, sizeZ, q);
                CompoundTag tag = ent.nbt().copy();
                ListTag rotTag = tag.getListOrEmpty("Rotation");
                if (rotTag.size() >= 2) {
                    float yaw = rotTag.getFloatOr(0, 0.0f) + q * 90.0f;
                    float pitch = rotTag.getFloatOr(1, 0.0f);
                    ListTag newRot = new ListTag();
                    newRot.add(FloatTag.valueOf(yaw));
                    newRot.add(FloatTag.valueOf(pitch));
                    tag.put("Rotation", newRot);
                }
                rotEnts.add(new EntitySpec(nx, ent.y(), nz, tag));
            }
            return new LoadedSchematic(
                    displayName, sourcePath, false, newSx, newSy, newSz, out, nonAirCount, rotBes, rotEnts
            );
        }

        /**
         * Samples up to {@code maxBlocks} visually representative non-air blocks
         * (prioritizing exposed surface blocks so large contraptions keep a crisp
         * recognizable 3D hologram silhouette without flooding client packets).
         */
        public List<PreviewBlock> samplePreviewBlocks(int maxBlocks) {
            if (nonAirCount <= 0 || maxBlocks <= 0) {
                return List.of();
            }
            List<PreviewBlock> surface = new ArrayList<>(Math.min(nonAirCount, 4096));
            List<PreviewBlock> interior = new ArrayList<>();
            for (int y = 0; y < sizeY; y++) {
                for (int z = 0; z < sizeZ; z++) {
                    for (int x = 0; x < sizeX; x++) {
                        BlockState st = states[(y * sizeZ + z) * sizeX + x];
                        if (st.isAir()) {
                            continue;
                        }
                        if (isExposed(x, y, z)) {
                            surface.add(new PreviewBlock(x, y, z, st));
                        } else if (surface.size() < maxBlocks) {
                            interior.add(new PreviewBlock(x, y, z, st));
                        }
                    }
                }
            }
            List<PreviewBlock> pool = surface.isEmpty() ? interior : surface;
            if (pool.size() <= maxBlocks) {
                return pool;
            }
            List<PreviewBlock> sampled = new ArrayList<>(maxBlocks);
            double step = (double) pool.size() / (double) maxBlocks;
            for (int i = 0; i < maxBlocks; i++) {
                sampled.add(pool.get((int) (i * step)));
            }
            return sampled;
        }

        private boolean isExposed(int x, int y, int z) {
            if (x == 0 || x == sizeX - 1 || y == 0 || y == sizeY - 1 || z == 0 || z == sizeZ - 1) {
                return true;
            }
            return stateAt(x + 1, y, z).isAir()
                    || stateAt(x - 1, y, z).isAir()
                    || stateAt(x, y + 1, z).isAir()
                    || stateAt(x, y - 1, z).isAir()
                    || stateAt(x, y, z + 1).isAir()
                    || stateAt(x, y, z - 1).isAir();
        }
    }

    private static int rotateX(int x, int z, int sx, int sz, int q) {
        return switch (q) {
            case 1 -> sz - 1 - z;
            case 2 -> sx - 1 - x;
            case 3 -> z;
            default -> x;
        };
    }

    private static int rotateZ(int x, int z, int sx, int sz, int q) {
        return switch (q) {
            case 1 -> x;
            case 2 -> sz - 1 - z;
            case 3 -> sx - 1 - x;
            default -> z;
        };
    }

    private static double rotateDoubleX(double x, double z, int sx, int sz, int q) {
        return switch (q) {
            case 1 -> sz - z;
            case 2 -> sx - x;
            case 3 -> z;
            default -> x;
        };
    }

    private static double rotateDoubleZ(double x, double z, int sx, int sz, int q) {
        return switch (q) {
            case 1 -> x;
            case 2 -> sz - z;
            case 3 -> sx - x;
            default -> z;
        };
    }

    public static List<Path> searchDirectories() {
        Path cfg = FabricLoader.getInstance().getConfigDir();
        Path game = FabricLoader.getInstance().getGameDir();
        return List.of(
                cfg.resolve("nucleation").resolve("structures"),
                cfg.resolve("worldedit").resolve("schematics"),
                game.resolve("schematics")
        );
    }

    public static List<String> listAvailableNames() {
        Set<String> names = new TreeSet<>(String.CASE_INSENSITIVE_ORDER);
        for (Path dir : searchDirectories()) {
            if (!Files.isDirectory(dir)) {
                continue;
            }
            try (Stream<Path> stream = Files.list(dir)) {
                stream.filter(Files::isRegularFile).forEach(p -> {
                    String fn = p.getFileName().toString();
                    String lower = fn.toLowerCase(Locale.ROOT);
                    for (String ext : SUPPORTED_EXTS) {
                        if (lower.endsWith(ext)) {
                            names.add(fn);
                            break;
                        }
                    }
                });
            } catch (IOException ignored) {
            }
        }
        return new ArrayList<>(names);
    }

    public static Path resolveFile(String query) {
        if (query == null || query.isBlank()) {
            return null;
        }
        // Prevent path traversal outside configured schematic dirs.
        String clean = query.trim();
        for (Path configured : searchDirectories()) {
            if (!Files.isDirectory(configured)) {
                continue;
            }
            Path dir = configured.toAbsolutePath().normalize();
            // An absolute query replaces dir altogether, so check the result, not the query.
            Path exact = dir.resolve(clean).normalize();
            if (!exact.startsWith(dir)) {
                return null;
            }
            if (Files.isRegularFile(exact)) {
                return exact;
            }
            for (String ext : SUPPORTED_EXTS) {
                Path withExt = dir.resolve(clean + ext).normalize();
                if (Files.isRegularFile(withExt)) {
                    return withExt;
                }
            }
        }
        return null;
    }

    public static String defaultRegionNameFor(Path file) {
        String fn = file.getFileName().toString();
        String lower = fn.toLowerCase(Locale.ROOT);
        for (String ext : SUPPORTED_EXTS) {
            if (lower.endsWith(ext)) {
                fn = fn.substring(0, fn.length() - ext.length());
                break;
            }
        }
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < fn.length() && sb.length() < 24; i++) {
            char c = fn.charAt(i);
            if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_') {
                sb.append(Character.toLowerCase(c));
            } else if (c == ' ' || c == '-' || c == '.') {
                if (sb.length() > 0 && sb.charAt(sb.length() - 1) != '_') {
                    sb.append('_');
                }
            }
        }
        String out = sb.toString();
        while (out.endsWith("_")) {
            out = out.substring(0, out.length() - 1);
        }
        return out.isEmpty() ? "paste" : out;
    }

    /**
     * Converts a packed Rust {@link NucleationBlockGrid} directly into a {@link LoadedSchematic},
     * caching block-state parsing per palette entry. Callers retain the grid's world origin via
     * {@link NucleationBlockGrid#originX()}, {@link NucleationBlockGrid#originY()}, and
     * {@link NucleationBlockGrid#originZ()}.
     */
    public static LoadedSchematic fromCoreGrid(String name, NucleationBlockGrid grid) {
        return fromCoreGrid(BuiltInRegistries.BLOCK, name, grid);
    }

    public static LoadedSchematic fromCoreGrid(ServerLevel level, String name, NucleationBlockGrid grid) {
        return fromCoreGrid(level.holderLookup(Registries.BLOCK), name, grid);
    }

    public static LoadedSchematic fromCoreGrid(
            HolderLookup<Block> blockLookup,
            String name,
            NucleationBlockGrid grid
    ) {
        int count = grid.blockCount();
        int sx = grid.sizeX();
        int sy = grid.sizeY();
        int sz = grid.sizeZ();
        if (count <= 0) {
            BlockState[] empty = new BlockState[]{ Blocks.AIR.defaultBlockState() };
            return new LoadedSchematic(name, null, false, 1, 1, 1, empty, 0, List.of(), List.of());
        }
        if (sx <= 0 || sy <= 0 || sz <= 0) {
            int maxDx = 0, maxDy = 0, maxDz = 0;
            for (int i = 0; i < count; i++) {
                maxDx = Math.max(maxDx, grid.dxAt(i));
                maxDy = Math.max(maxDy, grid.dyAt(i));
                maxDz = Math.max(maxDz, grid.dzAt(i));
            }
            sx = Math.max(1, maxDx + 1);
            sy = Math.max(1, maxDy + 1);
            sz = Math.max(1, maxDz + 1);
        }
        long total = (long) sx * (long) sy * (long) sz;
        if (total > 64_000_000L) {
            throw new IllegalArgumentException(
                    "Core grid dimensions exceed 64M-block safety limit (" + sx + "x" + sy + "x" + sz + ")");
        }

        BlockState[] parsedPalette = new BlockState[grid.paletteSize()];
        for (int i = 0; i < parsedPalette.length; i++) {
            parsedPalette[i] = parseStateDescriptor(grid.paletteEntry(i), blockLookup);
        }

        BlockState air = Blocks.AIR.defaultBlockState();
        BlockState[] states = new BlockState[(int) total];
        java.util.Arrays.fill(states, air);
        int nonAir = 0;
        for (int i = 0; i < count; i++) {
            int dx = grid.dxAt(i);
            int dy = grid.dyAt(i);
            int dz = grid.dzAt(i);
            if (dx < 0 || dx >= sx || dy < 0 || dy >= sy || dz < 0 || dz >= sz) {
                continue;
            }
            BlockState st = parsedPalette[grid.paletteIndexAt(i)];
            int idx = (dy * sz + dz) * sx + dx;
            if (states[idx].isAir() && !st.isAir()) {
                nonAir++;
            } else if (!states[idx].isAir() && st.isAir()) {
                nonAir--;
            }
            states[idx] = st;
        }
        return new LoadedSchematic(name, null, false, sx, sy, sz, states, nonAir, List.of(), List.of());
    }

    public static LoadedSchematic load(ServerLevel level, Path file) throws IOException {
        HolderLookup<Block> blockLookup = level.holderLookup(Registries.BLOCK);
        String fn = file.getFileName().toString();
        String lower = fn.toLowerCase(Locale.ROOT);
        if (lower.endsWith(".schematic") || lower.endsWith(".mcstructure")) {
            return loadViaCore(blockLookup, fn, file, null);
        }
        try {
            if (lower.endsWith(".snbt")) {
                String text = Files.readString(file, StandardCharsets.UTF_8);
                CompoundTag root;
                try {
                    root = TagParser.parseCompoundFully(text);
                } catch (CommandSyntaxException e) {
                    throw new IOException("Invalid SNBT in " + fn + ": " + e.getMessage(), e);
                }
                return parseStructureNbt(fn, file, true, root, blockLookup);
            }
            CompoundTag root = NbtIo.readCompressed(file, NbtAccounter.unlimitedHeap());
            if (lower.endsWith(".litematic") || root.contains("Regions")) {
                return parseLitematic(fn, file, root, blockLookup);
            }
            if (lower.endsWith(".schem")
                    || root.contains("Schematic")
                    || root.contains("BlockData")
                    || root.contains("Width")) {
                return parseSpongeSchem(fn, file, root, blockLookup);
            }
            return parseStructureNbt(fn, file, false, root, blockLookup);
        } catch (IOException | RuntimeException primaryErr) {
            if (NucleationCoreBridge.isAvailable()) {
                return loadViaCore(blockLookup, fn, file, primaryErr);
            }
            if (primaryErr instanceof IOException io) {
                throw io;
            }
            throw new IOException("Failed to load " + fn + ": " + primaryErr.getMessage(), primaryErr);
        }
    }

    private static LoadedSchematic loadViaCore(
            HolderLookup<Block> blockLookup,
            String fn,
            Path file,
            Throwable primaryErr
    ) throws IOException {
        if (!NucleationCoreBridge.isAvailable()) {
            throw new IOException("Native Nucleation Core library required to load " + fn);
        }
        try {
            byte[] gridBytes = NucleationCoreBridge.nativeLoadSchematic(file.toAbsolutePath().toString());
            NucleationBlockGrid grid = NucleationBlockGrid.decode(gridBytes);
            LoadedSchematic loaded = fromCoreGrid(blockLookup, fn, grid);
            return new LoadedSchematic(
                    fn,
                    file,
                    false,
                    loaded.sizeX(),
                    loaded.sizeY(),
                    loaded.sizeZ(),
                    loaded.states(),
                    loaded.nonAirCount(),
                    loaded.blockEntities(),
                    loaded.entities()
            );
        } catch (Throwable coreErr) {
            String msg = primaryErr != null
                    ? "Java loader failed (" + primaryErr.getMessage() + ") and Rust fallback failed (" + coreErr.getMessage() + ")"
                    : "Rust loader failed for " + fn + ": " + coreErr.getMessage();
            throw new IOException(msg, primaryErr != null ? primaryErr : coreErr);
        }
    }

    // -------------------------------------------------------------------------
    // Vanilla Structure (.snbt / .nbt)
    // -------------------------------------------------------------------------

    private static LoadedSchematic parseStructureNbt(
            String displayName,
            Path file,
            boolean isSnbt,
            CompoundTag root,
            HolderLookup<Block> blockLookup
    ) throws IOException {
        ListTag sizeTag = root.getListOrEmpty("size");
        if (sizeTag.size() < 3) {
            throw new IOException("Structure missing valid 'size' tag: " + displayName);
        }
        int sx = Math.max(1, sizeTag.getIntOr(0, 1));
        int sy = Math.max(1, sizeTag.getIntOr(1, 1));
        int sz = Math.max(1, sizeTag.getIntOr(2, 1));

        ListTag palTag = root.getListOrEmpty("palette");
        List<BlockState> palette = new ArrayList<>(palTag.size());
        for (int i = 0; i < palTag.size(); i++) {
            CompoundTag entry = palTag.getCompoundOrEmpty(i);
            palette.add(parseNbtBlockState(entry, blockLookup));
        }

        BlockState air = Blocks.AIR.defaultBlockState();
        BlockState[] states = new BlockState[sx * sy * sz];
        java.util.Arrays.fill(states, air);
        int nonAir = 0;
        List<BlockEntitySpec> blockEntities = new ArrayList<>();

        ListTag blocksTag = root.getListOrEmpty("blocks");
        for (int i = 0; i < blocksTag.size(); i++) {
            CompoundTag b = blocksTag.getCompoundOrEmpty(i);
            ListTag pos = b.getListOrEmpty("pos");
            if (pos.size() < 3) {
                continue;
            }
            int x = pos.getIntOr(0, -1);
            int y = pos.getIntOr(1, -1);
            int z = pos.getIntOr(2, -1);
            int sid = b.getIntOr("state", -1);
            if (x < 0 || x >= sx || y < 0 || y >= sy || z < 0 || z >= sz
                    || sid < 0 || sid >= palette.size()) {
                continue;
            }
            BlockState st = palette.get(sid);
            states[(y * sz + z) * sx + x] = st;
            if (!st.isAir()) {
                nonAir++;
            }
            CompoundTag beNbt = b.getCompoundOrEmpty("nbt");
            if (!beNbt.isEmpty()) {
                blockEntities.add(new BlockEntitySpec(x, y, z, normalizeLegacyBlockEntityNbt(beNbt.copy())));
            }
        }

        List<EntitySpec> entities = new ArrayList<>();
        ListTag entsTag = root.getListOrEmpty("entities");
        for (int i = 0; i < entsTag.size(); i++) {
            CompoundTag e = entsTag.getCompoundOrEmpty(i);
            ListTag pos = e.getListOrEmpty("pos");
            CompoundTag nbt = e.getCompoundOrEmpty("nbt");
            if (pos.size() >= 3 && !nbt.isEmpty()) {
                entities.add(new EntitySpec(
                        pos.getDoubleOr(0, 0.0),
                        pos.getDoubleOr(1, 0.0),
                        pos.getDoubleOr(2, 0.0),
                        nbt.copy()
                ));
            }
        }

        return new LoadedSchematic(
                displayName, file, isSnbt, sx, sy, sz, states, nonAir, blockEntities, entities
        );
    }

    // -------------------------------------------------------------------------
    // Sponge Schematic v2 & v3 (.schem)
    // -------------------------------------------------------------------------

    private static LoadedSchematic parseSpongeSchem(
            String displayName,
            Path file,
            CompoundTag rawRoot,
            HolderLookup<Block> blockLookup
    ) throws IOException {
        CompoundTag root = rawRoot.contains("Schematic")
                ? rawRoot.getCompoundOrEmpty("Schematic")
                : rawRoot;
        int sx = root.getShortOr("Width", (short) root.getIntOr("Width", 0)) & 0xFFFF;
        int sy = root.getShortOr("Height", (short) root.getIntOr("Height", 0)) & 0xFFFF;
        int sz = root.getShortOr("Length", (short) root.getIntOr("Length", 0)) & 0xFFFF;
        if (sx <= 0 || sy <= 0 || sz <= 0) {
            throw new IOException("Sponge schematic has invalid dimensions (" + sx + "x" + sy + "x" + sz + "): " + displayName);
        }

        boolean v3 = root.contains("Blocks");
        CompoundTag blocksContainer = v3 ? root.getCompoundOrEmpty("Blocks") : root;
        CompoundTag paletteTag = blocksContainer.getCompoundOrEmpty("Palette");
        byte[] blockData = blocksContainer.getByteArray(v3 ? "Data" : "BlockData").orElse(new byte[0]);

        Map<Integer, BlockState> palette = new HashMap<>(paletteTag.size() * 2 + 1);
        for (String stateStr : paletteTag.keySet()) {
            int idx = paletteTag.getIntOr(stateStr, -1);
            if (idx >= 0) {
                palette.put(idx, parseStateDescriptor(stateStr, blockLookup));
            }
        }

        BlockState air = Blocks.AIR.defaultBlockState();
        BlockState[] states = new BlockState[sx * sy * sz];
        java.util.Arrays.fill(states, air);

        int nonAir = 0;
        int cursor = 0;
        int total = sx * sy * sz;
        for (int idx = 0; idx < total && cursor < blockData.length; idx++) {
            int val = 0;
            int shift = 0;
            while (cursor < blockData.length) {
                int b = blockData[cursor++] & 0xFF;
                val |= (b & 0x7F) << shift;
                if ((b & 0x80) == 0) {
                    break;
                }
                shift += 7;
            }
            BlockState st = palette.getOrDefault(val, air);
            states[idx] = st;
            if (!st.isAir()) {
                nonAir++;
            }
        }

        List<BlockEntitySpec> blockEntities = new ArrayList<>();
        ListTag beList = blocksContainer.getListOrEmpty("BlockEntities");
        for (int i = 0; i < beList.size(); i++) {
            CompoundTag raw = beList.getCompoundOrEmpty(i);
            int[] posArr = raw.getIntArray("Pos").orElse(null);
            if (posArr == null || posArr.length < 3) {
                continue;
            }
            int bx = posArr[0], by = posArr[1], bz = posArr[2];
            if (bx < 0 || bx >= sx || by < 0 || by >= sy || bz < 0 || bz >= sz) {
                continue;
            }
            CompoundTag normalized;
            if (v3 && raw.contains("Data")) {
                normalized = raw.getCompoundOrEmpty("Data").copy();
                String id = raw.getStringOr("Id", "");
                if (!id.isEmpty() && !normalized.contains("id")) {
                    normalized.putString("id", id);
                }
            } else {
                normalized = raw.copy();
                String id = normalized.getStringOr("Id", "");
                if (!id.isEmpty()) {
                    normalized.putString("id", id);
                    normalized.remove("Id");
                }
                normalized.remove("Pos");
            }
            blockEntities.add(new BlockEntitySpec(bx, by, bz, normalizeLegacyBlockEntityNbt(normalized)));
        }

        List<EntitySpec> entities = new ArrayList<>();
        ListTag entList = root.getListOrEmpty("Entities");
        for (int i = 0; i < entList.size(); i++) {
            CompoundTag raw = entList.getCompoundOrEmpty(i);
            ListTag pos = raw.getListOrEmpty("Pos");
            if (pos.size() < 3) {
                continue;
            }
            double ex = pos.getDoubleOr(0, 0.0);
            double ey = pos.getDoubleOr(1, 0.0);
            double ez = pos.getDoubleOr(2, 0.0);
            CompoundTag normalized;
            if (v3 && raw.contains("Data")) {
                normalized = raw.getCompoundOrEmpty("Data").copy();
                String id = raw.getStringOr("Id", "");
                if (!id.isEmpty() && !normalized.contains("id")) {
                    normalized.putString("id", id);
                }
            } else {
                normalized = raw.copy();
                String id = normalized.getStringOr("Id", "");
                if (!id.isEmpty()) {
                    normalized.putString("id", id);
                    normalized.remove("Id");
                }
            }
            entities.add(new EntitySpec(ex, ey, ez, normalized));
        }

        return new LoadedSchematic(
                displayName, file, false, sx, sy, sz, states, nonAir, blockEntities, entities
        );
    }

    // -------------------------------------------------------------------------
    // Litematica (.litematic)
    // -------------------------------------------------------------------------

    private static LoadedSchematic parseLitematic(
            String displayName,
            Path file,
            CompoundTag root,
            HolderLookup<Block> blockLookup
    ) throws IOException {
        CompoundTag regions = root.getCompoundOrEmpty("Regions");
        if (regions.isEmpty()) {
            throw new IOException("Litematic has no 'Regions' entries: " + displayName);
        }

        int globalMinX = Integer.MAX_VALUE, globalMinY = Integer.MAX_VALUE, globalMinZ = Integer.MAX_VALUE;
        int globalMaxX = Integer.MIN_VALUE, globalMaxY = Integer.MIN_VALUE, globalMaxZ = Integer.MIN_VALUE;

        record RegionBox(String name, CompoundTag tag, int minX, int minY, int minZ, int sx, int sy, int sz) {}
        List<RegionBox> parsedRegions = new ArrayList<>();

        for (String rName : regions.keySet()) {
            CompoundTag r = regions.getCompoundOrEmpty(rName);
            CompoundTag pos = r.getCompoundOrEmpty("Position");
            CompoundTag size = r.getCompoundOrEmpty("Size");
            int px = pos.getIntOr("x", 0);
            int py = pos.getIntOr("y", 0);
            int pz = pos.getIntOr("z", 0);
            int rx = size.getIntOr("x", 0);
            int ry = size.getIntOr("y", 0);
            int rz = size.getIntOr("z", 0);
            if (rx == 0 || ry == 0 || rz == 0) {
                continue;
            }
            int minX = rx > 0 ? px : px + rx + 1;
            int minY = ry > 0 ? py : py + ry + 1;
            int minZ = rz > 0 ? pz : pz + rz + 1;
            int absX = Math.abs(rx);
            int absY = Math.abs(ry);
            int absZ = Math.abs(rz);
            globalMinX = Math.min(globalMinX, minX);
            globalMinY = Math.min(globalMinY, minY);
            globalMinZ = Math.min(globalMinZ, minZ);
            globalMaxX = Math.max(globalMaxX, minX + absX - 1);
            globalMaxY = Math.max(globalMaxY, minY + absY - 1);
            globalMaxZ = Math.max(globalMaxZ, minZ + absZ - 1);
            parsedRegions.add(new RegionBox(rName, r, minX, minY, minZ, absX, absY, absZ));
        }

        if (parsedRegions.isEmpty()) {
            throw new IOException("Litematic contains only empty regions: " + displayName);
        }

        int totalX = globalMaxX - globalMinX + 1;
        int totalY = globalMaxY - globalMinY + 1;
        int totalZ = globalMaxZ - globalMinZ + 1;
        BlockState air = Blocks.AIR.defaultBlockState();
        BlockState[] states = new BlockState[totalX * totalY * totalZ];
        java.util.Arrays.fill(states, air);

        List<BlockEntitySpec> blockEntities = new ArrayList<>();
        List<EntitySpec> entities = new ArrayList<>();

        for (RegionBox rb : parsedRegions) {
            CompoundTag r = rb.tag();
            ListTag palTag = r.getListOrEmpty("BlockStatePalette");
            List<BlockState> palette = new ArrayList<>(palTag.size());
            for (int i = 0; i < palTag.size(); i++) {
                palette.add(parseNbtBlockState(palTag.getCompoundOrEmpty(i), blockLookup));
            }
            long[] packed = r.getLongArray("BlockStates").orElse(new long[0]);
            int palSize = Math.max(1, palette.size());
            int bits = Math.max(2, 32 - Integer.numberOfLeadingZeros(palSize - 1));
            long mask = (1L << bits) - 1L;

            int ox = rb.minX() - globalMinX;
            int oy = rb.minY() - globalMinY;
            int oz = rb.minZ() - globalMinZ;

            long totalRegionBlocks = (long) rb.sx() * rb.sy() * rb.sz();
            for (long i = 0; i < totalRegionBlocks; i++) {
                long startBit = i * bits;
                int wordIdx = (int) (startBit >>> 6);
                int bitOff = (int) (startBit & 63L);
                if (wordIdx >= packed.length) {
                    break;
                }
                long rawVal;
                if (bitOff + bits <= 64) {
                    rawVal = (packed[wordIdx] >>> bitOff) & mask;
                } else {
                    long lo = packed[wordIdx] >>> bitOff;
                    long hi = (wordIdx + 1 < packed.length) ? (packed[wordIdx + 1] << (64 - bitOff)) : 0L;
                    rawVal = (lo | hi) & mask;
                }
                int sid = (int) rawVal;
                if (sid < 0 || sid >= palette.size()) {
                    continue;
                }
                BlockState st = palette.get(sid);
                if (st.isAir()) {
                    continue;
                }
                int lx = (int) (i % rb.sx());
                int lz = (int) ((i / rb.sx()) % rb.sz());
                int ly = (int) (i / ((long) rb.sx() * rb.sz()));
                int gx = ox + lx;
                int gy = oy + ly;
                int gz = oz + lz;
                states[(gy * totalZ + gz) * totalX + gx] = st;
            }

            ListTag tes = r.getListOrEmpty("TileEntities");
            for (int i = 0; i < tes.size(); i++) {
                CompoundTag te = tes.getCompoundOrEmpty(i);
                int tx = ox + te.getIntOr("x", -1);
                int ty = oy + te.getIntOr("y", -1);
                int tz = oz + te.getIntOr("z", -1);
                if (tx >= 0 && tx < totalX && ty >= 0 && ty < totalY && tz >= 0 && tz < totalZ) {
                    blockEntities.add(new BlockEntitySpec(tx, ty, tz, normalizeLegacyBlockEntityNbt(te.copy())));
                }
            }

            ListTag ents = r.getListOrEmpty("Entities");
            for (int i = 0; i < ents.size(); i++) {
                CompoundTag ent = ents.getCompoundOrEmpty(i);
                ListTag pos = ent.getListOrEmpty("Pos");
                if (pos.size() >= 3) {
                    entities.add(new EntitySpec(
                            ox + pos.getDoubleOr(0, 0.0),
                            oy + pos.getDoubleOr(1, 0.0),
                            oz + pos.getDoubleOr(2, 0.0),
                            ent.copy()
                    ));
                }
            }
        }

        int nonAir = 0;
        for (BlockState st : states) {
            if (!st.isAir()) {
                nonAir++;
            }
        }
        return new LoadedSchematic(
                displayName, file, false, totalX, totalY, totalZ, states, nonAir, blockEntities, entities
        );
    }

    // -------------------------------------------------------------------------
    // Legacy pre-1.20.5 BlockEntity / ItemStack NBT upgrade (Count -> count)
    // -------------------------------------------------------------------------

    /**
     * Upgrades pre-1.20.5 (DataVersion &lt; 3837) item stack NBT inside schematic
     * block entities so MC 26.3 preserves exact stack counts (critical for
     * comparator signal-strength ROM barrels, shulker boxes, hoppers, and
     * droppers in Sponge v2 / Litematica schematics).
     */
    private static CompoundTag normalizeLegacyBlockEntityNbt(CompoundTag tag) {
        normalizeLegacyItemList(tag, "Items");
        normalizeLegacyItemList(tag, "Inventory");
        normalizeLegacySingleItem(tag, "Book");
        normalizeLegacySingleItem(tag, "RecordItem");
        normalizeLegacySingleItem(tag, "item");
        return tag;
    }

    private static void normalizeLegacyItemList(CompoundTag parent, String key) {
        if (!parent.contains(key)) {
            return;
        }
        ListTag list = parent.getListOrEmpty(key);
        for (int i = 0; i < list.size(); i++) {
            CompoundTag item = list.getCompoundOrEmpty(i);
            normalizeLegacyItemStack(item);
        }
    }

    private static void normalizeLegacySingleItem(CompoundTag parent, String key) {
        if (!parent.contains(key)) {
            return;
        }
        CompoundTag item = parent.getCompoundOrEmpty(key);
        normalizeLegacyItemStack(item);
    }

    private static void normalizeLegacyItemStack(CompoundTag item) {
        if (item.isEmpty()) {
            return;
        }
        if (!item.contains("count") && item.contains("Count")) {
            int cnt = item.getIntOr("Count", item.getByteOr("Count", (byte) 1) & 0xFF);
            if (cnt <= 0) {
                cnt = 1;
            }
            item.putInt("count", cnt);
            item.remove("Count");
        }
        if (item.contains("tag")) {
            CompoundTag legacyTag = item.getCompoundOrEmpty("tag");
            if (legacyTag.contains("BlockEntityTag")) {
                normalizeLegacyBlockEntityNbt(legacyTag.getCompoundOrEmpty("BlockEntityTag"));
            }
        }
    }

    // -------------------------------------------------------------------------
    // Shared BlockState parsing
    // -------------------------------------------------------------------------

    private static BlockState parseNbtBlockState(CompoundTag entry, HolderLookup<Block> blockLookup) {
        String name = entry.getStringOr("Name", "minecraft:air");
        CompoundTag props = entry.getCompoundOrEmpty("Properties");
        if (props.isEmpty()) {
            return parseStateDescriptor(name, blockLookup);
        }
        StringBuilder sb = new StringBuilder(name).append('[');
        boolean first = true;
        for (String key : props.keySet()) {
            if (!first) {
                sb.append(',');
            }
            first = false;
            sb.append(key).append('=').append(props.getStringOr(key, ""));
        }
        sb.append(']');
        return parseStateDescriptor(sb.toString(), blockLookup);
    }

    private static BlockState parseStateDescriptor(String desc, HolderLookup<Block> blockLookup) {
        try {
            return BlockStateParser.parseForBlock(blockLookup, desc, false).blockState();
        } catch (CommandSyntaxException e) {
            int bracket = desc.indexOf('[');
            if (bracket > 0) {
                try {
                    return BlockStateParser.parseForBlock(blockLookup, desc.substring(0, bracket), false).blockState();
                } catch (CommandSyntaxException ignored) {
                }
            }
            return Blocks.AIR.defaultBlockState();
        }
    }
}
