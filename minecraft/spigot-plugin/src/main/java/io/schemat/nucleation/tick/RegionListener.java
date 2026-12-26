package io.schemat.nucleation.tick;

import java.util.List;
import org.bukkit.Bukkit;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.block.Block;
import org.bukkit.block.data.BlockData;
import org.bukkit.block.data.Openable;
import org.bukkit.block.data.type.Comparator;
import org.bukkit.block.data.type.DaylightDetector;
import org.bukkit.block.data.type.Repeater;
import org.bukkit.entity.Player;
import org.bukkit.event.EventHandler;
import org.bukkit.event.EventPriority;
import org.bukkit.event.Listener;
import org.bukkit.event.block.Action;
import org.bukkit.event.block.BlockBreakEvent;
import org.bukkit.event.block.BlockBurnEvent;
import org.bukkit.event.block.BlockDispenseEvent;
import org.bukkit.event.block.BlockExplodeEvent;
import org.bukkit.event.block.BlockFadeEvent;
import org.bukkit.event.block.BlockFormEvent;
import org.bukkit.event.block.BlockFromToEvent;
import org.bukkit.event.block.BlockGrowEvent;
import org.bukkit.event.block.BlockIgniteEvent;
import org.bukkit.event.block.BlockPhysicsEvent;
import org.bukkit.event.block.BlockPistonExtendEvent;
import org.bukkit.event.block.BlockPistonRetractEvent;
import org.bukkit.event.block.BlockPlaceEvent;
import org.bukkit.event.block.BlockRedstoneEvent;
import org.bukkit.event.block.BlockSpreadEvent;
import org.bukkit.event.block.LeavesDecayEvent;
import org.bukkit.event.block.MoistureChangeEvent;
import org.bukkit.event.entity.EntityExplodeEvent;
import org.bukkit.event.world.StructureGrowEvent;
import org.bukkit.event.world.WorldLoadEvent;
import org.bukkit.event.inventory.InventoryClickEvent;
import org.bukkit.event.inventory.InventoryCloseEvent;
import org.bukkit.event.inventory.InventoryDragEvent;
import org.bukkit.event.inventory.InventoryMoveItemEvent;
import org.bukkit.event.player.PlayerBucketEmptyEvent;
import org.bukkit.event.player.PlayerBucketFillEvent;
import org.bukkit.event.player.PlayerInteractEvent;
import org.bukkit.event.player.PlayerJoinEvent;
import org.bukkit.event.player.PlayerQuitEvent;
import org.bukkit.event.player.PlayerResourcePackStatusEvent;
import org.bukkit.event.player.PlayerSwapHandItemsEvent;
import org.bukkit.inventory.EquipmentSlot;

/**
 * Pure-Spigot event isolation &amp; live interaction bridge.
 *
 * <p>Cancels vanilla physics, redstone updates, piston strokes, hopper transfers,
 * and dispenser fires inside bound regions so Rust {@code mc-tick} owns 100% of
 * simulation with zero NMS mixins, while forwarding live player lever/button
 * clicks, block edits, and container edits straight into the native engine.
 */
final class RegionListener implements Listener {
    private final NucleationSpigotPlugin plugin;

    RegionListener(NucleationSpigotPlugin plugin) {
        this.plugin = plugin;
    }

