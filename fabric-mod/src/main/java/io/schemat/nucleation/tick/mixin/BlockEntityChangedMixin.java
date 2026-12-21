package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.Container;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.entity.BlockEntity;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Captures every external inventory mutation inside a bound Nucleation region
 * (player GUI edits — even while shift-flying in Creative, drag-splits,
 * {@code /item}, {@code /data merge}, Ctrl+Pick-Block NBT placement, WorldEdit)
 * directly via {@link BlockEntity#setChanged()}, while ignoring Nucleation's
 * own native-to-world delta flushes.
 */
@Mixin(BlockEntity.class)
public abstract class BlockEntityChangedMixin {
    @Shadow
    protected Level level;

    @Shadow
    @Final
    protected BlockPos worldPosition;

    @Inject(method = "setChanged()V", at = @At("TAIL"))
    private void nucleation$onContainerChanged(CallbackInfo ci) {
        if (!NucleationRegionManager.isFlushing()
                && this instanceof Container
                && this.level instanceof ServerLevel serverLevel) {
            NucleationRegionManager.onExternalContainerChanged(serverLevel, this.worldPosition);
        }
    }
}
