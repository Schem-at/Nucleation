package io.schemat.nucleation.tick;

import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import net.fabricmc.fabric.api.networking.v1.PayloadTypeRegistry;
import net.fabricmc.fabric.api.networking.v1.ServerPlayNetworking;
import net.fabricmc.loader.api.FabricLoader;
import net.minecraft.ChatFormatting;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.chat.Component;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.common.ClientboundCustomPayloadPacket;
import net.minecraft.network.protocol.common.custom.CustomPacketPayload;
import net.minecraft.network.protocol.game.ClientboundTickingStatePacket;
import net.minecraft.network.protocol.game.ClientboundTickingStepPacket;
import net.minecraft.resources.Identifier;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;

import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.text.DecimalFormat;
import java.text.DecimalFormatSymbols;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;

/**
 * Optional G4mespeed integration bridge (zero hard dependency on G4mespeed).
 *
 * <p>Works seamlessly in both deployments:
 * <ul>
 *   <li><b>G4mespeed installed on server + client:</b> Plugs into G4mespeed's
 *       {@code minecraft:mod/g4mespeed} packet stream ahead of G4mespeed's own
 *       handler so G4mespeed TPS hotkeys, {@code /tps}, and {@code /tick}
 *       control the Nucleation region a player is standing in (or looking at),
 *       while leaving G4mespeed's global server TPS completely untouched outside
 *       Nucleation regions. Also syncs per-region TPS to the player's G4mespeed
 *       TPS HUD without flicker.</li>
 *   <li><b>G4mespeed installed on client only (not on server):</b> Registers
 *       the compatible {@code minecraft:mod/g4mespeed} payload codec via Fabric
 *       API and completes the {@code GSConnectionPacket} handshake so G4mespeed
 *       clients automatically route TPS hotkeys and display per-region TPS in
 *       their HUD without requiring G4mespeed on the server.</li>
 * </ul>
 */
public final class G4mespeedBridge {
    public static final Identifier CHANNEL_ID = Identifier.parse("minecraft:mod/g4mespeed");
    public static final boolean G4MESPEED_SERVER_LOADED =
            FabricLoader.getInstance().isModLoaded("g4mespeed");

    // Exact wire constants from G4mespeed 1.6.1 (com.g4mesoft.core.GSCoreExtension).
    private static final int CORE_UID = 1129271877; // 0x434F5245 ("CORE")
    private static final long CORE_UID_HIGH = ((long) CORE_UID) << 32;
    private static final long PACKET_TPS_HOTKEY = CORE_UID_HIGH | 1L;
    private static final long PACKET_SERVER_SYNC = CORE_UID_HIGH | 3L;
    private static final long PACKET_CONNECTION = CORE_UID_HIGH | 10L;
    private static final long PACKET_SERVER_TPS = CORE_UID_HIGH | 11L;

    // Hotkey indices from com.g4mesoft.module.tps.GSETpsHotkeyType.
    private static final int HOTKEY_RESET = 0;
    private static final int HOTKEY_INCREMENT = 1;
    private static final int HOTKEY_DECREMENT = 2;
    private static final int HOTKEY_DOUBLE = 3;
    private static final int HOTKEY_HALVE = 4;

    private static final double TONE_MULTIPLIER = Math.pow(2.0, 1.0 / 12.0);
    private static final double MIN_REGION_TPS = 0.2;       // 0.01x
    private static final double MAX_REGION_TPS = 2_000_000; // 100,000x

    private static final DecimalFormat TPS_FMT =
            new DecimalFormat("0.##", DecimalFormatSymbols.getInstance(Locale.ROOT));

    private static final Set<UUID> G4MESPEED_CLIENTS = ConcurrentHashMap.newKeySet();
    private static final Map<UUID, Float> LAST_SENT_REGION_TPS = new ConcurrentHashMap<>();
    private static final Map<UUID, Long> LAST_SENT_CLIENT_TICK_STATE = new ConcurrentHashMap<>();
    private static final ThreadLocal<Boolean> SENDING_REGION_PACKET =
            ThreadLocal.withInitial(() -> Boolean.FALSE);

