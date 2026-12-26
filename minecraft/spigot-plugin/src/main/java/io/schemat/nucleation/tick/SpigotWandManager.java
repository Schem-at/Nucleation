package io.schemat.nucleation.tick;

import io.schemat.nucleation.tick.NucleationWandState.WandMode;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import net.md_5.bungee.api.ChatColor;
import net.md_5.bungee.api.ChatMessageType;
import net.md_5.bungee.api.chat.TextComponent;
import org.bukkit.Color;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.Particle;
import org.bukkit.Sound;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.command.CommandSender;
import org.bukkit.entity.Player;
import org.bukkit.event.Event;
import org.bukkit.event.block.Action;
import org.bukkit.event.player.PlayerInteractEvent;
import org.bukkit.event.player.PlayerSwapHandItemsEvent;
import org.bukkit.inventory.EquipmentSlot;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.PlayerInventory;
import org.bukkit.inventory.meta.ItemMeta;
import org.bukkit.persistence.PersistentDataContainer;
import org.bukkit.persistence.PersistentDataType;

/**
 * Unified Nucleation Omni-Wand ({@code /nuc wand}) combining Auto-Bus pin routing,
 * Waypoint/Control-Point path sculpting, Probe/Breakpoint debugging, quick Auto-Stack
 * selection, and Blockpedia/DRC inspection in a single {@code F}-key-cycled tool.
 */
final class SpigotWandManager {
    private static final long INTERACT_DEBOUNCE_MS = 100L;
    private static final Particle.DustOptions STACK_DUST =
            new Particle.DustOptions(Color.fromRGB(0xFF, 0xB8, 0x29), 1.1f);

    private static final class QuickStackSel {
        String worldName;
        int[] pos1;
        int[] pos2;
    }

    private static NucleationSpigotPlugin plugin;
    private static NamespacedKey wandKey;
    private static NamespacedKey modeKey;
    private static final Map<UUID, WandMode> PLAYER_MODES = new ConcurrentHashMap<>();
    private static final Map<UUID, QuickStackSel> STACK_SELS = new ConcurrentHashMap<>();
    private static final Map<UUID, Long> LAST_INTERACT_MS = new ConcurrentHashMap<>();

    private SpigotWandManager() {}

    static void init(NucleationSpigotPlugin owner) {
        plugin = owner;
        wandKey = new NamespacedKey(owner, "nucleation_wand");
        modeKey = new NamespacedKey(owner, "nucleation_wand_mode");
    }

    static void shutdownAll() {
        PLAYER_MODES.clear();
        STACK_SELS.clear();
        LAST_INTERACT_MS.clear();
    }

    static void onPlayerQuit(UUID playerId) {
        PLAYER_MODES.remove(playerId);
        STACK_SELS.remove(playerId);
        LAST_INTERACT_MS.remove(playerId);
    }

    /** Returns {@code true} if {@code item} is the unified Omni-Wand or a legacy Auto-Bus / Probe wand. */
    static boolean isNucleationWand(ItemStack item) {
        if (item == null || item.getType().isAir()) {
            return false;
        }
        ItemMeta meta = item.getItemMeta();
        if (meta == null) {
            return false;
        }
        PersistentDataContainer pdc = meta.getPersistentDataContainer();
        if (wandKey != null && pdc.has(wandKey, PersistentDataType.BYTE)) {
            return true;
        }
        if (plugin != null) {
            NamespacedKey busKey = plugin.getAutoBusWandKey();
            NamespacedKey probeKey = plugin.getProbeWandKey();
            if (busKey != null && pdc.has(busKey, PersistentDataType.BYTE)) {
                return true;
            }
            if (probeKey != null && pdc.has(probeKey, PersistentDataType.BYTE)) {
                return true;
            }
        }
        return false;
    }

    static boolean isHoldingWand(Player player) {
        return player != null && isNucleationWand(player.getInventory().getItemInMainHand());
    }

