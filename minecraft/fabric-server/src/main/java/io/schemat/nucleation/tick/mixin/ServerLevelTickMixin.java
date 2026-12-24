package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.level.BlockEventData;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.NoteBlock;
import net.minecraft.world.level.block.piston.PistonBaseBlock;
import net.minecraft.world.level.levelgen.Heightmap;
import net.minecraft.world.level.material.Fluid;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Suppresses vanilla scheduled block ticks, fluid ticks, and redstone block
 * events (pistons, note blocks) inside regions owned by a Nucleation native
 * engine, while allowing container lid-animation block events (shulker boxes,
 * chests, ender chests, bells) to operate normally for players.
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
        if ((block instanceof PistonBaseBlock || block instanceof NoteBlock)
                && (NucleationRegionManager.isFlushing()
                        || NucleationRegionManager.isTickSuppressed((ServerLevel) (Object) this, pos))) {
            ci.cancel();
        }
    }

    @Inject(method = "doBlockEvent", at = @At("HEAD"), cancellable = true)
    private void nucleation$suppressDoBlockEvent(BlockEventData event, CallbackInfoReturnable<Boolean> cir) {
        Block block = event.block();
        if ((block instanceof PistonBaseBlock || block instanceof NoteBlock)
                && NucleationRegionManager.isTickSuppressed((ServerLevel) (Object) this, event.pos())) {
            cir.setReturnValue(false);
        }
    }

    @Inject(method = "tickPrecipitation", at = @At("HEAD"), cancellable = true)
    private void nucleation$suppressPrecipitation(BlockPos pos, CallbackInfo ci) {
        if (NucleationRegionManager.isRegionRandomTicking()) {
            return;
        }
        ServerLevel self = (ServerLevel) (Object) this;
        if (!NucleationRegionManager.hasRegionInColumn(self, pos.getX(), pos.getZ())) {
            return;
        }
        BlockPos top = self.getHeightmapPos(Heightmap.Types.MOTION_BLOCKING, pos);
        if (NucleationRegionManager.isTickSuppressed(self, top)
                || NucleationRegionManager.isTickSuppressed(self, top.below())) {
            ci.cancel();
        }
    }
}
