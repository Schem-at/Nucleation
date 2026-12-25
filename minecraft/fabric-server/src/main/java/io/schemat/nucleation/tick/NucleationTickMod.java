package io.schemat.nucleation.tick;

import net.fabricmc.api.ModInitializer;
import net.fabricmc.fabric.api.command.v2.CommandRegistrationCallback;
import net.fabricmc.fabric.api.event.lifecycle.v1.ServerLifecycleEvents;
import net.fabricmc.fabric.api.event.lifecycle.v1.ServerTickEvents;
import net.fabricmc.fabric.api.event.player.AttackBlockCallback;
import net.fabricmc.fabric.api.event.player.UseBlockCallback;
import net.fabricmc.fabric.api.networking.v1.ServerPlayConnectionEvents;
import net.minecraft.ChatFormatting;
import net.minecraft.core.BlockPos;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.network.chat.Component;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.InteractionResult;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.component.CustomData;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

public final class NucleationTickMod implements ModInitializer {
    public static final String MOD_ID = "nucleation-tick";
    public static final String PROBE_WAND_TAG = "nucleation_probe_wand";
    public static final Logger LOGGER = LoggerFactory.getLogger(MOD_ID);

    public static boolean isProbeWand(ItemStack stack) {
        if (stack == null || stack.isEmpty()) {
            return false;
        }
        CustomData cd = stack.get(DataComponents.CUSTOM_DATA);
        if (cd == null) {
            return false;
        }
        CompoundTag tag = cd.copyTag();
        return tag.getBooleanOr(PROBE_WAND_TAG, false);
    }

