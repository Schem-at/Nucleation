package io.schemat.nucleation.tick;

import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Deque;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.Supplier;
import net.md_5.bungee.api.ChatColor;
import net.md_5.bungee.api.ChatMessageType;
import net.md_5.bungee.api.chat.ClickEvent;
import net.md_5.bungee.api.chat.ComponentBuilder;
import net.md_5.bungee.api.chat.HoverEvent;
import net.md_5.bungee.api.chat.TextComponent;
import net.md_5.bungee.api.chat.hover.content.Text;
import org.bukkit.Bukkit;
import org.bukkit.ChunkSnapshot;
import org.bukkit.Color;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.Sound;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.block.Container;
import org.bukkit.block.data.BlockData;
import org.bukkit.block.structure.StructureRotation;
import org.bukkit.entity.BlockDisplay;
import org.bukkit.entity.Display;
import org.bukkit.entity.Player;
import org.bukkit.inventory.ItemStack;
import org.bukkit.scheduler.BukkitTask;
import org.bukkit.util.Transformation;
import org.bukkit.util.Vector;
import org.joml.Quaternionf;
import org.joml.Vector3f;

/**
 * 3D hologram ghost previewer ({@link BlockDisplay}), 10-deep lossless per-player
 * undo stack, fast {@link ChunkSnapshot} world capture, and shared daemon worker pool
 * for all non-blocking Nucleation Core operations on Spigot/Paper 1.21+.
 *
 * <p>All spawned display entities are marked {@code setPersistent(false)},
 * {@code setInvulnerable(true)}, and {@code setVisibleByDefault(false)} so they are
 * private to the owning player and never leak into chunk NBT on quit or shutdown.
 */
final class SpigotPlacementManager {
    static final int MAX_GHOST_DISPLAYS = 1024;
    static final int MAX_UNDO_DEPTH = 10;
    static final int BATCH_BLOCKS_PER_TICK = 4096;
    static final long MAX_CAPTURE_VOLUME = 67_108_864L;
    static final int MAX_CAPTURE_NON_AIR = 2_000_000;

    private static final Color CORNER_GLOW_COLOR = Color.fromRGB(0x26, 0xEB, 0xFF);
    private static final Color OVERLAY_GLOW_COLOR = Color.fromRGB(0xFF, 0xB8, 0x29);
    private static final Transformation BLOCK_TRANSFORM = new Transformation(
            new Vector3f(0.03f, 0.03f, 0.03f),
            new Quaternionf(),
            new Vector3f(0.94f, 0.94f, 0.94f),
            new Quaternionf()
    );
    private static final Transformation CORNER_TRANSFORM = new Transformation(
            new Vector3f(-0.08f, -0.08f, -0.08f),
            new Quaternionf(),
            new Vector3f(0.22f, 0.22f, 0.22f),
            new Quaternionf()
    );

    record CapturedGrid(World world, IntBox box, String sourceLabel, NucleationBlockGrid grid) {}

    /** {@code contents} is null for blocks that hold no items. */
    private record SavedBlock(int x, int y, int z, BlockData oldData, ItemStack[] contents) {}

    private record UndoEntry(String worldName, World worldRef, String label, long actionSeq, List<SavedBlock> blocks) {}

    private record BlockWrite(int x, int y, int z, BlockData data, ItemStack[] contents) {}

    /** Hookable in headless unit tests where {@link Bukkit#createBlockData} is not booted. */
    static java.util.function.Function<String, BlockData> blockDataParser = SpigotPlacementManager::parseBlockDataSafe;

    private static final class ActiveGhost {
        final UUID playerId;
        final String label;
        final World world;
        final NucleationBlockGrid grid;
        final boolean overlayOnly;
        int originX;
        int originY;
        int originZ;
        int rotationSteps;
        boolean locked;
        final List<BlockDisplay> displays = new ArrayList<>();
        final List<int[]> displayOffsets = new ArrayList<>();
        final List<BlockDisplay> corners = new ArrayList<>();
        int sampledBlocks;
        int totalBlocks;
        int skippedInvalid;
        int lastAnchorX = Integer.MIN_VALUE;
        int lastAnchorY = Integer.MIN_VALUE;
        int lastAnchorZ = Integer.MIN_VALUE;

        ActiveGhost(UUID playerId, String label, World world, NucleationBlockGrid grid,
                    int originX, int originY, int originZ, boolean locked, boolean overlayOnly) {
            this.playerId = playerId;
            this.label = label;
            this.world = world;
            this.grid = grid;
            this.originX = originX;
            this.originY = originY;
            this.originZ = originZ;
            this.locked = locked;
            this.overlayOnly = overlayOnly;
            this.totalBlocks = grid.blockCount();
        }

        int rotatedSizeX() {
            return (rotationSteps & 1) == 0 ? grid.sizeX() : grid.sizeZ();
        }

        int rotatedSizeZ() {
            return (rotationSteps & 1) == 0 ? grid.sizeZ() : grid.sizeX();
        }

        void destroy() {
            for (BlockDisplay bd : displays) {
                if (bd != null && bd.isValid()) {
                    bd.remove();
                }
            }
            displays.clear();
            displayOffsets.clear();
            for (BlockDisplay c : corners) {
                if (c != null && c.isValid()) {
                    c.remove();
                }
            }
            corners.clear();
        }
    }

    private static NucleationSpigotPlugin plugin;
    private static ExecutorService coreExec;
    private static BukkitTask followTask;
    private static final Map<UUID, ActiveGhost> ACTIVE_GHOSTS = new ConcurrentHashMap<>();
    private static final Map<UUID, Deque<UndoEntry>> UNDO_STACKS = new ConcurrentHashMap<>();

    private SpigotPlacementManager() {}