    private static volatile boolean initialized = false;
    private static volatile Method gsGetBufferMethod = null;
    private static volatile Method gsCreatePayloadMethod = null;
    private static long tickCounter = 0;

    private G4mespeedBridge() {}

    /**
     * Wire-compatible wrapper for {@code minecraft:mod/g4mespeed} used only when
     * G4mespeed itself is NOT installed on the server.
     */
    public record G4mespeedPayload(byte[] bytes) implements CustomPacketPayload {
        public static final CustomPacketPayload.Type<G4mespeedPayload> ID =
                new CustomPacketPayload.Type<>(CHANNEL_ID);
        public static final StreamCodec<FriendlyByteBuf, G4mespeedPayload> CODEC =
                CustomPacketPayload.codec(G4mespeedPayload::write, G4mespeedPayload::read);

        private static G4mespeedPayload read(FriendlyByteBuf buf) {
            byte[] data = new byte[buf.readableBytes()];
            buf.readBytes(data);
            return new G4mespeedPayload(data);
        }

        private void write(FriendlyByteBuf buf) {
            buf.writeBytes(bytes);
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
        if (G4MESPEED_SERVER_LOADED) {
            initReflectionHandles();
            NucleationTickMod.LOGGER.info(
                    "[nucleation-tick] Detected G4mespeed on server — enabled native per-region hotkey, /tps, and HUD bridge.");
        } else {
            try {
                PayloadTypeRegistry.serverboundPlay().register(G4mespeedPayload.ID, G4mespeedPayload.CODEC);
                PayloadTypeRegistry.clientboundPlay().register(G4mespeedPayload.ID, G4mespeedPayload.CODEC);
                ServerPlayNetworking.registerGlobalReceiver(G4mespeedPayload.ID, (payload, ctx) -> {
                    ServerPlayer player = ctx.player();
                    if (player != null && payload != null && payload.bytes() != null) {
                        ByteBuf buf = Unpooled.wrappedBuffer(payload.bytes());
                        try {
                            handleIncomingBuffer(player, buf, false);
                        } finally {
                            buf.release();
                        }
                    }
                });
                NucleationTickMod.LOGGER.info(
                        "[nucleation-tick] Registered standalone G4mespeed client bridge (mod/g4mespeed) for per-region hotkeys & TPS HUD.");
            } catch (RuntimeException e) {
                NucleationTickMod.LOGGER.warn(
                        "[nucleation-tick] Could not register standalone G4mespeed payload channel: {}",
                        e.getMessage());
            }
        }
    }

    private static void initReflectionHandles() {
        try {
            Class<?> payloadCls = Class.forName("com.g4mesoft.packet.GSCustomPayload");
            gsGetBufferMethod = payloadCls.getMethod("getBuffer");
            gsCreatePayloadMethod = payloadCls.getMethod("create", ByteBuf.class);
        } catch (ReflectiveOperationException e) {
            NucleationTickMod.LOGGER.warn(
                    "[nucleation-tick] G4mespeed detected, but GSCustomPayload reflection failed ({}). "
                            + "Per-region /tick and /tps commands remain active.",
                    e.getMessage());
        }
    }

    public static void onPlayerJoin(ServerPlayer player) {
        if (player == null || G4MESPEED_SERVER_LOADED) {
            return;
        }
        // Advertise G4mespeed Core 1.6.1 so any G4mespeed client activates
        // server-mode hotkeys and listens for per-region GSServerTpsPacket.
        ByteBuf buf = Unpooled.buffer(32);
        buf.writeLong(PACKET_CONNECTION);
        buf.writeInt(1); // 1 extension
        writeVarInt(buf, 4);
        buf.writeBytes("Core".getBytes(StandardCharsets.UTF_8));
        buf.writeInt(CORE_UID);
        buf.writeShort(1); // major
        buf.writeShort(6); // minor
        buf.writeShort(1); // patch
        sendRawPayload(player, buf);
    }

