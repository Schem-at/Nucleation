package io.schemat.nucleation.tick;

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
import org.bukkit.entity.Player;
import org.bukkit.entity.TextDisplay;
import org.bukkit.event.block.Action;
import org.bukkit.event.player.PlayerInteractEvent;
import org.bukkit.inventory.EquipmentSlot;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.meta.ItemMeta;
import org.bukkit.persistence.PersistentDataType;
import org.bukkit.util.Vector;

/**
 * Interactive Auto-Bus pin selection wand ({@code /nuc route wand}) with
 * floating {@link TextDisplay} pin badges ({@code S0..}, {@code D0..}),
 * Shift+Click contiguous row/column bus auto-scanning (1- or 2-block pitch),
 * undo/swap/clear, and non-blocking negotiated-congestion routing via
 * {@link NucleationCoreBridge#nativeRouteBus} / {@link NucleationCoreBridge#nativeRouteNet}.
 */
final class SpigotAutoBusWand {
    private static final int MAX_BUS_PINS = 32;
    private static final int DEFAULT_MARGIN = 8;
    private static final Color SRC_BG = Color.fromARGB(170, 8, 28, 36);
    private static final Color DST_BG = Color.fromARGB(170, 36, 24, 6);
    private static final Particle.DustOptions SRC_DUST = new Particle.DustOptions(Color.fromRGB(0x26, 0xEB, 0xFF), 1.15f);
    private static final Particle.DustOptions DST_DUST = new Particle.DustOptions(Color.fromRGB(0xFF, 0xB8, 0x29), 1.15f);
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

    private static final class PinEntry {
        final int x;
        final int y;
        final int z;
        TextDisplay marker;

        PinEntry(int x, int y, int z, TextDisplay marker) {
            this.x = x;
            this.y = y;
            this.z = z;
            this.marker = marker;
        }

        void removeMarker() {
            if (marker != null && marker.isValid()) {
                marker.remove();
            }
            marker = null;
        }
    }

    private record PinAction(boolean isSource, int count) {}

    private static final class BusSession {
        String worldName;
        final List<PinEntry> sources = new ArrayList<>();
        final List<PinEntry> dests = new ArrayList<>();
        final Deque<PinAction> undoStack = new ArrayDeque<>();

        void clearAll() {
            for (PinEntry p : sources) p.removeMarker();
            for (PinEntry p : dests) p.removeMarker();
            sources.clear();
            dests.clear();
            undoStack.clear();
            worldName = null;
        }
    }

    private static NucleationSpigotPlugin plugin;
    private static NamespacedKey wandKey;
    private static final Map<UUID, BusSession> SESSIONS = new ConcurrentHashMap<>();

    private SpigotAutoBusWand() {}

    static void init(NucleationSpigotPlugin owner) {
        plugin = owner;
        wandKey = new NamespacedKey(owner, "autobus_wand");
    }

    static void shutdownAll() {
        for (BusSession s : SESSIONS.values()) {
            s.clearAll();
        }
        SESSIONS.clear();
    }

    static void onPlayerQuit(UUID playerId) {
        BusSession s = SESSIONS.remove(playerId);
        if (s != null) {
            s.clearAll();
        }
    }

    static boolean isWand(ItemStack item) {
        if (item == null || wandKey == null) return false;
        ItemMeta meta = item.getItemMeta();
        return meta != null && meta.getPersistentDataContainer().has(wandKey, PersistentDataType.BYTE);
    }