    static synchronized void init(NucleationSpigotPlugin owner) {
        plugin = owner;
        if (coreExec == null || coreExec.isShutdown()) {
            int threads = Math.max(2, Math.min(4, Runtime.getRuntime().availableProcessors() / 2));
            AtomicInteger idx = new AtomicInteger(1);
            coreExec = Executors.newFixedThreadPool(threads, r -> {
                Thread t = new Thread(r, "nucleation-core-" + idx.getAndIncrement());
                t.setDaemon(true);
                return t;
            });
        }
        if (followTask != null) {
            followTask.cancel();
        }
        followTask = Bukkit.getScheduler().runTaskTimer(owner, SpigotPlacementManager::tickFollowGhosts, 3L, 3L);
    }

    static synchronized void shutdownAll() {
        if (followTask != null) {
            followTask.cancel();
            followTask = null;
        }
        for (ActiveGhost g : ACTIVE_GHOSTS.values()) {
            g.destroy();
        }
        ACTIVE_GHOSTS.clear();
        UNDO_STACKS.clear();
        if (coreExec != null) {
            coreExec.shutdownNow();
            coreExec = null;
        }
    }

    static void onPlayerQuit(UUID playerId) {
        ActiveGhost g = ACTIVE_GHOSTS.remove(playerId);
        if (g != null) {
            g.destroy();
        }
        UNDO_STACKS.remove(playerId);
    }

    static boolean hasGhost(UUID playerId) {
        return ACTIVE_GHOSTS.containsKey(playerId);
    }

    static boolean hasActiveBusGhost(UUID playerId) {
        if (playerId == null) return false;
        ActiveGhost g = ACTIVE_GHOSTS.get(playerId);
        return g != null && AutoBusUndoDecision.isAutoBusLabel(g.label);
    }

    static long topBusUndoSeq(UUID playerId) {
        if (playerId == null) return -1L;
        Deque<UndoEntry> stack = UNDO_STACKS.get(playerId);
        if (stack == null || stack.isEmpty()) return -1L;
        UndoEntry top = stack.peek();
        return (top != null && AutoBusUndoDecision.isAutoBusLabel(top.label()))
                ? top.actionSeq()
                : -1L;
    }

    static int undoDepth(UUID playerId) {
        if (playerId == null) return 0;
        Deque<UndoEntry> stack = UNDO_STACKS.get(playerId);
        return stack == null ? 0 : stack.size();
    }

    static int activeGhostEntityCount(UUID playerId) {
        ActiveGhost g = ACTIVE_GHOSTS.get(playerId);
        return g == null ? 0 : (g.displays.size() + g.corners.size());
    }

    /** Submits heavy Rust core work onto the shared non-blocking daemon pool. */
    static void runAsync(Runnable task) {
        ExecutorService exec = coreExec;
        if (exec == null || exec.isShutdown()) {
            init(plugin);
            exec = coreExec;
        }
        exec.execute(task);
    }

    /** Marshals a supplier onto the Bukkit main thread safely (runs inline if already primary). */
    static <T> CompletableFuture<T> callOnMain(Supplier<T> supplier) {
        if (Bukkit.isPrimaryThread()) {
            try {
                return CompletableFuture.completedFuture(supplier.get());
            } catch (Throwable t) {
                CompletableFuture<T> failed = new CompletableFuture<>();
                failed.completeExceptionally(t);
                return failed;
            }
        }
        CompletableFuture<T> fut = new CompletableFuture<>();
        Bukkit.getScheduler().runTask(plugin, () -> {
            try {
                fut.complete(supplier.get());
            } catch (Throwable t) {
                fut.completeExceptionally(t);
            }
        });
        return fut;
    }

    /** Blocks caller thread (never primary thread!) for a main-thread result. */
    static <T> T getOnMain(Supplier<T> supplier, long timeoutSeconds) throws Exception {
        if (Bukkit.isPrimaryThread()) {
            return supplier.get();
        }
        return callOnMain(supplier).get(timeoutSeconds, TimeUnit.SECONDS);
    }

    static void runOnMain(Runnable runnable) {
        if (Bukkit.isPrimaryThread()) {
            runnable.run();
        } else if (plugin != null && plugin.isEnabled()) {
            Bukkit.getScheduler().runTask(plugin, runnable);
        }
    }

    // -------------------------------------------------------------------------
    // Fast World Capture (ChunkSnapshot + Palette Deduplication)
    // -------------------------------------------------------------------------

    static CapturedGrid captureSelectionOrRegion(Player player, String explicitRegionName) {
        if (explicitRegionName != null && !explicitRegionName.isBlank()) {
            if ("sel".equalsIgnoreCase(explicitRegionName) || "selection".equalsIgnoreCase(explicitRegionName)) {
                IntBox sel = WorldEditHook.isPresent() ? WorldEditHook.getSelection(player) : null;
                if (sel == null) {
                    throw new IllegalArgumentException("No active WorldEdit selection found (use //pos1 and //pos2).");
                }
                return captureBox(player.getWorld(), sel, "selection");
            }
            SpigotRegionEngine r = SpigotRegionManager.get(explicitRegionName);
            if (r == null) {
                throw new IllegalArgumentException("Unknown region '" + explicitRegionName + "'.");
            }
            return captureRegionFor(player, r);
        }
        if (WorldEditHook.isPresent()) {
            IntBox sel = WorldEditHook.getSelection(player);
            if (sel != null) {
                return captureBox(player.getWorld(), sel, "selection");
            }
        }
        SpigotRegionEngine r = SpigotRegionManager.resolveTarget(null, player);
        if (r != null && r.getWorld() != null) {
            return captureRegionFor(player, r);
        }
        throw new IllegalArgumentException(
                "Select a WorldEdit region (//pos1 & //pos2) or stand inside / name a bound Nucleation region.");
    }

    /** Copies a region on behalf of {@code player}, who must be allowed to control it. */
    static CapturedGrid captureRegionFor(Player player, SpigotRegionEngine r) {
        PlotSquaredHook.requireRegionControl(player, r, plugin.getPluginConfig());
        return captureRegion(r);
    }

