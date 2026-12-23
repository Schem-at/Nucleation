package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationRegionManager;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.player.Player;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Suppresses vanilla entity ticking for entities (minecarts, armor stands,
 * frozen fireballs, etc.) owned by a bound Nucleation native simulation so
 * vanilla does not double-tick or fight native physics, and discards stale
 * foreign non-player entities inside lossless SNBT-managed regions before they
 * can disturb pressure plates or jukeboxes.
 */
@Mixin(ServerLevel.class)
public abstract class ServerLevelEntityTickMixin {
    @Inject(method = "tickNonPassenger", at = @At("HEAD"), cancellable = true)
    private void nucleation$suppressOwnedEntityTick(Entity entity, CallbackInfo ci) {
        ServerLevel self = (ServerLevel) (Object) this;
        if (NucleationRegionManager.isEntityOwned(self, entity)) {
            ci.cancel();
            return;
        }
        if (!(entity instanceof Player) && NucleationRegionManager.shouldDiscardForeignEntity(self, entity)) {
            entity.discard();
            ci.cancel();
            return;
        }
        if (!(entity instanceof Player) && NucleationRegionManager.tryAdoptIncomingEntity(self, entity)) {
            ci.cancel();
        }
    }
}
