package io.schemat.nucleation.tick.mixin;

import com.mojang.brigadier.ParseResults;
import io.schemat.nucleation.tick.G4mespeedBridge;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Routes G4mespeed's {@code /tps} and {@code /tps <value>} commands to the
 * player's current Nucleation region when standing inside one, working both
 * when G4mespeed registers {@code /tps} and when Nucleation registers it.
 */
@Mixin(Commands.class)
public abstract class CommandsPerformMixin {
    @Inject(method = "performCommand", at = @At("HEAD"), cancellable = true)
    private void nucleation$interceptTpsCommand(
            ParseResults<CommandSourceStack> parseResults,
            String command,
            CallbackInfo ci
    ) {
        if (command != null && G4mespeedBridge.tryHandleTpsCommand(parseResults.getContext().getSource(), command)) {
            ci.cancel();
        }
    }
}