    static CapturedGrid captureRegion(SpigotRegionEngine r) {
        World world = r.getWorld();
        if (world == null) {
            throw new IllegalArgumentException("World '" + r.getWorldName() + "' is not loaded.");
        }
        return captureBox(world, r.getBox(), r.getName());
    }

    static CapturedGrid captureBox(World world, IntBox box, String label) {
        if (world == null || box == null) {
            throw new IllegalArgumentException("World and bounding box are required.");
        }
        long vol = box.volume();
        if (vol > MAX_CAPTURE_VOLUME) {
            throw new IllegalArgumentException(String.format(
                    Locale.ROOT, "Volume %,d blocks exceeds capture safety limit (%,d).",
                    vol, MAX_CAPTURE_VOLUME));
        }

        int minX = box.minX();
        int maxX = box.maxX();
        int minY = Math.max(world.getMinHeight(), box.minY());
        int maxY = Math.min(world.getMaxHeight() - 1, box.maxY());
        int minZ = box.minZ();
        int maxZ = box.maxZ();
        if (maxY < minY) {
            throw new IllegalArgumentException("Bounding box lies completely outside world height limits.");
        }

        int sizeX = maxX - minX + 1;
        int sizeY = maxY - minY + 1;
        int sizeZ = maxZ - minZ + 1;

        Map<String, Integer> palMap = new HashMap<>(64);
        List<String> palList = new ArrayList<>(64);
        Map<BlockData, Integer> bdCache = new HashMap<>(64);
        int[] blocks = new int[Math.min(4096, (int) Math.min(vol, 1_000_000L)) * 4];
        int count = 0;

        int minCx = minX >> 4;
        int maxCx = maxX >> 4;
        int minCz = minZ >> 4;
        int maxCz = maxZ >> 4;

        int minSectionY = minY >> 4;
        int maxSectionY = maxY >> 4;
        int worldMinSection = world.getMinHeight() >> 4;

        for (int cx = minCx; cx <= maxCx; cx++) {
            int bxStart = Math.max(minX, cx << 4);
            int bxEnd = Math.min(maxX, (cx << 4) + 15);
            for (int cz = minCz; cz <= maxCz; cz++) {
                int bzStart = Math.max(minZ, cz << 4);
                int bzEnd = Math.min(maxZ, (cz << 4) + 15);
                ChunkSnapshot snap = world.getChunkAt(cx, cz).getChunkSnapshot(false, false, false);
                for (int sy = minSectionY; sy <= maxSectionY; sy++) {
                    if (snap.isSectionEmpty(sy - worldMinSection)) {
                        continue;
                    }
                    int byStart = Math.max(minY, sy << 4);
                    int byEnd = Math.min(maxY, (sy << 4) + 15);
                    for (int y = byStart; y <= byEnd; y++) {
                        int dy = y - minY;
                        for (int x = bxStart; x <= bxEnd; x++) {
                            int lx = x & 15;
                            int dx = x - minX;
                            for (int z = bzStart; z <= bzEnd; z++) {
                                int lz = z & 15;
                                BlockData bd = snap.getBlockData(lx, y, lz);
                                Material m = bd.getMaterial();
                                if (m == Material.AIR || m == Material.CAVE_AIR || m == Material.VOID_AIR) {
                                    continue;
                                }
                                if (count >= MAX_CAPTURE_NON_AIR) {
                                    throw new IllegalArgumentException(String.format(
                                            Locale.ROOT, "Non-air block count exceeded safety limit (%,d).",
                                            MAX_CAPTURE_NON_AIR));
                                }
                                Integer palIdx = bdCache.get(bd);
                                if (palIdx == null) {
                                    String str = bd.getAsString(true);
                                    palIdx = palMap.get(str);
                                    if (palIdx == null) {
                                        palIdx = palList.size();
                                        palMap.put(str, palIdx);
                                        palList.add(str);
                                    }
                                    bdCache.put(bd, palIdx);
                                }
                                if ((count + 1) * 4 > blocks.length) {
                                    int newLen = (int) Math.min(
                                            (long) MAX_CAPTURE_NON_AIR * 4L,
                                            Math.max((long) blocks.length * 2L, (long) (count + 1) * 4L));
                                    int[] grown = new int[newLen];
                                    System.arraycopy(blocks, 0, grown, 0, count * 4);
                                    blocks = grown;
                                }
                                int base = count * 4;
                                blocks[base] = dx;
                                blocks[base + 1] = dy;
                                blocks[base + 2] = z - minZ;
                                blocks[base + 3] = palIdx;
                                count++;
                            }
                        }
                    }
                }
            }
        }

        int[] trimmed = new int[count * 4];
        System.arraycopy(blocks, 0, trimmed, 0, count * 4);
        IntBox clampedBox = new IntBox(minX, minY, minZ, maxX, maxY, maxZ);
        NucleationBlockGrid grid = NucleationBlockGrid.fromBlocks(
                minX, minY, minZ, sizeX, sizeY, sizeZ,
                palList.toArray(String[]::new),
                trimmed,
                "{\"source\":\"" + NucleationPresets.jsonEscape(label) + "\"}"
        );
        return new CapturedGrid(world, clampedBox, label, grid);
    }

    // -------------------------------------------------------------------------
    // 3D Hologram Ghost Spawning (Anchored & Pinned In-Place)
    // -------------------------------------------------------------------------

    /** Spawns a player-following 3D hologram preview in front of {@code player}. */
    static void startGhost(Player player, String label, NucleationBlockGrid grid) {
        if (player == null || grid == null) return;
        runOnMain(() -> {
            if (!player.isOnline()) return;
            if (grid.blockCount() == 0) {
                sendActionBar(player, ChatColor.YELLOW + "⚠ Preview '" + label + "' is empty (0 blocks)");
                playSound(player, Sound.ENTITY_VILLAGER_NO, 0.5f, 1.0f);
                return;
            }
            Location anchor = computeFollowAnchor(player, grid.sizeX(), grid.sizeY(), grid.sizeZ());
            spawnGhostInternal(player, label, grid, player.getWorld(),
                    anchor.getBlockX(), anchor.getBlockY(), anchor.getBlockZ(),
                    false, false);
            sendConfirmBar(player,
                    ChatColor.AQUA + "✦ Hologram " + ChatColor.WHITE + ChatColor.BOLD + label
                            + ChatColor.GRAY + " (" + grid.blockCount() + " blks, "
                            + grid.sizeX() + "×" + grid.sizeY() + "×" + grid.sizeZ() + ")",
                    false);
        });
    }

