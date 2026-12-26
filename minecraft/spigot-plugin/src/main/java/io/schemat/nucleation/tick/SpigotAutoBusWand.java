package io.schemat.nucleation.tick;

import io.schemat.nucleation.tick.NucleationWandState.BusSettings;
import io.schemat.nucleation.tick.NucleationWandState.WandMode;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Deque;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import net.md_5.bungee.api.ChatColor;
import net.md_5.bungee.api.chat.ClickEvent;
import net.md_5.bungee.api.chat.ComponentBuilder;
import net.md_5.bungee.api.chat.HoverEvent;
import net.md_5.bungee.api.chat.TextComponent;
import net.md_5.bungee.api.chat.hover.content.Text;
import org.bukkit.Bukkit;
import org.bukkit.Color;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.Particle;
import org.bukkit.Sound;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.block.BlockFace;
import org.bukkit.entity.Display;
import org.bukkit.entity.ItemDisplay;
import org.bukkit.entity.Player;
import org.bukkit.entity.TextDisplay;
import org.bukkit.event.block.Action;
import org.bukkit.event.player.PlayerInteractEvent;
import org.bukkit.inventory.EquipmentSlot;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.meta.ItemMeta;
import org.bukkit.persistence.PersistentDataType;
import org.bukkit.scheduler.BukkitTask;
import org.bukkit.util.Transformation;
import org.bukkit.util.Vector;
import org.joml.Quaternionf;
import org.joml.Vector3f;

/**
 * Interactive Auto-Bus pin &amp; waypoint router with floating {@link TextDisplay} badges
 * ({@code S0..}, {@code W0..}, {@code D0..}), 3D shader pin bezels ({@code style == 9})
 * for clients with the Nucleation resource pack loaded, Shift+Click contiguous bus
 * auto-scanning (1- or 2-block pitch), per-player {@link BusSettings}, sparse guide-line
 * dust particles, unified undo/swap/clear, and non-blocking routing via
 * {@link NucleationCoreBridge#nativeRouteBus} / {@link NucleationCoreBridge#nativeRouteNet}.
 */
final class SpigotAutoBusWand {
    private static final int MAX_BUS_PINS = 32;
    private static final int MAX_WAYPOINTS = 16;
    private static final double AIR_WP_DISTANCE = 5.0;
    private static final long GUIDE_PERIOD_TICKS = 12L;
    private static final int MAX_GUIDE_POINTS_PER_LEG = 28;
    private static final double GUIDE_STEP_BLOCKS = 1.25;

    private static final int CID_SRC = 0; // Cyan
    private static final int CID_DST = 3; // Gold
    private static final int CID_WP = 6;  // Violet/magenta (pinState=1 iris ring)

    private static final Color SRC_BG = Color.fromARGB(170, 8, 28, 36);
    private static final Color DST_BG = Color.fromARGB(170, 36, 24, 6);
    private static final Color WP_BG = Color.fromARGB(170, 32, 10, 42);
    private static final Display.Brightness BEZEL_BRIGHTNESS = new Display.Brightness(15, 13);
    private static final Display.Brightness TEXT_BRIGHTNESS = new Display.Brightness(15, 15);
    private static final Transformation PIN_BEZEL_TRANSFORM = new Transformation(
            new Vector3f(0.0f, 0.0f, 0.0f), new Quaternionf(), new Vector3f(1.045f, 1.045f, 1.045f), new Quaternionf());
    private static final Transformation WP_BEZEL_TRANSFORM = new Transformation(
            new Vector3f(0.0f, 0.0f, 0.0f), new Quaternionf(), new Vector3f(1.065f, 1.065f, 1.065f), new Quaternionf());

    private static final int CID_FAIL = 4;
    private static final Color FAIL_BG = Color.fromARGB(230, 61, 10, 10);
    private static final Transformation FAIL_BEZEL_TRANSFORM = new Transformation(
            new Vector3f(0.0f, 0.0f, 0.0f), new Quaternionf(), new Vector3f(1.105f, 1.105f, 1.105f), new Quaternionf());

    private static final Particle.DustOptions SRC_DUST = new Particle.DustOptions(Color.fromRGB(0x26, 0xEB, 0xFF), 1.15f);
    private static final Particle.DustOptions DST_DUST = new Particle.DustOptions(Color.fromRGB(0xFF, 0xB8, 0x29), 1.15f);
    private static final Particle.DustOptions WP_DUST = new Particle.DustOptions(Color.fromRGB(0xE0, 0x66, 0xFF), 1.15f);
    private static final Particle.DustOptions GUIDE_DIRECT_DUST = new Particle.DustOptions(Color.fromRGB(0x26, 0xEB, 0xFF), 0.72f);
    private static final Particle.DustOptions GUIDE_WP_DUST = new Particle.DustOptions(Color.fromRGB(0xE0, 0x66, 0xFF), 0.78f);

    private static final BlockFace[] HORIZ_FACES = {
            BlockFace.EAST, BlockFace.WEST, BlockFace.SOUTH, BlockFace.NORTH
    };
    private static final Pattern NO_PATH_PATTERN = Pattern.compile(
            "NoPath\\s*\\{[^}]*?src:\\s*Pos\\s*\\{\\s*x:\\s*(-?\\d+),\\s*y:\\s*(-?\\d+),\\s*z:\\s*(-?\\d+)\\s*\\}"
                    + "[^}]*?dst:\\s*Pos\\s*\\{\\s*x:\\s*(-?\\d+),\\s*y:\\s*(-?\\d+),\\s*z:\\s*(-?\\d+)\\s*\\}"
    );
    private static final Pattern OUT_OF_BOUNDS_PATTERN = Pattern.compile(
            "OutOfBounds|outside.*bounds", Pattern.CASE_INSENSITIVE
    );

    private enum PinKind {
        SRC, DST, WP
    }

    private static final class PinEntry {
        final int x;
        final int y;
        final int z;
        TextDisplay marker;
        ItemDisplay bezel;

        PinEntry(int x, int y, int z, TextDisplay marker, ItemDisplay bezel) {
            this.x = x;
            this.y = y;
            this.z = z;
            this.marker = marker;
            this.bezel = bezel;
        }

        void removeMarker() {
            if (marker != null && marker.isValid()) {
                marker.remove();
            }
            marker = null;
            if (bezel != null && bezel.isValid()) {
                bezel.remove();
            }
            bezel = null;
        }
    }

    private record PinAction(PinKind kind, int count) {}

    private static final class BusSession {
        String worldName;
        final BusSettings settings = new BusSettings();
        final List<PinEntry> sources = new ArrayList<>();
        final List<PinEntry> dests = new ArrayList<>();
        final List<PinEntry> waypoints = new ArrayList<>();
        final List<PinEntry> failedMarkers = new ArrayList<>();
        final Deque<PinAction> undoStack = new ArrayDeque<>();
        long lastPinEditSeq = 0L;

        void clearFailedMarkers() {
            for (PinEntry p : failedMarkers) p.removeMarker();
            failedMarkers.clear();
        }

        void clearPins() {
            for (PinEntry p : sources) p.removeMarker();
            for (PinEntry p : dests) p.removeMarker();
            for (PinEntry p : waypoints) p.removeMarker();
            clearFailedMarkers();
            sources.clear();
            dests.clear();
            waypoints.clear();
            undoStack.clear();
            worldName = null;
        }

        boolean hasAnyPin() {
            return !sources.isEmpty() || !dests.isEmpty() || !waypoints.isEmpty();
        }
    }

    private static NucleationSpigotPlugin plugin;
    private static NamespacedKey wandKey;
    private static BukkitTask guideTask;
    private static final Map<UUID, BusSession> SESSIONS = new ConcurrentHashMap<>();

    private SpigotAutoBusWand() {}

    static synchronized void init(NucleationSpigotPlugin owner) {
        plugin = owner;
        wandKey = new NamespacedKey(owner, "autobus_wand");
        if (guideTask != null) {
            guideTask.cancel();
        }
        guideTask = Bukkit.getScheduler().runTaskTimer(
                owner, SpigotAutoBusWand::tickGuideParticles, GUIDE_PERIOD_TICKS, GUIDE_PERIOD_TICKS);
    }

    static synchronized void shutdownAll() {
        if (guideTask != null) {
            guideTask.cancel();
            guideTask = null;
        }
        for (BusSession s : SESSIONS.values()) {
            s.clearPins();
        }
        SESSIONS.clear();
    }

    static void onPlayerQuit(UUID playerId) {
        BusSession s = SESSIONS.remove(playerId);
        if (s != null) {
            s.clearPins();
        }
    }

    static boolean isWand(ItemStack item) {
        if (item == null || wandKey == null) return false;
        ItemMeta meta = item.getItemMeta();
        return meta != null && meta.getPersistentDataContainer().has(wandKey, PersistentDataType.BYTE);
    }

    /** Routes legacy `/nuc bus wand` / `/nuc route wand` straight to the unified Omni-Wand in BUS mode. */
    static void giveWand(Player player) {
        SpigotWandManager.giveWand(player, WandMode.BUS);
    }

