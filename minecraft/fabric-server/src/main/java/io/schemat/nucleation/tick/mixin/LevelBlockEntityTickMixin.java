package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.entity.BellBlockEntity;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.entity.ChestBlockEntity;
import net.minecraft.world.level.block.entity.EnderChestBlockEntity;
import net.minecraft.world.level.block.entity.ShulkerBoxBlockEntity;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Suppresses vanilla redstone/item-transfer block-entity ticking (hoppers,
 * crafters, sculk sensors, daylight detectors, etc.) inside regions currently
 * driven by Nucleation so items are never double-transferred, while letting
 * pure lid-animation block entities (shulker boxes, chests, ender chests,
 * bells) animate and open normally when players interact with them.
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
            if (blockEntity instanceof ShulkerBoxBlockEntity
                    || blockEntity instanceof ChestBlockEntity
                    || blockEntity instanceof EnderChestBlockEntity
                    || blockEntity instanceof BellBlockEntity) {
                return;
            }
            Level level = blockEntity.getLevel();
            if (level != null && NucleationRegionManager.isTickSuppressed(level, blockEntity.getBlockPos())) {
                ci.cancel();
            }
        }
    }
}
