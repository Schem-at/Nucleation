package io.schemat.nucleation.tick;

import com.sk89q.worldedit.EditSession;
import com.sk89q.worldedit.IncompleteRegionException;
import com.sk89q.worldedit.WorldEdit;
import com.sk89q.worldedit.WorldEditException;
import com.sk89q.worldedit.bukkit.BukkitAdapter;
import com.sk89q.worldedit.event.extent.EditSessionEvent;
import com.sk89q.worldedit.extent.AbstractDelegateExtent;
import com.sk89q.worldedit.math.BlockVector3;
import com.sk89q.worldedit.regions.Region;
import com.sk89q.worldedit.util.eventbus.Subscribe;
import com.sk89q.worldedit.world.block.BlockStateHolder;
import org.bukkit.Bukkit;
import org.bukkit.World;
import org.bukkit.block.data.BlockData;
import org.bukkit.entity.Player;

/**
 * Soft-dependency bridge to WorldEdit / FAWE:
 * <ul>
 *   <li>Reads {@code //pos1} / {@code //pos2} selections for {@code /nuc bind}.</li>
 *   <li>Subscribes to {@link EditSessionEvent} so live {@code //paste}, {@code //set},
 *       {@code //replace}, and {@code //undo} edits automatically sync into bound regions!</li>
 * </ul>
 */
final class WorldEditHook {
    private static boolean liveSyncRegistered = false;

    private WorldEditHook() {}

    public static boolean isPresent() {
        return Bukkit.getPluginManager().getPlugin("WorldEdit") != null
                || Bukkit.getPluginManager().getPlugin("FastAsyncWorldEdit") != null;
    }

    public static void registerLiveSync(NucleationSpigotPlugin plugin) {
        if (!liveSyncRegistered && isPresent()) {
            Bridge.registerLiveSync(plugin);
        }
    }

    public static IntBox getSelection(Player player) {
        return isPresent() ? Bridge.getSelection(player) : null;
    }

    /**
     * Everything that touches WorldEdit types. The JVM may load the classes a method mentions as
     * soon as its own class loads, so without this split even isPresent() fails when WorldEdit
     * is not installed.
     */
    private static final class Bridge {
        static void registerLiveSync(NucleationSpigotPlugin plugin) {
            try {
                WorldEdit.getInstance().getEventBus().register(new LiveSyncListener());
                liveSyncRegistered = true;
                plugin.getLogger().info("Hooked WorldEdit EditSessionEvent for live //paste & //set syncing.");
            } catch (Throwable t) {
                plugin.getLogger().warning("WorldEdit live-sync hook skipped (" + t.getMessage() + ")");
            }
        }

        static IntBox getSelection(Player player) {
            try {
                var wePlayer = BukkitAdapter.adapt(player);
                var session = WorldEdit.getInstance().getSessionManager().getIfPresent(wePlayer);
                if (session == null) return null;
                Region region = session.getSelection(wePlayer.getWorld());
                if (region == null) return null;
                BlockVector3 min = region.getMinimumPoint();
                BlockVector3 max = region.getMaximumPoint();
                return new IntBox(min.x(), min.y(), min.z(), max.x(), max.y(), max.z());
            } catch (IncompleteRegionException | NoClassDefFoundError | RuntimeException e) {
                return null;
            }
        }
    }

    public static final class LiveSyncListener {
        @Subscribe
        public void onEditSession(EditSessionEvent event) {
            if (event.getStage() != EditSession.Stage.BEFORE_CHANGE || event.getWorld() == null) {
                return;
            }
            World bukkitWorld = Bukkit.getWorld(event.getWorld().getName());
            if (bukkitWorld == null) {
                return;
            }
            event.setExtent(new AbstractDelegateExtent(event.getExtent()) {
                @Override
                public <T extends BlockStateHolder<T>> boolean setBlock(BlockVector3 pos, T block)
                        throws WorldEditException {
                    boolean changed = super.setBlock(pos, block);
                    if (changed && !SpigotRegionManager.isFlushing()) {
                        SpigotRegionEngine r = SpigotRegionManager.findContainingWithHalo(
                                bukkitWorld, pos.x(), pos.y(), pos.z());
                        if (r != null) {
                            try {
                                BlockData bd = BukkitAdapter.adapt(block.toImmutableState());
                                r.onExternalSetBlock(pos.x(), pos.y(), pos.z(), bd);
                            } catch (RuntimeException ignored) {
                            }
                        }
                    }
                    return changed;
                }
            });
        }
    }
}
