package io.schemat.nucleation.client.mixin;

import io.schemat.nucleation.client.ClientRegionManager;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.entity.TickingBlockEntity;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Registers client-side block-entity tickers inside Nucleation regions as soon
 * as they are created (e.g. freshly spawned {@code PistonMovingBlockEntity}
 * from {@code ClientboundBlockEventPacket}) for O(active pistons) ticking.
 */
@Mixin(Level.class)
public abstract class LevelBlockEntityTickerMixin {
    @Shadow
    public abstract boolean isClientSide();

    @Inject(method = "addBlockEntityTicker", at = @At("TAIL"))
    private void nucleation$trackRegionTicker(TickingBlockEntity ticker, CallbackInfo ci) {
        if (this.isClientSide() && ClientRegionManager.hasRegions()) {
            ClientRegionManager.onTickerAdded(ticker);
        }
    }
}