    public static void onPlayerDisconnect(UUID uuid) {
        if (uuid != null) {
            G4MESPEED_CLIENTS.remove(uuid);
            LAST_SENT_REGION_TPS.remove(uuid);
            LAST_SENT_CLIENT_TICK_STATE.remove(uuid);
        }
    }

    /**
     * Called when {@code nucleation-client} finishes its handshake: immediately
     * restores the player's global client {@code DeltaTracker} to untouched
     * 20 TPS so vanilla space outside regions never slows down or pops, while
     * {@code nucleation-client} drives per-region local clocks independently.
     */
    public static void onNucleationClientConnected(ServerPlayer player) {
        if (player == null) {
            return;
        }
        if (LAST_SENT_CLIENT_TICK_STATE.remove(player.getUUID()) != null) {
            sendClientTickStatePacket(player, 20.0f, false);
        }
    }

    public static boolean isSendingRegionPacket() {
        return Boolean.TRUE.equals(SENDING_REGION_PACKET.get());
    }

    /**
     * Called from {@code G4mespeedPacketMixin} when G4mespeed is loaded on the
     * server. Returns {@code true} if Nucleation consumed the packet (so
     * G4mespeed should not change global server TPS).
     */
    public static boolean interceptServerboundPayload(ServerPlayer player, CustomPacketPayload payload) {
        if (player == null || payload == null || !CHANNEL_ID.equals(payload.type().id())) {
            return false;
        }
        if (payload instanceof G4mespeedPayload gp) {
            ByteBuf buf = Unpooled.wrappedBuffer(gp.bytes());
            try {
                return handleIncomingBuffer(player, buf, false);
            } finally {
                buf.release();
            }
        }
        Method getBuf = gsGetBufferMethod;
        if (getBuf == null) {
            return false;
        }
        ByteBuf copy = null;
        try {
            Object res = getBuf.invoke(payload);
            if (res instanceof ByteBuf bb) {
                copy = bb;
                return handleIncomingBuffer(player, bb, true);
            }
        } catch (ReflectiveOperationException ignored) {
            return false;
        } finally {
            if (copy != null && copy.refCnt() > 0) {
                copy.release();
            }
        }
        return false;
    }

    /**
     * Suppresses unsolicited global {@code ClientboundTickingStatePacket}s while
     * a player is inside or viewing a slow-mo / normal / paused Nucleation region
     * so their client tick timer stays locked to the region's TPS.
     */
    public static boolean shouldSuppressGlobalTickStatePacket(ServerPlayer player) {
        if (isSendingRegionPacket() || player == null || NucleationClientSync.hasClient(player.getUUID())) {
            return false;
        }
        RegionEngine region = NucleationRegionManager.findForPlayer(player);
        return region != null && !region.isWarpActive() && (region.isPaused() || region.getRate() <= 2.0);
    }

