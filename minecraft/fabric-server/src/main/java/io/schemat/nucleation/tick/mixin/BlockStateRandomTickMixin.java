package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.util.RandomSource;
import net.minecraft.world.level.block.state.BlockBehaviour;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Suppresses vanilla 20-TPS chunk random ticks on blocks inside bound
 * Nucleation regions so crops, saplings, grass, leaves, redstone ore, copper,
 * ice, and fire freeze when paused and scale faithfully with each region's
 * simulation TPS via {@link io.schemat.nucleation.tick.RegionEngine}.
 *
 * <p>Injecting on {@code BlockBehaviour$BlockStateBase.randomTick} keeps this
 * 100% compatible with Lithium's chunk-ticking optimizations.
 */
@Mixin(BlockBehaviour.BlockStateBase.class)
public abstract class BlockStateRandomTickMixin {
    @Inject(method = "randomTick", at = @At("HEAD"), cancellable = true)
    private void nucleation$suppressVanillaBlockRandomTick(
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
