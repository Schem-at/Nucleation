package io.schemat.nucleation.tick.mixin;

import net.minecraft.world.level.block.piston.PistonMovingBlockEntity;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Accessor;

/**
 * Exposes {@code progress} and {@code progressO} on {@link PistonMovingBlockEntity}
 * so Nucleation can mirror exact sub-stroke piston animation state at normal speed,
 * slow-motion, and single-step pause without vanilla prematurely finishing the move.
 */
@Mixin(PistonMovingBlockEntity.class)
public interface PistonMovingBlockEntityAccessor {
    @Accessor("progress")
    void nucleation$setProgress(float progress);

    @Accessor("progressO")
    void nucleation$setProgressO(float progressO);
}