    /** Spawns a pinned, exact-coordinate 3D hologram preview (Auto-Stack, Auto-Bus, Recolor, Normalize, Diff). */
    static void startGhostAt(Player player, String label, NucleationBlockGrid grid,
                             World world, int originX, int originY, int originZ) {
        startGhostAt(player, label, grid, world, originX, originY, originZ, false);
    }

    static void startGhostAt(Player player, String label, NucleationBlockGrid grid,
                             World world, int originX, int originY, int originZ, boolean overlayOnly) {
        if (player == null || grid == null || world == null) return;
        runOnMain(() -> {
            if (!player.isOnline()) return;
            if (grid.blockCount() == 0) {
                sendActionBar(player, ChatColor.YELLOW + "⚠ Preview '" + label + "' has 0 changed blocks");
                playSound(player, Sound.BLOCK_NOTE_BLOCK_CHIME, 0.45f, 1.2f);
                return;
            }
            spawnGhostInternal(player, label, grid, world, originX, originY, originZ, true, overlayOnly);
        });
    }

    static void spawnGhostInternal(Player player, String label, NucleationBlockGrid grid,
                                   World world, int originX, int originY, int originZ,
                                   boolean locked, boolean overlayOnly) {
        ActiveGhost old = ACTIVE_GHOSTS.remove(player.getUniqueId());
        if (old != null) {
            old.destroy();
        }
        ActiveGhost ghost = new ActiveGhost(
                player.getUniqueId(), label, world, grid, originX, originY, originZ, locked, overlayOnly);
        ghost.lastAnchorX = originX;
        ghost.lastAnchorY = originY;
        ghost.lastAnchorZ = originZ;
        ACTIVE_GHOSTS.put(player.getUniqueId(), ghost);
        rebuildDisplays(player, ghost);
        playSound(player, Sound.BLOCK_NOTE_BLOCK_CHIME, 0.55f, 1.35f);

        String sampleNote = ghost.sampledBlocks < ghost.totalBlocks
                ? " (showing " + ghost.sampledBlocks + "/" + ghost.totalBlocks + ")"
                : "";
        sendActionBar(player, ChatColor.AQUA + "✦ " + label + " · " + ghost.totalBlocks + " blks"
                + sampleNote + (locked ? " · PINNED" : " · FOLLOWING"));
    }

    private static void rebuildDisplays(Player player, ActiveGhost ghost) {
        ghost.destroy();
        World world = ghost.world;
        NucleationBlockGrid grid = ghost.grid;
        int total = grid.blockCount();
        if (total == 0) return;

        int palSize = grid.paletteSize();
        BlockData[] palData = new BlockData[palSize];
        for (int i = 0; i < palSize; i++) {
            BlockData parsed = blockDataParser.apply(grid.paletteEntry(i));
            if (parsed != null && ghost.rotationSteps != 0) {
                parsed = rotateBlockData(parsed, ghost.rotationSteps);
            }
            palData[i] = parsed;
        }

        int sx = grid.sizeX();
        int sz = grid.sizeZ();
        int rot = ghost.rotationSteps & 3;
        int targetCount = Math.min(total, MAX_GHOST_DISPLAYS);
        Display.Brightness fullBright = new Display.Brightness(15, 15);
        int skipped = 0;

        for (int i = 0; i < targetCount; i++) {
            int bi = targetCount == total ? i : (int) ((long) i * total / targetCount);
            int palIdx = grid.paletteIndexAt(bi);
            BlockData bd = palData[palIdx];
            if (bd == null) {
                skipped++;
                continue;
            }
            int dx = grid.dxAt(bi);
            int dy = grid.dyAt(bi);
            int dz = grid.dzAt(bi);
            int rx;
            int rz;
            switch (rot) {
                case 1 -> { rx = sz - 1 - dz; rz = dx; }
                case 2 -> { rx = sx - 1 - dx; rz = sz - 1 - dz; }
                case 3 -> { rx = dz; rz = sx - 1 - dx; }
                default -> { rx = dx; rz = dz; }
            }
            Location loc = new Location(world, ghost.originX + rx, ghost.originY + dy, ghost.originZ + rz);
            final BlockData displayData = bd;
            BlockDisplay ent = world.spawn(loc, BlockDisplay.class, e -> {
                e.setBlock(displayData);
                e.setPersistent(false);
                e.setInvulnerable(true);
                e.setGravity(false);
                e.setSilent(true);
                e.setVisibleByDefault(false);
                e.setTransformation(BLOCK_TRANSFORM);
                e.setBrightness(fullBright);
                e.setTeleportDuration(2);
                e.setViewRange(2.0f);
                if (ghost.overlayOnly) {
                    e.setGlowing(true);
                    e.setGlowColorOverride(OVERLAY_GLOW_COLOR);
                }
            });
            if (plugin != null) {
                player.showEntity(plugin, ent);
            }
            ghost.displays.add(ent);
            ghost.displayOffsets.add(new int[]{rx, dy, rz});
        }

        ghost.sampledBlocks = ghost.displays.size();
        ghost.skippedInvalid = skipped;

        // 8 crisp glowing cyan corner markers outlining the bounding box
        int rsx = Math.max(1, ghost.rotatedSizeX());
        int rsy = Math.max(1, grid.sizeY());
        int rsz = Math.max(1, ghost.rotatedSizeZ());
        BlockData markerData = blockDataParser.apply(
                ghost.overlayOnly ? "minecraft:orange_concrete" : "minecraft:light_blue_concrete");
        Color glowCol = ghost.overlayOnly ? OVERLAY_GLOW_COLOR : CORNER_GLOW_COLOR;
        int[][] corners = {
                {0, 0, 0}, {rsx, 0, 0}, {0, 0, rsz}, {rsx, 0, rsz},
                {0, rsy, 0}, {rsx, rsy, 0}, {0, rsy, rsz}, {rsx, rsy, rsz}
        };
        for (int[] c : corners) {
            Location loc = new Location(world, ghost.originX + c[0], ghost.originY + c[1], ghost.originZ + c[2]);
            BlockDisplay ent = world.spawn(loc, BlockDisplay.class, e -> {
                if (markerData != null) {
                    e.setBlock(markerData);
                }
                e.setPersistent(false);
                e.setInvulnerable(true);
                e.setGravity(false);
                e.setSilent(true);
                e.setVisibleByDefault(false);
                e.setTransformation(CORNER_TRANSFORM);
                e.setBrightness(fullBright);
                e.setGlowing(true);
                e.setGlowColorOverride(glowCol);
                e.setTeleportDuration(2);
                e.setViewRange(2.0f);
            });
            if (plugin != null) {
                player.showEntity(plugin, ent);
            }
            ghost.corners.add(ent);
        }
    }

