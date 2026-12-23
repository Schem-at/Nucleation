package io.schemat.nucleation.tick;

import com.sk89q.worldedit.IncompleteRegionException;
import com.sk89q.worldedit.LocalSession;
import com.sk89q.worldedit.WorldEdit;
import com.sk89q.worldedit.fabric.FabricAdapter;
import com.sk89q.worldedit.math.BlockVector3;
import com.sk89q.worldedit.regions.Region;
import com.sk89q.worldedit.world.World;
import net.fabricmc.loader.api.FabricLoader;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.level.levelgen.structure.BoundingBox;

/**
 * Optional WorldEdit selection helper. Only loads WorldEdit classes when
 * WorldEdit is present on the server.
 */
public final class WorldEditSelectionHelper {
    private WorldEditSelectionHelper() {}

    public static BoundingBox getSelection(ServerPlayer player) {
        if (!FabricLoader.getInstance().isModLoaded("worldedit")) {
            return null;
        }
        return Impl.getSelection(player);
    }

    private static final class Impl {
        private static BoundingBox getSelection(ServerPlayer player) {
            try {
                LocalSession session = WorldEdit.getInstance()
                        .getSessionManager()
                        .get(FabricAdapter.get().fromNativePlayer(player));
                World world = FabricAdapter.get().fromNativeWorld(player.level());
                Region region = session.getSelection(world);
                BlockVector3 min = region.getMinimumPoint();
                BlockVector3 max = region.getMaximumPoint();
                return new BoundingBox(min.x(), min.y(), min.z(), max.x(), max.y(), max.z());
            } catch (IncompleteRegionException | RuntimeException e) {
                return null;
            }
        }
    }
}