    static void giveWand(Player player) {
        ItemStack wand = new ItemStack(Material.AMETHYST_SHARD);
        ItemMeta meta = wand.getItemMeta();
        if (meta != null) {
            meta.setDisplayName(ChatColor.AQUA + "" + ChatColor.BOLD + "⚡ Nucleation Auto-Bus Wand");
            meta.setEnchantmentGlintOverride(true);
            meta.setLore(List.of(
                    ChatColor.GRAY + "Left-click block: " + ChatColor.AQUA + "Add Source pin (S0..)",
                    ChatColor.GRAY + "Shift+Left-click: " + ChatColor.AQUA + "Auto-scan Source bus",
                    ChatColor.GRAY + "Right-click block: " + ChatColor.GOLD + "Add Dest pin (D0..)",
                    ChatColor.GRAY + "Shift+Right-click: " + ChatColor.GOLD + "Auto-scan Dest bus",
                    ChatColor.DARK_GRAY + "Run /nuc route go when pins match!"
            ));
            meta.getPersistentDataContainer().set(wandKey, PersistentDataType.BYTE, (byte) 1);
            wand.setItemMeta(meta);
        }
        Map<Integer, ItemStack> overflow = player.getInventory().addItem(wand);
        if (!overflow.isEmpty()) {
            player.getWorld().dropItemNaturally(player.getLocation(), wand);
        }
        SpigotPlacementManager.playSound(player, Sound.ENTITY_EXPERIENCE_ORB_PICKUP, 0.65f, 1.35f);
        player.sendMessage(ChatColor.AQUA + "[Nucleation] Gave Auto-Bus Wand! "
                + ChatColor.GRAY + "Left=S · Shift+Left=Scan S · Right=D · Shift+Right=Scan D · "
                + ChatColor.WHITE + "/nuc route go");
    }

