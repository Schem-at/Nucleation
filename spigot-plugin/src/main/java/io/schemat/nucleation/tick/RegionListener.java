package io.schemat.nucleation.tick;

import org.bukkit.Bukkit;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.block.Block;
import org.bukkit.event.EventHandler;
import org.bukkit.event.EventPriority;
import org.bukkit.event.Listener;
import org.bukkit.event.block.Action;
import org.bukkit.event.block.BlockBreakEvent;
import org.bukkit.event.block.BlockBurnEvent;
import org.bukkit.event.block.BlockDispenseEvent;
import org.bukkit.event.block.BlockFadeEvent;
import org.bukkit.event.block.BlockFormEvent;
import org.bukkit.event.block.BlockFromToEvent;
import org.bukkit.event.block.BlockPhysicsEvent;
import org.bukkit.event.block.BlockPistonExtendEvent;
import org.bukkit.event.block.BlockPistonRetractEvent;
import org.bukkit.event.block.BlockPlaceEvent;
import org.bukkit.event.block.BlockRedstoneEvent;
import org.bukkit.event.inventory.InventoryClickEvent;
import org.bukkit.event.inventory.InventoryCloseEvent;
import org.bukkit.event.inventory.InventoryMoveItemEvent;
import org.bukkit.event.player.PlayerInteractEvent;
import org.bukkit.event.player.PlayerJoinEvent;
import org.bukkit.event.player.PlayerQuitEvent;
import org.bukkit.event.player.PlayerResourcePackStatusEvent;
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
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST)
    public void onBlockRedstone(BlockRedstoneEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setNewCurrent(e.getOldCurrent());
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onPistonExtend(BlockPistonExtendEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onPistonRetract(BlockPistonRetractEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onHopperMove(InventoryMoveItemEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Location src = e.getSource().getLocation();
        if (src != null && SpigotRegionManager.findContaining(src.getWorld(), src.getBlockX(), src.getBlockY(), src.getBlockZ()) != null) {
            e.setCancelled(true);
            return;
        }
        Location dst = e.getDestination().getLocation();
        if (dst != null && SpigotRegionManager.findContaining(dst.getWorld(), dst.getBlockX(), dst.getBlockY(), dst.getBlockZ()) != null) {
            e.setCancelled(true);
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
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onForm(BlockFormEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    @EventHandler(priority = EventPriority.HIGHEST, ignoreCancelled = true)
    public void onBurn(BlockBurnEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        if (SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ()) != null) {
            e.setCancelled(true);
        }
    }

    // ---- Forward live player interactions, building, and container edits ----

    @EventHandler(priority = EventPriority.HIGH, ignoreCancelled = true)
    public void onPlayerInteract(PlayerInteractEvent e) {
        if (e.getAction() != Action.RIGHT_CLICK_BLOCK || e.getHand() != EquipmentSlot.HAND) return;
        Block b = e.getClickedBlock();
        if (b == null) return;
        SpigotRegionEngine r = SpigotRegionManager.findContaining(b.getWorld(), b.getX(), b.getY(), b.getZ());
        if (r == null) return;
        Material mat = b.getType();
        if (mat == Material.LEVER || mat.name().endsWith("_BUTTON") || mat == Material.NOTE_BLOCK) {
            e.setCancelled(true);
            r.onPlayerUseBlock(b.getWorld(), b);
        }
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onBlockPlace(BlockPlaceEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlockPlaced();
        SpigotRegionEngine r = SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ());
        if (r != null) {
            r.onExternalSetBlock(b.getX(), b.getY(), b.getZ(), b.getBlockData());
        }
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onBlockBreak(BlockBreakEvent e) {
        if (SpigotRegionManager.isFlushing()) return;
        Block b = e.getBlock();
        SpigotRegionEngine r = SpigotRegionManager.findContainingWithHalo(b.getWorld(), b.getX(), b.getY(), b.getZ());
        if (r != null) {
            r.onExternalSetBlock(b.getX(), b.getY(), b.getZ(), Material.AIR.createBlockData());
        }
    }

    @EventHandler(priority = EventPriority.MONITOR)
    public void onInventoryClose(InventoryCloseEvent e) {
        Location loc = e.getInventory().getLocation();
        if (loc == null || loc.getWorld() == null) return;
        SpigotRegionEngine r = SpigotRegionManager.findContaining(
                loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ());
        if (r != null) {
            r.syncContainerFromWorld(loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ(), true);
        }
    }

    @EventHandler(priority = EventPriority.MONITOR, ignoreCancelled = true)
    public void onInventoryClick(InventoryClickEvent e) {
        Location loc = e.getInventory().getLocation();
        if (loc == null || loc.getWorld() == null) return;
        SpigotRegionEngine r = SpigotRegionManager.findContaining(
                loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ());
        if (r != null) {
            // Sync on next tick after Bukkit applies the click to the inventory.
            Bukkit.getScheduler().runTask(plugin, () ->
                    r.syncContainerFromWorld(loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ(), false));
        }
    }

    // ---- Shader resource pack push & load tracking ----

    @EventHandler
    public void onJoin(PlayerJoinEvent e) {
        if (SpigotPackServer.isReady()) {
            Bukkit.getScheduler().runTaskLater(plugin, () -> SpigotPackServer.pushToPlayer(e.getPlayer()), 10L);
        }
    }

    @EventHandler
    public void onQuit(PlayerQuitEvent e) {
        SpigotPackServer.onPlayerDisconnect(e.getPlayer().getUniqueId());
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
