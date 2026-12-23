package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.core.BlockPos;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.state.BlockState;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Forwards external block edits (player build/break, WorldEdit, Axiom) inside
 * a bound region into Nucleation's live simulation, while ignoring Nucleation's
 * own net delta flushes.
 */
@Mixin(Level.class)
public abstract class LevelSetBlockMixin {
    @Inject(
            method = "setBlock(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;II)Z",
            at = @At("RETURN")
    )
    private void nucleation$onExternalSetBlock(
            BlockPos pos,
            BlockState state,
            int flags,
            int maxUpdateDepth,
            CallbackInfoReturnable<Boolean> cir
    ) {
        if (Boolean.TRUE.equals(cir.getReturnValue()) && !NucleationRegionManager.isFlushing()) {
            NucleationRegionManager.onExternalSetBlock((Level) (Object) this, pos, state);
        }
    }
}
