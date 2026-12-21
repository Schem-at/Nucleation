package io.schemat.nucleation.tick;

import com.mojang.math.Transformation;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import net.minecraft.ChatFormatting;
import net.minecraft.core.BlockPos;
import net.minecraft.core.component.DataComponents;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.TextColor;
import net.minecraft.network.protocol.game.ClientboundAddEntityPacket;
import net.minecraft.network.protocol.game.ClientboundRemoveEntitiesPacket;
import net.minecraft.network.protocol.game.ClientboundSetEntityDataPacket;
import net.minecraft.network.syncher.SynchedEntityData;
import net.minecraft.resources.Identifier;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.util.Brightness;
import net.minecraft.world.entity.Display;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.item.ItemDisplayContext;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.CustomModelData;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.phys.Vec3;
import org.joml.Quaternionf;
import org.joml.Vector3f;

/**
 * Packet-only unlimited-channel redstone multimeter &amp; 64-tick oscilloscope overlay.
 *
 * <p>Spawns zero persistent entities and touches zero chunk NBT:
 * <ul>
 *   <li>Every probed block gets a 16-color glowing 3D pin ({@code nucleation:region_field},
 *       shader-pack viewers) plus a floating live signal badge ({@link Display.TextDisplay}).</li>
 *   <li>When {@code /nuc scope} is placed, each active probe channel renders as its own
 *       stacked 64-column connected-edge GLSL oscilloscope lane ({@code nucleation:scope_lane})
 *       paired with a live digital multimeter readout ({@code val}, {@code Hz}, {@code pw},
 *       {@code duty%}, edges). Unlimited channels — no 4-channel cap!</li>
 * </ul>
 */
final class ProbeScopeOverlay {
    private static final Identifier PIN_MODEL_ID =
            Identifier.fromNamespaceAndPath("nucleation", "region_field");
    private static final Identifier SCOPE_MODEL_ID =
            Identifier.fromNamespaceAndPath("nucleation", "scope_lane");
    private static final Brightness SHADER_BRIGHTNESS = new Brightness(15, 13);
    private static final Brightness FULL_BRIGHT = new Brightness(15, 15);

    static final int PACKED_HEADER_LEN = 6;
    static final int PACKED_CHANNEL_META = 11;
    static final int PACKED_CHANNEL_STRIDE = PACKED_CHANNEL_META + NucleationPackServer.SCOPE_COLUMNS;

    private static final float LANE_WIDTH = 3.20f;
    private static final float LANE_HEIGHT = 0.44f;
    private static final float LANE_STEP = 0.50f;
    private static final double VIEW_DISTANCE_SQ = 112.0 * 112.0;

    /** 16-color neon channel palette matching {@code nucChannelColor()} in {@code item.fsh} 1:1. */
    static final int[] CHANNEL_RGB = {
            0x26EBFF, // 0 Cyan
            0xFF4DD1, // 1 Magenta
            0x52FF73, // 2 Lime
            0xFFB829, // 3 Amber
            0xFF6157, // 4 Coral
            0x6BADFF, // 5 Sky
            0xC26BFF, // 6 Violet
            0x3DFFC7, // 7 Mint
            0xFFEB52, // 8 Gold
            0xFF7AA8, // 9 Rose
            0x29C7C2, // 10 Teal
            0x8A8FFF, // 11 Indigo
            0xFF9E6B, // 12 Peach
            0xC2FF47, // 13 Chartreuse
            0xDBADFF, // 14 Lavender
            0xF2F7FF, // 15 White
    };

    static int channelColorRgb(int channelId) {
        return CHANNEL_RGB[Math.floorMod(channelId - 1, CHANNEL_RGB.length)];
    }

    static TextColor channelTextColor(int channelId) {
        return TextColor.fromRgb(channelColorRgb(channelId));
    }

    private static final class PinVisual {
        final int channelId;
        final BlockPos worldPos;
        final Display.ItemDisplay pinBox;
        final Display.TextDisplay badge;
        int lastPinColor = -1;
        int lastBadgeCur = Integer.MIN_VALUE;
        String lastBadgeLabel = null;

        PinVisual(int channelId, BlockPos worldPos, Display.ItemDisplay pinBox, Display.TextDisplay badge) {
            this.channelId = channelId;
            this.worldPos = worldPos;
            this.pinBox = pinBox;
            this.badge = badge;
        }
    }

    private static final class LaneVisual {
        final int channelId;
        int slotIndex;
        final Display.ItemDisplay ribbon;
        final Display.TextDisplay readout;
        final int[] lastColors = new int[NucleationPackServer.SCOPE_COLUMNS];
        boolean colorsInitialized = false;
        int lastCur = Integer.MIN_VALUE, lastMin, lastMax, lastEdges, lastPeriod, lastPulse, lastDuty;
        String lastReadoutLabel = null;

