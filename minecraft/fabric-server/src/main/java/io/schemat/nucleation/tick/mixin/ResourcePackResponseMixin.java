package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationPackServer;
import io.schemat.nucleation.tick.NucleationTickMod;
import net.minecraft.network.protocol.common.ServerboundResourcePackPacket;
import net.minecraft.server.network.ServerCommonPacketListenerImpl;
import net.minecraft.server.network.ServerGamePacketListenerImpl;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Tracks when a vanilla client finishes loading (or declines) the Nucleation
 * shader resource pack so the glowing containment field only spawns once the
 * client actually has the shader model loaded (never showing a missing-texture cube).
 */
@Mixin(ServerCommonPacketListenerImpl.class)
public abstract class ResourcePackResponseMixin {
    @Inject(method = "handleResourcePackResponse", at = @At("TAIL"))
    private void nucleation$onResourcePackResponse(ServerboundResourcePackPacket packet, CallbackInfo ci) {
        if (!NucleationPackServer.PACK_UUID.equals(packet.id())) {
            return;
        }
        if ((Object) this instanceof ServerGamePacketListenerImpl game) {
            var player = game.player;
            var action = packet.action();
            if (action == ServerboundResourcePackPacket.Action.SUCCESSFULLY_LOADED) {
                NucleationPackServer.markPackLoaded(player.getUUID(), true);
                NucleationTickMod.LOGGER.info(
                        "[nucleation-tick] Player {} loaded region shader pack",
                        player.getName().getString());
            } else if (action.isTerminal()) {
                NucleationPackServer.markPackLoaded(player.getUUID(), false);
                NucleationTickMod.LOGGER.info(
                        "[nucleation-tick] Player {} resource pack status: {}",
                        player.getName().getString(), action);
            }
        }
    }
}