    /** Concise Bus summary string for the right-side glass pill of the Wand Toolbar. */
    static String getToolbarSummary(UUID playerId) {
        BusSession s = SESSIONS.get(playerId);
        if (s == null) {
            return new BusSettings().formatToolbarSummary(0, 0, 0);
        }
        return s.settings.formatToolbarSummary(s.sources.size(), s.waypoints.size(), s.dests.size());
    }

    static BusSettings getSettingsCopy(UUID playerId) {
        BusSession s = SESSIONS.get(playerId);
        return s != null ? s.settings.copy() : new BusSettings();
    }

    static BusSettings getOrCreateSettings(UUID playerId) {
        return SESSIONS.computeIfAbsent(playerId, k -> new BusSession()).settings;
    }

    static void clearFailedMarkers(UUID playerId) {
        if (playerId == null) return;
        BusSession s = SESSIONS.get(playerId);
        if (s != null) {
            s.clearFailedMarkers();
        }
    }

    static int[] getPinCounts(UUID playerId) {
        BusSession s = SESSIONS.get(playerId);
        if (s == null) return new int[]{0, 0, 0};
        return new int[]{s.sources.size(), s.waypoints.size(), s.dests.size()};
    }

    // -------------------------------------------------------------------------
    // Periodic Guide-Line Dust Particles & Lazy Shader Bezel Sync
    // -------------------------------------------------------------------------

    private static void tickGuideParticles() {
        if (SESSIONS.isEmpty()) {
            return;
        }
        boolean packReady = SpigotPackServer.isReady();
        for (Map.Entry<UUID, BusSession> entry : SESSIONS.entrySet()) {
            UUID uuid = entry.getKey();
            BusSession sess = entry.getValue();
            if (!sess.hasAnyPin() || sess.worldName == null) {
                continue;
            }
            Player p = Bukkit.getPlayer(uuid);
            if (p == null || !p.isOnline()) {
                continue;
            }
            World world = Bukkit.getWorld(sess.worldName);
            if (world == null || !world.equals(p.getWorld())) {
                continue;
            }

            // Lazily attach private 3D shader bezels if the resource pack finished loading after pin placement.
            if (packReady && SpigotPackServer.hasPackLoaded(uuid)) {
                ensureBezelList(p, world, sess.sources, PinKind.SRC);
                ensureBezelList(p, world, sess.dests, PinKind.DST);
                ensureBezelList(p, world, sess.waypoints, PinKind.WP);
            }

            // Emit sparse guide dust only when holding the wand in BUS or PATH mode.
            if (!SpigotWandManager.isHoldingWand(p)) {
                continue;
            }
            WandMode mode = SpigotWandManager.getMode(p);
            if (mode != WandMode.BUS && mode != WandMode.PATH) {
                continue;
            }

            List<Vector> path = new ArrayList<>(sess.waypoints.size() + 2);
            if (!sess.sources.isEmpty()) {
                path.add(centroid(sess.sources));
            }
            for (PinEntry wp : sess.waypoints) {
                path.add(new Vector(wp.x + 0.5, wp.y + 0.5, wp.z + 0.5));
            }
            if (!sess.dests.isEmpty()) {
                path.add(centroid(sess.dests));
            }
            if (path.size() < 2) {
                continue;
            }

            boolean hasWaypoints = !sess.waypoints.isEmpty();
            Particle.DustOptions dust = hasWaypoints ? GUIDE_WP_DUST : GUIDE_DIRECT_DUST;
            for (int i = 0; i < path.size() - 1; i++) {
                emitSegmentDust(p, path.get(i), path.get(i + 1), dust);
            }
        }
    }

    private static void ensureBezelList(Player owner, World world, List<PinEntry> list, PinKind kind) {
        for (PinEntry pe : list) {
            if (pe.bezel == null || !pe.bezel.isValid()) {
                pe.bezel = spawnBezel(owner, world, pe.x, pe.y, pe.z, kind);
            }
        }
    }

    private static Vector centroid(List<PinEntry> list) {
        double sx = 0.0, sy = 0.0, sz = 0.0;
        for (PinEntry pe : list) {
            sx += pe.x + 0.5;
            sy += pe.y + 0.5;
            sz += pe.z + 0.5;
        }
        double inv = 1.0 / list.size();
        return new Vector(sx * inv, sy * inv, sz * inv);
    }

    private static void emitSegmentDust(Player viewer, Vector a, Vector b, Particle.DustOptions dust) {
        double dist = a.distance(b);
        if (dist < 0.25) {
            return;
        }
        int steps = Math.min(MAX_GUIDE_POINTS_PER_LEG, Math.max(2, (int) Math.ceil(dist / GUIDE_STEP_BLOCKS)));
        double dx = (b.getX() - a.getX()) / steps;
        double dy = (b.getY() - a.getY()) / steps;
        double dz = (b.getZ() - a.getZ()) / steps;
        for (int i = 1; i < steps; i++) {
            viewer.spawnParticle(
                    Particle.DUST,
                    a.getX() + dx * i,
                    a.getY() + dy * i,
                    a.getZ() + dz * i,
                    1, 0.0, 0.0, 0.0, 0.0, dust);
        }
    }

    // -------------------------------------------------------------------------
    // Omni-Wand Mode Handlers (BUS & PATH)
    // -------------------------------------------------------------------------

    /** Handles legacy direct calls (delegates to {@link #handleBusInteract}). */
    static boolean handleInteract(PlayerInteractEvent e) {
        if (e.getHand() != EquipmentSlot.HAND) return false;
        if (!isWand(e.getPlayer().getInventory().getItemInMainHand())) return false;
        return handleBusInteract(e);
    }

    /** BUS mode: L=Src pin, Shift+L=Scan Src, R=Dst pin, Shift+R=Scan Dst, R-Air=Route, Shift+R-Air=Settings card. */
    static boolean handleBusInteract(PlayerInteractEvent e) {
        Action action = e.getAction();
        Player p = e.getPlayer();
        if (action == Action.RIGHT_CLICK_AIR) {
            SpigotHudManager.deferActionBar(p.getUniqueId(), 26);
            if (p.isSneaking()) {
                SpigotPlacementManager.playSound(p, Sound.UI_BUTTON_CLICK, 0.5f, 1.2f);
                sendSettingsCard(p);
            } else {
                cmdGo(p, -1, null);
            }
            return true;
        }
        if (action != Action.LEFT_CLICK_BLOCK && action != Action.RIGHT_CLICK_BLOCK) {
            return false;
        }
        Block clicked = e.getClickedBlock();
        if (clicked == null) return false;

        boolean isSource = (action == Action.LEFT_CLICK_BLOCK);
        boolean autoScan = p.isSneaking();
        boolean snapUp = e.getBlockFace() == BlockFace.UP && !isRedstoneComponent(clicked.getType());
        Block targetBlock = snapUp ? clicked.getRelative(BlockFace.UP) : clicked;
        World world = clicked.getWorld();

        BusSession sess = ensureWorldSession(p, world);
        List<PinEntry> list = isSource ? sess.sources : sess.dests;
        PinKind kind = isSource ? PinKind.SRC : PinKind.DST;
        String prefix = isSource ? "S" : "D";
        ChatColor color = isSource ? ChatColor.AQUA : ChatColor.GOLD;

        SpigotHudManager.deferActionBar(p.getUniqueId(), 26);
        if (!autoScan) {
            if (containsPin(list, targetBlock.getX(), targetBlock.getY(), targetBlock.getZ())) {
                SpigotPlacementManager.sendActionBar(p,
                        ChatColor.YELLOW + prefix + " pin already exists at ("
                                + targetBlock.getX() + "," + targetBlock.getY() + "," + targetBlock.getZ() + ")");
                return true;
            }
            if (list.size() >= MAX_BUS_PINS) {
                SpigotPlacementManager.sendActionBar(p,
                        ChatColor.RED + "✖ Max " + MAX_BUS_PINS + " " + prefix + " pins reached");
                return true;
            }
            int idx = list.size();
            addPinInternal(p, world, sess, kind, targetBlock.getX(), targetBlock.getY(), targetBlock.getZ());
            float pitch = Math.min(2.0f, 0.8f + idx * 0.06f);
            SpigotPlacementManager.playSound(p, Sound.BLOCK_NOTE_BLOCK_PLING, 0.6f, pitch);
            String supportHint = "";
            if (snapUp) {
                Material clickedMat = clicked.getType();
                String matKey = clickedMat.getKey().getKey();
                if (clicked.getBlockData() instanceof org.bukkit.block.data.type.Slab slab
                        && slab.getType() == org.bukkit.block.data.type.Slab.Type.BOTTOM) {
                    supportHint = ChatColor.YELLOW + " [⚠ bottom slab cannot hold dust]";
                } else if (!clickedMat.isOccluding() && (matKey.contains("glass") || matKey.equals("glowstone")
                        || matKey.equals("sea_lantern") || clicked.getBlockData() instanceof org.bukkit.block.data.type.Slab)) {
                    supportHint = ChatColor.AQUA + " [" + matKey + " diode]";
                } else {
                    supportHint = " [above floor]";
                }
            }
            SpigotPlacementManager.sendActionBar(p, color + "⚡ " + prefix + idx + ChatColor.GRAY
                    + " (" + targetBlock.getX() + "," + targetBlock.getY() + "," + targetBlock.getZ() + ")"
                    + supportHint
                    + ChatColor.DARK_GRAY + " · " + sess.sources.size() + "S·"
                    + sess.waypoints.size() + "W·" + sess.dests.size() + "D");
        } else {
            ScanResult scan = autoScanBus(p, clicked);
            int added = 0;
            int firstIdx = list.size();
            for (Block b : scan.blocks()) {
                if (list.size() >= MAX_BUS_PINS) break;
                Block pinBlk = snapUp ? b.getRelative(BlockFace.UP) : b;
                if (containsPin(list, pinBlk.getX(), pinBlk.getY(), pinBlk.getZ())) continue;
                TextDisplay td = spawnMarker(p, world, pinBlk.getX(), pinBlk.getY(), pinBlk.getZ(), prefix + list.size(), kind);
                ItemDisplay bz = maybeSpawnBezel(p, world, pinBlk.getX(), pinBlk.getY(), pinBlk.getZ(), kind);
                list.add(new PinEntry(pinBlk.getX(), pinBlk.getY(), pinBlk.getZ(), td, bz));
                p.spawnParticle(Particle.DUST,
                        pinBlk.getX() + 0.5, pinBlk.getY() + 0.35, pinBlk.getZ() + 0.5,
                        4, 0.1, 0.1, 0.1, 0.0, isSource ? SRC_DUST : DST_DUST);
                added++;
            }
            if (added > 0) {
                sess.clearFailedMarkers();
                sess.undoStack.push(new PinAction(kind, added));
                sess.lastPinEditSeq = AutoBusUndoDecision.nextActionSeq();
                int lastIdx = list.size() - 1;
                SpigotPlacementManager.playSound(p, Sound.BLOCK_NOTE_BLOCK_CHIME, 0.7f, isSource ? 1.25f : 1.05f);
                SpigotPlacementManager.sendActionBar(p, color + "⚡ Auto-scanned " + added + " "
                        + (isSource ? "source" : "dest") + " pins (" + prefix + firstIdx + "–" + prefix + lastIdx
                        + ", pitch " + scan.pitch() + ", " + faceShort(scan.face()) + ")"
                        + ChatColor.DARK_GRAY + " · " + sess.sources.size() + "S·"
                        + sess.waypoints.size() + "W·" + sess.dests.size() + "D");
            } else {
                SpigotPlacementManager.sendActionBar(p,
                        ChatColor.YELLOW + "No new matching pins found along row/column");
            }
        }
        return true;
    }