        LaneVisual(int channelId, int slotIndex, Display.ItemDisplay ribbon, Display.TextDisplay readout) {
            this.channelId = channelId;
            this.slotIndex = slotIndex;
            this.ribbon = ribbon;
            this.readout = readout;
        }
    }

    private final BoundingBox regionBox;
    private final int originX;
    private final int originY;
    private final int originZ;

    private final Map<Integer, String> labels = new LinkedHashMap<>();
    private final Map<Integer, PinVisual> pins = new LinkedHashMap<>();

    // Floating oscilloscope wall state.
    private boolean scopeVisible = false;
    private Vec3 scopePos = null;
    private float scopeYaw = 0.0f;
    private Display.TextDisplay scopeHeader = null;
    private String lastHeaderKey = null;
    private final Map<Integer, LaneVisual> lanes = new LinkedHashMap<>();
    private int lastLaneCount = -1;

    // Tracked viewers: shader-capable players (see ItemDisplays + TextDisplays) & text-all players.
    private final Set<UUID> shaderViewers = new HashSet<>();
    private final Set<UUID> textViewers = new HashSet<>();
    private final Set<UUID> scratchTextShouldSee = new HashSet<>();
    private final Set<UUID> scratchShaderShouldSee = new HashSet<>();
    private final Set<Integer> scratchActiveIds = new HashSet<>();
    private final List<Integer> scratchRemovedEntityIds = new ArrayList<>();
    private int tickCounter = 0;
    private int viewerProbeTick = 0;
    private boolean cachedHasNearbyPlayers = true;

    /** Lightweight viewer gate: returns false when zero players are within 112 blocks, avoiding JNI polls. */
    public boolean hasPotentialViewers(ServerLevel level) {
        if (!textViewers.isEmpty() || !shaderViewers.isEmpty()) {
            return true;
        }
        viewerProbeTick++;
        if ((viewerProbeTick & 7) != 1) {
            return cachedHasNearbyPlayers;
        }
        List<ServerPlayer> players = level.players();
        if (players.isEmpty()) {
            cachedHasNearbyPlayers = false;
            return false;
        }
        double rcx = regionBox.minX() + regionBox.getXSpan() * 0.5;
        double rcy = regionBox.minY() + regionBox.getYSpan() * 0.5;
        double rcz = regionBox.minZ() + regionBox.getZSpan() * 0.5;
        for (int i = 0, n = players.size(); i < n; i++) {
            ServerPlayer p = players.get(i);
            if (p.distanceToSqr(rcx, rcy, rcz) <= VIEW_DISTANCE_SQ
                    || regionBox.inflatedBy(64).isInside(p.blockPosition())
                    || (scopeVisible && scopePos != null
                            && p.distanceToSqr(scopePos.x, scopePos.y, scopePos.z) <= VIEW_DISTANCE_SQ)) {
                cachedHasNearbyPlayers = true;
                return true;
            }
        }
        cachedHasNearbyPlayers = false;
        return false;
    }

    ProbeScopeOverlay(BoundingBox regionBox) {
        this.regionBox = regionBox;
        this.originX = regionBox.minX();
        this.originY = regionBox.minY();
        this.originZ = regionBox.minZ();
    }

    public void setLabel(int channelId, String label) {
        if (label != null && !label.isBlank()) {
            labels.put(channelId, label);
        }
    }

    public String getLabel(int channelId) {
        return labels.getOrDefault(channelId, "CH" + channelId);
    }

    public void removeLabel(int channelId) {
        labels.remove(channelId);
    }

    public void clearLabels() {
        labels.clear();
    }

    public boolean isScopeVisible() {
        return scopeVisible;
    }

    public Vec3 getScopePos() {
        return scopePos;
    }

    public float getScopeYaw() {
        return scopeYaw;
    }

    public int findChannelAt(BlockPos worldPos) {
        for (PinVisual pin : pins.values()) {
            if (pin.worldPos.equals(worldPos)) {
                return pin.channelId;
            }
        }
        return -1;
    }

    public record SavedProbe(int x, int y, int z, String label) {}

    public List<SavedProbe> exportSavedProbes() {
        List<SavedProbe> out = new ArrayList<>(pins.size());
        for (PinVisual pin : pins.values()) {
            out.add(new SavedProbe(
                    pin.worldPos.getX(),
                    pin.worldPos.getY(),
                    pin.worldPos.getZ(),
                    labels.getOrDefault(pin.channelId, "")
            ));
        }
        return out;
    }

    public void placeScope(ServerLevel level, Vec3 pos, float playerYaw) {
        destroyScopeEntities(level);
        this.scopePos = pos;
        this.scopeYaw = playerYaw;
        this.scopeVisible = true;
        this.lastHeaderKey = null;
        this.lastLaneCount = -1;
    }