    /**
     * Suppresses G4mespeed's global {@code GSServerTpsPacket} (20.0 TPS) and
     * global 20-TPS {@code GSServerSyncPacket} when a player is currently inside
     * a Nucleation region so their G4mespeed TPS HUD and {@code GSServerTickTimer}
     * stay smoothly phase-locked to the region's own tick cadence.
     */
    public static boolean shouldSuppressGlobalTpsPacket(ServerPlayer player, CustomPacketPayload payload) {
        if (!G4MESPEED_SERVER_LOADED || isSendingRegionPacket() || player == null || payload == null) {
            return false;
        }
        if (!CHANNEL_ID.equals(payload.type().id())) {
            return false;
        }
        if (!G4MESPEED_CLIENTS.contains(player.getUUID())) {
            return false;
        }
        RegionEngine region = NucleationRegionManager.findForPlayer(player);
        if (region == null) {
            return false;
        }
        Method getBuf = gsGetBufferMethod;
        if (getBuf == null) {
            return false;
        }
        ByteBuf copy = null;
        try {
            Object res = getBuf.invoke(payload);
            if (res instanceof ByteBuf bb) {
                copy = bb;
                if (bb.readableBytes() < 8) {
                    return false;
                }
                long id = bb.getLong(bb.readerIndex());
                if (id == PACKET_SERVER_TPS) {
                    return true;
                }
                // Suppress global 20-TPS server sync pulses ONLY for legacy clients
                // without nucleation-client (which lock their global DeltaTracker to
                // the region). Clients with nucleation-client keep global 20 TPS sync!
                if (NucleationClientSync.hasClient(player.getUUID())) {
                    return false;
                }
                return id == PACKET_SERVER_SYNC && (region.isPaused() || region.getRate() <= 2.0);
            }
        } catch (ReflectiveOperationException ignored) {
            return false;
        } finally {
            if (copy != null && copy.refCnt() > 0) {
                copy.release();
            }
        }
        return false;
    }

    private static boolean handleIncomingBuffer(ServerPlayer player, ByteBuf buf, boolean g4mespeedOnServer) {
        if (buf.readableBytes() < 8) {
            return false;
        }
        long packetId = buf.readLong();
        if (packetId == PACKET_CONNECTION) {
            G4MESPEED_CLIENTS.add(player.getUUID());
            RegionEngine region = NucleationRegionManager.findForPlayer(player);
            if (region != null) {
                sendRegionTpsPacket(player, computeDisplayTps(region));
            }
            // If G4mespeed is on the server, let it finish its own handshake.
            return !g4mespeedOnServer;
        }
        if (packetId == PACKET_TPS_HOTKEY && buf.readableBytes() >= 2) {
            int hotkeyType = buf.readByte();
            boolean sneaking = buf.readBoolean();
            G4MESPEED_CLIENTS.add(player.getUUID());
            return handleTpsHotkey(player, hotkeyType, sneaking, g4mespeedOnServer);
        }
        return false;
    }

    private static boolean handleTpsHotkey(
            ServerPlayer player,
            int hotkeyType,
            boolean sneaking,
            boolean g4mespeedOnServer
    ) {
        RegionEngine region = NucleationRegionManager.findForPlayer(player);
        if (region == null) {
            if (!g4mespeedOnServer) {
                NucleationHudManager.deferActionBar(player.getUUID(), 45);
                player.sendOverlayMessage(Component.literal(
                        "⚡ Step inside a Nucleation region to use G4mespeed hotkeys per-region")
                        .withStyle(ChatFormatting.YELLOW));
                return true;
            }
            return false;
        }

        double currentTps = region.getRate() * 20.0;
        double newTps = currentTps;
        boolean unpause = false;
        switch (hotkeyType) {
            case HOTKEY_RESET -> {
                newTps = 20.0;
                unpause = true;
            }
            case HOTKEY_INCREMENT -> {
                if (sneaking) {
                    newTps = Math.max(MIN_REGION_TPS, currentTps) * TONE_MULTIPLIER;
                } else {
                    newTps = currentTps + (currentTps >= 200.0 ? 20.0 : 1.0);
                }
            }
            case HOTKEY_DECREMENT -> {
                if (sneaking) {
                    newTps = currentTps / TONE_MULTIPLIER;
                } else {
                    newTps = currentTps - (currentTps > 200.0 ? 20.0 : 1.0);
                }
            }
            case HOTKEY_DOUBLE -> newTps = Math.max(MIN_REGION_TPS, currentTps) * 2.0;
            case HOTKEY_HALVE -> newTps = currentTps * 0.5;
            default -> {
                return false;
            }
        }
        newTps = Math.max(MIN_REGION_TPS, Math.min(MAX_REGION_TPS, newTps));
        // Snap near clean integers/20 when very close to avoid float noise.
        if (Math.abs(newTps - Math.rint(newTps)) < 1e-4) {
            newTps = Math.rint(newTps);
        }
        applyRegionTps(player, region, newTps, unpause, true);
        return true;
    }