    /** Handles Left/Right (+Shift) clicks with the Auto-Bus Wand. Returns {@code true} if handled. */
    static boolean handleInteract(PlayerInteractEvent e) {
        if (e.getHand() != EquipmentSlot.HAND) return false;
        Action action = e.getAction();
        if (action != Action.LEFT_CLICK_BLOCK && action != Action.RIGHT_CLICK_BLOCK) return false;
        Block clicked = e.getClickedBlock();
        if (clicked == null) return false;
        Player p = e.getPlayer();
        if (!isWand(p.getInventory().getItemInMainHand())) return false;

        e.setCancelled(true);
        if (!p.hasPermission(NucleationPermissions.PASTE) && !p.hasPermission(NucleationPermissions.ADMIN)) {
            SpigotPlacementManager.sendActionBar(p,
                    ChatColor.RED + "✖ Missing permission: " + NucleationPermissions.PASTE);
            return true;
        }

        boolean isSource = (action == Action.LEFT_CLICK_BLOCK);
        boolean autoScan = p.isSneaking();
        boolean snapUp = e.getBlockFace() == BlockFace.UP && !isRedstoneComponent(clicked.getType());
        Block targetBlock = snapUp ? clicked.getRelative(BlockFace.UP) : clicked;
        World world = clicked.getWorld();

        BusSession sess = SESSIONS.computeIfAbsent(p.getUniqueId(), k -> new BusSession());
        if (sess.worldName != null && !sess.worldName.equals(world.getName())) {
            sess.clearAll();
            p.sendMessage(ChatColor.YELLOW + "[Nucleation] Switched worlds — cleared previous Auto-Bus pins.");
        }
        sess.worldName = world.getName();

        List<PinEntry> list = isSource ? sess.sources : sess.dests;
        String prefix = isSource ? "S" : "D";
        ChatColor color = isSource ? ChatColor.AQUA : ChatColor.GOLD;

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
            TextDisplay td = spawnMarker(p, world, targetBlock.getX(), targetBlock.getY(), targetBlock.getZ(), prefix + idx, isSource);
            list.add(new PinEntry(targetBlock.getX(), targetBlock.getY(), targetBlock.getZ(), td));
            sess.undoStack.push(new PinAction(isSource, 1));
            world.spawnParticle(Particle.DUST,
                    targetBlock.getX() + 0.5, targetBlock.getY() + 0.35, targetBlock.getZ() + 0.5,
                    6, 0.12, 0.12, 0.12, 0.0, isSource ? SRC_DUST : DST_DUST);
            float pitch = Math.min(2.0f, 0.8f + idx * 0.06f);
            SpigotPlacementManager.playSound(p, Sound.BLOCK_NOTE_BLOCK_PLING, 0.6f, pitch);
            SpigotPlacementManager.sendActionBar(p, color + "⚡ " + prefix + idx + ChatColor.GRAY
                    + " (" + targetBlock.getX() + "," + targetBlock.getY() + "," + targetBlock.getZ() + ")"
                    + (snapUp ? " [above floor]" : "")
                    + ChatColor.DARK_GRAY + " · S:" + sess.sources.size() + " D:" + sess.dests.size());
        } else {
            ScanResult scan = autoScanBus(p, clicked);
            int added = 0;
            int firstIdx = list.size();
            for (Block b : scan.blocks()) {
                if (list.size() >= MAX_BUS_PINS) break;
                Block pinBlk = snapUp ? b.getRelative(BlockFace.UP) : b;
                if (containsPin(list, pinBlk.getX(), pinBlk.getY(), pinBlk.getZ())) continue;
                int idx = list.size();
                TextDisplay td = spawnMarker(p, world, pinBlk.getX(), pinBlk.getY(), pinBlk.getZ(), prefix + idx, isSource);
                list.add(new PinEntry(pinBlk.getX(), pinBlk.getY(), pinBlk.getZ(), td));
                world.spawnParticle(Particle.DUST,
                        pinBlk.getX() + 0.5, pinBlk.getY() + 0.35, pinBlk.getZ() + 0.5,
                        4, 0.1, 0.1, 0.1, 0.0, isSource ? SRC_DUST : DST_DUST);
                added++;
            }
            if (added > 0) {
                sess.undoStack.push(new PinAction(isSource, added));
                int lastIdx = list.size() - 1;
                SpigotPlacementManager.playSound(p, Sound.BLOCK_NOTE_BLOCK_CHIME, 0.7f, isSource ? 1.25f : 1.05f);
                SpigotPlacementManager.sendActionBar(p, color + "⚡ Auto-scanned " + added + " "
                        + (isSource ? "source" : "dest") + " pins (" + prefix + firstIdx + "–" + prefix + lastIdx
                        + ", pitch " + scan.pitch() + ", " + faceShort(scan.face()) + ")"
                        + ChatColor.DARK_GRAY + " · S:" + sess.sources.size() + " D:" + sess.dests.size());
            } else {
                SpigotPlacementManager.sendActionBar(p,
                        ChatColor.YELLOW + "No new matching pins found along row/column");
            }
        }
        return true;
    }

    private record ScanResult(List<Block> blocks, BlockFace face, int pitch) {}

    private static ScanResult autoScanBus(Player player, Block start) {
        Material target = start.getType();
        Vector look = player.getLocation().getDirection().setY(0);
        if (look.lengthSquared() < 1e-4) look = new Vector(0, 0, 1);
        else look.normalize();
        // Right-hand vector perpendicular to player gaze (tie-break prefers left-to-right buses)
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
                    // For pitch=2, skip false positives if immediately adjacent block is also identical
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
                                           String text, boolean isSource) {
        Location loc = new Location(world, x + 0.5, y + 1.38, z + 0.5);
        ChatColor col = isSource ? ChatColor.AQUA : ChatColor.GOLD;
        Color bg = isSource ? SRC_BG : DST_BG;
        Display.Brightness bright = new Display.Brightness(15, 15);
        TextDisplay td = world.spawn(loc, TextDisplay.class, e -> {
            e.setText(col + "" + ChatColor.BOLD + text);
            e.setBillboard(Display.Billboard.CENTER);
            e.setBackgroundColor(bg);
            e.setShadowed(true);
            e.setSeeThrough(true);
            e.setPersistent(false);
            e.setInvulnerable(true);
            e.setVisibleByDefault(false);
            e.setBrightness(bright);
            e.setViewRange(2.0f);
        });
        owner.showEntity(plugin, td);
        return td;
    }

    private static void rebuildMarkers(Player player, BusSession sess) {
        World world = sess.worldName != null ? Bukkit.getWorld(sess.worldName) : player.getWorld();
        if (world == null) return;
        for (int i = 0; i < sess.sources.size(); i++) {
            PinEntry pe = sess.sources.get(i);
            pe.removeMarker();
            pe.marker = spawnMarker(player, world, pe.x, pe.y, pe.z, "S" + i, true);
        }
        for (int i = 0; i < sess.dests.size(); i++) {
            PinEntry pe = sess.dests.get(i);
            pe.removeMarker();
            pe.marker = spawnMarker(player, world, pe.x, pe.y, pe.z, "D" + i, false);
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
    // /nuc route <wand|pin|go|clear|undo|list|swap>
    // -------------------------------------------------------------------------

    static void cmdPin(Player player, boolean isSource, int x, int y, int z) {
        World world = player.getWorld();
        BusSession sess = SESSIONS.computeIfAbsent(player.getUniqueId(), k -> new BusSession());
        if (sess.worldName != null && !sess.worldName.equals(world.getName())) {
            sess.clearAll();
            player.sendMessage(ChatColor.YELLOW + "[Nucleation] Switched worlds — cleared previous Auto-Bus pins.");
        }
        sess.worldName = world.getName();

        List<PinEntry> list = isSource ? sess.sources : sess.dests;
        String prefix = isSource ? "S" : "D";
        ChatColor color = isSource ? ChatColor.AQUA : ChatColor.GOLD;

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
        TextDisplay td = spawnMarker(player, world, x, y, z, prefix + idx, isSource);
        list.add(new PinEntry(x, y, z, td));
        sess.undoStack.push(new PinAction(isSource, 1));
        world.spawnParticle(Particle.DUST,
                x + 0.5, y + 0.35, z + 0.5,
                6, 0.12, 0.12, 0.12, 0.0, isSource ? SRC_DUST : DST_DUST);
        float pitch = Math.min(2.0f, 0.8f + idx * 0.06f);
        SpigotPlacementManager.playSound(player, Sound.BLOCK_NOTE_BLOCK_PLING, 0.6f, pitch);
        String msg = color + "⚡ " + prefix + idx + ChatColor.GRAY + " (" + x + "," + y + "," + z + ")"
                + ChatColor.DARK_GRAY + " · S:" + sess.sources.size() + " D:" + sess.dests.size();
        SpigotPlacementManager.sendActionBar(player, msg);
        player.sendMessage(ChatColor.AQUA + "[Nucleation] " + msg);
    }

    static void cmdClear(Player player) {
        BusSession sess = SESSIONS.remove(player.getUniqueId());
        if (sess != null) {
            sess.clearAll();
        }
        SpigotPlacementManager.playSound(player, Sound.UI_BUTTON_CLICK, 0.5f, 0.8f);
        SpigotPlacementManager.sendActionBar(player, ChatColor.GRAY + "Cleared all Auto-Bus pins");
    }

    static void cmdUndo(Player player) {
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess == null || sess.undoStack.isEmpty()) {
            SpigotPlacementManager.sendActionBar(player, ChatColor.YELLOW + "No pins to undo");
            return;
        }
        PinAction act = sess.undoStack.pop();
        List<PinEntry> list = act.isSource() ? sess.sources : sess.dests;
        int removed = 0;
        for (int i = 0; i < act.count() && !list.isEmpty(); i++) {
            PinEntry pe = list.remove(list.size() - 1);
            pe.removeMarker();
            removed++;
        }
        SpigotPlacementManager.playSound(player, Sound.UI_BUTTON_CLICK, 0.5f, 0.75f);
        SpigotPlacementManager.sendActionBar(player, ChatColor.GOLD + "↩ Undid " + removed + " "
                + (act.isSource() ? "source" : "dest") + " pin(s) · S:" + sess.sources.size()
                + " D:" + sess.dests.size());
    }

    static void cmdSwap(Player player) {
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess == null || (sess.sources.isEmpty() && sess.dests.isEmpty())) {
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
        SpigotPlacementManager.sendActionBar(player, ChatColor.AQUA + "⇄ Swapped S ↔ D pins · S:"
                + sess.sources.size() + " D:" + sess.dests.size());
    }

    static void cmdList(Player player) {
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess == null || (sess.sources.isEmpty() && sess.dests.isEmpty())) {
            player.sendMessage(ChatColor.YELLOW + "[Nucleation] No Auto-Bus pins set. Run /nuc route wand to start.");
            return;
        }
        player.sendMessage(ChatColor.AQUA + "" + ChatColor.BOLD + "⚡ Auto-Bus Pins "
                + ChatColor.GRAY + "(S:" + sess.sources.size() + " D:" + sess.dests.size() + ")");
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
    }

    static void cmdGo(Player player, int marginArg, boolean equalize) {
        if (!NucleationCoreBridge.isAvailable()) {
            player.sendMessage(ChatColor.RED + "[Nucleation] Core native library is unavailable for Auto-Bus routing.");
            return;
        }
        BusSession sess = SESSIONS.get(player.getUniqueId());
        if (sess == null || sess.sources.isEmpty() || sess.dests.isEmpty()) {
            player.sendMessage(ChatColor.YELLOW + "[Nucleation] Place both Source (Left-click) and Dest (Right-click) pins with /nuc route wand first.");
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

        int margin = Math.max(2, Math.min(32, marginArg > 0 ? marginArg : DEFAULT_MARGIN));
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

        IntBox captureBox = new IntBox(
                minX - margin,
                Math.max(world.getMinHeight(), minY - Math.max(4, margin / 2)),
                minZ - margin,
                maxX + margin,
                Math.min(world.getMaxHeight() - 1, maxY + Math.max(6, margin)),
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
        String optsJson = "{\"margin\":" + margin + ",\"equalize\":" + equalize + ",\"prefix\":\"bus\"}";
        SpigotPlacementManager.sendActionBar(player, ChatColor.AQUA + "⚡ Routing " + bits
                + "-bit bus (margin " + margin + ", eq=" + equalize + ")…");

        SpigotPlacementManager.runAsync(() -> {
            try {
                byte[] outBytes = bits == 1
                        ? NucleationCoreBridge.nativeRouteNet(obstaclesBytes, srcPins, dstPins, "net_0", optsJson)
                        : NucleationCoreBridge.nativeRouteBus(obstaclesBytes, srcPins, dstPins, optsJson);
                NucleationBlockGrid delta = NucleationBlockGrid.decode(outBytes);
                NucleationCoreUi.AutoBusReport report = parseRouteReport(delta.metaJson(), bits, equalize);

                SpigotPlacementManager.runOnMain(() -> {
                    if (!player.isOnline()) return;
                    if (!report.ok()) {
                        String friendly = formatFriendlyRouteError(report.error());
                        SpigotPlacementManager.sendActionBar(player, ChatColor.RED + "Auto-Bus could not find a path");
                        player.sendMessage(ChatColor.RED + "[Nucleation] " + friendly);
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
            return List.of("wand", "pin", "go", "clear", "undo", "list", "swap");
        }
        if (args.length == 3 && "pin".equalsIgnoreCase(args[1])) {
            return List.of("src", "dst");
        }
        if (args.length == 3 && "go".equalsIgnoreCase(args[1])) {
            return List.of("4", "8", "12", "16", "24");
        }
        if (args.length == 4 && "go".equalsIgnoreCase(args[1])) {
            return List.of("equalize:true", "equalize:false");
        }
        return List.of();
    }
}
