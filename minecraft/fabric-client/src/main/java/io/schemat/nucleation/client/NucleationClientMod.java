package io.schemat.nucleation.client;

import net.fabricmc.api.ClientModInitializer;
import net.fabricmc.fabric.api.client.networking.v1.ClientPlayConnectionEvents;
import net.fabricmc.fabric.api.client.networking.v1.ClientPlayNetworking;
import net.fabricmc.fabric.api.networking.v1.PayloadTypeRegistry;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.common.custom.CustomPacketPayload;
import net.minecraft.resources.Identifier;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

import java.util.ArrayList;
import java.util.List;

/**
 * Lightweight client companion for Nucleation regions (works both with and
 * without G4mespeed installed).
 *
 * <p>Keeps the global Minecraft/G4mespeed client clock at pure 20 TPS so the
 * vanilla world outside regions never slows down or pops, while giving every
 * Nucleation region its own independent local {@link ClientRegionClock} that
 * feeds directly into vanilla &amp; G4mespeed's smooth piston renderer,
 * entity interpolation, and optional slow-mo sound pitch shifting.
 */
public final class NucleationClientMod implements ClientModInitializer {
    public static final String MOD_ID = "nucleation-client";
    public static final int PROTOCOL_VERSION = 1;
    public static final Logger LOGGER = LoggerFactory.getLogger(MOD_ID);

    public static final Identifier CLIENT_HELLO_ID = Identifier.parse("nucleation:client_hello");
    public static final Identifier REGION_SYNC_ID = Identifier.parse("nucleation:region_sync");
    public static final Identifier REGION_BEAT_ID = Identifier.parse("nucleation:region_beat");

    public record ClientHelloPayload(int protocolVersion) implements CustomPacketPayload {
        public static final Type<ClientHelloPayload> ID = new Type<>(CLIENT_HELLO_ID);
        public static final StreamCodec<FriendlyByteBuf, ClientHelloPayload> CODEC =
                CustomPacketPayload.codec(ClientHelloPayload::write, ClientHelloPayload::read);

        private static ClientHelloPayload read(FriendlyByteBuf buf) {
            return new ClientHelloPayload(buf.readVarInt());
        }

        private void write(FriendlyByteBuf buf) {
            buf.writeVarInt(protocolVersion);
        }

        @Override
        public Type<? extends CustomPacketPayload> type() {
            return ID;
        }
    }

    public record RegionEntry(
            int id,
            String name,
            int minX, int minY, int minZ,
            int maxX, int maxY, int maxZ,
            float targetTps,
            boolean paused,
            boolean activeWarp
    ) {}

    public record RegionSyncPayload(List<RegionEntry> regions) implements CustomPacketPayload {
        public static final Type<RegionSyncPayload> ID = new Type<>(REGION_SYNC_ID);
        public static final StreamCodec<FriendlyByteBuf, RegionSyncPayload> CODEC =
                CustomPacketPayload.codec(RegionSyncPayload::write, RegionSyncPayload::read);

        private static RegionSyncPayload read(FriendlyByteBuf buf) {
            int n = buf.readVarInt();
            List<RegionEntry> list = new ArrayList<>(Math.max(0, Math.min(n, 1024)));
            for (int i = 0; i < n; i++) {
                int id = buf.readVarInt();
                String name = buf.readUtf(128);
                int minX = buf.readVarInt();
                int minY = buf.readVarInt();
                int minZ = buf.readVarInt();
                int maxX = buf.readVarInt();
                int maxY = buf.readVarInt();
                int maxZ = buf.readVarInt();
                float targetTps = buf.readFloat();
                int flags = buf.readByte();
                list.add(new RegionEntry(
                        id, name, minX, minY, minZ, maxX, maxY, maxZ,
                        targetTps, (flags & 1) != 0, (flags & 2) != 0
                ));
            }
            return new RegionSyncPayload(list);
        }

        private void write(FriendlyByteBuf buf) {
            buf.writeVarInt(regions.size());
            for (RegionEntry r : regions) {
                buf.writeVarInt(r.id());
                buf.writeUtf(r.name(), 128);
                buf.writeVarInt(r.minX());
                buf.writeVarInt(r.minY());
                buf.writeVarInt(r.minZ());
                buf.writeVarInt(r.maxX());
                buf.writeVarInt(r.maxY());
                buf.writeVarInt(r.maxZ());
                buf.writeFloat(r.targetTps());
                int flags = (r.paused() ? 1 : 0) | (r.activeWarp() ? 2 : 0);
                buf.writeByte(flags);
            }
        }

        @Override
        public Type<? extends CustomPacketPayload> type() {
            return ID;
        }
    }

    public record RegionBeatPayload(
            int regionId,
            int ticksAdvanced,
            boolean steppedWhilePaused
    ) implements CustomPacketPayload {
        public static final Type<RegionBeatPayload> ID = new Type<>(REGION_BEAT_ID);
        public static final StreamCodec<FriendlyByteBuf, RegionBeatPayload> CODEC =
                CustomPacketPayload.codec(RegionBeatPayload::write, RegionBeatPayload::read);

        private static RegionBeatPayload read(FriendlyByteBuf buf) {
            return new RegionBeatPayload(buf.readVarInt(), buf.readVarInt(), buf.readBoolean());
        }

        private void write(FriendlyByteBuf buf) {
            buf.writeVarInt(regionId);
            buf.writeVarInt(ticksAdvanced);
            buf.writeBoolean(steppedWhilePaused);
        }

        @Override
        public Type<? extends CustomPacketPayload> type() {
            return ID;
        }
    }

    @Override
    public void onInitializeClient() {
        G4mespeedClientHook.init();

        PayloadTypeRegistry.serverboundPlay().register(ClientHelloPayload.ID, ClientHelloPayload.CODEC);
        PayloadTypeRegistry.clientboundPlay().register(RegionSyncPayload.ID, RegionSyncPayload.CODEC);
        PayloadTypeRegistry.clientboundPlay().register(RegionBeatPayload.ID, RegionBeatPayload.CODEC);

        ClientPlayNetworking.registerGlobalReceiver(RegionSyncPayload.ID, (payload, ctx) ->
                ctx.client().execute(() -> ClientRegionManager.applyRegionSync(payload.regions()))
        );
        ClientPlayNetworking.registerGlobalReceiver(RegionBeatPayload.ID, (payload, ctx) ->
                ctx.client().execute(() -> ClientRegionManager.onRegionBeat(
                        payload.regionId(), payload.ticksAdvanced(), payload.steppedWhilePaused()))
        );

        ClientPlayConnectionEvents.JOIN.register((handler, sender, client) -> {
            ClientRegionManager.clear();
            if (ClientPlayNetworking.canSend(ClientHelloPayload.ID)) {
                ClientPlayNetworking.send(new ClientHelloPayload(PROTOCOL_VERSION));
            }
        });
        ClientPlayConnectionEvents.DISCONNECT.register((handler, client) -> ClientRegionManager.clear());

        LOGGER.info("[nucleation-client] Initialized per-region local tick clocks (G4mespeed hook: {}).",
                G4mespeedClientHook.isG4mespeedLoaded() ? "active" : "standalone");
    }
}