    public static void applyRegionTps(
            ServerPlayer player,
            RegionEngine region,
            double newTps,
            boolean unpause,
            boolean overlayOnly
    ) {
        double clampedTps = Math.max(MIN_REGION_TPS, Math.min(MAX_REGION_TPS, newTps));
        double newRate = clampedTps / 20.0;
        if (unpause && region.isPaused()) {
            region.setPaused(false);
        }
        region.setRate(newRate);
        if (player.level() instanceof ServerLevel sl) {
            NucleationRegionManager.saveRegions(sl.getServer());
        }
        float display = region.isPaused() ? 0.0f : (float) clampedTps;
        if (G4MESPEED_CLIENTS.contains(player.getUUID())) {
            sendRegionTpsPacket(player, display);
        }
        syncClientTickState(player, region);
        String tpsStr = TPS_FMT.format(clampedTps);
        String rateStr = TPS_FMT.format(newRate);
        Component msg = NucleationUi.regionPrefix(region.getName())
                .append(Component.literal(tpsStr + " TPS").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD))
                .append(Component.literal(" (" + rateStr + "×)").withStyle(ChatFormatting.GRAY))
                .append(region.isPaused()
                        ? Component.literal(" · Paused").withStyle(ChatFormatting.YELLOW)
                        : Component.empty());
        if (overlayOnly) {
            NucleationHudManager.deferActionBar(player.getUUID(), 45);
            player.sendOverlayMessage(msg);
        } else {
            player.sendSystemMessage(msg);
        }
    }

    /**
     * Per-server-tick hook keeping every player's client tick timer (for smooth
     * slow-mo piston interpolation & pause/step) and every G4mespeed client's
     * TPS HUD synced with the Nucleation region they are standing in.
     */
    public static void onServerTick(MinecraftServer server) {
        tickCounter++;
        boolean periodic = (tickCounter % 10L) == 0L;
        for (ServerPlayer player : server.getPlayerList().getPlayers()) {
            UUID uuid = player.getUUID();
            RegionEngine region = NucleationRegionManager.findForPlayer(player);
            if (region != null) {
                syncClientTickState(player, region);
                if (G4MESPEED_CLIENTS.contains(uuid)) {
                    float tps = computeDisplayTps(region);
                    Float prev = LAST_SENT_REGION_TPS.get(uuid);
                    if (periodic || prev == null || Math.abs(prev - tps) > 0.05f) {
                        sendRegionTpsPacket(player, tps);
                    }
                }
            } else {
                if (LAST_SENT_CLIENT_TICK_STATE.remove(uuid) != null) {
                    sendClientTickStatePacket(player, 20.0f, false);
                }
                if (LAST_SENT_REGION_TPS.remove(uuid) != null && G4MESPEED_CLIENTS.contains(uuid)) {
                    sendRawTpsPacket(player, 20.0f);
                }
            }
        }
    }

    /**
     * Called by {@link RegionEngine} right when a slow-mo / normal-speed region
     * advances simulation ticks so G4mespeed clients inside the region receive
     * a phase-locked {@code GSServerSyncPacket(1)} pulse on the exact sim beat.
     */
    public static void onRegionSimTickAdvanced(ServerLevel level, RegionEngine region, int ticksAdvanced) {
        if (level == null || region == null || ticksAdvanced <= 0) {
            return;
        }
        if (region.isWarpActive() || region.getRate() > 2.0) {
            return;
        }
        NucleationClientSync.sendRegionBeat(level, region, ticksAdvanced, false);
        if (G4MESPEED_CLIENTS.isEmpty()) {
            return;
        }
        int interval = Math.max(1, Math.min(255, ticksAdvanced));
        for (ServerPlayer player : level.players()) {
            UUID uuid = player.getUUID();
            if (!NucleationClientSync.hasClient(uuid)
                    && G4MESPEED_CLIENTS.contains(uuid)
                    && NucleationRegionManager.findForPlayer(player) == region) {
                sendRawSyncPacket(player, interval);
            }
        }
    }

