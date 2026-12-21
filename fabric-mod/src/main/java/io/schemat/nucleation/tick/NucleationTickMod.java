package io.schemat.nucleation.tick;

import net.fabricmc.api.ModInitializer;
import net.fabricmc.fabric.api.command.v2.CommandRegistrationCallback;
import net.fabricmc.fabric.api.event.lifecycle.v1.ServerLifecycleEvents;
import net.fabricmc.fabric.api.event.lifecycle.v1.ServerTickEvents;
import net.fabricmc.fabric.api.networking.v1.ServerPlayConnectionEvents;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

public final class NucleationTickMod implements ModInitializer {
    public static final String MOD_ID = "nucleation-tick";
    public static final Logger LOGGER = LoggerFactory.getLogger(MOD_ID);

    @Override
    public void onInitialize() {
        NucleationConfig.load();
        try {
            NativeTickBridge.ensureLoaded();
            LOGGER.info("[nucleation-tick] Loaded native mc-tick + Cranelift JIT backend from {}",
                    NativeTickBridge.getLoadedFrom());
        } catch (RuntimeException e) {
            LOGGER.warn("[nucleation-tick] Native library not loaded at startup ({}). "
                    + "Will retry when /nucleation bind is invoked.", e.getMessage());
        }

        CommandRegistrationCallback.EVENT.register(
                (dispatcher, registryAccess, environment) -> NucleationCommand.register(dispatcher)
        );
        ServerTickEvents.END_SERVER_TICK.register(NucleationRegionManager::onServerTick);
        ServerLifecycleEvents.SERVER_STARTED.register(server -> {
            NucleationPackServer.start(server);
            NucleationRegionManager.onServerStarted(server);
        });
        ServerLifecycleEvents.SERVER_STOPPING.register(server -> {
            NucleationRegionManager.onServerStopping(server);
            NucleationPackServer.stop();
        });
        ServerPlayConnectionEvents.JOIN.register((handler, sender, server) ->
                NucleationPackServer.pushToPlayer(handler.player)
        );
        ServerPlayConnectionEvents.DISCONNECT.register((handler, server) ->
                NucleationPackServer.clearPlayer(handler.player.getUUID())
        );
    }
}