    /**
     * PATH mode:
     * <ul>
     *   <li>Left-click block: add ordered Control Point {@code W0, W1, ...} (top-face Y+1 snap for solid blocks)</li>
     *   <li>Right-click air: drop a Control Point 5 blocks ahead along player's look vector</li>
     *   <li>Right-click block: pop last Control Point</li>
     *   <li>Shift + Right-click block: eyedropper-pick clicked block as {@link BusSettings#supportBlock}</li>
     * </ul>
     */
    static boolean handlePathInteract(PlayerInteractEvent e) {
        Action action = e.getAction();
        Player p = e.getPlayer();
        SpigotHudManager.deferActionBar(p.getUniqueId(), 26);

        if (action == Action.RIGHT_CLICK_AIR) {
            cmdWpAddAhead(p, AIR_WP_DISTANCE);
            return true;
        }
        if (action != Action.LEFT_CLICK_BLOCK && action != Action.RIGHT_CLICK_BLOCK) {
            return false;
        }
        Block clicked = e.getClickedBlock();
        if (clicked == null) return false;

        if (action == Action.LEFT_CLICK_BLOCK) {
            boolean snapUp = e.getBlockFace() == BlockFace.UP && !isRedstoneComponent(clicked.getType());
            Block target = snapUp ? clicked.getRelative(BlockFace.UP) : clicked;
            cmdWpAddInternal(p, clicked.getWorld(), target.getX(), target.getY(), target.getZ(),
                    snapUp ? " [above floor]" : "");
            return true;
        }

        // RIGHT_CLICK_BLOCK
        if (p.isSneaking()) {
            // Eyedropper support block picker!
            Material mat = clicked.getType();
            if (mat.isAir()) {
                SpigotPlacementManager.sendActionBar(p, ChatColor.YELLOW + "Click a solid block to pick carrier material");
                return true;
            }
            String blockId = mat.getKey().toString();
            BusSession sess = SESSIONS.computeIfAbsent(p.getUniqueId(), k -> new BusSession());
            try {
                String msg = sess.settings.setOption("block", blockId);
                p.spawnParticle(Particle.DUST,
                        clicked.getX() + 0.5, clicked.getY() + 0.6, clicked.getZ() + 0.5,
                        8, 0.2, 0.2, 0.2, 0.0, WP_DUST);
                SpigotPlacementManager.playSound(p, Sound.ENTITY_EXPERIENCE_ORB_PICKUP, 0.6f, 1.5f);
                SpigotPlacementManager.sendActionBar(p,
                        SpigotWandManager.colorOf(WandMode.PATH.color()) + "◈ " + msg);
            } catch (IllegalArgumentException ex) {
                SpigotPlacementManager.sendActionBar(p, ChatColor.RED + "✖ " + ex.getMessage());
            }
            return true;
        }

        cmdWpPop(p);
        return true;
    }

    private static BusSession ensureWorldSession(Player p, World world) {
        BusSession sess = SESSIONS.computeIfAbsent(p.getUniqueId(), k -> new BusSession());
        if (sess.worldName != null && !sess.worldName.equals(world.getName())) {
            sess.clearPins();
            p.sendMessage(ChatColor.YELLOW + "[Nucleation] Switched worlds — cleared previous Auto-Bus pins & waypoints.");
        }
        sess.worldName = world.getName();
        return sess;
    }

    private static void addPinInternal(Player p, World world, BusSession sess, PinKind kind, int x, int y, int z) {
        List<PinEntry> list = listFor(sess, kind);
        String prefix = prefixFor(kind);
        int idx = list.size();
        TextDisplay td = spawnMarker(p, world, x, y, z, prefix + idx, kind);
        ItemDisplay bz = maybeSpawnBezel(p, world, x, y, z, kind);
        list.add(new PinEntry(x, y, z, td, bz));
        sess.clearFailedMarkers();
        sess.undoStack.push(new PinAction(kind, 1));
        sess.lastPinEditSeq = AutoBusUndoDecision.nextActionSeq();
        Particle.DustOptions dust = switch (kind) {
            case SRC -> SRC_DUST;
            case DST -> DST_DUST;
            case WP -> WP_DUST;
        };
        p.spawnParticle(Particle.DUST, x + 0.5, y + 0.35, z + 0.5, 6, 0.12, 0.12, 0.12, 0.0, dust);
    }

    private static List<PinEntry> listFor(BusSession sess, PinKind kind) {
        return switch (kind) {
            case SRC -> sess.sources;
            case DST -> sess.dests;
            case WP -> sess.waypoints;
        };
    }

    private static String prefixFor(PinKind kind) {
        return switch (kind) {
            case SRC -> "S";
            case DST -> "D";
            case WP -> "W";
        };
    }

    private static ChatColor colorFor(PinKind kind) {
        return switch (kind) {
            case SRC -> ChatColor.AQUA;
            case DST -> ChatColor.GOLD;
            case WP -> SpigotWandManager.colorOf(WandMode.PATH.color());
        };
    }

    private record ScanResult(List<Block> blocks, BlockFace face, int pitch) {}

    private static ScanResult autoScanBus(Player player, Block start) {
        Material target = start.getType();
        Vector look = player.getLocation().getDirection().setY(0);
        if (look.lengthSquared() < 1e-4) look = new Vector(0, 0, 1);
        else look.normalize();
        Vector right = new Vector(-look.getZ(), 0, look.getX()).normalize();

        List<Block> best = List.of(start);
        BlockFace bestFace = BlockFace.EAST;
        int bestPitch = 1;
        double bestAlign = -2.0;

        for (BlockFace face : HORIZ_FACES) {
            Vector fv = new Vector(face.getModX(), 0, face.getModZ());
            double align = fv.dot(right);
            for (int pitch : new int[]{1, 2}) {
                List<Block> found = new ArrayList<>();
                found.add(start);
                for (int step = 1; step < MAX_BUS_PINS; step++) {
                    Block next = start.getRelative(face, step * pitch);
                    if (next.getType() != target) break;
                    if (pitch == 2 && start.getRelative(face, (step - 1) * 2 + 1).getType() == target) {
                        break;
                    }
                    found.add(next);
                }
                if (found.size() > best.size() || (found.size() == best.size() && align > bestAlign)) {
                    best = found;
                    bestFace = face;
                    bestPitch = pitch;
                    bestAlign = align;
                }
            }
        }
        return new ScanResult(best, bestFace, bestPitch);
    }