    private static void syncClientTickState(ServerPlayer player, RegionEngine region) {
        // Players with nucleation-client keep their global client DeltaTracker at
        // untouched 20 TPS and run independent local clocks per region instead!
        if (NucleationClientSync.hasClient(player.getUUID())) {
            if (LAST_SENT_CLIENT_TICK_STATE.remove(player.getUUID()) != null) {
                sendClientTickStatePacket(player, 20.0f, false);
            }
            return;
        }
        boolean paused = region.isPaused();
        double rate = region.getRate();
        // Drive the client's DeltaTracker at the exact region TPS when in slow-mo,
        // normal speed (<= 2x / 40 TPS), or paused so PistonMovingBlockEntity slides
        // glide smoothly at 60-240 FPS. Above 2x (warp), keep client timer at 20 TPS
        // while GSServerTpsPacket displays the full high-speed TPS on the HUD.
        float targetClientTps = (!region.isWarpActive() && (paused || rate <= 2.0))
                ? (float) Math.max(0.2, Math.min(40.0, rate * 20.0))
                : 20.0f;
        boolean frozen = !region.isWarpActive() && paused;
        long encoded = ((long) Float.floatToRawIntBits(targetClientTps) << 1) | (frozen ? 1L : 0L);
        Long prev = LAST_SENT_CLIENT_TICK_STATE.get(player.getUUID());
        if (prev == null || prev != encoded) {
            LAST_SENT_CLIENT_TICK_STATE.put(player.getUUID(), encoded);
            sendClientTickStatePacket(player, targetClientTps, frozen);
        }
    }

    private static void sendClientTickStatePacket(ServerPlayer player, float tickRate, boolean frozen) {
        SENDING_REGION_PACKET.set(Boolean.TRUE);
        try {
            player.connection.send(new ClientboundTickingStatePacket(tickRate, frozen));
        } finally {
            SENDING_REGION_PACKET.set(Boolean.FALSE);
        }
    }

    private static void sendRawSyncPacket(ServerPlayer player, int tickInterval) {
        ByteBuf buf = Unpooled.buffer(9);
        buf.writeLong(PACKET_SERVER_SYNC);
        buf.writeByte(tickInterval & 0xFF);
        sendRawPayload(player, buf);
    }

    private static float computeDisplayTps(RegionEngine region) {
        if (region.isPaused()) {
            return 0.0f;
        }
        double target = region.getRate() * 20.0;
        double measured = region.getActualTps();
        // When active and throttled below target, report real measured TPS; when
        // quiescent/idle or freshly updated, report target TPS so hotkeys feel instant.
        if (measured > 0.05 && measured < target * 0.92) {
            return (float) measured;
        }
        return (float) target;
    }

    private static void sendRegionTpsPacket(ServerPlayer player, float tps) {
        LAST_SENT_REGION_TPS.put(player.getUUID(), tps);
        sendRawTpsPacket(player, tps);
    }

    private static void sendRawTpsPacket(ServerPlayer player, float tps) {
        ByteBuf buf = Unpooled.buffer(12);
        buf.writeLong(PACKET_SERVER_TPS);
        buf.writeFloat(tps);
        sendRawPayload(player, buf);
    }

    private static void sendRawPayload(ServerPlayer player, ByteBuf buf) {
        SENDING_REGION_PACKET.set(Boolean.TRUE);
        try {
            if (G4MESPEED_SERVER_LOADED) {
                Method create = gsCreatePayloadMethod;
                if (create == null) {
                    buf.release();
                    return;
                }
                Object gsPayload = create.invoke(null, buf);
                if (gsPayload instanceof CustomPacketPayload cpp) {
                    player.connection.send(new ClientboundCustomPayloadPacket(cpp));
                } else {
                    buf.release();
                }
            } else {
                byte[] bytes = new byte[buf.readableBytes()];
                buf.readBytes(bytes);
                buf.release();
                player.connection.send(new ClientboundCustomPayloadPacket(new G4mespeedPayload(bytes)));
            }
        } catch (Exception e) {
            if (buf.refCnt() > 0) {
                buf.release();
            }
        } finally {
            SENDING_REGION_PACKET.set(Boolean.FALSE);
        }
    }

