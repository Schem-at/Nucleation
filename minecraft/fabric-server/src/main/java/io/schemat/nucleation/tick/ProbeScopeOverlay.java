package io.schemat.nucleation.tick;

import com.mojang.math.Transformation;
import java.util.ArrayList;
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
 * Packet-only unlimited-channel redstone probe pins &amp; 64-tick Logic Analyzer overlay.
 *
 * <p>Spawns zero persistent entities and touches zero chunk NBT:
 * <ul>
 *   <li>Every probed block gets a 16-color glowing 3D pin ({@code nucleation:region_field},
 *       shader-pack viewers) plus a floating live signal badge ({@link Display.TextDisplay}).</li>
 *   <li>When {@code /nuc scope} is placed, renders a single crisp {@code VERTICAL}-billboard
 *       64-tick Logic Analyzer panel that always faces the player from any angle, works with
 *       or without the shader pack, and shows aligned 64-tick waveforms, tick ruler, trigger
 *       cursor, pulse width, and exact channel-to-channel {@code Δt} rising-edge skew.</li>
 * </ul>
 */
final class ProbeScopeOverlay {
    private static final Identifier PIN_MODEL_ID =
            Identifier.fromNamespaceAndPath("nucleation", "region_field");
    private static final Brightness SHADER_BRIGHTNESS = new Brightness(15, 13);
    private static final Brightness FULL_BRIGHT = new Brightness(15, 15);
    private static final String SPARKS = "▁▂▃▄▅▆▇█";

    static final int PACKED_HEADER_LEN = 6;
    static final int PACKED_CHANNEL_META = 11;
    static final int PACKED_CHANNEL_STRIDE = PACKED_CHANNEL_META + NucleationPackServer.SCOPE_COLUMNS;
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