    private static String faceShort(BlockFace face) {
        return switch (face) {
            case EAST -> "+X";
            case WEST -> "-X";
            case SOUTH -> "+Z";
            case NORTH -> "-Z";
            default -> face.name();
        };
    }

    private static boolean containsPin(List<PinEntry> list, int x, int y, int z) {
        for (PinEntry p : list) {
            if (p.x == x && p.y == y && p.z == z) return true;
        }
        return false;
    }

    private static TextDisplay spawnMarker(Player owner, World world, int x, int y, int z,
                                           String text, PinKind kind) {
        Location loc = new Location(world, x + 0.5, y + 1.38, z + 0.5);
        ChatColor col = colorFor(kind);
        Color bg = switch (kind) {
            case SRC -> SRC_BG;
            case DST -> DST_BG;
            case WP -> WP_BG;
        };
        TextDisplay td = world.spawn(loc, TextDisplay.class, e -> {
            e.setText(col + "" + ChatColor.BOLD + text);
            e.setBillboard(Display.Billboard.CENTER);
            e.setBackgroundColor(bg);
            e.setShadowed(true);
            e.setSeeThrough(true);
            e.setPersistent(false);
            e.setInvulnerable(true);
            e.setVisibleByDefault(false);
            e.setBrightness(TEXT_BRIGHTNESS);
            e.setViewRange(2.0f);
        });
        owner.showEntity(plugin, td);
        return td;
    }

    private static ItemDisplay maybeSpawnBezel(Player owner, World world, int x, int y, int z, PinKind kind) {
        if (!SpigotPackServer.isReady() || !SpigotPackServer.hasPackLoaded(owner.getUniqueId())) {
            return null;
        }
        return spawnBezel(owner, world, x, y, z, kind);
    }

    /**
     * Spawns a private, non-persistent {@link ItemDisplay} shader pin bezel ({@code style == 9}):
     * {@code cid=0} cyan for {@code S*}, {@code cid=3} gold for {@code D*},
     * and {@code cid=6} violet/magenta ({@code pinState=1} iris ring) for {@code W*}.
     */
    private static ItemDisplay spawnBezel(Player owner, World world, int x, int y, int z, PinKind kind) {
        int cid = switch (kind) {
            case SRC -> CID_SRC;
            case DST -> CID_DST;
            case WP -> CID_WP;
        };
        int pinState = (kind == PinKind.WP)
                ? NucleationShaderSource.PIN_STATE_BREAKPOINT_ARMED
                : NucleationShaderSource.PIN_STATE_PROBE;
        int encoded = SpigotPackServer.encodeProbePin(cid, 15, pinState);
        ItemStack shaderItem = SpigotShaderOverlay.buildShaderItem(encoded);
        Transformation xform = (kind == PinKind.WP) ? WP_BEZEL_TRANSFORM : PIN_BEZEL_TRANSFORM;

        ItemDisplay bezel = world.spawn(new Location(world, x + 0.5, y + 0.5, z + 0.5), ItemDisplay.class, d -> {
            d.setPersistent(false);
            d.setInvulnerable(true);
            d.setVisibleByDefault(false);
            d.setItemDisplayTransform(ItemDisplay.ItemDisplayTransform.NONE);
            d.setBrightness(BEZEL_BRIGHTNESS);
            d.setItemStack(shaderItem);
            d.setTransformation(xform);
            d.setViewRange(6.0f);
            d.setShadowRadius(0.0f);
            d.setShadowStrength(0.0f);
        });
        owner.showEntity(plugin, bezel);
        return bezel;
    }

    private static void setFailedMarkers(Player owner, World world, BusSession sess,
                                         List<NucleationCoreUi.FailedPin> failed) {
        sess.clearFailedMarkers();
        if (failed == null || failed.isEmpty() || owner == null || world == null) return;
        boolean hasPack = SpigotPackServer.isReady() && SpigotPackServer.hasPackLoaded(owner.getUniqueId());
        int failEncoded = SpigotPackServer.encodeProbePin(
                CID_FAIL, 15, NucleationShaderSource.PIN_STATE_BREAKPOINT_HIT);
        for (NucleationCoreUi.FailedPin fp : failed) {
            Location tloc = new Location(world, fp.x() + 0.5, fp.y() + 1.92, fp.z() + 0.5);
            TextDisplay td = world.spawn(tloc, TextDisplay.class, e -> {
                e.setText(ChatColor.RED + "" + ChatColor.BOLD + fp.shortBadgeText());
                e.setBillboard(Display.Billboard.CENTER);
                e.setBackgroundColor(FAIL_BG);
                e.setShadowed(true);
                e.setSeeThrough(true);
                e.setPersistent(false);
                e.setInvulnerable(true);
                e.setVisibleByDefault(false);
                e.setBrightness(TEXT_BRIGHTNESS);
                e.setViewRange(3.0f);
            });
            owner.showEntity(plugin, td);
            ItemDisplay bezel = null;
            if (hasPack) {
                ItemStack shaderItem = SpigotShaderOverlay.buildShaderItem(failEncoded);
                bezel = world.spawn(new Location(world, fp.x() + 0.5, fp.y() + 0.5, fp.z() + 0.5), ItemDisplay.class, d -> {
                    d.setPersistent(false);
                    d.setInvulnerable(true);
                    d.setVisibleByDefault(false);
                    d.setItemDisplayTransform(ItemDisplay.ItemDisplayTransform.NONE);
                    d.setBrightness(BEZEL_BRIGHTNESS);
                    d.setItemStack(shaderItem);
                    d.setTransformation(FAIL_BEZEL_TRANSFORM);
                    d.setViewRange(6.0f);
                    d.setShadowRadius(0.0f);
                    d.setShadowStrength(0.0f);
                });
                owner.showEntity(plugin, bezel);
            }
            sess.failedMarkers.add(new PinEntry(fp.x(), fp.y(), fp.z(), td, bezel));
        }
    }

    private static void rebuildMarkers(Player player, BusSession sess) {
        World world = sess.worldName != null ? Bukkit.getWorld(sess.worldName) : player.getWorld();
        if (world == null) return;
        sess.clearFailedMarkers();
        rebuildList(player, world, sess.sources, PinKind.SRC);
        rebuildList(player, world, sess.dests, PinKind.DST);
        rebuildList(player, world, sess.waypoints, PinKind.WP);
    }

    private static void rebuildList(Player player, World world, List<PinEntry> list, PinKind kind) {
        String prefix = prefixFor(kind);
        for (int i = 0; i < list.size(); i++) {
            PinEntry pe = list.get(i);
            pe.removeMarker();
            pe.marker = spawnMarker(player, world, pe.x, pe.y, pe.z, prefix + i, kind);
            pe.bezel = maybeSpawnBezel(player, world, pe.x, pe.y, pe.z, kind);
        }
    }

    private static boolean isRedstoneComponent(Material m) {
        if (m == null) return false;
        return switch (m) {
            case REDSTONE_WIRE, REPEATER, COMPARATOR, REDSTONE_TORCH, REDSTONE_WALL_TORCH,
                 LEVER, REDSTONE_LAMP, REDSTONE_BLOCK, TARGET, OBSERVER, DAYLIGHT_DETECTOR,
                 TRIPWIRE_HOOK, POWERED_RAIL, DETECTOR_RAIL, ACTIVATOR_RAIL,
                 SCULK_SENSOR, CALIBRATED_SCULK_SENSOR -> true;
            default -> {
                String n = m.name();
                yield n.endsWith("_BUTTON") || n.endsWith("_PRESSURE_PLATE");
            }
        };
    }

    static String formatFriendlyRouteError(String raw) {
        if (raw == null || raw.isBlank()) {
            return "Could not find a valid redstone wire path between pins — ensure pins are in open air above solid blocks or increase margin.";
        }
        Matcher m = NO_PATH_PATTERN.matcher(raw);
        if (m.find()) {
            return String.format(Locale.ROOT,
                    "Could not route wire from (%s,%s,%s) to (%s,%s,%s) — ensure pins are in open air above solid blocks or increase margin (e.g. /nuc route go 16).",
                    m.group(1), m.group(2), m.group(3), m.group(4), m.group(5), m.group(6));
        }
        if (raw.contains("NoPath")) {
            return "Could not route wire between pins — ensure pins are in open air above solid blocks or increase margin (e.g. /nuc route go 16).";
        }
        if (OUT_OF_BOUNDS_PATTERN.matcher(raw).find()) {
            return "Pin coordinates fall outside the routing margin — try /nuc route go 16 or move pins closer together.";
        }
        if (raw.contains("Blocked") || raw.contains("Occupied")) {
            return "One or more pins are inside a solid block — place pins in open air directly above solid floor blocks.";
        }
        return raw;
    }

    // -------------------------------------------------------------------------
    // /nuc bus|route <wand|pin|wp|config|set|go|clear|undo|list|swap>
    // -------------------------------------------------------------------------

