package io.schemat.nucleation.client.mixin;

import io.schemat.nucleation.client.ClientRegionManager;
import net.minecraft.client.Minecraft;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.util.Util;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Advances each synced Nucleation region's local {@code ClientRegionClock}
 * once per render frame right after queued network packets have been applied.
 */
@Mixin(Minecraft.class)
public abstract class MinecraftClientMixin {
    @Shadow
    public ClientLevel level;

    @Shadow
    private volatile boolean pause;

    @Inject(
            method = "runTick(Z)V",
            at = @At(
                    value = "INVOKE",
                    target = "Lnet/minecraft/client/Minecraft;runAllTasks()V",
                    shift = At.Shift.AFTER
            )
    )
    private void nucleation$advanceRegionClocks(boolean renderLevel, CallbackInfo ci) {
        if (!this.pause && this.level != null && ClientRegionManager.hasRegions()) {
            ClientRegionManager.onFrame(this.level, Util.getMillis());
        }
    }
}