    private static void teleportGhost(ActiveGhost ghost) {
        World world = ghost.world;
        for (int i = 0, n = ghost.displays.size(); i < n; i++) {
            BlockDisplay ent = ghost.displays.get(i);
            if (ent == null || !ent.isValid()) continue;
            int[] off = ghost.displayOffsets.get(i);
            ent.teleport(new Location(world, ghost.originX + off[0], ghost.originY + off[1], ghost.originZ + off[2]));
        }
        int rsx = Math.max(1, ghost.rotatedSizeX());
        int rsy = Math.max(1, ghost.grid.sizeY());
        int rsz = Math.max(1, ghost.rotatedSizeZ());
        int[][] corners = {
                {0, 0, 0}, {rsx, 0, 0}, {0, 0, rsz}, {rsx, 0, rsz},
                {0, rsy, 0}, {rsx, rsy, 0}, {0, rsy, rsz}, {rsx, rsy, rsz}
        };
        for (int i = 0; i < ghost.corners.size() && i < corners.length; i++) {
            BlockDisplay c = ghost.corners.get(i);
            if (c == null || !c.isValid()) continue;
            int[] off = corners[i];
            c.teleport(new Location(world, ghost.originX + off[0], ghost.originY + off[1], ghost.originZ + off[2]));
        }
    }

    private static void tickFollowGhosts() {
        if (ACTIVE_GHOSTS.isEmpty()) return;
        for (ActiveGhost g : ACTIVE_GHOSTS.values()) {
            if (g.locked) continue;
            Player p = Bukkit.getPlayer(g.playerId);
            if (p == null || !p.isOnline()) continue;
            if (!p.getWorld().equals(g.world)) {
                g.locked = true;
                continue;
            }
            Location anchor = computeFollowAnchor(p, g.rotatedSizeX(), g.grid.sizeY(), g.rotatedSizeZ());
            int ax = anchor.getBlockX();
            int ay = anchor.getBlockY();
            int az = anchor.getBlockZ();
            if (ax != g.lastAnchorX || ay != g.lastAnchorY || az != g.lastAnchorZ) {
                g.originX = ax;
                g.originY = ay;
                g.originZ = az;
                g.lastAnchorX = ax;
                g.lastAnchorY = ay;
                g.lastAnchorZ = az;
                teleportGhost(g);
            }
        }
    }

    private static Location computeFollowAnchor(Player player, int sizeX, int sizeY, int sizeZ) {
        Location eye = player.getEyeLocation();
        Vector dir = eye.getDirection().setY(0);
        if (dir.lengthSquared() < 1e-4) {
            dir = new Vector(0, 0, 1);
        } else {
            dir.normalize();
        }
        int maxHoriz = Math.max(sizeX, sizeZ);
        double dist = Math.max(4.5, Math.min(48.0, maxHoriz * 0.5 + sizeY * 0.7 + 3.5));
        int cx = (int) Math.floor(eye.getX() + dir.getX() * dist);
        int cz = (int) Math.floor(eye.getZ() + dir.getZ() * dist);
        int oy = player.getLocation().getBlockY();
        return new Location(player.getWorld(), cx - sizeX / 2, oy, cz - sizeZ / 2);
    }

    // -------------------------------------------------------------------------
    // Player Manipulation: Rotate / Nudge / Lock / Confirm / Cancel / Undo
    // -------------------------------------------------------------------------

    static void rotate(Player player, int degrees) {
        ActiveGhost g = ACTIVE_GHOSTS.get(player.getUniqueId());
        if (g == null) {
            String msg = "No active ghost preview to rotate. Spawn one with /nuc sdf, /nuc shape, or /nuc load.";
            sendActionBar(player, ChatColor.YELLOW + "No active ghost preview");
            player.sendMessage(ChatColor.YELLOW + "[Nucleation] " + msg);
            playSound(player, Sound.ENTITY_VILLAGER_NO, 0.45f, 1.0f);
            return;
        }
        int norm = ((degrees % 360) + 360) % 360;
        if (norm == 0) {
            int curDeg = g.rotationSteps * 90;
            sendActionBar(player, ChatColor.AQUA + "↻ Preview '" + g.label + "' is at " + curDeg + "°");
            player.sendMessage(ChatColor.AQUA + "[Nucleation] Preview '" + g.label + "' is already at " + curDeg
                    + "°. Pass 90, 180, or 270 to rotate.");
            return;
        }
        int steps = Math.round(norm / 90.0f) & 3;
        if (steps == 0) steps = 1;
        g.rotationSteps = (g.rotationSteps + steps) & 3;
        if (!g.locked) {
            Location anchor = computeFollowAnchor(player, g.rotatedSizeX(), g.grid.sizeY(), g.rotatedSizeZ());
            g.originX = anchor.getBlockX();
            g.originY = anchor.getBlockY();
            g.originZ = anchor.getBlockZ();
            g.lastAnchorX = g.originX;
            g.lastAnchorY = g.originY;
            g.lastAnchorZ = g.originZ;
        }
        rebuildDisplays(player, g);
        int deg = g.rotationSteps * 90;
        playSound(player, Sound.UI_BUTTON_CLICK, 0.55f, 1.25f);
        sendActionBar(player, ChatColor.AQUA + "↻ Rotated preview to " + deg + "°");
        player.sendMessage(ChatColor.AQUA + "↻ Rotated preview to " + deg + "°"
                + ChatColor.GRAY + " (" + g.label + ", "
                + g.rotatedSizeX() + "×" + g.grid.sizeY() + "×" + g.rotatedSizeZ() + ")");
    }