    static void cmdPin(Player player, boolean isSource, int x, int y, int z) {
        World world = player.getWorld();
        BusSession sess = ensureWorldSession(player, world);
        PinKind kind = isSource ? PinKind.SRC : PinKind.DST;
        List<PinEntry> list = listFor(sess, kind);
        String prefix = prefixFor(kind);
        ChatColor color = colorFor(kind);

        if (containsPin(list, x, y, z)) {
            player.sendMessage(ChatColor.YELLOW + "[Nucleation] " + prefix + " pin already exists at ("
                    + x + "," + y + "," + z + ").");
            return;
        }
        if (list.size() >= MAX_BUS_PINS) {
            player.sendMessage(ChatColor.RED + "[Nucleation] Max " + MAX_BUS_PINS + " " + prefix + " pins reached.");
            return;
        }
        int idx = list.size();
        addPinInternal(player, world, sess, kind, x, y, z);
        float pitch = Math.min(2.0f, 0.8f + idx * 0.06f);
        SpigotPlacementManager.playSound(player, Sound.BLOCK_NOTE_BLOCK_PLING, 0.6f, pitch);
        String msg = color + "⚡ " + prefix + idx + ChatColor.GRAY + " (" + x + "," + y + "," + z + ")"
                + ChatColor.DARK_GRAY + " · " + sess.sources.size() + "S·"
                + sess.waypoints.size() + "W·" + sess.dests.size() + "D";
        SpigotHudManager.deferActionBar(player.getUniqueId(), 26);
        SpigotPlacementManager.sendActionBar(player, msg);
        player.sendMessage(ChatColor.AQUA + "[Nucleation] " + msg);
    }

    static void cmdWpAdd(Player player, int x, int y, int z) {
        cmdWpAddInternal(player, player.getWorld(), x, y, z, "");
    }

    static void cmdWpAddAhead(Player player, double distance) {
        Location eye = player.getEyeLocation();
        Vector dir = eye.getDirection();
        if (dir.lengthSquared() < 1e-6) {
            dir = new Vector(0, 0, 1);
        } else {
            dir.normalize();
        }
        Location ahead = eye.add(dir.multiply(distance));
        int x = ahead.getBlockX();
        int y = Math.max(player.getWorld().getMinHeight() + 1,
                Math.min(player.getWorld().getMaxHeight() - 2, ahead.getBlockY()));
        int z = ahead.getBlockZ();
        cmdWpAddInternal(player, player.getWorld(), x, y, z, " [mid-air]");
    }

    private static void cmdWpAddInternal(Player player, World world, int x, int y, int z, String note) {
        BusSession sess = ensureWorldSession(player, world);
        if (containsPin(sess.waypoints, x, y, z)) {
            SpigotPlacementManager.sendActionBar(player,
                    ChatColor.YELLOW + "Waypoint already exists at (" + x + "," + y + "," + z + ")");
            return;
        }
        if (sess.waypoints.size() >= MAX_WAYPOINTS) {
            SpigotPlacementManager.sendActionBar(player,
                    ChatColor.RED + "✖ Max " + MAX_WAYPOINTS + " waypoints reached");
            return;
        }
        int idx = sess.waypoints.size();
        addPinInternal(player, world, sess, PinKind.WP, x, y, z);
        float pitch = Math.min(2.0f, 1.0f + idx * 0.08f);
        SpigotPlacementManager.playSound(player, Sound.BLOCK_AMETHYST_BLOCK_CHIME, 0.65f, pitch);
        ChatColor wpCol = colorFor(PinKind.WP);
        SpigotHudManager.deferActionBar(player.getUniqueId(), 26);
        SpigotPlacementManager.sendActionBar(player, wpCol + "◈ W" + idx + ChatColor.GRAY
                + " (" + x + "," + y + "," + z + ")" + note
                + ChatColor.DARK_GRAY + " · " + sess.sources.size() + "S·"
                + sess.waypoints.size() + "W·" + sess.dests.size() + "D");
    }

