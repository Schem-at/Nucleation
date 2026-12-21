package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.material.Fluid;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Suppresses vanilla scheduled block ticks, fluid ticks, and block events
 * (pistons, note blocks, comparators, etc.) inside regions owned by a
 * Nucleation native engine so the native backend owns 100% of ticking.
 */
@Mixin(ServerLevel.class)
public abstract class ServerLevelTickMixin {
    @Inject(method = "tickBlock", at = @At("HEAD"), cancellable = true)
    private void nucleation$suppressBlockTick(BlockPos pos, Block block, CallbackInfo ci) {
        if (NucleationRegionManager.isTickSuppressed((ServerLevel) (Object) this, pos)) {
            ci.cancel();
        }
    }

    @Inject(method = "tickFluid", at = @At("HEAD"), cancellable = true)
    private void nucleation$suppressFluidTick(BlockPos pos, Fluid fluid, CallbackInfo ci) {
        if (NucleationRegionManager.isTickSuppressed((ServerLevel) (Object) this, pos)) {
            ci.cancel();
        }
    }

    @Inject(method = "blockEvent", at = @At("HEAD"), cancellable = true)
    private void nucleation$suppressBlockEvent(BlockPos pos, Block block, int type, int data, CallbackInfo ci) {
        if (NucleationRegionManager.isTickSuppressed((ServerLevel) (Object) this, pos)) {
            ci.cancel();
        }
    }
}