    private static void writeVarInt(ByteBuf buf, int value) {
        int v = value;
        while ((v & ~0x7F) != 0) {
            buf.writeByte((v & 0x7F) | 0x80);
            v >>>= 7;
        }
        buf.writeByte(v);
    }

    // -------------------------------------------------------------------------
    // Region-aware /tps and /tick command integration
    // -------------------------------------------------------------------------

    /**
     * Handles {@code /tps} or {@code /tps <value>} when invoked by a player
     * inside a Nucleation region. Returns {@code true} if handled for a region.
     */
    public static boolean tryHandleTpsCommand(CommandSourceStack source, String rawCommand) {
        if (!(source.getEntity() instanceof ServerPlayer player)) {
            return false;
        }
        String trimmed = rawCommand.startsWith("/") ? rawCommand.substring(1).trim() : rawCommand.trim();
        if (trimmed.isEmpty()) {
            return false;
        }
        String[] parts = trimmed.split("\\s+");
        if (!"tps".equalsIgnoreCase(parts[0])) {
            return false;
        }
        RegionEngine region = NucleationRegionManager.findForPlayer(player);
        if (region == null) {
            return false;
        }
        if (parts.length == 1) {
            double target = region.getRate() * 20.0;
            double actual = region.getActualTps();
            String state = region.isPaused() ? "Paused" : "Live";
            source.sendSuccess(() -> Component.literal("⚡ Region ")
                    .withStyle(ChatFormatting.GOLD)
                    .append(Component.literal(region.getName()).withStyle(ChatFormatting.AQUA))
                    .append(Component.literal(": " + TPS_FMT.format(target) + " TPS ("
                            + TPS_FMT.format(region.getRate()) + "×, actual "
                            + TPS_FMT.format(actual > 0 ? actual : target) + " TPS, " + state + ")")
                            .withStyle(ChatFormatting.WHITE)), false);
            return true;
        }
        if (parts.length == 2) {
            if ("reset".equalsIgnoreCase(parts[1])) {
                applyRegionTps(player, region, 20.0, true, false);
                return true;
            }
            try {
                double val = Double.parseDouble(parts[1]);
                if (Double.isFinite(val) && val > 0.0) {
                    applyRegionTps(player, region, val, false, false);
                    return true;
                }
            } catch (NumberFormatException ignored) {
                return false;
            }
        }
        return false;
    }

    public static RegionEngine regionForCommand(CommandSourceStack source) {
        if (source != null && source.getEntity() instanceof ServerPlayer player) {
            return NucleationRegionManager.findForPlayer(player);
        }
        return null;
    }

    public static int handleTickRate(CommandSourceStack source, RegionEngine region, float rateTps) {
        ServerPlayer player = (ServerPlayer) source.getEntity();
        applyRegionTps(player, region, rateTps, false, false);
        return 1;
    }

    public static int handleTickFreeze(CommandSourceStack source, RegionEngine region, boolean frozen) {
        region.setPaused(frozen);
        ServerPlayer player = (ServerPlayer) source.getEntity();
        if (player.level() instanceof ServerLevel sl) {
            NucleationRegionManager.saveRegions(sl.getServer());
        }
        if (G4MESPEED_CLIENTS.contains(player.getUUID())) {
            sendRegionTpsPacket(player, computeDisplayTps(region));
        }
        syncClientTickState(player, region);
        source.sendSuccess(() -> Component.literal("⚡ Region ")
                .withStyle(ChatFormatting.GOLD)
                .append(Component.literal(region.getName()).withStyle(ChatFormatting.AQUA))
                .append(Component.literal(frozen ? " paused (/tick step to advance, /tick unfreeze to resume)."
                        : " resumed at " + TPS_FMT.format(region.getRate() * 20.0) + " TPS.")
                        .withStyle(ChatFormatting.WHITE)), false);
        return 1;
    }

