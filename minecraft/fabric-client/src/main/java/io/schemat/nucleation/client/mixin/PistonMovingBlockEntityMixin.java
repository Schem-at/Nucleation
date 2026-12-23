package io.schemat.nucleation.client.mixin;

import io.schemat.nucleation.client.ClientRegionClock;
import io.schemat.nucleation.client.ClientRegionManager;
import net.minecraft.core.BlockPos;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.entity.BlockEntityType;
import net.minecraft.world.level.block.piston.PistonMovingBlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.ModifyVariable;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Drives {@link PistonMovingBlockEntity} inside Nucleation regions from each
 * region's own {@link ClientRegionClock}.
 *
 * <p>Priority {@code 500} ensures {@code getProgress(partialTick)} rewrites
 * {@code partialTick} <em>before</em> G4mespeed's {@code GSPistonMovingBlockEntityMixin}
 * (priority {@code 1000}) runs, so every G4mespeed piston animation mode
 * (2-step smooth, 3-step smooth, vanilla-paused, vanilla lerp) glides smoothly
 * per-region while pistons and entities outside stay at full 20 TPS!
 */
@Mixin(value = PistonMovingBlockEntity.class, priority = 500)
public abstract class PistonMovingBlockEntityMixin extends BlockEntity {
    protected PistonMovingBlockEntityMixin(BlockEntityType<?> type, BlockPos pos, BlockState state) {
        super(type, pos, state);
    }

    @Inject(method = "tick", at = @At("HEAD"), cancellable = true)
    private static void nucleation$gateRegionPistonTick(
            Level level,
            BlockPos pos,
            BlockState state,
            PistonMovingBlockEntity blockEntity,
            CallbackInfo ci
    ) {
        if (level != null && level.isClientSide() && ClientRegionManager.hasRegions()) {
            ClientRegionClock clock = ClientRegionManager.findControlling(pos);
            if (clock != null && !ClientRegionManager.isTickingRegion(clock)) {
                ci.cancel();
            }
        }
    }

    @ModifyVariable(method = "getProgress(F)F", at = @At("HEAD"), argsOnly = true)
    private float nucleation$useRegionPartialTick(float partialTick) {
        Level lvl = this.getLevel();
        if (lvl != null && lvl.isClientSide() && ClientRegionManager.hasRegions()) {
            ClientRegionClock clock = ClientRegionManager.findControlling(this.getBlockPos());
            if (clock != null) {
                return clock.getPartialTick();
            }
        }
        return partialTick;
    }
}
