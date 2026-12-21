package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.entity.BlockEntity;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Suppresses vanilla block-entity ticking (hoppers, crafters, etc.) inside
 * regions currently driven by Nucleation so items are never double-transferred.
 *
 * <p>Uses {@code @Inject(HEAD)} on {@code LevelChunk$BoundTickingBlockEntity.tick()}
 * instead of {@code @Redirect} on {@code Level.tickBlockEntities()} so it stays
 * 100% compatible with Lithium's {@code chunk_tickable} optimization.
 */
@Mixin(targets = "net.minecraft.world.level.chunk.LevelChunk$BoundTickingBlockEntity")
public abstract class LevelBlockEntityTickMixin {
    @Shadow
    @Final
    private BlockEntity blockEntity;

    @Inject(method = "tick", at = @At("HEAD"), cancellable = true)
    private void nucleation$suppressBlockEntityTick(CallbackInfo ci) {
        if (blockEntity != null) {
            Level level = blockEntity.getLevel();
            if (level != null && NucleationRegionManager.isTickSuppressed(level, blockEntity.getBlockPos())) {
                ci.cancel();
            }
        }
    }
}
