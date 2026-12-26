package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.NucleationWandManager;
import net.minecraft.network.protocol.game.ServerboundPlayerActionPacket;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.server.network.ServerGamePacketListenerImpl;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Intercepts {@code F} (swap mainhand/offhand) when holding the Nucleation Omni-Wand
 * to cycle wand modes ({@code F} forward, {@code Shift+F} backward) instead of swapping hands.
 */
@Mixin(ServerGamePacketListenerImpl.class)
public abstract class ServerGamePacketListenerSwapMixin {
    @Shadow
    public ServerPlayer player;

    @Inject(method = "handlePlayerAction", at = @At("HEAD"), cancellable = true)
    private void nucleation$cycleWandOnSwap(ServerboundPlayerActionPacket packet, CallbackInfo ci) {
        if (packet.getAction() != ServerboundPlayerActionPacket.Action.SWAP_ITEM_WITH_OFFHAND) {
            return;
        }
        if (this.player == null || !NucleationWandManager.isNucleationWand(this.player.getMainHandItem())) {
            return;
        }
        ci.cancel();
        ServerPlayer sp = this.player;
        MinecraftServer server = sp.level().getServer();
        if (server != null) {
            server.execute(() -> NucleationWandManager.cycleMode(sp, sp.isShiftKeyDown()));
        }
    }
}
