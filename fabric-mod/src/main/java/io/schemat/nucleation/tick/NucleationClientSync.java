package io.schemat.nucleation.tick;

import net.fabricmc.fabric.api.networking.v1.PayloadTypeRegistry;
import net.fabricmc.fabric.api.networking.v1.ServerPlayNetworking;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.common.custom.CustomPacketPayload;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.levelgen.structure.BoundingBox;

import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Optional companion protocol for {@code nucleation-client}.
 *
 * <p>When a player connects with the lightweight {@code nucleation-client} mod
 * installed, the server leaves their global client tickrate at untouched 20 TPS
 * (so vanilla items, entities, and other regions outside a slow region never
 * slow down or pop) and instead syncs per-region bounding boxes, target TPS,
 * pause state, and simulation beat pulses so each region renders on its own
 * independent local {@code DeltaTracker} clock (hooking cleanly into G4mespeed
 * if installed).
 */
public final class NucleationClientSync {
    public static final int PROTOCOL_VERSION = 1;

    public static final Identifier CLIENT_HELLO_ID = Identifier.parse("nucleation:client_hello");
    public static final Identifier REGION_SYNC_ID = Identifier.parse("nucleation:region_sync");
    public static final Identifier REGION_BEAT_ID = Identifier.parse("nucleation:region_beat");

    private static final Set<UUID> CONNECTED_CLIENTS = ConcurrentHashMap.newKeySet();
    private static final Map<UUID, Long> LAST_SENT_VERSION = new ConcurrentHashMap<>();
    private static final Map<UUID, ResourceKey<Level>> LAST_SENT_DIM = new ConcurrentHashMap<>();
    private static final AtomicLong STATE_VERSION = new AtomicLong(1L);

    private static volatile boolean initialized = false;

    private NucleationClientSync() {}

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

    public static void init() {
        if (initialized) {
            return;
        }
        initialized = true;
        try {
            PayloadTypeRegistry.serverboundPlay().register(ClientHelloPayload.ID, ClientHelloPayload.CODEC);
            PayloadTypeRegistry.clientboundPlay().register(RegionSyncPayload.ID, RegionSyncPayload.CODEC);
            PayloadTypeRegistry.clientboundPlay().register(RegionBeatPayload.ID, RegionBeatPayload.CODEC);
            ServerPlayNetworking.registerGlobalReceiver(ClientHelloPayload.ID, (payload, ctx) -> {
                ServerPlayer player = ctx.player();
                if (player == null) {
                    return;
                }
                ctx.server().execute(() -> {
                    UUID uuid = player.getUUID();
                    CONNECTED_CLIENTS.add(uuid);
                    G4mespeedBridge.onNucleationClientConnected(player);
                    sendSnapshot(player);
                    NucleationTickMod.LOGGER.info(
                            "[nucleation-tick] Player {} connected with nucleation-client v{} — enabled per-region local tick clocks.",
                            player.getName().getString(), payload.protocolVersion());
                });
            });
        } catch (RuntimeException e) {
            NucleationTickMod.LOGGER.warn(
                    "[nucleation-tick] Could not register nucleation-client sync channel: {}",
                    e.getMessage());
        }
    }

    public static boolean hasClient(UUID uuid) {
        return uuid != null && CONNECTED_CLIENTS.contains(uuid);
    }

    public static void markDirty() {
        STATE_VERSION.incrementAndGet();
    }

    public static void onPlayerDisconnect(UUID uuid) {
        if (uuid != null) {
            CONNECTED_CLIENTS.remove(uuid);
            LAST_SENT_VERSION.remove(uuid);
            LAST_SENT_DIM.remove(uuid);
        }
    }

    public static void onServerTick(MinecraftServer server) {
        if (CONNECTED_CLIENTS.isEmpty()) {
            return;
        }
        long ver = STATE_VERSION.get();
        for (ServerPlayer player : server.getPlayerList().getPlayers()) {
            UUID uuid = player.getUUID();
            if (!CONNECTED_CLIENTS.contains(uuid)) {
                continue;
            }
            ResourceKey<Level> dim = player.level().dimension();
            Long prevVer = LAST_SENT_VERSION.get(uuid);
            ResourceKey<Level> prevDim = LAST_SENT_DIM.get(uuid);
            if (prevVer == null || prevVer != ver || !dim.equals(prevDim)) {
                sendSnapshot(player);
            }
        }
    }

    public static void sendSnapshot(ServerPlayer player) {
        if (player == null || !CONNECTED_CLIENTS.contains(player.getUUID())) {
            return;
        }
        ResourceKey<Level> dim = player.level().dimension();
        List<RegionEntry> entries = new ArrayList<>();
        for (RegionEngine r : NucleationRegionManager.all()) {
            if (!r.getDimension().equals(dim)) {
                continue;
            }
            BoundingBox b = r.getBox();
            entries.add(new RegionEntry(
                    r.getRegionId(),
                    r.getName(),
                    b.minX(), b.minY(), b.minZ(),
                    b.maxX(), b.maxY(), b.maxZ(),
                    (float) (r.getRate() * 20.0),
                    r.isPaused(),
                    r.isWarpActive()
            ));
        }
        LAST_SENT_VERSION.put(player.getUUID(), STATE_VERSION.get());
        LAST_SENT_DIM.put(player.getUUID(), dim);
        ServerPlayNetworking.send(player, new RegionSyncPayload(entries));
    }

    public static void sendRegionBeat(
            ServerLevel level,
            RegionEngine region,
            int ticksAdvanced,
            boolean steppedWhilePaused
    ) {
        if (level == null || region == null || ticksAdvanced <= 0 || CONNECTED_CLIENTS.isEmpty()) {
            return;
        }
        RegionBeatPayload payload = new RegionBeatPayload(
                region.getRegionId(),
                Math.max(1, ticksAdvanced),
                steppedWhilePaused
        );
        for (ServerPlayer player : level.players()) {
            if (CONNECTED_CLIENTS.contains(player.getUUID())) {
                ServerPlayNetworking.send(player, payload);
            }
        }
    }
}