    static boolean isLegacyProbeWand(ItemStack item) {
        if (item == null || item.getType().isAir() || plugin == null) {
            return false;
        }
        ItemMeta meta = item.getItemMeta();
        if (meta == null) {
            return false;
        }
        PersistentDataContainer pdc = meta.getPersistentDataContainer();
        if (wandKey != null && pdc.has(wandKey, PersistentDataType.BYTE)) {
            return false;
        }
        NamespacedKey probeKey = plugin.getProbeWandKey();
        return probeKey != null && pdc.has(probeKey, PersistentDataType.BYTE);
    }

    static WandMode getMode(UUID playerId) {
        if (playerId == null) {
            return WandMode.BUS;
        }
        return PLAYER_MODES.getOrDefault(playerId, WandMode.BUS);
    }

    static WandMode getMode(Player player) {
        if (player == null) {
            return WandMode.BUS;
        }
        ItemStack held = player.getInventory().getItemInMainHand();
        if (isLegacyProbeWand(held) && !PLAYER_MODES.containsKey(player.getUniqueId())) {
            return WandMode.PROBE;
        }
        WandMode cached = PLAYER_MODES.get(player.getUniqueId());
        if (cached != null) {
            return cached;
        }
        WandMode fromItem = readModeFromItem(held);
        if (fromItem != null) {
            PLAYER_MODES.put(player.getUniqueId(), fromItem);
            return fromItem;
        }
        return WandMode.BUS;
    }

    private static WandMode readModeFromItem(ItemStack item) {
        if (item == null || item.getType().isAir() || modeKey == null) {
            return null;
        }
        ItemMeta meta = item.getItemMeta();
        if (meta == null) {
            return null;
        }
        String raw = meta.getPersistentDataContainer().get(modeKey, PersistentDataType.STRING);
        return WandMode.fromString(raw);
    }

    static void setMode(Player player, WandMode mode, boolean updateHeldItem, boolean notify) {
        if (player == null || mode == null) {
            return;
        }
        PLAYER_MODES.put(player.getUniqueId(), mode);
        if (updateHeldItem) {
            ItemStack held = player.getInventory().getItemInMainHand();
            if (isNucleationWand(held)) {
                applyWandMeta(held, mode);
                player.getInventory().setItemInMainHand(held);
            }
        }
        if (notify) {
            float pitch = 0.92f + mode.ordinal() * 0.12f;
            SpigotPlacementManager.playSound(player, Sound.BLOCK_AMETHYST_BLOCK_CHIME, 0.65f, pitch);
            SpigotHudManager.pushWandToolbar(player);
        }
    }

    static ItemStack createWandItem(WandMode mode) {
        WandMode active = mode != null ? mode : WandMode.BUS;
        ItemStack wand = new ItemStack(Material.AMETHYST_SHARD);
        applyWandMeta(wand, active);
        return wand;
    }

    private static void applyWandMeta(ItemStack item, WandMode mode) {
        ItemMeta meta = item.getItemMeta();
        if (meta == null) {
            return;
        }
        ChatColor mcColor = colorOf(mode.color());
        meta.setDisplayName(mcColor + "" + ChatColor.BOLD + "⚡ Nucleation Wand"
                + ChatColor.DARK_GRAY + " · " + mcColor + mode.label());
        meta.setEnchantmentGlintOverride(false);
        try {
            meta.setItemModel(new NamespacedKey("nucleation", mode.itemModelId()));
        } catch (NoSuchMethodError ignored) {
            // MC 1.21.1–1.21.3 servers lack ItemMeta#setItemModel; keep default item sprite.
        }
        meta.setLore(List.of(
                ChatColor.GRAY + "Mode: " + mcColor + ChatColor.BOLD + mode.label()
                        + ChatColor.DARK_GRAY + " (" + mode.hint() + ")",
                ChatColor.GRAY + "Press " + ChatColor.WHITE + "F" + ChatColor.GRAY + " to cycle · "
                        + ChatColor.WHITE + "Shift+F" + ChatColor.GRAY + " previous",
                ChatColor.DARK_GRAY + "Commands: /nuc wand [bus|path|probe|stack|inspect]"
        ));
        PersistentDataContainer pdc = meta.getPersistentDataContainer();
        if (wandKey != null) {
            pdc.set(wandKey, PersistentDataType.BYTE, (byte) 1);
        }
        if (modeKey != null) {
            pdc.set(modeKey, PersistentDataType.STRING, mode.id());
        }
        item.setItemMeta(meta);
    }

