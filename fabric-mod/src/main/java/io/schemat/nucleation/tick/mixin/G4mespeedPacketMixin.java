package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.G4mespeedBridge;
import net.minecraft.network.protocol.common.ServerboundCustomPayloadPacket;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.server.network.ServerGamePacketListenerImpl;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Intercepts {@code minecraft:mod/g4mespeed} custom payloads before G4mespeed's
 * own {@code ServerGamePacketListenerImpl} mixin (default priority 1000) when
 * G4mespeed is installed on the server, so TPS hotkeys pressed inside a
 * Nucleation region control that region instead of global server TPS.
 */
@Mixin(value = ServerGamePacketListenerImpl.class, priority = 500)
public abstract class G4mespeedPacketMixin {
    @Shadow
    public ServerPlayer player;

    @Inject(method = "handleCustomPayload", at = @At("HEAD"), cancellable = true)
    private void nucleation$interceptG4mespeedPayload(ServerboundCustomPayloadPacket packet, CallbackInfo ci) {
        if (!G4mespeedBridge.G4MESPEED_SERVER_LOADED) {
            return;
        }
        if (G4mespeedBridge.interceptServerboundPayload(this.player, packet.payload())) {
            ci.cancel();
        }
    }
}