    // ---- Suppress vanilla simulation inside bound regions ----

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onBlockPhysics(BlockPhysicsEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        Block src = e.getSourceBlock();
        // Forward any halo block change (/setblock, observer, lever, piston, etc.)
        // synchronously before suppressing interior physics!
        if (src != null) {
            SpigotRegionManager.onExternalHaloPhysics(src.getWorld(), src.getX(), src.getY(), src.getZ(), src.getBlockData());
        }
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
            return;
        }
        SpigotRegionManager.onExternalHaloPhysics(b.getWorld(), b.getX(), b.getY(), b.getZ(), b.getBlockData());
    }

    @EventHandler(priority = EventPriority.HIGHEST)
    public void onBlockRedstone(BlockRedstoneEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setNewCurrent(e.getOldCurrent());
            return;
        }
        if (e.getNewCurrent() != e.getOldCurrent()
                && SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            org.bukkit.Bukkit.getScheduler().runTask(plugin, () ->
                    SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), b.getBlockData()));
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onPistonExtend(BlockPistonExtendEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
            return;
        }
        // If a vanilla piston moves blocks in a region's halo, sync moved cells after the stroke.
        boolean touchesHalo = SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null;
        if (!touchesHalo) {
            for (Block mb : e.getBlocks()) {
                Block dst = mb.getRelative(e.getDirection());
                if (SpigotRegionManager.findContainingWithHalo(mb.getWorld(), mb.getX(), mb.getY(), mb.getZ()) != null
                        || SpigotRegionManager.findContainingWithHalo(dst.getWorld(), dst.getX(), dst.getY(), dst.getZ()) != null) {
                    touchesHalo = true;
                    break;
                }
            }
        }
        if (touchesHalo) {
            var dir = e.getDirection();
            var moved = new java.util.ArrayList<Block>(e.getBlocks().size() * 2 + 2);
            moved.add(b);
            moved.add(b.getRelative(dir));
            for (Block mb : e.getBlocks()) {
                moved.add(mb);
                moved.add(mb.getRelative(dir));
            }
            Bukkit.getScheduler().runTaskLater(plugin, () -> {
                for (Block cell : moved) {
                    SpigotRegionManager.onExternalHaloPhysics(
                            cell.getWorld(), cell.getX(), cell.getY(), cell.getZ(), cell.getBlockData());
                }
            }, 3L);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onPistonRetract(BlockPistonRetractEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
            return;
        }
        boolean touchesHalo = SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null;
        if (!touchesHalo) {
            for (Block mb : e.getBlocks()) {
                Block dst = mb.getRelative(e.getDirection());
                if (SpigotRegionManager.findContainingWithHalo(mb.getWorld(), mb.getX(), mb.getY(), mb.getZ()) != null
                        || SpigotRegionManager.findContainingWithHalo(dst.getWorld(), dst.getX(), dst.getY(), dst.getZ()) != null) {
                    touchesHalo = true;
                    break;
                }
            }
        }
        if (touchesHalo) {
            var dir = e.getDirection();
            var moved = new java.util.ArrayList<Block>(e.getBlocks().size() * 2 + 2);
            moved.add(b);
            moved.add(b.getRelative(dir.getOppositeFace()));
            for (Block mb : e.getBlocks()) {
                moved.add(mb);
                moved.add(mb.getRelative(dir));
            }
            Bukkit.getScheduler().runTaskLater(plugin, () -> {
                for (Block cell : moved) {
                    SpigotRegionManager.onExternalHaloPhysics(
                            cell.getWorld(), cell.getX(), cell.getY(), cell.getZ(), cell.getBlockData());
                }
            }, 3L);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onHopperMove(InventoryMoveItemEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Location init = e.getInitiator().getLocation();
        if (init != null && SpigotRegionManager.findContaining(init.getWorld(), init.getBlockX(), init.getBlockY(), init.getBlockZ()) != null) {
            e.setCancelled(true);
            return;
        }
        // Vanilla hopper outside all regions: if source or destination is inside any region's
        // interior or 2-block halo, let vanilla move the item and sync both containers on next tick.
        Location src = e.getSource().getLocation();
        Location dst = e.getDestination().getLocation();
        boolean syncSrc = src != null && src.getWorld() != null
                && SpigotRegionManager.findContainingWithHalo(src.getWorld(), src.getBlockX(), src.getBlockY(), src.getBlockZ()) != null;
        boolean syncDst = dst != null && dst.getWorld() != null
                && SpigotRegionManager.findContainingWithHalo(dst.getWorld(), dst.getBlockX(), dst.getBlockY(), dst.getBlockZ()) != null;
        if (syncSrc || syncDst) {
            Bukkit.getScheduler().runTask(plugin, () -> {
                if (syncSrc) {
                    SpigotRegionManager.onExternalContainerChanged(
                            src.getWorld(), src.getBlockX(), src.getBlockY(), src.getBlockZ(), false);
                }
                if (syncDst) {
                    SpigotRegionManager.onExternalContainerChanged(
                            dst.getWorld(), dst.getBlockX(), dst.getBlockY(), dst.getBlockZ(), false);
                }
            });
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onDispense(BlockDispenseEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onFluidMove(BlockFromToEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        Block to = e.getToBlock();
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null
                || SpigotRegionManager.findContaining(to.getWorld(), to.getX(), to.getY(), to.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onFade(BlockFadeEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.isRegionRandomTicking()) {
            if (SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
                SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), e.getNewState().getBlockData());
            }
            return;
        }
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onForm(BlockFormEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.isRegionRandomTicking()) {
            if (SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
                SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), e.getNewState().getBlockData());
            }
            return;
        }
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onBurn(BlockBurnEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.isRegionRandomTicking()) {
            if (SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
                SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), Bukkit.createBlockData(Material.AIR));
            }
            return;
        }
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onGrow(BlockGrowEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.isRegionRandomTicking()) {
            if (SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
                SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), e.getNewState().getBlockData());
            }
            return;
        }
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onSpread(BlockSpreadEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        Block src = e.getSource();
        if (SpigotRegionManager.isRegionRandomTicking()) {
            if (SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
                SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), e.getNewState().getBlockData());
            }
            return;
        }
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null
                || (src != null && SpigotRegionManager.findContaining(src.getWorld(), src.getX(), src.getY(), src.getZ()) != null)) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onLeavesDecay(LeavesDecayEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.isRegionRandomTicking()) {
            if (SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
                SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), Bukkit.createBlockData(Material.AIR));
            }
            return;
        }
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onMoistureChange(MoistureChangeEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.isRegionRandomTicking()) {
            if (SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
                SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), e.getNewState().getBlockData());
            }
            return;
        }
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onStructureGrow(StructureGrowEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Location loc = e.getLocation();
        if (SpigotRegionManager.isRegionRandomTicking()) {
            for (org.bukkit.block.BlockState bs : e.getBlocks()) {
                if (SpigotRegionManager.findContainingWithHalo(bs.getWorld(), bs.getX(), bs.getY(), bs.getZ()) != null) {
                    SpigotRegionManager.onExternalSetBlock(bs.getWorld(), bs.getX(), bs.getY(), bs.getZ(), bs.getBlockData());
                }
            }
            return;
        }
        if (loc.getWorld() != null && SpigotRegionManager.findContaining(loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onBlockIgnite(BlockIgniteEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        BlockIgniteEvent.IgniteCause cause = e.getCause();
        if (cause != BlockIgniteEvent.IgniteCause.SPREAD && cause != BlockIgniteEvent.IgniteCause.LAVA) {
            return;
        }
        Block b = e.getBlock();
        if (SpigotRegionManager.isRegionRandomTicking()) {
            if (SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
                SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), Bukkit.createBlockData(Material.FIRE));
            }
            return;
        }
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    // ---- Forward live player interactions, building, and container edits ----

    @EventHandler(priority = EventPriority.HIGH)
    public void onSwapHand(PlayerSwapHandItemsEvent e) {
        SpigotWandManager.handleSwapHand(e);
    }

    @EventHandler(priority = EventPriority.HIGH)
    public void onPlayerInteract(PlayerInteractEvent e) {
        // Dispatch Omni-Wand / legacy wands BEFORE checking block cancellation so RIGHT_CLICK_AIR always fires!
        if (SpigotWandManager.handleInteract(e)) return;
        if (e.useInteractedBlock() == org.bukkit.event.Event.Result.DENY) return;
        if (e.getAction() != Action.RIGHT_CLICK_BLOCK || e.getHand() != EquipmentSlot.HAND) return;
        Block b = e.getClickedBlock();
        if (b == null) return;
        Player p = e.getPlayer();

        SpigotRegionEngine r = SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ());
        if (r == null) return;
        Material mat = b.getType();
        if (mat == Material.LEVER || mat.name().endsWith("_BUTTON") || mat == Material.NOTE_BLOCK) {
            e.setCancelled(true);
            r.onPlayerUseBlock(b.getWorld(), b);
            return;
        }
        // Repeater delays, comparator modes and the like change without a Bukkit event.
        Object before = playerSetting(b.getBlockData());
        if (before == null) return;
        Bukkit.getScheduler().runTask(plugin, () -> {
            if (!before.equals(playerSetting(b.getBlockData()))) {
                forward(b);
            }
        });
    }

    /** The part of a block's state that a right click changes, or null if there is none. */
    private static Object playerSetting(BlockData data) {
        if (data instanceof Repeater repeater) return repeater.getDelay();
        if (data instanceof Comparator comparator) return comparator.getMode();
        if (data instanceof DaylightDetector detector) return detector.isInverted();
        if (data instanceof Openable openable) return openable.isOpen();
        return null;
    }

    private static void forward(Block b) {
        SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), b.getBlockData());
    }

    private void forwardNextTick(List<Block> blocks) {
        if (SpigotRegionManager.isFlushing()) return;
        List<Block> affected = blocks.stream()
                .filter(b -> SpigotRegionManager.findContainingWithHalo(
                        b.getWorld(), b.getX(), b.getY(), b.getZ()) != null)
                .toList();
        if (!affected.isEmpty()) {
            Bukkit.getScheduler().runTask(plugin, () -> affected.forEach(RegionListener::forward));
        }
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onBucketEmpty(PlayerBucketEmptyEvent e) {
        forwardNextTick(List.of(e.getBlock()));
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onBucketFill(PlayerBucketFillEvent e) {
        forwardNextTick(List.of(e.getBlock()));
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onEntityExplode(EntityExplodeEvent e) {
        forwardNextTick(e.blockList());
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onBlockExplode(BlockExplodeEvent e) {
        forwardNextTick(e.blockList());
    }

    @EventHandler(priority = EventPriority.MONITOR)
    public void onWorldLoad(WorldLoadEvent e) {
        SpigotRegionManager.restorePending(plugin);
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onBlockPlace(BlockPlaceEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlockPlaced();
        SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), b.getBlockData());
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onBlockBreak(BlockBreakEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        SpigotRegionManager.onExternalSetBlock(b.getWorld(), b.getX(), b.getY(), b.getZ(), Material.AIR.createBlockData());
    }

    @EventHandler(priority = EventPriority.MONITOR)
    public void onInventoryClose(InventoryCloseEvent e) {
        Location loc = e.getInventory().getLocation();
        if (loc == null || loc.getWorld() == null) return;
        SpigotRegionManager.onExternalContainerChanged(
                loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ(), true);
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onInventoryClick(InventoryClickEvent e) {
        Location loc = e.getInventory().getLocation();
        if (loc == null || loc.getWorld() == null) return;
        if (SpigotRegionManager.findContainingWithHalo(
                loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ()) != null) {
            // Sync on next tick after Bukkit applies the click to the inventory.
            Bukkit.getScheduler().runTask(plugin, () ->
                    SpigotRegionManager.onExternalContainerChanged(
                            loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ(), true));
        }
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onInventoryDrag(InventoryDragEvent e) {
        Location loc = e.getInventory().getLocation();
        if (loc == null || loc.getWorld() == null) return;
        if (SpigotRegionManager.findContainingWithHalo(
                loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ()) != null) {
            Bukkit.getScheduler().runTask(plugin, () ->
                    SpigotRegionManager.onExternalContainerChanged(
                            loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ(), true));
        }
    }

    // ---- Shader resource pack push & load tracking ----

    @EventHandler
    public void onJoin(PlayerJoinEvent e) {
        if (SpigotPackServer.isReady()) {
            Bukkit.getScheduler().runTaskLater(plugin, () -> SpigotPackServer.pushToPlayer(e.getPlayer()), 10L);
        }
        Bukkit.getScheduler().runTaskLater(plugin, () -> SpigotUpdater.onPlayerJoin(e.getPlayer()), 30L);
    }

    @EventHandler
    public void onQuit(PlayerQuitEvent e) {
        java.util.UUID pid = e.getPlayer().getUniqueId();
        SpigotPackServer.onPlayerDisconnect(pid);
        SpigotHudManager.onPlayerDisconnect(pid);
        SpigotAutoBusWand.onPlayerQuit(pid);
        SpigotWandManager.onPlayerQuit(pid);
        SpigotCoreCommands.onPlayerQuit(pid);
        SpigotPlacementManager.onPlayerQuit(pid);
    }

    @EventHandler
    public void onPackStatus(PlayerResourcePackStatusEvent e) {
        if (!SpigotPackServer.PACK_UUID.equals(e.getID())) return;
        if (e.getStatus() == PlayerResourcePackStatusEvent.Status.SUCCESSFULLY_LOADED) {
            SpigotPackServer.markPackLoaded(e.getPlayer().getUniqueId(), true);
        } else if (e.getStatus() == PlayerResourcePackStatusEvent.Status.DECLINED
                || e.getStatus() == PlayerResourcePackStatusEvent.Status.FAILED_DOWNLOAD
                || e.getStatus() == PlayerResourcePackStatusEvent.Status.DISCARDED) {
            SpigotPackServer.markPackLoaded(e.getPlayer().getUniqueId(), false);
        }
    }
}
