package io.schemat.nucleation.client.mixin;

import io.schemat.nucleation.client.ClientRegionClock;
import io.schemat.nucleation.client.ClientRegionManager;
import net.minecraft.client.renderer.entity.EntityRenderDispatcher;
import net.minecraft.world.entity.Entity;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.ModifyVariable;

/**
 * Feeds each region's local {@code partialTick} when extracting render state
 * for non-player entities inside slow-mo / paused Nucleation regions, while
 * entities outside interpolate smoothly at untouched 20 TPS.
 */
@Mixin(EntityRenderDispatcher.class)
public abstract class EntityRenderDispatcherMixin {
    @ModifyVariable(method = "extractEntity", at = @At("HEAD"), argsOnly = true)
    private float nucleation$useRegionEntityPartialTick(float partialTick, Entity entity, float origPartialTick) {
        if (ClientRegionManager.hasRegions()) {
            ClientRegionClock clock = ClientRegionManager.findControlling(entity);
            if (clock != null) {
                return clock.getPartialTick();
            }
        }
        return partialTick;
    }
}