    public static int handleTickStep(CommandSourceStack source, RegionEngine region, int ticks) {
        ServerPlayer player = (ServerPlayer) source.getEntity();
        ServerLevel level = player.level();
        int n = Math.max(1, ticks);
        if (!region.isPaused()) {
            region.setPaused(true);
            syncClientTickState(player, region);
        }
        RegionEngine.StepStats stats = region.stepWhilePaused(level, n);
        int stepped = (int) Math.max(1L, Math.min(Integer.MAX_VALUE, stats.ticksRun()));
        NucleationClientSync.sendRegionBeat(level, region, stepped, true);
        for (ServerPlayer sp : level.players()) {
            if (!NucleationClientSync.hasClient(sp.getUUID())
                    && NucleationRegionManager.findForPlayer(sp) == region) {
                sp.connection.send(new ClientboundTickingStepPacket(stepped));
            }
        }
        source.sendSuccess(() -> Component.literal("⚡ Stepped ")
                .withStyle(ChatFormatting.GOLD)
                .append(Component.literal(region.getName()).withStyle(ChatFormatting.AQUA))
                .append(Component.literal(" by " + stats.ticksRun() + " tick(s) (tick " + stats.totalTicks() + ").")
                        .withStyle(ChatFormatting.WHITE)), false);
        return 1;
    }

    public static int handleTickSprint(CommandSourceStack source, RegionEngine region, int ticks) {
        ServerPlayer player = (ServerPlayer) source.getEntity();
        int n = Math.max(1, ticks);
        region.startAsyncWarp(n, false, player.getUUID(), msg -> {
            ServerPlayer sp = player.level().getServer().getPlayerList().getPlayer(player.getUUID());
            if (sp != null) {
                sp.sendSystemMessage(Component.literal(msg).withStyle(ChatFormatting.GREEN));
            }
        });
        source.sendSuccess(() -> Component.literal("⚡ Warping ")
                .withStyle(ChatFormatting.GOLD)
                .append(Component.literal(region.getName()).withStyle(ChatFormatting.AQUA))
                .append(Component.literal(" for " + n + " ticks (/tick sprint stop to cancel).")
                        .withStyle(ChatFormatting.WHITE)), false);
        return 1;
    }

    public static int handleTickStopSprint(CommandSourceStack source, RegionEngine region) {
        boolean stopped = region.cancelWarp();
        source.sendSuccess(() -> Component.literal("⚡ ")
                .withStyle(ChatFormatting.GOLD)
                .append(Component.literal(stopped
                        ? "Cancelled active warp on '" + region.getName() + "'."
                        : "No active warp running on '" + region.getName() + "'.")
                        .withStyle(ChatFormatting.WHITE)), false);
        return stopped ? 1 : 0;
    }

    public static int handleTickQuery(CommandSourceStack source, RegionEngine region) {
        double target = region.getRate() * 20.0;
        double actual = region.getActualTps();
        String mode = region.isWarpActive() ? "Warping"
                : (region.isPaused() ? "Paused" : "Live");
        source.sendSuccess(() -> Component.literal("⚡ Region ")
                .withStyle(ChatFormatting.GOLD)
                .append(Component.literal(region.getName()).withStyle(ChatFormatting.AQUA))
                .append(Component.literal(" [" + mode + "] target=" + TPS_FMT.format(target)
                        + " TPS (" + TPS_FMT.format(region.getRate()) + "×), actual="
                        + TPS_FMT.format(actual > 0 ? actual : target)
                        + " TPS, tick=" + region.getLastStats().totalTicks())
                        .withStyle(ChatFormatting.WHITE)), false);
        return 1;
    }
}
