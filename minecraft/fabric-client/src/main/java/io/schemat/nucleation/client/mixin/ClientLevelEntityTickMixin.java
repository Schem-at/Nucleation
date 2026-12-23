package io.schemat.nucleation.client.mixin;

import io.schemat.nucleation.client.ClientRegionClock;
import io.schemat.nucleation.client.ClientRegionManager;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.world.entity.Entity;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Gates non-player entity ticking inside slow-mo / paused Nucleation regions
 * to each region's own {@link ClientRegionClock}, while leaving players and
 * all vanilla entities outside regions ticking at pure 20 TPS.
 */
@Mixin(ClientLevel.class)
public abstract class ClientLevelEntityTickMixin {
    @Inject(method = "tickNonPassenger", at = @At("HEAD"), cancellable = true)
    private void nucleation$gateRegionEntityTick(Entity entity, CallbackInfo ci) {
        if (ClientRegionManager.hasRegions()) {
            ClientRegionClock clock = ClientRegionManager.findControlling(entity);
            if (clock != null && !ClientRegionManager.isTickingRegion(clock)) {
                ci.cancel();
            }
        }
    }
}