    /**
     * Find the first rising edge (0 -&gt; &gt;0) in a 64-tick channel window.
     * If {@code minCol >= 0}, prefers the first rising edge at or after {@code minCol};
     * otherwise falls back to the earliest rising edge in the capture window.
     */
    static int findRisingEdgeCol(int[] packed, int sampleBase, int minCol) {
        int cols = NucleationPackServer.SCOPE_COLUMNS;
        int earliest = -1;
        for (int c = 1; c < cols; c++) {
            int prev = packed[sampleBase + c - 1];
            int cur = packed[sampleBase + c];
            if (prev == 0 && cur > 0) {
                if (earliest < 0) {
                    earliest = c;
                }
                if (minCol < 0 || c >= minCol) {
                    return c;
                }
            }
        }
        return earliest;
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

    private final BoundingBox regionBox;
    private final int originX;
    private final int originY;
    private final int originZ;

    private final Map<Integer, String> labels = new LinkedHashMap<>();
    private final Map<Integer, PinVisual> pins = new LinkedHashMap<>();

    // Unified billboard Logic Analyzer panel state.
    private boolean scopeVisible = false;
    private Vec3 scopePos = null;
    private float scopeYaw = 0.0f;
    private Display.TextDisplay scopePanel = null;
    private long lastPanelHash = Long.MIN_VALUE;

    // Tracked viewers: shader-capable players (see 3D pin boxes) & text-all players (see badges + Logic Analyzer).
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
            lastPanelHash = Long.MIN_VALUE;
        }
    }

    public String getLabel(int channelId) {
        return labels.getOrDefault(channelId, "CH" + channelId);
    }

    public void removeLabel(int channelId) {
        labels.remove(channelId);
        lastPanelHash = Long.MIN_VALUE;
    }

    public void clearLabels() {
        labels.clear();
        lastPanelHash = Long.MIN_VALUE;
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

    public record ProbeReading(int channelId, String label, int value) {}

    public List<ProbeReading> getLiveReadings(int max) {
        if (pins.isEmpty() || max <= 0) {
            return List.of();
        }
        List<ProbeReading> out = new ArrayList<>(Math.min(max, pins.size()));
        for (PinVisual pin : pins.values()) {
            int val = pin.lastBadgeCur == Integer.MIN_VALUE ? 0 : pin.lastBadgeCur;
            out.add(new ProbeReading(pin.channelId, getLabel(pin.channelId), val));
            if (out.size() >= max) {
                break;
            }
        }
        return out;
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
        this.lastPanelHash = Long.MIN_VALUE;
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
     * Synchronize packet-only probe pins, floating signal badges, and the unified
     * billboard 64-tick Logic Analyzer panel from the latest packed native buffer.
     */
    public void tick(ServerLevel level, int[] packed, String regionName) {
        tickCounter++;
        int count = (packed != null && packed.length >= PACKED_HEADER_LEN) ? packed[0] : 0;
        if (count <= 0) {
            if (!pins.isEmpty()) {
                destroyAllPins(level);
            }
            if (scopePanel != null) {
                destroyScopeEntities(level);
            }
            shaderViewers.clear();
            textViewers.clear();
            return;
        }

        // 1. Reconcile active channel IDs and remove any deleted pins.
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
        if (!scratchRemovedEntityIds.isEmpty()) {
            sendRemoveToAll(level, scratchRemovedEntityIds);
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

        // 3. Create / update per-channel 3D probe pins + badges.
        List<Display.ItemDisplay> newlySpawnedShaderEntities = null;
        List<Display.TextDisplay> newlySpawnedTextEntities = null;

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
            int colorId = Math.floorMod(chId - 1, 16);
            String label = labels.getOrDefault(chId, "");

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
        }

        // 4. Unified billboard 64-tick Logic Analyzer panel (only sends 1 packet when samples/trigger change).
        if (scopeVisible && scopePos != null) {
            boolean panelNew = false;
            if (scopePanel == null) {
                scopePanel = createScopePanel(level);
                panelNew = true;
                lastPanelHash = Long.MIN_VALUE;
                if (newlySpawnedTextEntities == null) {
                    newlySpawnedTextEntities = new ArrayList<>();
                }
                newlySpawnedTextEntities.add(scopePanel);
            }
            long hash = computePanelHash(packed, count, regionName);
            if (panelNew || hash != lastPanelHash) {
                lastPanelHash = hash;
                scopePanel.setText(buildLogicAnalyzerPanel(packed, count, regionName));
                if (!panelNew) {
                    broadcastDirty(level, scopePanel, textViewers, newlyJoinedText);
                }
            }
        }

        // 5. Send spawn packets for newly created entities to all existing viewers.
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

        // 6. Send full current state to any newly-joined viewers.
        if (newlyJoinedText != null) {
            for (ServerPlayer p : newlyJoinedText) {
                for (PinVisual pin : pins.values()) {
                    sendSpawn(p, pin.badge);
                }
                if (scopePanel != null) {
                    sendSpawn(p, scopePanel);
                }
            }
        }
        if (newlyJoinedShader != null) {
            for (ServerPlayer p : newlyJoinedShader) {
                for (PinVisual pin : pins.values()) {
                    sendSpawn(p, pin.pinBox);
                }
            }
        }
    }

    private long computePanelHash(int[] packed, int count, String regionName) {
        long h = 1469598103934665603L;
        h = (h ^ regionName.hashCode()) * 1099511628211L;
        h = (h ^ packed[0]) * 1099511628211L;
        h = (h ^ packed[1]) * 1099511628211L;
        h = (h ^ packed[2]) * 1099511628211L;
        h = (h ^ packed[3]) * 1099511628211L;
        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) {
                break;
            }
            int chId = packed[base];
            h = (h ^ chId) * 1099511628211L;
            h = (h ^ getLabel(chId).hashCode()) * 1099511628211L;
            for (int k = 4; k < PACKED_CHANNEL_STRIDE; k++) {
                h = (h ^ packed[base + k]) * 1099511628211L;
            }
        }
        return h;
    }

    private Component buildLogicAnalyzerPanel(int[] packed, int count, String regionName) {
        int triggerChannel = packed[1];
        int triggerCol = packed[2];
        int trigFlags = packed[3];
        boolean armed = (trigFlags & 1) != 0;
        boolean single = (trigFlags & 2) != 0;
        boolean frozen = (trigFlags & 4) != 0;

        String trigDesc = triggerChannel == 0
                ? "LIVE"
                : "CH" + triggerChannel + (frozen ? " [CAPTURED]" : (armed ? (single ? " [ARMED]" : " [AUTO]") : " [HOLD]"));
        ChatFormatting trigColor = frozen ? ChatFormatting.YELLOW
                : (triggerChannel != 0 ? ChatFormatting.GREEN : ChatFormatting.AQUA);

        MutableComponent out = Component.literal("⚡ ").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                .append(Component.literal(regionName).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal("  •  Logic Analyzer (64t)  •  ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal(trigDesc).withStyle(trigColor, ChatFormatting.BOLD));

        // Find reference channel & rising edge for exact Δt timing skew across all channels.
        int refChId = triggerChannel > 0 ? triggerChannel : packed[PACKED_HEADER_LEN];
        int refEdgeCol = -1;
        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) break;
            if (packed[base] == refChId) {
                refEdgeCol = (triggerChannel == refChId && triggerCol >= 0)
                        ? triggerCol
                        : findRisingEdgeCol(packed, base + PACKED_CHANNEL_META, -1);
                break;
            }
        }

        // Tick ruler line (32 compressed columns = 2 ticks/glyph, or full 64 ticks when crisp).
        int cols = NucleationPackServer.SCOPE_COLUMNS;
        StringBuilder ruler = new StringBuilder(cols + 32);
        ruler.append("\n").append("                 ");
        for (int c = 0; c < cols; c++) {
            if (c == triggerCol) {
                ruler.append('▼');
            } else if (c == 0) {
                ruler.append('0');
            } else if ((c & 15) == 0) {
                ruler.append('┆');
            } else if ((c & 7) == 0) {
                ruler.append('·');
            } else {
                ruler.append(' ');
            }
        }
        ruler.append("  Δt    Pulse");
        out.append(Component.literal(ruler.toString()).withStyle(ChatFormatting.DARK_GRAY));

        for (int i = 0; i < count; i++) {
            int base = PACKED_HEADER_LEN + i * PACKED_CHANNEL_STRIDE;
            if (base + PACKED_CHANNEL_STRIDE > packed.length) {
                break;
            }
            int chId = packed[base];
            int cur = packed[base + 4];
            int edges = packed[base + 7];
            int period = packed[base + 8];
            int pulse = packed[base + 9];
            int dutyX10 = packed[base + 10];
            String label = truncate(getLabel(chId), 8);
            TextColor tc = channelTextColor(chId);

            int sampleBase = base + PACKED_CHANNEL_META;
            int edgeCol = findRisingEdgeCol(packed, sampleBase, refEdgeCol >= 0 ? Math.max(0, refEdgeCol - 4) : -1);
            String deltaStr;
            ChatFormatting deltaCol;
            if (chId == refChId) {
                deltaStr = refEdgeCol >= 0 ? "REF " : "DC  ";
                deltaCol = ChatFormatting.YELLOW;
            } else if (refEdgeCol >= 0 && edgeCol >= 0) {
                int dt = edgeCol - refEdgeCol;
                deltaStr = dt == 0 ? "0t  " : String.format(Locale.ROOT, "%+dt", dt);
                if (deltaStr.length() < 4) deltaStr = String.format(Locale.ROOT, "%-4s", deltaStr);
                deltaCol = dt == 0 ? ChatFormatting.GREEN : ChatFormatting.AQUA;
            } else {
                deltaStr = "—   ";
                deltaCol = ChatFormatting.DARK_GRAY;
            }

            String pulseStr = period > 0
                    ? String.format(Locale.ROOT, "pw%-2dt %.1fHz", pulse, 20.0 / period)
                    : (pulse > 0
                            ? String.format(Locale.ROOT, "pw%-2dt %.0f%%", pulse, dutyX10 / 10.0)
                            : (edges > 0 ? edges + "↑" : "DC"));

            out.append(Component.literal("\n● ").withStyle(s -> s.withColor(tc).withBold(true)))
                    .append(Component.literal(String.format(Locale.ROOT, "CH%-2d %-8s ", chId, label))
                            .withStyle(ChatFormatting.WHITE))
                    .append(Component.literal(String.format(Locale.ROOT, "%2d ", cur))
                            .withStyle(cur > 0 ? ChatFormatting.GREEN : ChatFormatting.DARK_GRAY, ChatFormatting.BOLD));

            // Render 64-tick waveform with yellow trigger cursor if armed/captured.
            StringBuilder waveSeg = new StringBuilder(cols);
            for (int c = 0; c < cols; c++) {
                if (c == triggerCol) {
                    if (!waveSeg.isEmpty()) {
                        String seg = waveSeg.toString();
                        out.append(Component.literal(seg).withStyle(s -> s.withColor(tc)));
                        waveSeg.setLength(0);
                    }
                    out.append(Component.literal("┃").withStyle(ChatFormatting.YELLOW, ChatFormatting.BOLD));
                    continue;
                }
                int v = Math.max(0, Math.min(15, packed[sampleBase + c]));
                waveSeg.append(SPARKS.charAt((v * 7) / 15));
            }
            if (!waveSeg.isEmpty()) {
                String seg = waveSeg.toString();
                out.append(Component.literal(seg).withStyle(s -> s.withColor(tc)));
            }

            out.append(Component.literal("  " + deltaStr + " ").withStyle(deltaCol, ChatFormatting.BOLD))
                    .append(Component.literal(pulseStr).withStyle(ChatFormatting.GRAY));
        }
        return out;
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

    private Display.TextDisplay createScopePanel(ServerLevel level) {
        Display.TextDisplay d = new Display.TextDisplay(EntityTypes.TEXT_DISPLAY, level);
        d.setPos(scopePos.x, scopePos.y - 0.3, scopePos.z);
        d.setBillboardConstraints(Display.BillboardConstraints.VERTICAL);
        d.setBrightnessOverride(FULL_BRIGHT);
        d.setBackgroundColor(0xE4060B14);
        d.setFlags((byte) (Display.TextDisplay.FLAG_SHADOW | Display.TextDisplay.FLAG_ALIGN_LEFT));
        d.setLineWidth(1200);
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                new Quaternionf(),
                new Vector3f(0.48f, 0.48f, 0.48f),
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

    // ---- Packet helpers ----

    private void destroyScopeEntities(ServerLevel level) {
        if (scopePanel != null) {
            int id = scopePanel.getId();
            scopePanel = null;
            lastPanelHash = Long.MIN_VALUE;
            if (level != null) {
                sendRemoveToAll(level, List.of(id));
            }
        }
    }

    private void destroyAllPins(ServerLevel level) {
        List<Integer> ids = new ArrayList<>(pins.size() * 2);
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
            boolean shaderEntities
    ) {
        Iterator<UUID> it = current.iterator();
        while (it.hasNext()) {
            UUID id = it.next();
            if (!shouldSee.contains(id)) {
                it.remove();
                ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                if (p != null) {
                    List<Integer> rm = new ArrayList<>();
                    if (shaderEntities) {
                        for (PinVisual pin : pins.values()) {
                            rm.add(pin.pinBox.getId());
                        }
                    } else {
                        for (PinVisual pin : pins.values()) {
                            rm.add(pin.badge.getId());
                        }
                        if (scopePanel != null) {
                            rm.add(scopePanel.getId());
                        }
                    }
                    if (!rm.isEmpty()) {
                        p.connection.send(new ClientboundRemoveEntitiesPacket(toIntArray(rm)));
                    }
                }
            }
        }
    }

    private void sendRemoveToAll(ServerLevel level, List<Integer> entityIds) {
        int[] arr = toIntArray(entityIds);
        ClientboundRemoveEntitiesPacket pkt = new ClientboundRemoveEntitiesPacket(arr);
        for (ServerPlayer p : level.players()) {
            if (textViewers.contains(p.getUUID()) || shaderViewers.contains(p.getUUID())) {
                p.connection.send(pkt);
            }
        }
    }

    private void sendSpawnToViewerSet(
            ServerLevel level,
            Display entity,
            Set<UUID> viewerIds,
            List<ServerPlayer> excludeNewlyJoined
    ) {
        ClientboundAddEntityPacket addPkt = new ClientboundAddEntityPacket(
                entity.getId(),
                entity.getUUID(),
                entity.getX(),
                entity.getY(),
                entity.getZ(),
                entity.getXRot(),
                entity.getYRot(),
                entity.getType(),
                0,
                Vec3.ZERO,
                0.0
        );
        List<SynchedEntityData.DataValue<?>> allData = entity.getEntityData().getNonDefaultValues();
        ClientboundSetEntityDataPacket dataPkt = (allData != null && !allData.isEmpty())
                ? new ClientboundSetEntityDataPacket(entity.getId(), allData)
                : null;
        for (UUID id : viewerIds) {
            ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
            if (p == null) {
                continue;
            }
            if (excludeNewlyJoined != null && excludeNewlyJoined.contains(p)) {
                continue;
            }
            p.connection.send(addPkt);
            if (dataPkt != null) {
                p.connection.send(dataPkt);
            }
        }
    }

    private static void sendSpawn(ServerPlayer player, Display entity) {
        player.connection.send(new ClientboundAddEntityPacket(
                entity.getId(),
                entity.getUUID(),
                entity.getX(),
                entity.getY(),
                entity.getZ(),
                entity.getXRot(),
                entity.getYRot(),
                entity.getType(),
                0,
                Vec3.ZERO,
                0.0
        ));
        List<SynchedEntityData.DataValue<?>> allData = entity.getEntityData().getNonDefaultValues();
        if (allData != null && !allData.isEmpty()) {
            player.connection.send(new ClientboundSetEntityDataPacket(entity.getId(), allData));
        }
    }

    private void broadcastDirty(
            ServerLevel level,
            Display entity,
            Set<UUID> viewerIds,
            List<ServerPlayer> excludeNewlyJoined
    ) {
        List<SynchedEntityData.DataValue<?>> dirty = entity.getEntityData().packDirty();
        if (dirty == null || dirty.isEmpty() || viewerIds.isEmpty()) {
            return;
        }
        ClientboundSetEntityDataPacket pkt = new ClientboundSetEntityDataPacket(entity.getId(), dirty);
        for (UUID id : viewerIds) {
            ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
            if (p == null) {
                continue;
            }
            if (excludeNewlyJoined != null && excludeNewlyJoined.contains(p)) {
                continue;
            }
            p.connection.send(pkt);
        }
    }

    private static int[] toIntArray(List<Integer> list) {
        int[] out = new int[list.size()];
        for (int i = 0; i < out.length; i++) {
            out[i] = list.get(i);
        }
        return out;
    }
}