    static void nudge(Player player, int dx, int dy, int dz) {
        ActiveGhost g = ACTIVE_GHOSTS.get(player.getUniqueId());
        if (g == null) {
            sendActionBar(player, ChatColor.YELLOW + "No active ghost preview");
            return;
        }
        g.locked = true;
        g.originX += dx;
        g.originY += dy;
        g.originZ += dz;
        teleportGhost(g);
        playSound(player, Sound.UI_BUTTON_CLICK, 0.5f, 1.1f);
        sendActionBar(player, ChatColor.AQUA + "⇕ Nudged '" + g.label + "' → ("
                + g.originX + ", " + g.originY + ", " + g.originZ + ") [LOCKED]");
    }

    static void toggleLock(Player player) {
        ActiveGhost g = ACTIVE_GHOSTS.get(player.getUniqueId());
        if (g == null) {
            sendActionBar(player, ChatColor.YELLOW + "No active ghost preview");
            return;
        }
        g.locked = !g.locked;
        playSound(player, Sound.UI_BUTTON_CLICK, 0.55f, g.locked ? 0.9f : 1.4f);
        sendActionBar(player, (g.locked ? ChatColor.GOLD + "🔒 Locked '" : ChatColor.GREEN + "🔓 Following '")
                + g.label + "' at (" + g.originX + ", " + g.originY + ", " + g.originZ + ")");
    }

    static void cancel(Player player) {
        ActiveGhost g = ACTIVE_GHOSTS.remove(player.getUniqueId());
        if (g == null) {
            sendActionBar(player, ChatColor.GRAY + "No active ghost preview to cancel");
            return;
        }
        g.destroy();
        if (AutoBusUndoDecision.isAutoBusLabel(g.label)) {
            SpigotAutoBusWand.clearFailedMarkers(player.getUniqueId());
        }
        playSound(player, Sound.UI_BUTTON_CLICK, 0.5f, 0.7f);
        sendActionBar(player, ChatColor.GRAY + "✕ Cancelled preview '" + g.label + "'");
    }

    static void confirm(Player player, boolean forceOverlay) {
        ActiveGhost g = ACTIVE_GHOSTS.get(player.getUniqueId());
        if (g == null) {
            sendActionBar(player, ChatColor.YELLOW + "No active ghost preview to confirm");
            playSound(player, Sound.ENTITY_VILLAGER_NO, 0.45f, 1.0f);
            return;
        }
        if (g.overlayOnly && !forceOverlay) {
            player.sendMessage(ChatColor.YELLOW + "[Nucleation] '" + g.label
                    + "' is a stained-glass diff overlay — run " + ChatColor.WHITE + "/nuc cancel"
                    + ChatColor.YELLOW + " to dismiss, or " + ChatColor.WHITE + "/nuc confirm force"
                    + ChatColor.YELLOW + " to place the glass.");
            playSound(player, Sound.ENTITY_VILLAGER_NO, 0.45f, 1.0f);
            return;
        }
        World world = g.world;
        NucleationBlockGrid grid = g.grid;
        boolean sideways = (g.rotationSteps & 1) == 1;
        IntBox area = new IntBox(g.originX, g.originY, g.originZ,
                g.originX + (sideways ? grid.sizeZ() : grid.sizeX()) - 1,
                g.originY + grid.sizeY() - 1,
                g.originZ + (sideways ? grid.sizeX() : grid.sizeZ()) - 1);
        if (isDenied(player, world, area)) {
            return;
        }
        ACTIVE_GHOSTS.remove(player.getUniqueId());
        g.destroy();

        int palSize = grid.paletteSize();
        BlockData[] palData = new BlockData[palSize];
        for (int i = 0; i < palSize; i++) {
            BlockData bd = blockDataParser.apply(grid.paletteEntry(i));
            if (bd != null && g.rotationSteps != 0) {
                bd = rotateBlockData(bd, g.rotationSteps);
            }
            palData[i] = bd;
        }

        int sx = grid.sizeX();
        int sz = grid.sizeZ();
        int rot = g.rotationSteps & 3;
        int minY = world.getMinHeight();
        int maxY = world.getMaxHeight();
        int n = grid.blockCount();

        List<BlockWrite> writes = new ArrayList<>(n);
        List<SavedBlock> undoBlocks = new ArrayList<>(n);
        int skipped = 0;
        for (int i = 0; i < n; i++) {
            BlockData bd = palData[grid.paletteIndexAt(i)];
            if (bd == null) {
                skipped++;
                continue;
            }
            int dx = grid.dxAt(i);
            int dy = grid.dyAt(i);
            int dz = grid.dzAt(i);
            int rx;
            int rz;
            switch (rot) {
                case 1 -> { rx = sz - 1 - dz; rz = dx; }
                case 2 -> { rx = sx - 1 - dx; rz = sz - 1 - dz; }
                case 3 -> { rx = dz; rz = sx - 1 - dx; }
                default -> { rx = dx; rz = dz; }
            }
            int wx = g.originX + rx;
            int wy = g.originY + dy;
            int wz = g.originZ + rz;
            if (wy < minY || wy >= maxY) {
                skipped++;
                continue;
            }
            Block blk = world.getBlockAt(wx, wy, wz);
            undoBlocks.add(new SavedBlock(wx, wy, wz, blk.getBlockData().clone(), copyContents(blk)));
            writes.add(new BlockWrite(wx, wy, wz, bd, null));
        }

        final int skippedFinal = skipped;
        final UUID pid = player.getUniqueId();
        final String label = g.label;
        pushUndo(pid, new UndoEntry(
                world.getName(), world, label, AutoBusUndoDecision.nextActionSeq(), undoBlocks));

        applyWritesBatched(player, world, writes, label, () -> {
            playSound(player, Sound.ENTITY_EXPERIENCE_ORB_PICKUP, 0.7f, 1.2f);
            String skipStr = skippedFinal > 0 ? " (" + skippedFinal + " skipped)" : "";
            sendActionBar(player, ChatColor.GREEN + "✓ Placed '" + label + "' · "
                    + writes.size() + " blks" + skipStr);
            ComponentBuilder cb = new ComponentBuilder("[Nucleation] ").color(ChatColor.AQUA)
                    .append("Placed '").color(ChatColor.GREEN)
                    .append(label).color(ChatColor.WHITE).bold(true)
                    .append("' (" + writes.size() + " blocks" + skipStr + "). ").bold(false).color(ChatColor.GREEN)
                    .append(clickBtn("↩ Undo", "/nuc undo", "Restore overwritten blocks losslessly", ChatColor.GOLD));
            player.spigot().sendMessage(cb.create());
        });
    }

