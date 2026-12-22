package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.G4mespeedBridge;
import io.schemat.nucleation.tick.RegionEngine;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.server.commands.TickCommand;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Routes vanilla {@code /tick rate|freeze|unfreeze|step|sprint|query} to the
 * Nucleation region a player is currently standing in, while leaving global
 * {@code /tick} untouched for players outside regions and console/RCON.
 */
@Mixin(TickCommand.class)
public abstract class TickCommandMixin {
    @Inject(method = "setTickingRate", at = @At("HEAD"), cancellable = true)
    private static void nucleation$tickRate(CommandSourceStack source, float rate, CallbackInfoReturnable<Integer> cir) {
        RegionEngine region = G4mespeedBridge.regionForCommand(source);
        if (region != null) {
            cir.setReturnValue(G4mespeedBridge.handleTickRate(source, region, rate));
        }
    }

    @Inject(method = "setFreeze", at = @At("HEAD"), cancellable = true)
    private static void nucleation$tickFreeze(CommandSourceStack source, boolean frozen, CallbackInfoReturnable<Integer> cir) {
        RegionEngine region = G4mespeedBridge.regionForCommand(source);
        if (region != null) {
            cir.setReturnValue(G4mespeedBridge.handleTickFreeze(source, region, frozen));
        }
    }

    @Inject(method = "step", at = @At("HEAD"), cancellable = true)
    private static void nucleation$tickStep(CommandSourceStack source, int ticks, CallbackInfoReturnable<Integer> cir) {
        RegionEngine region = G4mespeedBridge.regionForCommand(source);
        if (region != null) {
            cir.setReturnValue(G4mespeedBridge.handleTickStep(source, region, ticks));
        }
    }

    @Inject(method = "sprint", at = @At("HEAD"), cancellable = true)
    private static void nucleation$tickSprint(CommandSourceStack source, int ticks, CallbackInfoReturnable<Integer> cir) {
        RegionEngine region = G4mespeedBridge.regionForCommand(source);
        if (region != null) {
            cir.setReturnValue(G4mespeedBridge.handleTickSprint(source, region, ticks));
        }
    }

    @Inject(method = "stopSprinting", at = @At("HEAD"), cancellable = true)
    private static void nucleation$tickStopSprint(CommandSourceStack source, CallbackInfoReturnable<Integer> cir) {
        RegionEngine region = G4mespeedBridge.regionForCommand(source);
        if (region != null) {
            cir.setReturnValue(G4mespeedBridge.handleTickStopSprint(source, region));
        }
    }

    @Inject(method = "tickQuery", at = @At("HEAD"), cancellable = true)
    private static void nucleation$tickQuery(CommandSourceStack source, CallbackInfoReturnable<Integer> cir) {
        RegionEngine region = G4mespeedBridge.regionForCommand(source);
        if (region != null) {
            cir.setReturnValue(G4mespeedBridge.handleTickQuery(source, region));
        }
    }
}
