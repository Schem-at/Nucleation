package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.server.level.ServerPlayerGameMode;
import net.minecraft.world.Container;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.InteractionResult;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.ButtonBlock;
import net.minecraft.world.level.block.LeverBlock;
import net.minecraft.world.level.block.NoteBlock;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.BlockHitResult;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Intercepts player right-clicks on levers, buttons, and note blocks inside
 * a bound region (routing them immediately to native + playing vanilla sound),
 * and tracks player-opened containers so inventory/crafter edits sync back cleanly.
 */
@Mixin(ServerPlayerGameMode.class)
public abstract class ServerPlayerGameModeMixin {
    @Inject(method = "useItemOn", at = @At("HEAD"), cancellable = true)
    private void nucleation$interceptUseBlock(
            ServerPlayer player,
            Level level,
            ItemStack stack,
            InteractionHand hand,
            BlockHitResult hitResult,
            CallbackInfoReturnable<InteractionResult> cir
    ) {
        if (!(level instanceof ServerLevel serverLevel)) {
            return;
        }
        // Match vanilla ServerPlayerGameMode.useItemOn: sneaking only suppresses block
        // interaction when the player is holding an item in main or off hand. Holding
        // Shift with empty hands (e.g. descending while flying in Creative) still opens
        // containers and toggles levers/buttons!
        boolean suppressBlockUse = player.isSecondaryUseActive()
                && (!player.getMainHandItem().isEmpty() || !player.getOffhandItem().isEmpty());
        if (suppressBlockUse) {
            return;
        }
        BlockPos pos = hitResult.getBlockPos();
        if (!NucleationRegionManager.isTickSuppressed(serverLevel, pos)) {
            return;
        }
        BlockState state = serverLevel.getBlockState(pos);
        Block block = state.getBlock();
        if (block instanceof LeverBlock || block instanceof ButtonBlock || block instanceof NoteBlock) {
            if (NucleationRegionManager.onPlayerUseBlock(serverLevel, pos, state)) {
                cir.setReturnValue(InteractionResult.SUCCESS);
            }
            return;
        }
        BlockEntity be = serverLevel.getBlockEntity(pos);
        if (be instanceof Container) {
            NucleationRegionManager.trackPlayerContainer(player, serverLevel, pos);
        }
    }
}