    /** Tells the player and returns true when plot protection covers part of {@code area}. */
    private static boolean isDenied(Player player, World world, IntBox area) {
        if (plugin == null) {
            return false;
        }
        String reason = PlotSquaredHook.checkBoxAccess(player, world, area, plugin.getPluginConfig());
        if (reason == null) {
            return false;
        }
        player.sendMessage(ChatColor.RED + "[Nucleation] " + reason);
        playSound(player, Sound.ENTITY_VILLAGER_NO, 0.45f, 1.0f);
        return true;
    }

    private static IntBox boundsOf(List<SavedBlock> blocks) {
        int x0 = Integer.MAX_VALUE, y0 = Integer.MAX_VALUE, z0 = Integer.MAX_VALUE;
        int x1 = Integer.MIN_VALUE, y1 = Integer.MIN_VALUE, z1 = Integer.MIN_VALUE;
        for (SavedBlock b : blocks) {
            x0 = Math.min(x0, b.x()); y0 = Math.min(y0, b.y()); z0 = Math.min(z0, b.z());
            x1 = Math.max(x1, b.x()); y1 = Math.max(y1, b.y()); z1 = Math.max(z1, b.z());
        }
        return new IntBox(x0, y0, z0, x1, y1, z1);
    }

    static void undo(Player player) {
        UUID pid = player.getUniqueId();
        Deque<UndoEntry> stack = UNDO_STACKS.get(pid);
        if (stack == null || stack.isEmpty()) {
            sendActionBar(player, ChatColor.YELLOW + "Nothing to undo");
            playSound(player, Sound.ENTITY_VILLAGER_NO, 0.45f, 1.0f);
            return;
        }
        UndoEntry entry = stack.peek();
        World world = entry.worldRef() != null ? entry.worldRef() : Bukkit.getWorld(entry.worldName());
        if (world == null) {
            player.sendMessage(ChatColor.RED + "[Nucleation] Undo failed — world '" + entry.worldName() + "' is unloaded.");
            return;
        }
        if (!entry.blocks().isEmpty() && isDenied(player, world, boundsOf(entry.blocks()))) {
            return;
        }
        stack.pop();
        List<BlockWrite> restores = new ArrayList<>(entry.blocks().size());
        for (SavedBlock sb : entry.blocks()) {
            restores.add(new BlockWrite(sb.x(), sb.y(), sb.z(), sb.oldData(), sb.contents()));
        }
        int remaining = stack.size();
        applyWritesBatched(player, world, restores, "undo:" + entry.label(), () -> {
            playSound(player, Sound.BLOCK_NOTE_BLOCK_CHIME, 0.55f, 0.9f);
            sendActionBar(player, ChatColor.GOLD + "↩ Undid '" + entry.label() + "' · "
                    + restores.size() + " blks (" + remaining + " left)");
            player.sendMessage(ChatColor.GOLD + "[Nucleation] Restored " + restores.size()
                    + " blocks from '" + entry.label() + "' (" + remaining + " undo step"
                    + (remaining == 1 ? "" : "s") + " remaining).");
        });
    }

    private static void pushUndo(UUID playerId, UndoEntry entry) {
        Deque<UndoEntry> stack = UNDO_STACKS.computeIfAbsent(playerId, k -> new ArrayDeque<>());
        stack.push(entry);
        while (stack.size() > MAX_UNDO_DEPTH) {
            stack.removeLast();
        }
    }

    private static void applyWritesBatched(Player player, World world, List<BlockWrite> writes,
                                           String label, Runnable onDone) {
        if (writes.isEmpty()) {
            onDone.run();
            return;
        }
        if (writes.size() <= BATCH_BLOCKS_PER_TICK) {
            applyRange(world, writes, 0, writes.size());
            onDone.run();
            return;
        }
        final int[] cursor = {0};
        final BukkitTask[] holder = new BukkitTask[1];
        holder[0] = Bukkit.getScheduler().runTaskTimer(plugin, () -> {
            int start = cursor[0];
            int end = Math.min(writes.size(), start + BATCH_BLOCKS_PER_TICK);
            applyRange(world, writes, start, end);
            cursor[0] = end;
            if (end >= writes.size()) {
                holder[0].cancel();
                onDone.run();
            } else if (player.isOnline()) {
                int pct = (int) ((end * 100L) / writes.size());
                sendActionBar(player, ChatColor.AQUA + "Placing '" + label + "'… " + pct + "%");
            }
        }, 0L, 1L);
    }

