package io.schemat.nucleation.tick.mixin;

import io.netty.channel.ChannelFutureListener;
import io.schemat.nucleation.tick.G4mespeedBridge;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.common.ClientboundCustomPayloadPacket;
import net.minecraft.network.protocol.game.ClientboundTickingStatePacket;
import net.minecraft.server.network.ServerCommonPacketListenerImpl;
import net.minecraft.server.network.ServerGamePacketListenerImpl;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Suppresses global 20-TPS {@code ClientboundTickingStatePacket},
 * {@code GSServerTpsPacket}, and {@code GSServerSyncPacket} packets for players
 * currently inside or viewing a Nucleation region so their client DeltaTracker
 * and G4mespeed TPS HUD stay smoothly locked to the region's tick cadence.
 */
@Mixin(ServerCommonPacketListenerImpl.class)
public abstract class G4mespeedOutboundMixin {
    @Inject(method = "send(Lnet/minecraft/network/protocol/Packet;Lio/netty/channel/ChannelFutureListener;)V",
            at = @At("HEAD"), cancellable = true)
    private void nucleation$suppressGlobalG4mespeedTps(
            Packet<?> packet,
            ChannelFutureListener listener,
            CallbackInfo ci
    ) {
        if (G4mespeedBridge.isSendingRegionPacket()) {
            return;
        }
        if ((Object) this instanceof ServerGamePacketListenerImpl sgpl) {
            if (packet instanceof ClientboundTickingStatePacket
                    && G4mespeedBridge.shouldSuppressGlobalTickStatePacket(sgpl.player)) {
                ci.cancel();
                return;
            }
            if (G4mespeedBridge.G4MESPEED_SERVER_LOADED
                    && packet instanceof ClientboundCustomPayloadPacket cp
                    && G4mespeedBridge.shouldSuppressGlobalTpsPacket(sgpl.player, cp.payload())) {
                ci.cancel();
            }
        }
    }
}