    static void giveWand(Player player, WandMode requestedMode) {
        if (player == null) {
            return;
        }
        WandMode targetMode = requestedMode != null ? requestedMode : getMode(player);
        PLAYER_MODES.put(player.getUniqueId(), targetMode);

        PlayerInventory inv = player.getInventory();
        int existingSlot = -1;
        for (int i = 0; i < inv.getSize(); i++) {
            ItemStack st = inv.getItem(i);
            if (isOmniWand(st)) {
                existingSlot = i;
                break;
            }
        }

        if (existingSlot >= 0) {
            ItemStack existing = inv.getItem(existingSlot);
            applyWandMeta(existing, targetMode);
            inv.setItem(existingSlot, existing);
            if (existingSlot < 9) {
                inv.setHeldItemSlot(existingSlot);
            }
        } else {
            ItemStack wand = createWandItem(targetMode);
            Map<Integer, ItemStack> overflow = inv.addItem(wand);
            if (!overflow.isEmpty()) {
                player.getWorld().dropItemNaturally(player.getLocation(), wand);
            } else {
                for (int i = 0; i < 9; i++) {
                    if (isOmniWand(inv.getItem(i))) {
                        inv.setHeldItemSlot(i);
                        break;
                    }
                }
            }
        }

        ChatColor col = colorOf(targetMode.color());
        SpigotPlacementManager.playSound(player, Sound.BLOCK_AMETHYST_BLOCK_CHIME, 0.7f,
                0.92f + targetMode.ordinal() * 0.12f);
        player.sendMessage(col + "" + ChatColor.BOLD + "⚡ Nucleation Wand · " + targetMode.label()
                + ChatColor.GRAY + " — " + targetMode.hint()
                + ChatColor.DARK_GRAY + "  (F / Shift+F to cycle modes)");
        SpigotHudManager.pushWandToolbar(player);
    }

    private static boolean isOmniWand(ItemStack item) {
        if (item == null || item.getType().isAir() || wandKey == null) {
            return false;
        }
        ItemMeta meta = item.getItemMeta();
        return meta != null && meta.getPersistentDataContainer().has(wandKey, PersistentDataType.BYTE);
    }

    /** Handles {@code F} (swap-hands) mode cycling while holding the Nucleation Wand. */
    static boolean handleSwapHand(PlayerSwapHandItemsEvent e) {
        Player p = e.getPlayer();
        // In Bukkit PlayerSwapHandItemsEvent, getOffHandItem() holds the item moving OUT of main hand.
        if (!isNucleationWand(p.getInventory().getItemInMainHand())) {
            return false;
        }
        e.setCancelled(true);
        WandMode cur = getMode(p);
        WandMode next = p.isSneaking() ? cur.prev() : cur.next();
        setMode(p, next, true, true);
        return true;
    }

    /**
     * Dispatches Left/Right block and air clicks for any Nucleation Wand.
     * Note: callers must invoke this even when {@code useInteractedBlock() == DENY} for air clicks!
     */
    static boolean handleInteract(PlayerInteractEvent e) {
        if (e.getHand() != EquipmentSlot.HAND) {
            return false;
        }
        Action action = e.getAction();
        if (action != Action.LEFT_CLICK_BLOCK
                && action != Action.RIGHT_CLICK_BLOCK
                && action != Action.RIGHT_CLICK_AIR) {
            return false;
        }
        Player p = e.getPlayer();
        ItemStack hand = p.getInventory().getItemInMainHand();
        if (!isNucleationWand(hand)) {
            return false;
        }
        // Respect protection plugins on block clicks, while always allowing air clicks.
        if ((action == Action.LEFT_CLICK_BLOCK || action == Action.RIGHT_CLICK_BLOCK)
                && e.useInteractedBlock() == Event.Result.DENY
                && e.useItemInHand() == Event.Result.DENY) {
            return false;
        }

        e.setCancelled(true);
        long now = System.currentTimeMillis();
        Long last = LAST_INTERACT_MS.put(p.getUniqueId(), now);
        if (last != null && now - last < INTERACT_DEBOUNCE_MS) {
            return true;
        }

        WandMode mode = isLegacyProbeWand(hand) && !PLAYER_MODES.containsKey(p.getUniqueId())
                ? WandMode.PROBE
                : getMode(p);

        return switch (mode) {
            case BUS -> handleBusMode(e, p);
            case PATH -> handlePathMode(e, p);
            case PROBE -> handleProbeInteract(e, p);
            case STACK -> handleStackMode(e, p);
            case INSPECT -> handleInspectMode(e, p);
        };
    }

