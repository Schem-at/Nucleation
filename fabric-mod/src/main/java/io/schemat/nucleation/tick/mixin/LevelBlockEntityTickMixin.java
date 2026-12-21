package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.core.BlockPos;
import net.minecraft.world.level.Level;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Redirect;

/**
 * Suppresses vanilla block-entity ticking (hoppers, crafters, etc.) inside
 * regions currently driven by Nucleation so items are never double-transferred.
 */
@Mixin(Level.class)
public abstract class LevelBlockEntityTickMixin {
    @Redirect(
            method = "tickBlockEntities",
            at = @At(
                    value = "INVOKE",
                    target = "Lnet/minecraft/world/level/Level;shouldTickBlocksAt(Lnet/minecraft/core/BlockPos;)Z"
            )
    )
    private boolean nucleation$suppressBlockEntityTick(Level level, BlockPos pos) {
        if (NucleationRegionManager.isTickSuppressed(level, pos)) {
            return false;
        }
        return level.shouldTickBlocksAt(pos);
    }
}