    private static Container containerAt(Block block) {
        Material type = block.getType();
        return type != null && SpigotRegionEngine.isContainerMaterial(type)
                && block.getState() instanceof Container container ? container : null;
    }

    private static ItemStack[] copyContents(Block block) {
        Container container = containerAt(block);
        if (container == null) {
            return null;
        }
        ItemStack[] contents = SpigotRegionEngine.ownInventory(container).getContents();
        for (int i = 0; i < contents.length; i++) {
            contents[i] = contents[i] == null ? null : contents[i].clone();
        }
        return contents;
    }

    private static void applyRange(World world, List<BlockWrite> writes, int start, int end) {
        SpigotRegionManager.beginFlush();
        try {
            for (int i = start; i < end; i++) {
                BlockWrite w = writes.get(i);
                Block block = world.getBlockAt(w.x(), w.y(), w.z());
                // The undo entry holds these items; left in place they would also drop.
                Container old = containerAt(block);
                if (old != null) {
                    SpigotRegionEngine.ownInventory(old).clear();
                }
                block.setBlockData(w.data(), false);
                Container restored = w.contents() == null ? null : containerAt(block);
                if (restored != null) {
                    SpigotRegionEngine.ownInventory(restored).setContents(w.contents());
                }
            }
        } finally {
            SpigotRegionManager.endFlush();
        }
        for (int i = start; i < end; i++) {
            BlockWrite w = writes.get(i);
            if (SpigotRegionManager.findContainingWithHalo(world, w.x(), w.y(), w.z()) != null) {
                SpigotRegionManager.onExternalSetBlock(world, w.x(), w.y(), w.z(), w.data());
            }
        }
    }

    // -------------------------------------------------------------------------
    // BlockData Parsing, Rotation & Chat UX Helpers
    // -------------------------------------------------------------------------

    static BlockData parseBlockDataSafe(String rawState) {
        if (rawState == null || rawState.isBlank()) return null;
        try {
            return Bukkit.createBlockData(rawState);
        } catch (IllegalArgumentException ignored) {
            int br = rawState.indexOf('[');
            String base = br >= 0 ? rawState.substring(0, br) : rawState;
            try {
                return Bukkit.createBlockData(base);
            } catch (IllegalArgumentException ignored2) {
                String stripped = base.startsWith("minecraft:") ? base.substring("minecraft:".length()) : base;
                Material mat = Material.matchMaterial(stripped);
                if (mat != null && mat.isBlock()) {
                    try {
                        return mat.createBlockData();
                    } catch (IllegalArgumentException ignored3) {
                        return null;
                    }
                }
                return null;
            }
        }
    }

    private static BlockData rotateBlockData(BlockData data, int steps) {
        StructureRotation rot = switch (steps & 3) {
            case 1 -> StructureRotation.CLOCKWISE_90;
            case 2 -> StructureRotation.CLOCKWISE_180;
            case 3 -> StructureRotation.COUNTERCLOCKWISE_90;
            default -> StructureRotation.NONE;
        };
        if (rot == StructureRotation.NONE) return data;
        BlockData copy = data.clone();
        try {
            copy.rotate(rot);
        } catch (RuntimeException ignored) {
        }
        return copy;
    }

    static void sendConfirmBar(Player player, String summaryPrefix, boolean isOverlay) {
        sendConfirmBar(player, summaryPrefix, isOverlay, null, null);
    }

    static void sendConfirmBar(Player player, String summaryPrefix, boolean isOverlay,
                               String extraLabel, String extraCmd) {
        ComponentBuilder cb = new ComponentBuilder(summaryPrefix + "  ");
        if (isOverlay) {
            cb.append(clickBtn("✕\u00A0Dismiss", "/nuc cancel", "Clear diff overlay", ChatColor.AQUA));
            cb.append(" ").append(clickBtn("Place\u00A0Glass", "/nuc confirm force",
                    "Overwrite world blocks with diff glass", ChatColor.GOLD));
        } else {
            cb.append(clickBtn("✓\u00A0Confirm", "/nuc confirm", "Commit preview to world (undoable!)", ChatColor.GREEN));
            cb.append(" ").append(clickBtn("↻\u00A090°", "/nuc rotate 90", "Rotate 90° clockwise", ChatColor.AQUA));
            cb.append(" ").append(clickBtn("Lock", "/nuc lock", "Toggle follow vs locked", ChatColor.YELLOW));
            cb.append(" ").append(clickBtn("✕\u00A0Cancel", "/nuc cancel", "Remove ghost preview", ChatColor.RED));
        }
        if (extraLabel != null && extraCmd != null) {
            cb.append(" ").append(clickBtn(extraLabel, extraCmd, extraLabel, ChatColor.LIGHT_PURPLE));
        }
        player.spigot().sendMessage(cb.create());
    }

    static TextComponent clickBtn(String label, String command, String hover, ChatColor color) {
        TextComponent tc = new TextComponent("[" + label + "]");
        tc.setColor(color);
        tc.setBold(true);
        tc.setClickEvent(new ClickEvent(ClickEvent.Action.RUN_COMMAND, command));
        tc.setHoverEvent(new HoverEvent(HoverEvent.Action.SHOW_TEXT, new Text(hover)));
        return tc;
    }

    static void sendActionBar(Player player, String msg) {
        if (player != null && player.isOnline()) {
            player.spigot().sendMessage(ChatMessageType.ACTION_BAR, new TextComponent(msg));
        }
    }

    static void playSound(Player player, Sound sound, float vol, float pitch) {
        if (player != null && player.isOnline()) {
            player.playSound(player.getLocation(), sound, vol, pitch);
        }
    }
}