    private static boolean handleBusMode(PlayerInteractEvent e, Player p) {
        if (!hasPerm(p, NucleationPermissions.PASTE)) {
            showDenied(p, NucleationPermissions.PASTE);
            return true;
        }
        return SpigotAutoBusWand.handleBusInteract(e);
    }

    private static boolean handlePathMode(PlayerInteractEvent e, Player p) {
        if (!hasPerm(p, NucleationPermissions.PASTE)) {
            showDenied(p, NucleationPermissions.PASTE);
            return true;
        }
        return SpigotAutoBusWand.handlePathInteract(e);
    }

    static boolean handleProbeInteract(PlayerInteractEvent e, Player p) {
        Action action = e.getAction();
        if (action != Action.LEFT_CLICK_BLOCK && action != Action.RIGHT_CLICK_BLOCK) {
            return true;
        }
        Block b = e.getClickedBlock();
        if (b == null) {
            return true;
        }
        if (!hasPerm(p, NucleationPermissions.DEBUG)) {
            showDenied(p, NucleationPermissions.DEBUG);
            return true;
        }
        SpigotRegionEngine r = SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ());
        if (r == null) {
            SpigotHudManager.deferActionBar(p.getUniqueId(), 24);
            p.spigot().sendMessage(ChatMessageType.ACTION_BAR,
                    new TextComponent(ChatColor.YELLOW + "⚡ Block is outside any bound Nucleation region"));
            return true;
        }
        String plotDeny = PlotSquaredHook.checkRegionControl(p, r, plugin.getPluginConfig());
        if (plotDeny != null) {
            SpigotHudManager.deferActionBar(p.getUniqueId(), 24);
            p.spigot().sendMessage(ChatMessageType.ACTION_BAR, new TextComponent(ChatColor.RED + "✖ " + plotDeny));
            return true;
        }
        int existing = r.findProbeChannelAt(b.getX(), b.getY(), b.getZ());
        SpigotHudManager.deferActionBar(p.getUniqueId(), 28);
        if (p.isSneaking()) {
            int ch = existing;
            if (ch <= 0) {
                String label = ProbeScopeModel.abbreviateBlockName(b.getType().getKey().getKey());
                ch = r.addProbe(b.getWorld(), b.getX(), b.getY(), b.getZ(), label);
            }
            if (r.isBreakpointArmed() && r.getBreakpointChannel() == ch) {
                r.clearBreakpoint(b.getWorld());
                p.playSound(b.getLocation(), Sound.UI_BUTTON_CLICK, 0.5f, 0.75f);
                p.spigot().sendMessage(ChatMessageType.ACTION_BAR,
                        new TextComponent(ChatColor.YELLOW + "🎯 Breakpoint disarmed on CH" + ch));
            } else {
                String sum = r.armBreakpoint(b.getWorld(), ch, ProbeScopeModel.MODE_RISING, 0);
                SpigotRegionManager.saveRegions(plugin);
                p.playSound(b.getLocation(), Sound.BLOCK_AMETHYST_BLOCK_CHIME, 0.7f, 1.35f);
                p.spigot().sendMessage(ChatMessageType.ACTION_BAR,
                        new TextComponent(ChatColor.GOLD + "" + ChatColor.BOLD + "🎯 Breakpoint ARMED · "
                                + sum + " (" + r.getProbeLabel(ch) + ")"));
            }
            return true;
        }
        if (existing > 0) {
            r.removeProbe(b.getWorld(), existing);
            SpigotRegionManager.saveRegions(plugin);
            p.playSound(b.getLocation(), Sound.UI_BUTTON_CLICK, 0.5f, 0.7f);
            p.spigot().sendMessage(ChatMessageType.ACTION_BAR,
                    new TextComponent(ChatColor.RED + "⚡ Detached probe CH" + existing));
        } else {
            String label = ProbeScopeModel.abbreviateBlockName(b.getType().getKey().getKey());
            int ch = r.addProbe(b.getWorld(), b.getX(), b.getY(), b.getZ(), label);
            SpigotRegionManager.saveRegions(plugin);
            p.playSound(b.getLocation(), Sound.ENTITY_EXPERIENCE_ORB_PICKUP, 0.5f, 1.4f);
            p.spigot().sendMessage(ChatMessageType.ACTION_BAR,
                    new TextComponent(ChatColor.AQUA + "⚡ Attached "
                            + SpigotProbeScopeOverlay.channelChatColor(ch) + ChatColor.BOLD + "CH" + ch + " " + label));
        }
        return true;
    }

    private static boolean handleStackMode(PlayerInteractEvent e, Player p) {
        if (!hasPerm(p, NucleationPermissions.PASTE)) {
            showDenied(p, NucleationPermissions.PASTE);
            return true;
        }
        Action action = e.getAction();
        QuickStackSel sel = STACK_SELS.computeIfAbsent(p.getUniqueId(), k -> new QuickStackSel());
        if (action == Action.LEFT_CLICK_BLOCK || action == Action.RIGHT_CLICK_BLOCK) {
            Block b = e.getClickedBlock();
            if (b == null) {
                return true;
            }
            World w = b.getWorld();
            if (sel.worldName != null && !sel.worldName.equals(w.getName())) {
                sel.pos1 = null;
                sel.pos2 = null;
            }
            sel.worldName = w.getName();
            int[] coords = {b.getX(), b.getY(), b.getZ()};
            boolean isPos1 = action == Action.LEFT_CLICK_BLOCK;
            if (isPos1) {
                sel.pos1 = coords;
            } else {
                sel.pos2 = coords;
            }
            p.spawnParticle(Particle.DUST,
                    b.getX() + 0.5, b.getY() + 0.5, b.getZ() + 0.5,
                    8, 0.25, 0.25, 0.25, 0.0, STACK_DUST);
            SpigotPlacementManager.playSound(p, Sound.BLOCK_NOTE_BLOCK_PLING, 0.55f, isPos1 ? 1.1f : 1.35f);
            String boxNote = (sel.pos1 != null && sel.pos2 != null)
                    ? " · R-Air to Auto-Stack"
                    : (isPos1 ? " · R:Pos2" : " · L:Pos1");
            SpigotHudManager.deferActionBar(p.getUniqueId(), 26);
            SpigotPlacementManager.sendActionBar(p, ChatColor.GOLD + "▣ Stack " + (isPos1 ? "Pos1" : "Pos2")
                    + ChatColor.GRAY + " (" + b.getX() + "," + b.getY() + "," + b.getZ() + ")"
                    + ChatColor.DARK_GRAY + boxNote);
            return true;
        }
        if (action == Action.RIGHT_CLICK_AIR) {
            SpigotHudManager.deferActionBar(p.getUniqueId(), 30);
            if (sel.pos1 != null && sel.pos2 != null && p.getWorld().getName().equals(sel.worldName)) {
                IntBox box = IntBox.fromCorners(
                        sel.pos1[0], sel.pos1[1], sel.pos1[2],
                        sel.pos2[0], sel.pos2[1], sel.pos2[2]);
                SpigotCoreCommands.runAutoStackOnBox(p, p.getWorld(), box, "wand-sel");
            } else {
                SpigotCoreCommands.cmdAutoStack(plugin, p, new String[]{"autostack", "detect"});
            }
            return true;
        }
        return true;
    }

    private static boolean handleInspectMode(PlayerInteractEvent e, Player p) {
        Action action = e.getAction();
        SpigotHudManager.deferActionBar(p.getUniqueId(), 30);
        if (action == Action.LEFT_CLICK_BLOCK) {
            Block b = e.getClickedBlock();
            if (b != null) {
                SpigotPlacementManager.playSound(p, Sound.UI_BUTTON_CLICK, 0.45f, 1.25f);
                SpigotCoreCommands.cmdBlockInfo(plugin, p, new String[]{"blockinfo", b.getType().getKey().toString()});
            }
            return true;
        }
        if (action == Action.RIGHT_CLICK_BLOCK || action == Action.RIGHT_CLICK_AIR) {
            if (!hasPerm(p, NucleationPermissions.DEBUG)) {
                showDenied(p, NucleationPermissions.DEBUG);
                return true;
            }
            SpigotPlacementManager.playSound(p, Sound.UI_BUTTON_CLICK, 0.45f, 1.0f);
            SpigotCoreCommands.runInspectAndDrc(plugin, p);
            return true;
        }
        return true;
    }

    /** Context summary string shown inside the right-side Wand Toolbar glass pill. */
    static String getContextSummary(Player player, WandMode mode) {
        if (player == null || mode == null) {
            return "";
        }
        UUID id = player.getUniqueId();
        return switch (mode) {
            case BUS, PATH -> SpigotAutoBusWand.getToolbarSummary(id);
            case PROBE -> {
                SpigotRegionEngine r = SpigotRegionManager.resolveTarget(null, player);
                if (r == null) {
                    yield "No region · Click block";
                }
                int probes = r.getProbeCount();
                String base = probes + (probes == 1 ? " probe" : " probes");
                if (r.isBreakpointArmed()) {
                    yield base + " · BRK CH" + r.getBreakpointChannel();
                }
                if (r.isBreakpointHit()) {
                    yield base + " · HIT CH" + r.getBreakpointChannel();
                }
                yield base + " · " + r.getName();
            }
            case STACK -> {
                QuickStackSel sel = STACK_SELS.get(id);
                boolean p1 = sel != null && sel.pos1 != null && player.getWorld().getName().equals(sel.worldName);
                boolean p2 = sel != null && sel.pos2 != null && player.getWorld().getName().equals(sel.worldName);
                if (p1 && p2) {
                    IntBox box = IntBox.fromCorners(
                            sel.pos1[0], sel.pos1[1], sel.pos1[2],
                            sel.pos2[0], sel.pos2[1], sel.pos2[2]);
                    yield box.spanX() + "×" + box.spanY() + "×" + box.spanZ() + " · R-Air:Stack";
                }
                if (p1) {
                    yield "P1✓ · R:Pos2";
                }
                if (p2) {
                    yield "P2✓ · L:Pos1";
                }
                yield "L:Pos1 · R:Pos2 · R-Air";
            }
            case INSPECT -> {
                SpigotRegionEngine r = SpigotRegionManager.resolveTarget(null, player);
                yield r != null ? (r.getName() + " · L:Blk · R:DRC") : "L:Block · R:Inspect+DRC";
            }
        };
    }

    static boolean cmdWand(CommandSender sender, String[] args) {
        if (!(sender instanceof Player p)) {
            sender.sendMessage(ChatColor.RED + "[Nucleation] This command can only be run by a player.");
            return true;
        }
        WandMode mode = null;
        if (args.length >= 2) {
            mode = WandMode.fromString(args[1]);
            if (mode == null) {
                p.sendMessage(ChatColor.RED + "[Nucleation] Unknown wand mode '" + args[1]
                        + "'. Valid: bus, path (wp), probe, stack, inspect.");
                return true;
            }
        }
        giveWand(p, mode);
        return true;
    }

    static List<String> tabComplete(String[] args) {
        if (args.length == 2) {
            return List.of("bus", "path", "wp", "probe", "stack", "inspect");
        }
        return List.of();
    }

    static ChatColor colorOf(int rgb) {
        return ChatColor.of(String.format("#%06X", rgb & 0xFFFFFF));
    }

    private static boolean hasPerm(Player p, String node) {
        return p.hasPermission(NucleationPermissions.ADMIN) || p.hasPermission(node);
    }

    private static void showDenied(Player p, String node) {
        SpigotHudManager.deferActionBar(p.getUniqueId(), 24);
        SpigotPlacementManager.sendActionBar(p, ChatColor.RED + "✖ Missing permission: " + node);
    }
}
