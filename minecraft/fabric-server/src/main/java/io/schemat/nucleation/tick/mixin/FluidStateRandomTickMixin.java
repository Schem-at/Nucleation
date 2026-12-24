package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.util.RandomSource;
import net.minecraft.world.level.material.FluidState;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Suppresses vanilla 20-TPS fluid random ticks (e.g. lava fire ignition) inside
 * bound Nucleation regions so fluid random ticks scale with each region's
 * simulation TPS instead of the vanilla server clock.
 */
@Mixin(FluidState.class)
public abstract class FluidStateRandomTickMixin {
    @Inject(method = "randomTick", at = @At("HEAD"), cancellable = true)
    private void nucleation$suppressVanillaFluidRandomTick(
            ServerLevel level,
            BlockPos pos,
            RandomSource random,
            CallbackInfo ci
    ) {
        if (!NucleationRegionManager.isRegionRandomTicking()
                && NucleationRegionManager.isTickSuppressed(level, pos)) {
            ci.cancel();
        }
    }
}
