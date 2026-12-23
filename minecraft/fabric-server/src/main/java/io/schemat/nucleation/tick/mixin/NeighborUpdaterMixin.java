package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.LevelAccessor;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.redstone.NeighborUpdater;
import net.minecraft.world.level.redstone.Orientation;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Prevents vanilla neighbor updates (NC) and shape updates (PP) from mutating
 * blocks inside a bound Nucleation region.
 *
 * <p>Without this guard, vanilla redstone outside a region (e.g. an observer,
 * lever, or wire in the 2-block halo) would run {@code neighborChanged} directly
 * on boundary blocks inside the region (copper bulbs, wires, doors, trapdoors,
 * lamps). That caused two bugs: (1) instant vanilla mutations inside the region
 * were misclassified by {@link LevelSetBlockMixin} as player interior edits,
 * dropping Tier 1/2 compilation and spamming edit notices; and (2) for slow
 * ({@code < 20 TPS}) regions, vanilla toggled boundary copper bulbs/latches
 * before the region's latched halo pulse stepped, causing double-toggles.
 *
 * <p>Outgoing updates from Nucleation into vanilla target positions outside
 * the region, so they pass through unaffected.
 */
@Mixin(NeighborUpdater.class)
public interface NeighborUpdaterMixin {
    @Inject(method = "executeUpdate", at = @At("HEAD"), cancellable = true)
    private static void nucleation$suppressInteriorNeighborUpdate(
            Level level,
            BlockState state,
            BlockPos pos,
            Block neighborBlock,
            Orientation orientation,
            boolean movedByPiston,
            CallbackInfo ci
    ) {
        if (level instanceof ServerLevel serverLevel
                && NucleationRegionManager.isTickSuppressed(serverLevel, pos)) {
            ci.cancel();
        }
    }

    @Inject(method = "executeShapeUpdate", at = @At("HEAD"), cancellable = true)
    private static void nucleation$suppressInteriorShapeUpdate(
            LevelAccessor level,
            Direction direction,
            BlockPos pos,
            BlockPos neighborPos,
            BlockState neighborState,
            int updateFlags,
            int updateLimit,
            CallbackInfo ci
    ) {
        if (level instanceof ServerLevel serverLevel
                && NucleationRegionManager.isTickSuppressed(serverLevel, pos)) {
            ci.cancel();
        }
    }
}