    @Override
    public void onInitialize() {
        NucleationConfig.load();
        G4mespeedBridge.init();
        NucleationClientSync.init();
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
        AttackBlockCallback.EVENT.register((player, world, hand, pos, direction) -> {
            if (world.isClientSide() || hand != InteractionHand.MAIN_HAND || !(player instanceof ServerPlayer sp)) {
                return InteractionResult.PASS;
            }
            if (!AutoBusWandManager.isAutoBusWand(sp.getMainHandItem())) {
                return InteractionResult.PASS;
            }
            AutoBusWandManager.handleLeftClick(sp, (ServerLevel) world, pos, direction);
            return InteractionResult.SUCCESS;
        });
        UseBlockCallback.EVENT.register((player, world, hand, hitResult) -> {
            if (world.isClientSide() || hand != InteractionHand.MAIN_HAND || !(player instanceof ServerPlayer sp)) {
                return InteractionResult.PASS;
            }
            if (AutoBusWandManager.isAutoBusWand(sp.getMainHandItem())) {
                AutoBusWandManager.handleRightClick(sp, (ServerLevel) world, hitResult.getBlockPos(), hitResult.getDirection());
                return InteractionResult.SUCCESS;
            }
            if (!isProbeWand(sp.getMainHandItem())) {
                return InteractionResult.PASS;
            }
            BlockPos pos = hitResult.getBlockPos();
            ServerLevel level = (ServerLevel) world;
            RegionEngine r = NucleationRegionManager.findContaining(level, pos);
            if (r == null) {
                NucleationHudManager.deferActionBar(sp.getUUID(), 45);
                sp.sendOverlayMessage(Component.literal("⚡ Block is outside any bound Nucleation region")
                        .withStyle(ChatFormatting.YELLOW));
                return InteractionResult.SUCCESS;
            }
            int existing = r.findProbeChannelAt(pos);
            if (sp.isShiftKeyDown()) {
                // Sneak + Right-Click: instant hardware breakpoint toggle on this block!
                int ch = existing;
                if (ch <= 0) {
                    String path = BuiltInRegistries.BLOCK.getKey(level.getBlockState(pos).getBlock()).getPath();
                    String label = ProbeScopeModel.abbreviateBlockName(path);
                    ch = r.addProbe(level, pos, label);
                }
                if (r.isBreakpointArmed() && r.getBreakpointChannel() == ch) {
                    r.clearBreakpoint(level);
                    level.playSound(null, pos, SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.5f, 0.75f);
                    NucleationHudManager.deferActionBar(sp.getUUID(), 50);
                    sp.sendOverlayMessage(Component.literal("🎯 Breakpoint disarmed on CH" + ch)
                            .withStyle(ChatFormatting.YELLOW));
                } else {
                    String sum = r.armBreakpoint(level, ch, ProbeScopeModel.MODE_RISING, 0);
                    NucleationRegionManager.saveRegions(level.getServer());
                    level.playSound(null, pos, SoundEvents.AMETHYST_BLOCK_CHIME, SoundSource.PLAYERS, 0.7f, 1.35f);
                    NucleationHudManager.deferActionBar(sp.getUUID(), 60);
                    sp.sendOverlayMessage(Component.literal("🎯 Breakpoint ARMED · " + sum + " (" + r.getProbeLabel(ch) + ")")
                            .withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD));
                }
                return InteractionResult.SUCCESS;
            }
            if (existing > 0) {
                String oldLabel = r.getProbeLabel(existing);
                r.removeProbe(level, existing);
                NucleationRegionManager.saveRegions(level.getServer());
                level.playSound(null, pos, SoundEvents.UI_BUTTON_CLICK.value(), SoundSource.PLAYERS, 0.5f, 0.7f);
                NucleationHudManager.showProbeToast(sp, existing, oldLabel, false);
            } else {
                String path = BuiltInRegistries.BLOCK.getKey(level.getBlockState(pos).getBlock()).getPath();
                String label = ProbeScopeModel.abbreviateBlockName(path);
                int ch = r.addProbe(level, pos, label);
                NucleationRegionManager.saveRegions(level.getServer());
                level.playSound(null, pos, SoundEvents.EXPERIENCE_ORB_PICKUP, SoundSource.PLAYERS, 0.5f, 1.4f);
                NucleationHudManager.showProbeToast(sp, ch, label, true);
            }
            return InteractionResult.SUCCESS;
        });
        ServerTickEvents.END_SERVER_TICK.register(server -> {
            NucleationRegionManager.onServerTick(server);
            G4mespeedBridge.onServerTick(server);
            NucleationClientSync.onServerTick(server);
            PlacementGhostManager.onServerTick(server);
        });
        ServerLifecycleEvents.SERVER_STARTED.register(server -> {
            NucleationPackServer.start(server);
            NucleationRegionManager.onServerStarted(server);
            NucleationFabricUpdater.checkOnStartup(server);
            if (NucleationPermissions.isLuckPermsAvailable()) {
                LOGGER.info("[nucleation-tick] Detected LuckPerms — enabled granular per-rank permissions and meta limits.");
            }
        });
        ServerLifecycleEvents.SERVER_STOPPING.register(server -> {
            NucleationRegionManager.onServerStopping(server);
            NucleationPackServer.stop();
        });
        ServerPlayConnectionEvents.JOIN.register((handler, sender, server) -> {
            NucleationPackServer.pushToPlayer(handler.player);
            G4mespeedBridge.onPlayerJoin(handler.player);
            NucleationFabricUpdater.onPlayerJoin(handler.player);
        });
        ServerPlayConnectionEvents.DISCONNECT.register((handler, server) -> {
            NucleationPackServer.clearPlayer(handler.player.getUUID());
            G4mespeedBridge.onPlayerDisconnect(handler.player.getUUID());
            NucleationClientSync.onPlayerDisconnect(handler.player.getUUID());
            PlacementGhostManager.onPlayerDisconnect(handler.player.getUUID());
            AutoBusWandManager.onPlayerDisconnect(handler.player.getUUID());
            NucleationCoreCommands.onPlayerDisconnect(handler.player.getUUID());
            NucleationHudManager.onPlayerDisconnect(handler.player.getUUID());
        });
    }
}
