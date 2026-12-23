package io.schemat.nucleation.client.mixin;

import io.schemat.nucleation.client.ClientRegionClock;
import io.schemat.nucleation.client.ClientRegionManager;
import io.schemat.nucleation.client.G4mespeedClientHook;
import net.minecraft.client.resources.sounds.SoundInstance;
import net.minecraft.client.sounds.SoundEngine;
import net.minecraft.util.Mth;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Applies G4mespeed's {@code cShiftPitch} slow-mo pitch scaling ONLY to
 * positional sounds originating inside a slow-mo Nucleation region, leaving
 * all vanilla sounds outside at normal pitch.
 */
@Mixin(value = SoundEngine.class, priority = 500)
public abstract class SoundEngineMixin {
    @Inject(method = "calculatePitch", at = @At("HEAD"), cancellable = true)
    private void nucleation$shiftRegionSoundPitch(SoundInstance sound, CallbackInfoReturnable<Float> cir) {
        if (sound == null || sound.isRelative() || !ClientRegionManager.hasRegions()) {
            return;
        }
        if (!G4mespeedClientHook.isShiftPitchEnabled()) {
            return;
        }
        ClientRegionClock clock = ClientRegionManager.findControllingPoint(sound.getX(), sound.getY(), sound.getZ());
        if (clock != null && !clock.isPaused()) {
            float basePitch = Mth.clamp(sound.getPitch(), 0.5f, 2.0f);
            float scale = Mth.clamp(clock.getTargetTps() / 20.0f, 0.1f, 2.0f);
            cir.setReturnValue(basePitch * scale);
        }
    }
}