    public void hideScope(ServerLevel level) {
        this.scopeVisible = false;
        destroyScopeEntities(level);
    }

    public void destroy(ServerLevel level) {
        destroyScopeEntities(level);
        destroyAllPins(level);
        shaderViewers.clear();
        textViewers.clear();
    }

    /**
     * Synchronize packet-only probe pins, multimeter badges, and oscilloscope lanes
     * from the latest packed native buffer returned by {@link NativeTickBridge#nativeFetchProbes(long)}.
     */
    public void tick(ServerLevel level, int[] packed, String regionName) {
        tickCounter++;
        int count = (packed != null && packed.length >= PACKED_HEADER_LEN) ? packed[0] : 0;
        if (count <= 0) {
            if (!pins.isEmpty()) {
                destroyAllPins(level);
            }
            if (!lanes.isEmpty() || scopeHeader != null) {
                destroyScopeEntities(level);
            }
            shaderViewers.clear();
            textViewers.clear();
            return;
        }

        int triggerChannel = packed[1];
        int triggerCol = packed[2];
        int trigFlags = packed[3];
        boolean armed = (trigFlags & 1) != 0;
        boolean single = (trigFlags & 2) != 0;
        boolean frozen = (trigFlags & 4) != 0;

        // 1. Reconcile active channel IDs and remove any deleted pins/lanes (zero per-tick collections).
        scratchActiveIds.clear();
        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) {
                break;
            }
            scratchActiveIds.add(packed[base]);
        }

        scratchRemovedEntityIds.clear();
        Iterator<Map.Entry<Integer, PinVisual>> pinIt = pins.entrySet().iterator();
        while (pinIt.hasNext()) {
            Map.Entry<Integer, PinVisual> e = pinIt.next();
            if (!scratchActiveIds.contains(e.getKey())) {
                scratchRemovedEntityIds.add(e.getValue().pinBox.getId());
                scratchRemovedEntityIds.add(e.getValue().badge.getId());
                pinIt.remove();
            }
        }
        Iterator<Map.Entry<Integer, LaneVisual>> laneIt = lanes.entrySet().iterator();
        while (laneIt.hasNext()) {
            Map.Entry<Integer, LaneVisual> e = laneIt.next();
            if (!scratchActiveIds.contains(e.getKey())) {
                scratchRemovedEntityIds.add(e.getValue().ribbon.getId());
                scratchRemovedEntityIds.add(e.getValue().readout.getId());
                laneIt.remove();
            }
        }
        if (!scratchRemovedEntityIds.isEmpty()) {
            sendRemoveToAll(level, scratchRemovedEntityIds);
        }

        // If the total lane count changed while the scope is visible, rebuild stacked lane positions cleanly.
        if (scopeVisible && scopePos != null && count != lastLaneCount) {
            destroyScopeEntities(level);
            lastLaneCount = count;
        }

        // 2. Compute nearby viewers (rescan every 4 ticks or when viewer set is empty).
        boolean rescanViewers = (tickCounter & 3) == 1 || textViewers.isEmpty();
        List<ServerPlayer> players = level.players();
        List<ServerPlayer> newlyJoinedText = null;
        List<ServerPlayer> newlyJoinedShader = null;

        if (rescanViewers) {
            scratchTextShouldSee.clear();
            scratchShaderShouldSee.clear();
            double rcx = regionBox.minX() + regionBox.getXSpan() * 0.5;
            double rcy = regionBox.minY() + regionBox.getYSpan() * 0.5;
            double rcz = regionBox.minZ() + regionBox.getZSpan() * 0.5;
            for (int i = 0, n = players.size(); i < n; i++) {
                ServerPlayer p = players.get(i);
                boolean nearRegion = p.distanceToSqr(rcx, rcy, rcz) <= VIEW_DISTANCE_SQ
                        || regionBox.inflatedBy(64).isInside(p.blockPosition());
                boolean nearScope = scopeVisible && scopePos != null
                        && p.distanceToSqr(scopePos.x, scopePos.y, scopePos.z) <= VIEW_DISTANCE_SQ;
                if (nearRegion || nearScope) {
                    UUID id = p.getUUID();
                    scratchTextShouldSee.add(id);
                    if (NucleationPackServer.isReady() && NucleationPackServer.hasPackLoaded(id)) {
                        scratchShaderShouldSee.add(id);
                    }
                }
            }

            // Despawn for players who left range or lost shader pack.
            removeDepartedViewers(level, textViewers, scratchTextShouldSee, false);
            removeDepartedViewers(level, shaderViewers, scratchShaderShouldSee, true);

            for (int i = 0, n = players.size(); i < n; i++) {
                ServerPlayer p = players.get(i);
                UUID id = p.getUUID();
                if (scratchTextShouldSee.contains(id) && textViewers.add(id)) {
                    if (newlyJoinedText == null) {
                        newlyJoinedText = new ArrayList<>();
                    }
                    newlyJoinedText.add(p);
                }
                if (scratchShaderShouldSee.contains(id) && shaderViewers.add(id)) {
                    if (newlyJoinedShader == null) {
                        newlyJoinedShader = new ArrayList<>();
                    }
                    newlyJoinedShader.add(p);
                }
            }
        }

        // 3. Create / update per-channel 3D probe pins + badges & oscilloscope lanes.
        List<Display.ItemDisplay> newlySpawnedShaderEntities = null;
        List<Display.TextDisplay> newlySpawnedTextEntities = null;

        if (scopeVisible && scopePos != null) {
            boolean headerNew = false;
            if (scopeHeader == null) {
                scopeHeader = createScopeHeader(level, count);
                headerNew = true;
                if (newlySpawnedTextEntities == null) {
                    newlySpawnedTextEntities = new ArrayList<>();
                }
                newlySpawnedTextEntities.add(scopeHeader);
            }
            String trigDesc = triggerChannel == 0
                    ? "Free"
                    : "CH" + triggerChannel + (frozen ? " [FROZEN]" : (armed ? (single ? " [SINGLE]" : " [ARMED]") : " [HOLD]"));
            String headerKey = regionName + "|" + count + "|" + trigDesc;
            if (!headerKey.equals(lastHeaderKey)) {
                lastHeaderKey = headerKey;
                MutableComponent hdr = Component.literal("⚡ ").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                        .append(Component.literal(regionName).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                        .append(Component.literal("  •  64t Scope (" + count + " ch)  •  Trigger: ")
                                .withStyle(ChatFormatting.GRAY))
                        .append(Component.literal(trigDesc).withStyle(
                                frozen ? ChatFormatting.YELLOW
                                        : (triggerChannel != 0 ? ChatFormatting.GREEN : ChatFormatting.AQUA),
                                ChatFormatting.BOLD));
                scopeHeader.setText(hdr);
                if (!headerNew) {
                    broadcastDirty(level, scopeHeader, textViewers, newlyJoinedText);
                }
            }
        }

        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) {
                break;
            }
            int chId = packed[base];
            int wx = originX + packed[base + 1];
            int wy = originY + packed[base + 2];
            int wz = originZ + packed[base + 3];
            int cur = packed[base + 4];
            int minV = packed[base + 5];
            int maxV = packed[base + 6];
            int risingEdges = packed[base + 7];
            int lastPeriod = packed[base + 8];
            int lastPulse = packed[base + 9];
            int dutyX10 = packed[base + 10];
            int colorId = Math.floorMod(chId - 1, 16);
            String label = labels.getOrDefault(chId, "");

            // 3a. 3D block pin + floating signal badge.
            PinVisual pin = pins.get(chId);
            boolean pinNew = false;
            if (pin == null) {
                BlockPos wp = new BlockPos(wx, wy, wz);
                Display.ItemDisplay boxEnt = createPinBoxEntity(level, wp);
                Display.TextDisplay badgeEnt = createPinBadgeEntity(level, wp);
                pin = new PinVisual(chId, wp, boxEnt, badgeEnt);
                pins.put(chId, pin);
                pinNew = true;
                if (newlySpawnedShaderEntities == null) {
                    newlySpawnedShaderEntities = new ArrayList<>();
                }
                newlySpawnedShaderEntities.add(boxEnt);
                if (newlySpawnedTextEntities == null) {
                    newlySpawnedTextEntities = new ArrayList<>();
                }
                newlySpawnedTextEntities.add(badgeEnt);
            }

            int pinColor = NucleationPackServer.encodeProbePin(colorId, cur);
            if (pinColor != pin.lastPinColor) {
                pin.lastPinColor = pinColor;
                pin.pinBox.setItemStack(buildPinItem(pinColor));
                if (!pinNew) {
                    broadcastDirty(level, pin.pinBox, shaderViewers, newlyJoinedShader);
                }
            }

            if (cur != pin.lastBadgeCur || !label.equals(pin.lastBadgeLabel)) {
                pin.lastBadgeCur = cur;
                pin.lastBadgeLabel = label;
                TextColor tc = channelTextColor(chId);
                MutableComponent badgeText = Component.literal("● CH" + chId)
                        .withStyle(s -> s.withColor(tc).withBold(true));
                if (!label.isEmpty() && !label.equalsIgnoreCase("CH" + chId)) {
                    badgeText.append(Component.literal(" " + label).withStyle(ChatFormatting.GRAY));
                }
                badgeText.append(Component.literal(" " + cur)
                        .withStyle(cur > 0 ? ChatFormatting.WHITE : ChatFormatting.DARK_GRAY, ChatFormatting.BOLD));
                pin.badge.setText(badgeText);
                if (!pinNew) {
                    broadcastDirty(level, pin.badge, textViewers, newlyJoinedText);
                }
            }

            // 3b. Oscilloscope waveform ribbon + digital multimeter readout (when scope is placed).
            if (scopeVisible && scopePos != null) {
                LaneVisual lane = lanes.get(chId);
                boolean laneNew = false;
                if (lane == null) {
                    Display.ItemDisplay rib = createScopeRibbonEntity(level, i, count);
                    Display.TextDisplay rdt = createScopeReadoutEntity(level, i, count);
                    lane = new LaneVisual(chId, i, rib, rdt);
                    lanes.put(chId, lane);
                    laneNew = true;
                    if (newlySpawnedShaderEntities == null) {
                        newlySpawnedShaderEntities = new ArrayList<>();
                    }
                    newlySpawnedShaderEntities.add(rib);
                    if (newlySpawnedTextEntities == null) {
                        newlySpawnedTextEntities = new ArrayList<>();
                    }
                    newlySpawnedTextEntities.add(rdt);
                }

                // Pack 64 tick slices and only update ItemStack when changed!
                int sampleBase = base + PACKED_CHANNEL_META;
                boolean waveChanged = !lane.colorsInitialized;
                int prevVal = packed[sampleBase];
                for (int col = 0; col < NucleationPackServer.SCOPE_COLUMNS; col++) {
                    int v = packed[sampleBase + col];
                    int flags = ((col == triggerCol) ? 1 : 0)
                            | (((col & 3) == 0) ? 2 : 0)
                            | (frozen ? 4 : 0);
                    int enc = NucleationPackServer.encodeScopeSlice(v, prevVal, colorId, flags);
                    if (lane.lastColors[col] != enc) {
                        lane.lastColors[col] = enc;
                        waveChanged = true;
                    }
                    prevVal = v;
                }
                if (waveChanged) {
                    lane.colorsInitialized = true;
                    lane.ribbon.setItemStack(buildScopeItem(lane.lastColors));
                    if (!laneNew) {
                        broadcastDirty(level, lane.ribbon, shaderViewers, newlyJoinedShader);
                    }
                }

                if (cur != lane.lastCur || minV != lane.lastMin || maxV != lane.lastMax
                        || risingEdges != lane.lastEdges || lastPeriod != lane.lastPeriod
                        || lastPulse != lane.lastPulse || dutyX10 != lane.lastDuty
                        || !label.equals(lane.lastReadoutLabel)) {
                    lane.lastCur = cur;
                    lane.lastMin = minV;
                    lane.lastMax = maxV;
                    lane.lastEdges = risingEdges;
                    lane.lastPeriod = lastPeriod;
                    lane.lastPulse = lastPulse;
                    lane.lastDuty = dutyX10;
                    lane.lastReadoutLabel = label;
                    lane.readout.setText(formatLaneReadout(
                            chId, label, cur, minV, maxV, risingEdges, lastPeriod, lastPulse, dutyX10));
                    if (!laneNew) {
                        broadcastDirty(level, lane.readout, textViewers, newlyJoinedText);
                    }
                }
            }
        }

        // 4. Send spawn packets for newly created entities to all existing viewers.
        if (newlySpawnedTextEntities != null && !textViewers.isEmpty()) {
            for (Display.TextDisplay d : newlySpawnedTextEntities) {
                sendSpawnToViewerSet(level, d, textViewers, newlyJoinedText);
            }
        }
        if (newlySpawnedShaderEntities != null && !shaderViewers.isEmpty()) {
            for (Display.ItemDisplay d : newlySpawnedShaderEntities) {
                sendSpawnToViewerSet(level, d, shaderViewers, newlyJoinedShader);
            }
        }

        // 5. Send full current state to any newly-joined viewers.
        if (newlyJoinedText != null) {
            for (ServerPlayer p : newlyJoinedText) {
                for (PinVisual pin : pins.values()) {
                    sendSpawn(p, pin.badge);
                }
                if (scopeHeader != null) {
                    sendSpawn(p, scopeHeader);
                }
                for (LaneVisual lane : lanes.values()) {
                    sendSpawn(p, lane.readout);
                }
            }
        }
        if (newlyJoinedShader != null) {
            for (ServerPlayer p : newlyJoinedShader) {
                for (PinVisual pin : pins.values()) {
                    sendSpawn(p, pin.pinBox);
                }
                for (LaneVisual lane : lanes.values()) {
                    sendSpawn(p, lane.ribbon);
                }
            }
        }
    }

    private static Component formatLaneReadout(
            int chId,
            String label,
            int cur,
            int minV,
            int maxV,
            int risingEdges,
            int lastPeriod,
            int lastPulse,
            int dutyX10
    ) {
        TextColor tc = channelTextColor(chId);
        String shortLabel = (label == null || label.isBlank()) ? "" : " " + truncate(label, 12);
        MutableComponent line1 = Component.literal("CH" + chId + shortLabel)
                .withStyle(s -> s.withColor(tc).withBold(true))
                .append(Component.literal("  "))
                .append(Component.literal(String.format(Locale.ROOT, "%2d", cur))
                        .withStyle(cur > 0 ? ChatFormatting.WHITE : ChatFormatting.DARK_GRAY, ChatFormatting.BOLD));

        String metrics;
        if (lastPeriod > 0) {
            double hz = 20.0 / lastPeriod;
            metrics = String.format(
                    Locale.ROOT, "%.1fHz · pw %dt · %.0f%%",
                    hz, lastPulse, dutyX10 / 10.0);
        } else if (risingEdges > 0) {
            metrics = String.format(
                    Locale.ROOT, "pw %dt · %d↑ · %.0f%%",
                    lastPulse, risingEdges, dutyX10 / 10.0);
        } else {
            metrics = String.format(Locale.ROOT, "DC %d..%d", minV, maxV);
        }
        return line1.append(Component.literal("\n" + metrics).withStyle(ChatFormatting.GRAY));
    }

    private static String truncate(String s, int max) {
        return s.length() <= max ? s : s.substring(0, max - 1) + "…";
    }

    // ---- Entity builders ----

    private Display.ItemDisplay createPinBoxEntity(ServerLevel level, BlockPos wp) {
        Display.ItemDisplay d = new Display.ItemDisplay(EntityTypes.ITEM_DISPLAY, level);
        d.setPos(wp.getX() + 0.5, wp.getY() + 0.5, wp.getZ() + 0.5);
        d.setItemTransform(ItemDisplayContext.NONE);
        d.setBrightnessOverride(SHADER_BRIGHTNESS);
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                new Quaternionf(),
                new Vector3f(1.045f, 1.045f, 1.045f),
                new Quaternionf()
        ));
        d.setViewRange(6.0f);
        d.setWidth(0.0f);
        d.setHeight(0.0f);
        d.setShadowRadius(0.0f);
        d.setShadowStrength(0.0f);
        return d;
    }

    private Display.TextDisplay createPinBadgeEntity(ServerLevel level, BlockPos wp) {
        Display.TextDisplay d = new Display.TextDisplay(EntityTypes.TEXT_DISPLAY, level);
        d.setPos(wp.getX() + 0.5, wp.getY() + 1.18, wp.getZ() + 0.5);
        d.setBillboardConstraints(Display.BillboardConstraints.CENTER);
        d.setBrightnessOverride(FULL_BRIGHT);
        d.setBackgroundColor(0xB8081018);
        d.setFlags((byte) (Display.TextDisplay.FLAG_SHADOW | Display.TextDisplay.FLAG_SEE_THROUGH));
        d.setLineWidth(160);
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                new Quaternionf(),
                new Vector3f(0.45f, 0.45f, 0.45f),
                new Quaternionf()
        ));
        d.setViewRange(4.0f);
        d.setWidth(0.0f);
        d.setHeight(0.0f);
        d.setShadowRadius(0.0f);
        d.setShadowStrength(0.0f);
        return d;
    }

    private double laneCenterY(int laneIndex, int totalLanes) {
        // CH1 sits at the top; bottom lane sits cleanly at scopePos.y - 0.35 so unlimited channels stack upward!
        int rowFromBottom = (totalLanes - 1) - laneIndex;
        return scopePos.y - 0.35 + rowFromBottom * LANE_STEP;
    }

    private Display.TextDisplay createScopeHeader(ServerLevel level, int totalLanes) {
        Display.TextDisplay d = new Display.TextDisplay(EntityTypes.TEXT_DISPLAY, level);
        double topY = scopePos.y - 0.35 + (totalLanes - 1) * LANE_STEP + LANE_HEIGHT * 0.5 + 0.16;
        d.setPos(scopePos.x, topY, scopePos.z);
        d.setBillboardConstraints(Display.BillboardConstraints.FIXED);
        d.setBrightnessOverride(FULL_BRIGHT);
        d.setBackgroundColor(0xD8050A12);
        d.setFlags(Display.TextDisplay.FLAG_SHADOW);
        d.setLineWidth(380);
        Quaternionf textRot = new Quaternionf().rotationY((float) Math.toRadians(180.0 - scopeYaw));
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                textRot,
                new Vector3f(0.55f, 0.55f, 0.55f),
                new Quaternionf()
        ));
        d.setViewRange(6.0f);
        d.setWidth(0.0f);
        d.setHeight(0.0f);
        d.setShadowRadius(0.0f);
        d.setShadowStrength(0.0f);
        return d;
    }

    private Display.ItemDisplay createScopeRibbonEntity(ServerLevel level, int laneIndex, int totalLanes) {
        Display.ItemDisplay d = new Display.ItemDisplay(EntityTypes.ITEM_DISPLAY, level);
        d.setPos(scopePos.x, laneCenterY(laneIndex, totalLanes), scopePos.z);
        d.setItemTransform(ItemDisplayContext.NONE);
        d.setBrightnessOverride(SHADER_BRIGHTNESS);
        // ItemDisplayRenderer rotates items by +180° around Y internally; rotating by -scopeYaw
        // gives net (180° - scopeYaw) so the south (+Z) face points at the player and col 0..63 runs L->R!
        Quaternionf itemRot = new Quaternionf().rotationY((float) Math.toRadians(-scopeYaw));
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                itemRot,
                new Vector3f(LANE_WIDTH, LANE_HEIGHT, 1.0f),
                new Quaternionf()
        ));
        d.setViewRange(6.0f);
        d.setWidth(0.0f);
        d.setHeight(0.0f);
        d.setShadowRadius(0.0f);
        d.setShadowStrength(0.0f);
        return d;
    }

    private Display.TextDisplay createScopeReadoutEntity(ServerLevel level, int laneIndex, int totalLanes) {
        Display.TextDisplay d = new Display.TextDisplay(EntityTypes.TEXT_DISPLAY, level);
        // Place the digital multimeter readout immediately to the LEFT of the ribbon from the viewer's perspective.
        double angleRad = Math.toRadians(180.0 - scopeYaw);
        // Viewer's right vector is R_y(angleRad) * (1, 0, 0) = (cos(angle), 0, -sin(angle)).
        double rightX = Math.cos(angleRad);
        double rightZ = -Math.sin(angleRad);
        double leftOffset = -(LANE_WIDTH * 0.5 + 1.05);
        d.setPos(
                scopePos.x + rightX * leftOffset,
                laneCenterY(laneIndex, totalLanes) - 0.14,
                scopePos.z + rightZ * leftOffset
        );
        d.setBillboardConstraints(Display.BillboardConstraints.FIXED);
        d.setBrightnessOverride(FULL_BRIGHT);
        d.setBackgroundColor(0xD8060B12);
        d.setFlags((byte) (Display.TextDisplay.FLAG_SHADOW | Display.TextDisplay.FLAG_ALIGN_RIGHT));
        d.setLineWidth(170);
        Quaternionf textRot = new Quaternionf().rotationY((float) angleRad);
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                textRot,
                new Vector3f(0.45f, 0.45f, 0.45f),
                new Quaternionf()
        ));
        d.setViewRange(6.0f);
        d.setWidth(0.0f);
        d.setHeight(0.0f);
        d.setShadowRadius(0.0f);
        d.setShadowStrength(0.0f);
        return d;
    }

    private static ItemStack buildPinItem(int encodedColor) {
        ItemStack stack = new ItemStack(Items.PAPER);
        stack.set(DataComponents.ITEM_MODEL, PIN_MODEL_ID);
        stack.set(DataComponents.CUSTOM_MODEL_DATA,
                new CustomModelData(List.of(), List.of(), List.of(), List.of(encodedColor)));
        return stack;
    }

    private static ItemStack buildScopeItem(int[] sliceColors) {
        ItemStack stack = new ItemStack(Items.PAPER);
        stack.set(DataComponents.ITEM_MODEL, SCOPE_MODEL_ID);
        List<Integer> colorList = new ArrayList<>(sliceColors.length);
        for (int c : sliceColors) {
            colorList.add(c);
        }
        stack.set(DataComponents.CUSTOM_MODEL_DATA,
                new CustomModelData(List.of(), List.of(), List.of(), colorList));
        return stack;
    }

    // ---- Packet helpers ----

    private void destroyScopeEntities(ServerLevel level) {
        List<Integer> ids = new ArrayList<>();
        if (scopeHeader != null) {
            ids.add(scopeHeader.getId());
            scopeHeader = null;
        }
        for (LaneVisual lane : lanes.values()) {
            ids.add(lane.ribbon.getId());
            ids.add(lane.readout.getId());
        }
        lanes.clear();
        lastHeaderKey = null;
        lastLaneCount = -1;
        if (!ids.isEmpty() && level != null) {
            sendRemoveToAll(level, ids);
        }
    }

    private void destroyAllPins(ServerLevel level) {
        List<Integer> ids = new ArrayList<>();
        for (PinVisual pin : pins.values()) {
            ids.add(pin.pinBox.getId());
            ids.add(pin.badge.getId());
        }
        pins.clear();
        if (!ids.isEmpty() && level != null) {
            sendRemoveToAll(level, ids);
        }
    }

    private void removeDepartedViewers(
            ServerLevel level,
            Set<UUID> current,
            Set<UUID> shouldSee,
            boolean shaderOnly
    ) {
        if (current.isEmpty()) {
            return;
        }
        List<Integer> ids = null;
        Iterator<UUID> it = current.iterator();
        while (it.hasNext()) {
            UUID id = it.next();
            if (!shouldSee.contains(id)) {
                it.remove();
                ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                if (p != null) {
                    if (ids == null) {
                        ids = collectEntityIds(shaderOnly);
                    }
                    if (!ids.isEmpty()) {
                        p.connection.send(new ClientboundRemoveEntitiesPacket(toIntArray(ids)));
                    }
                }
            }
        }
    }

    private List<Integer> collectEntityIds(boolean shaderOnly) {
        List<Integer> ids = new ArrayList<>();
        if (shaderOnly) {
            for (PinVisual pin : pins.values()) {
                ids.add(pin.pinBox.getId());
            }
            for (LaneVisual lane : lanes.values()) {
                ids.add(lane.ribbon.getId());
            }
        } else {
            for (PinVisual pin : pins.values()) {
                ids.add(pin.badge.getId());
            }
            if (scopeHeader != null) {
                ids.add(scopeHeader.getId());
            }
            for (LaneVisual lane : lanes.values()) {
                ids.add(lane.readout.getId());
            }
        }
        return ids;
    }

    private void sendRemoveToAll(ServerLevel level, List<Integer> entityIds) {
        if (entityIds.isEmpty()) {
            return;
        }
        ClientboundRemoveEntitiesPacket pkt = new ClientboundRemoveEntitiesPacket(toIntArray(entityIds));
        Set<UUID> union = new HashSet<>(textViewers);
        union.addAll(shaderViewers);
        for (UUID id : union) {
            ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
            if (p != null) {
                p.connection.send(pkt);
            }
        }
    }

    private static int[] toIntArray(List<Integer> list) {
        int[] arr = new int[list.size()];
        for (int i = 0; i < arr.length; i++) {
            arr[i] = list.get(i);
        }
        return arr;
    }

    private static void sendSpawn(ServerPlayer player, Display display) {
        player.connection.send(new ClientboundAddEntityPacket(
                display.getId(),
                display.getUUID(),
                display.getX(),
                display.getY(),
                display.getZ(),
                0.0f,
                0.0f,
                display.getType(),
                0,
                Vec3.ZERO,
                0.0
        ));
        List<SynchedEntityData.DataValue<?>> allData = display.getEntityData().getNonDefaultValues();
        if (allData != null && !allData.isEmpty()) {
            player.connection.send(new ClientboundSetEntityDataPacket(display.getId(), allData));
        }
    }

    private static void sendSpawnToViewerSet(
            ServerLevel level,
            Display display,
            Set<UUID> viewers,
            List<ServerPlayer> excludeNewlyJoined
    ) {
        display.getEntityData().packDirty();
        List<SynchedEntityData.DataValue<?>> allData = display.getEntityData().getNonDefaultValues();
        for (UUID id : viewers) {
            if (isInList(excludeNewlyJoined, id)) {
                continue;
            }
            ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
            if (p != null) {
                p.connection.send(new ClientboundAddEntityPacket(
                        display.getId(),
                        display.getUUID(),
                        display.getX(),
                        display.getY(),
                        display.getZ(),
                        0.0f,
                        0.0f,
                        display.getType(),
                        0,
                        Vec3.ZERO,
                        0.0
                ));
                if (allData != null && !allData.isEmpty()) {
                    p.connection.send(new ClientboundSetEntityDataPacket(display.getId(), allData));
                }
            }
        }
    }

    private static void broadcastDirty(
            ServerLevel level,
            Display display,
            Set<UUID> viewers,
            List<ServerPlayer> excludeNewlyJoined
    ) {
        List<SynchedEntityData.DataValue<?>> dirty = display.getEntityData().packDirty();
        if (dirty == null || dirty.isEmpty() || viewers.isEmpty()) {
            return;
        }
        ClientboundSetEntityDataPacket pkt = new ClientboundSetEntityDataPacket(display.getId(), dirty);
        for (UUID id : viewers) {
            if (isInList(excludeNewlyJoined, id)) {
                continue;
            }
            ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
            if (p != null) {
                p.connection.send(pkt);
            }
        }
    }

    private static boolean isInList(List<ServerPlayer> list, UUID uuid) {
        if (list == null) {
            return false;
        }
        for (int i = 0, n = list.size(); i < n; i++) {
            if (list.get(i).getUUID().equals(uuid)) {
                return true;
            }
        }
        return false;
    }
}