    static void cmdWpPop(Player player) {
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess == null || sess.waypoints.isEmpty()) {
            SpigotHudManager.deferActionBar(player.getUniqueId(), 24);
            SpigotPlacementManager.sendActionBar(player, ChatColor.YELLOW + "No waypoints to pop");
            return;
        }
        PinEntry removed = sess.waypoints.remove(sess.waypoints.size() - 1);
        removed.removeMarker();
        // Keep undoStack consistent by removing the most recent single WP entry if present.
        removeLastWpUndo(sess);
        SpigotPlacementManager.playSound(player, Sound.UI_BUTTON_CLICK, 0.5f, 0.78f);
        SpigotHudManager.deferActionBar(player.getUniqueId(), 24);
        SpigotPlacementManager.sendActionBar(player,
                colorFor(PinKind.WP) + "↩ Popped W" + sess.waypoints.size()
                        + ChatColor.DARK_GRAY + " · " + sess.waypoints.size() + " WP remaining");
    }

    private static void removeLastWpUndo(BusSession sess) {
        Deque<PinAction> buf = new ArrayDeque<>();
        boolean removed = false;
        while (!sess.undoStack.isEmpty()) {
            PinAction top = sess.undoStack.pop();
            if (!removed && top.kind() == PinKind.WP) {
                removed = true;
                if (top.count() > 1) {
                    buf.push(new PinAction(PinKind.WP, top.count() - 1));
                }
                break;
            }
            buf.push(top);
        }
        while (!buf.isEmpty()) {
            sess.undoStack.push(buf.pop());
        }
    }

    static void cmdWpClear(Player player) {
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess == null || sess.waypoints.isEmpty()) {
            SpigotPlacementManager.sendActionBar(player, ChatColor.GRAY + "No waypoints to clear");
            return;
        }
        for (PinEntry wp : sess.waypoints) {
            wp.removeMarker();
        }
        sess.waypoints.clear();
        sess.undoStack.removeIf(a -> a.kind() == PinKind.WP);
        if (!sess.hasAnyPin()) {
            sess.worldName = null;
        }
        SpigotPlacementManager.playSound(player, Sound.UI_BUTTON_CLICK, 0.5f, 0.75f);
        SpigotHudManager.deferActionBar(player.getUniqueId(), 24);
        SpigotPlacementManager.sendActionBar(player, ChatColor.GRAY + "Cleared all Auto-Bus waypoints");
    }

    static void cmdWpList(Player player) {
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess == null || sess.waypoints.isEmpty()) {
            player.sendMessage(ChatColor.GRAY + "[Nucleation] No control points set. Use "
                    + ChatColor.WHITE + "/nuc wand path" + ChatColor.GRAY + " or "
                    + ChatColor.WHITE + "/nuc bus wp add" + ChatColor.GRAY + ".");
            return;
        }
        ChatColor wpCol = colorFor(PinKind.WP);
        player.sendMessage(wpCol + "" + ChatColor.BOLD + "◈ Auto-Bus Waypoints "
                + ChatColor.GRAY + "(" + sess.waypoints.size() + ")");
        for (int i = 0; i < sess.waypoints.size(); i++) {
            PinEntry wp = sess.waypoints.get(i);
            player.sendMessage("  " + wpCol + "W" + i + ChatColor.GRAY
                    + " (" + wp.x + "," + wp.y + "," + wp.z + ")");
        }
    }

    static void cmdSet(Player player, String key, String value) {
        BusSession sess = SESSIONS.computeIfAbsent(player.getUniqueId(), k -> new BusSession());
        try {
            String msg = sess.settings.setOption(key, value);
            SpigotPlacementManager.playSound(player, Sound.UI_BUTTON_CLICK, 0.5f, 1.35f);
            SpigotHudManager.deferActionBar(player.getUniqueId(), 26);
            SpigotPlacementManager.sendActionBar(player, ChatColor.AQUA + "⚙ " + msg);
            player.sendMessage(ChatColor.AQUA + "[Nucleation] " + msg);
            sendSettingsCard(player);
        } catch (IllegalArgumentException ex) {
            player.sendMessage(ChatColor.RED + "[Nucleation] " + ex.getMessage());
            SpigotPlacementManager.playSound(player, Sound.ENTITY_VILLAGER_NO, 0.45f, 1.0f);
        }
    }

    /** Sends an interactive clickable Bungee chat card for Auto-Bus settings and waypoints. */
    static void sendSettingsCard(Player player) {
        BusSession sess = SESSIONS.get(player.getUniqueId());
        BusSettings cfg = sess != null ? sess.settings : new BusSettings();
        int srcCount = sess != null ? sess.sources.size() : 0;
        int wpCount = sess != null ? sess.waypoints.size() : 0;
        int dstCount = sess != null ? sess.dests.size() : 0;
        String activeBlock = cfg.supportBlock.startsWith("minecraft:")
                ? cfg.supportBlock.substring("minecraft:".length())
                : cfg.supportBlock;

        ComponentBuilder header = new ComponentBuilder("⚡ Auto-Bus Settings ").color(ChatColor.AQUA).bold(true)
                .append("(" + srcCount + "S · " + wpCount + "W · " + dstCount + "D)").color(ChatColor.GRAY).bold(false);
        player.spigot().sendMessage(header.create());

        // Row 1: Carrier block presets
        String[] presets = {"smooth_stone", "white_concrete", "wool", "concrete", "terracotta"};
        ComponentBuilder blocksRow = new ComponentBuilder("  Block: ").color(ChatColor.DARK_GRAY);
        for (int i = 0; i < presets.length; i++) {
            String pName = presets[i];
            boolean isFamily = "wool".equals(pName) || "concrete".equals(pName) || "terracotta".equals(pName);
            String label = isFamily ? (pName + "*") : pName;
            boolean active = activeBlock.equalsIgnoreCase(pName);
            if (i > 0) blocksRow.append(" ");
            blocksRow.append(SpigotPlacementManager.clickBtn(
                    label,
                    "/nuc bus set block " + pName,
                    isFamily ? "Per-lane colored " + pName + " carrier" : "Carrier block: minecraft:" + pName,
                    active ? ChatColor.AQUA : ChatColor.GRAY));
        }
        boolean isPreset = false;
        for (String pName : presets) {
            if (activeBlock.equalsIgnoreCase(pName)) {
                isPreset = true;
                break;
            }
        }
        if (!isPreset) {
            blocksRow.append(" ").append(new TextComponent(ChatColor.GREEN + "[" + cfg.compactBlockLabel() + "]"));
        }
        player.spigot().sendMessage(blocksRow.create());

        // Row 2: Equalize, Margin, Refresh, Stair cap
        ComponentBuilder optsRow = new ComponentBuilder("  Tune: ").color(ChatColor.DARK_GRAY)
                .append(SpigotPlacementManager.clickBtn(
                        "Eq: " + (cfg.equalize ? "ON" : "OFF"),
                        "/nuc bus set equalize " + (cfg.equalize ? "off" : "on"),
                        "Toggle repeater delay equalization across lanes",
                        cfg.equalize ? ChatColor.GREEN : ChatColor.YELLOW))
                .append("  Margin:").color(ChatColor.DARK_GRAY);
        for (int m : new int[]{4, 8, 12, 16}) {
            optsRow.append(" ").append(SpigotPlacementManager.clickBtn(
                    String.valueOf(m),
                    "/nuc bus set margin " + m,
                    "Set routing bounding-box margin to " + m,
                    cfg.margin == m ? ChatColor.AQUA : ChatColor.GRAY));
        }
        optsRow.append("  Refresh:").color(ChatColor.DARK_GRAY);
        for (int r : new int[]{11, 13}) {
            optsRow.append(" ").append(SpigotPlacementManager.clickBtn(
                    String.valueOf(r),
                    "/nuc bus set refresh " + r,
                    "Set max wire length before repeater refresh to " + r,
                    cfg.refresh == r ? ChatColor.AQUA : ChatColor.GRAY));
        }
        optsRow.append("  Stairs:").color(ChatColor.DARK_GRAY);
        for (int sc : new int[]{2, 4, 6}) {
            optsRow.append(" ").append(SpigotPlacementManager.clickBtn(
                    String.valueOf(sc),
                    "/nuc bus set staircap " + sc,
                    "Set staircase elevation step cap to " + sc,
                    cfg.stairCap == sc ? ChatColor.AQUA : ChatColor.GRAY));
        }
        player.spigot().sendMessage(optsRow.create());

        // Row 2b: Floor Painting & Anti-Twist
        ComponentBuilder smartRow = new ComponentBuilder("  Floor: ").color(ChatColor.DARK_GRAY)
                .append(SpigotPlacementManager.clickBtn(
                        "AUTO", "/nuc bus set paintfloor auto",
                        "Paint floor for wool/concrete/terracotta families",
                        cfg.paintFloor == null ? ChatColor.AQUA : ChatColor.GRAY))
                .append(" ").append(SpigotPlacementManager.clickBtn(
                        "ON", "/nuc bus set paintfloor on",
                        "Always paint solid floor under routed lanes",
                        Boolean.TRUE.equals(cfg.paintFloor) ? ChatColor.GREEN : ChatColor.GRAY))
                .append(" ").append(SpigotPlacementManager.clickBtn(
                        "OFF", "/nuc bus set paintfloor off",
                        "Air-only bridging (keep existing floor blocks)",
                        Boolean.FALSE.equals(cfg.paintFloor) ? ChatColor.RED : ChatColor.GRAY))
                .append("  Anti-Twist: ").color(ChatColor.DARK_GRAY)
                .append(SpigotPlacementManager.clickBtn(
                        cfg.antiTwist ? "ON" : "OFF",
                        "/nuc bus set antitwist " + (cfg.antiTwist ? "off" : "on"),
                        "Auto-untwist crossed bus endpoints",
                        cfg.antiTwist ? ChatColor.GREEN : ChatColor.YELLOW))
                .append("  Analog: ").color(ChatColor.DARK_GRAY)
                .append(SpigotPlacementManager.clickBtn(
                        cfg.analog ? "ON" : "OFF",
                        "/nuc bus set analog " + (cfg.analog ? "off" : "on"),
                        "Comparator zero-loss signal-strength (0..15) preservation",
                        cfg.analog ? ChatColor.LIGHT_PURPLE : ChatColor.GRAY))
                .append("  3D: ").color(ChatColor.DARK_GRAY)
                .append(SpigotPlacementManager.clickBtn(
                        cfg.bridge ? "ON" : "OFF",
                        "/nuc bus set bridge " + (cfg.bridge ? "off" : "on"),
                        "Allow 3D over/under bridges & 0-tick glass towers",
                        cfg.bridge ? ChatColor.GREEN : ChatColor.RED));
        player.spigot().sendMessage(smartRow.create());

        // Row 3: Waypoint list + quick actions
        ChatColor wpCol = colorFor(PinKind.WP);
        ComponentBuilder wpRow = new ComponentBuilder("  Path: ").color(ChatColor.DARK_GRAY);
        if (sess == null || sess.waypoints.isEmpty()) {
            wpRow.append("(direct S → D) ").color(ChatColor.GRAY);
        } else {
            int shown = Math.min(sess.waypoints.size(), 4);
            for (int i = 0; i < shown; i++) {
                PinEntry wp = sess.waypoints.get(i);
                if (i > 0) wpRow.append(" → ").color(ChatColor.DARK_GRAY);
                wpRow.append("W" + i + "(" + wp.x + "," + wp.y + "," + wp.z + ")").color(wpCol);
            }
            if (sess.waypoints.size() > shown) {
                wpRow.append(" +" + (sess.waypoints.size() - shown) + " more").color(ChatColor.DARK_GRAY);
            }
            wpRow.append(" ");
        }
        wpRow.append(SpigotPlacementManager.clickBtn(
                        "+ WP Here", "/nuc bus wp add", "Drop control point at your position", wpCol))
                .append(" ").append(SpigotPlacementManager.clickBtn(
                        "Pop WP", "/nuc bus wp pop", "Remove the last waypoint", ChatColor.YELLOW))
                .append(" ").append(SpigotPlacementManager.clickBtn(
                        "Clear WPs", "/nuc bus wp clear", "Clear all waypoints", ChatColor.RED))
                .append(" ").append(SpigotPlacementManager.clickBtn(
                        "⚡ Route", "/nuc route go", "Route bus now with these settings", ChatColor.GREEN));
        player.spigot().sendMessage(wpRow.create());
    }

    static void cmdClear(Player player) {
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess != null) {
            sess.clearPins();
        }
        SpigotPlacementManager.playSound(player, Sound.UI_BUTTON_CLICK, 0.5f, 0.8f);
        SpigotHudManager.deferActionBar(player.getUniqueId(), 24);
        SpigotPlacementManager.sendActionBar(player, ChatColor.GRAY + "Cleared all Auto-Bus pins & waypoints");
    }

    static void cmdUndo(Player player) {
        UUID pid = player.getUniqueId();
        BusSession sess = SESSIONS.get(pid);
        boolean hasBusGhost = SpigotPlacementManager.hasActiveBusGhost(pid);
        long topBusPasteSeq = SpigotPlacementManager.topBusUndoSeq(pid);
        boolean hasPinHistory = sess != null && !sess.undoStack.isEmpty();
        long lastPinSeq = sess != null ? sess.lastPinEditSeq : 0L;

        AutoBusUndoDecision.UndoAction action = AutoBusUndoDecision.resolveBusUndo(
                hasBusGhost,
                topBusPasteSeq >= 0L,
                topBusPasteSeq,
                hasPinHistory,
                lastPinSeq
        );

        switch (action) {
            case CANCEL_BUS_GHOST -> SpigotPlacementManager.cancel(player);
            case UNDO_BUS_PASTE -> {
                SpigotPlacementManager.undo(player);
                if (sess != null) {
                    sess.clearFailedMarkers();
                }
            }
            case UNDO_PIN -> {
                if (sess == null || sess.undoStack.isEmpty()) {
                    SpigotHudManager.deferActionBar(pid, 24);
                    SpigotPlacementManager.sendActionBar(player,
                            ChatColor.YELLOW + "No Auto-Bus preview, pasted bus, pins, or waypoints to undo");
                    return;
                }
                PinAction act = sess.undoStack.pop();
                List<PinEntry> list = listFor(sess, act.kind());
                int removed = 0;
                for (int i = 0; i < act.count() && !list.isEmpty(); i++) {
                    PinEntry pe = list.remove(list.size() - 1);
                    pe.removeMarker();
                    removed++;
                }
                sess.clearFailedMarkers();
                if (!sess.hasAnyPin()) {
                    sess.worldName = null;
                }
                String label = switch (act.kind()) {
                    case SRC -> "source pin(s)";
                    case DST -> "dest pin(s)";
                    case WP -> "waypoint(s)";
                };
                SpigotPlacementManager.playSound(player, Sound.UI_BUTTON_CLICK, 0.5f, 0.75f);
                SpigotHudManager.deferActionBar(pid, 24);
                SpigotPlacementManager.sendActionBar(player, ChatColor.GOLD + "↩ Undid " + removed + " " + label
                        + " · " + sess.sources.size() + "S·" + sess.waypoints.size() + "W·" + sess.dests.size() + "D");
            }
            case NONE -> {
                SpigotHudManager.deferActionBar(pid, 24);
                SpigotPlacementManager.sendActionBar(player,
                        ChatColor.YELLOW + "No Auto-Bus preview, pasted bus, pins, or waypoints to undo");
            }
        }
    }

    static void cmdSwap(Player player) {
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess == null || (sess.sources.isEmpty() && sess.dests.isEmpty())) {
            SpigotHudManager.deferActionBar(player.getUniqueId(), 24);
            SpigotPlacementManager.sendActionBar(player, ChatColor.YELLOW + "No Auto-Bus pins to swap");
            return;
        }
        List<PinEntry> tmp = new ArrayList<>(sess.sources);
        sess.sources.clear();
        sess.sources.addAll(sess.dests);
        sess.dests.clear();
        sess.dests.addAll(tmp);
        rebuildMarkers(player, sess);
        SpigotPlacementManager.playSound(player, Sound.BLOCK_NOTE_BLOCK_CHIME, 0.55f, 1.1f);
        SpigotHudManager.deferActionBar(player.getUniqueId(), 24);
        SpigotPlacementManager.sendActionBar(player, ChatColor.AQUA + "⇄ Swapped S ↔ D pins · "
                + sess.sources.size() + "S·" + sess.waypoints.size() + "W·" + sess.dests.size() + "D");
    }

    static void cmdList(Player player) {
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess == null || !sess.hasAnyPin()) {
            player.sendMessage(ChatColor.YELLOW + "[Nucleation] No Auto-Bus pins set. Run /nuc wand to start.");
            return;
        }
        player.sendMessage(ChatColor.AQUA + "" + ChatColor.BOLD + "⚡ Auto-Bus Pins "
                + ChatColor.GRAY + "(" + sess.sources.size() + "S · " + sess.waypoints.size()
                + "W · " + sess.dests.size() + "D)");
        int rows = Math.max(sess.sources.size(), sess.dests.size());
        for (int i = 0; i < rows; i++) {
            String sStr = i < sess.sources.size()
                    ? ChatColor.AQUA + "S" + i + "(" + sess.sources.get(i).x + "," + sess.sources.get(i).y + "," + sess.sources.get(i).z + ")"
                    : ChatColor.DARK_GRAY + "S" + i + "(—)";
            String dStr = i < sess.dests.size()
                    ? ChatColor.GOLD + "D" + i + "(" + sess.dests.get(i).x + "," + sess.dests.get(i).y + "," + sess.dests.get(i).z + ")"
                    : ChatColor.DARK_GRAY + "D" + i + "(—)";
            player.sendMessage("  " + sStr + ChatColor.DARK_GRAY + "  →  " + dStr);
        }
        if (!sess.waypoints.isEmpty()) {
            cmdWpList(player);
        }
    }

    static void cmdGo(Player player, int marginArg, boolean equalize) {
        cmdGo(player, marginArg, Boolean.valueOf(equalize));
    }

    static void cmdGo(Player player, int marginArg, Boolean equalizeOverride) {
        if (!NucleationCoreBridge.isAvailable()) {
            player.sendMessage(ChatColor.RED + "[Nucleation] Core native library is unavailable for Auto-Bus routing.");
            return;
        }
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess == null || sess.sources.isEmpty() || sess.dests.isEmpty()) {
            player.sendMessage(ChatColor.YELLOW + "[Nucleation] Place both Source (Left-click) and Dest (Right-click) pins with /nuc wand first.");
            return;
        }
        if (sess.sources.size() != sess.dests.size()) {
            player.sendMessage(ChatColor.RED + "[Nucleation] Pin mismatch: " + sess.sources.size()
                    + " source pin(s) vs " + sess.dests.size()
                    + " dest pin(s). Match counts or use /nuc route undo.");
            SpigotPlacementManager.playSound(player, Sound.ENTITY_VILLAGER_NO, 0.5f, 1.0f);
            return;
        }
        World world = sess.worldName != null ? Bukkit.getWorld(sess.worldName) : player.getWorld();
        if (world == null) {
            player.sendMessage(ChatColor.RED + "[Nucleation] Pin world is not loaded.");
            return;
        }

        BusSettings runSettings = sess.settings.copy();
        if (marginArg > 0) {
            runSettings.margin = Math.max(BusSettings.MIN_MARGIN, Math.min(BusSettings.MAX_MARGIN, marginArg));
        }
        if (equalizeOverride != null) {
            runSettings.equalize = equalizeOverride;
        }
        int margin = runSettings.margin;
        boolean equalize = runSettings.equalize;

        int bits = sess.sources.size();
        int[] srcPins = new int[bits * 3];
        int[] dstPins = new int[bits * 3];
        int minX = Integer.MAX_VALUE, minY = Integer.MAX_VALUE, minZ = Integer.MAX_VALUE;
        int maxX = Integer.MIN_VALUE, maxY = Integer.MIN_VALUE, maxZ = Integer.MIN_VALUE;

        for (int i = 0; i < bits; i++) {
            PinEntry sp = sess.sources.get(i);
            PinEntry dp = sess.dests.get(i);
            srcPins[i * 3] = sp.x; srcPins[i * 3 + 1] = sp.y; srcPins[i * 3 + 2] = sp.z;
            dstPins[i * 3] = dp.x; dstPins[i * 3 + 1] = dp.y; dstPins[i * 3 + 2] = dp.z;
            minX = Math.min(minX, Math.min(sp.x, dp.x));
            minY = Math.min(minY, Math.min(sp.y, dp.y));
            minZ = Math.min(minZ, Math.min(sp.z, dp.z));
            maxX = Math.max(maxX, Math.max(sp.x, dp.x));
            maxY = Math.max(maxY, Math.max(sp.y, dp.y));
            maxZ = Math.max(maxZ, Math.max(sp.z, dp.z));
        }

        // Expand capture box to include ALL waypoints + settings.margin.
        List<int[]> wpCoords = new ArrayList<>(sess.waypoints.size());
        for (PinEntry wp : sess.waypoints) {
            wpCoords.add(new int[]{wp.x, wp.y, wp.z});
            minX = Math.min(minX, wp.x);
            minY = Math.min(minY, wp.y);
            minZ = Math.min(minZ, wp.z);
            maxX = Math.max(maxX, wp.x);
            maxY = Math.max(maxY, wp.y);
            maxZ = Math.max(maxZ, wp.z);
        }

        IntBox captureBox = new IntBox(
                minX - margin,
                Math.max(world.getMinHeight(), minY - Math.max(4, margin / 2)),
                minZ - margin,
                maxX + margin,
                Math.min(world.getMaxHeight() - 1, maxY + Math.max(8, margin)),
                maxZ + margin
        );

        SpigotPlacementManager.CapturedGrid captured;
        try {
            captured = SpigotPlacementManager.captureBox(world, captureBox, "autobus");
        } catch (IllegalArgumentException ex) {
            player.sendMessage(ChatColor.RED + "[Nucleation] " + ex.getMessage());
            return;
        }

        byte[] obstaclesBytes = captured.grid().encode();
        String optsJson = runSettings.toRouteOptsJson("bus", wpCoords);
        SpigotHudManager.deferActionBar(player.getUniqueId(), 40);
        SpigotPlacementManager.sendActionBar(player, ChatColor.AQUA + "⚡ Routing " + bits
                + "-bit bus (" + runSettings.compactBlockLabel()
                + ", m" + margin + ", eq=" + equalize
                + (wpCoords.isEmpty() ? "" : ", " + wpCoords.size() + "W") + ")…");

        SpigotPlacementManager.runAsync(() -> {
            try {
                byte[] outBytes = bits == 1
                        ? NucleationCoreBridge.nativeRouteNet(obstaclesBytes, srcPins, dstPins, "net_0", optsJson)
                        : NucleationCoreBridge.nativeRouteBus(obstaclesBytes, srcPins, dstPins, optsJson);
                NucleationBlockGrid delta = NucleationBlockGrid.decode(outBytes);
                NucleationCoreUi.AutoBusReport report = parseRouteReport(delta.metaJson(), bits, equalize);
                List<NucleationCoreUi.FailedPin> failedPins = NucleationCoreUi.parseFailedPins(delta.metaJson());
                boolean twisted = false;
                boolean untwisted = false;
                try {
                    if (NucleationCoreUi.parseJson(delta.metaJson()) instanceof Map<?, ?> mm) {
                        twisted = Boolean.TRUE.equals(mm.get("twisted"));
                        untwisted = Boolean.TRUE.equals(mm.get("untwisted"));
                    }
                } catch (IllegalArgumentException ignored) {
                }
                final boolean wasTwisted = twisted;
                final boolean wasUntwisted = untwisted;

                SpigotPlacementManager.runOnMain(() -> {
                    if (!player.isOnline()) return;
                    setFailedMarkers(player, world, sess, failedPins);
                    if (!report.ok()) {
                        String friendly = formatFriendlyRouteError(report.error());
                        SpigotHudManager.deferActionBar(player.getUniqueId(), 30);
                        SpigotPlacementManager.sendActionBar(player, ChatColor.RED + "Auto-Bus could not find a path");
                        player.sendMessage(ChatColor.RED + "[Nucleation] " + friendly);
                        for (NucleationCoreUi.FailedPin fp : failedPins) {
                            player.spigot().sendMessage(new ComponentBuilder("  " + fp.shortBadgeText() + " ")
                                    .color(ChatColor.RED)
                                    .append(SpigotPlacementManager.clickBtn("TP",
                                            "/tp @s " + fp.x() + " " + (fp.y() + 1) + " " + fp.z(),
                                            "Teleport to failed pin", ChatColor.YELLOW))
                                    .create());
                        }
                        SpigotPlacementManager.playSound(player, Sound.ENTITY_VILLAGER_NO, 0.5f, 1.0f);
                        return;
                    }
                    if (delta.blockCount() > 0) {
                        SpigotPlacementManager.startGhostAt(
                                player,
                                "autobus-" + bits + "b",
                                delta,
                                world,
                                delta.originX(),
                                delta.originY(),
                                delta.originZ(),
                                false
                        );
                        SpigotPlacementManager.sendActionBar(player,
                                (report.failedBits() == 0 ? ChatColor.GREEN : ChatColor.YELLOW) + report.actionBar());
                        for (String line : report.chatLines()) {
                            player.sendMessage(ChatColor.GRAY + formatFriendlyRouteError(line));
                        }
                        if (wasTwisted && !wasUntwisted) {
                            player.spigot().sendMessage(new ComponentBuilder("  ⚠ Bus pins appear crossed — ")
                                    .color(ChatColor.YELLOW)
                                    .append(SpigotPlacementManager.clickBtn("⇄ Swap D", "/nuc route swap",
                                            "Reverse destination order to untwist", ChatColor.GOLD))
                                    .append(" ")
                                    .append(SpigotPlacementManager.clickBtn("Anti-Twist ON", "/nuc bus set antitwist on",
                                            "Auto-align crossed bus lanes", ChatColor.AQUA))
                                    .create());
                        } else if (wasUntwisted) {
                            player.sendMessage(ChatColor.AQUA + "  ✓ Auto-untwisted crossed destination pins for flat routing.");
                        }
                        SpigotPlacementManager.sendConfirmBar(
                                player,
                                ChatColor.AQUA + "⚡ Auto-Bus " + report.routedBits() + "/" + report.bits() + "b",
                                false,
                                "Clear Pins",
                                "/nuc route clear"
                        );
                    } else {
                        SpigotPlacementManager.sendActionBar(player, ChatColor.YELLOW + report.actionBar());
                        for (String line : report.chatLines()) {
                            player.sendMessage(ChatColor.YELLOW + formatFriendlyRouteError(line));
                        }
                        SpigotPlacementManager.playSound(player, Sound.ENTITY_VILLAGER_NO, 0.5f, 1.0f);
                    }
                });
            } catch (Throwable t) {
                SpigotPlacementManager.runOnMain(() -> {
                    if (!player.isOnline()) return;
                    String msg = formatFriendlyRouteError(t.getMessage() != null ? t.getMessage() : t.toString());
                    SpigotHudManager.deferActionBar(player.getUniqueId(), 30);
                    SpigotPlacementManager.sendActionBar(player, ChatColor.RED + "Auto-Bus error");
                    player.sendMessage(ChatColor.RED + "[Nucleation] " + msg);
                    SpigotPlacementManager.playSound(player, Sound.ENTITY_VILLAGER_NO, 0.5f, 1.0f);
                });
            }
        });
    }

    /**
     * Parses both {@code nativeRouteBus} and {@code nativeRouteNet} metadata JSON cleanly,
     * counting {@code drcViolations} accurately whether Rust emits a JSON array or integer.
     */
    private static NucleationCoreUi.AutoBusReport parseRouteReport(String metaJson, int bits, boolean equalize) {
        try {
            Object root = NucleationCoreUi.parseJson(metaJson);
            if (root instanceof Map<?, ?> m) {
                int drcCount = 0;
                Object dv = m.get("drcViolations");
                if (dv instanceof List<?> list) {
                    drcCount = list.size();
                } else if (dv instanceof Number num) {
                    drcCount = num.intValue();
                }
                if (bits == 1 && !m.containsKey("bits")) {
                    boolean routed = Boolean.TRUE.equals(m.get("routed"));
                    int blocks = intVal(m.get("blocksPlaced"), 0);
                    int delayRt = intVal(m.get("delayTicks"), 0);
                    int len = intVal(m.get("wireLength"), 0);
                    long elapsedMs = Math.round(doubleVal(m.get("elapsedMs"), 0.0));
                    String err = m.get("error") != null ? String.valueOf(m.get("error")) : null;
                    List<NucleationCoreUi.AutoBusLane> lanes = List.of(
                            new NucleationCoreUi.AutoBusLane(0, routed, delayRt, len, err));
                    return new NucleationCoreUi.AutoBusReport(
                            1, routed ? 1 : 0, routed ? 0 : 1, blocks,
                            delayRt, delayRt, 0, equalize, drcCount, lanes, elapsedMs,
                            routed ? null : (err != null ? err : "route failed"));
                }
                NucleationCoreUi.AutoBusReport parsed = NucleationCoreUi.parseAutoBus(metaJson);
                if (drcCount != parsed.drcCount()) {
                    return new NucleationCoreUi.AutoBusReport(
                            parsed.bits(), parsed.routedBits(), parsed.failedBits(),
                            parsed.blocksPlaced(), parsed.minDelayRt(), parsed.maxDelayRt(),
                            parsed.skewRt(), parsed.equalized(), drcCount,
                            parsed.lanes(), parsed.elapsedMs(), parsed.error());
                }
                return parsed;
            }
        } catch (IllegalArgumentException ignored) {
        }
        return NucleationCoreUi.parseAutoBus(metaJson);
    }

    private static int intVal(Object v, int def) {
        return v instanceof Number n ? n.intValue() : def;
    }

    private static double doubleVal(Object v, double def) {
        return v instanceof Number n ? n.doubleValue() : def;
    }

    static List<String> tabComplete(String[] args) {
        if (args.length == 2) {
            return List.of("wand", "pin", "wp", "config", "settings", "set", "go", "clear", "undo", "list", "swap");
        }
        String sub = args[1].toLowerCase(Locale.ROOT);
        if (args.length == 3 && "pin".equals(sub)) {
            return List.of("src", "dst");
        }
        if (args.length == 3 && "go".equals(sub)) {
            return List.of("4", "8", "12", "16", "24");
        }
        if (args.length == 4 && "go".equals(sub)) {
            return List.of("equalize:true", "equalize:false");
        }
        if (args.length == 3 && "wp".equals(sub)) {
            return List.of("add", "pop", "clear", "list");
        }
        if (args.length == 3 && "set".equals(sub)) {
            return List.of("block", "equalize", "margin", "refresh", "staircap", "paintfloor", "antitwist", "analog", "bridge");
        }
        if (args.length == 4 && "set".equals(sub)) {
            return switch (args[2].toLowerCase(Locale.ROOT)) {
                case "block", "support", "supportblock" -> BusSettings.BLOCK_PRESETS;
                case "equalize", "eq", "antitwist", "anti_twist", "twist",
                     "analog", "hex", "comparator", "ss", "bridge", "bridges", "3d" -> List.of("on", "off");
                case "paintfloor", "paint_floor", "floor" -> List.of("auto", "on", "off");
                case "margin" -> List.of("4", "8", "12", "16", "24");
                case "refresh" -> List.of("8", "11", "13", "14");
                case "staircap", "stairs" -> List.of("2", "4", "6", "8");
                default -> List.of();
            };
        }
        return List.of();
    }
}
