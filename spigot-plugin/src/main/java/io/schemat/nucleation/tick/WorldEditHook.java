package io.schemat.nucleation.tick;

import com.sk89q.worldedit.IncompleteRegionException;
import com.sk89q.worldedit.WorldEdit;
import com.sk89q.worldedit.bukkit.BukkitAdapter;
import com.sk89q.worldedit.math.BlockVector3;
import com.sk89q.worldedit.regions.Region;
import org.bukkit.Bukkit;
import org.bukkit.entity.Player;

/** Soft-dependency bridge to WorldEdit / FAWE selections ({@code //pos1}, {@code //pos2}). */
final class WorldEditHook {
    private WorldEditHook() {}

    public static IntBox getSelection(Player player) {
        if (Bukkit.getPluginManager().getPlugin("WorldEdit") == null
                && Bukkit.getPluginManager().getPlugin("FastAsyncWorldEdit") == null) {
            return null;
        }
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
