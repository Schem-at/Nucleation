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
 *       shader-pack viewers) plus a sleek floating signal badge ({@link Display.TextDisplay}).
 *       Normal badges respect depth occlusion to avoid visual clutter; only an active
 *       breakpoint channel renders see-through with a {@code 🎯} indicator.</li>
 *   <li>When {@code /nuc scope} is placed, renders a clean {@code VERTICAL}-billboard
 *       Logic Analyzer panel with high-contrast dim-baseline/bright-pulse waveforms,
 *       inline trigger cursor, channel-to-channel {@code Δt} skew, pulse metrics,
 *       and live hardware breakpoint status.</li>
 * </ul>
 */
final class ProbeScopeOverlay {
    private static final Identifier PIN_MODEL_ID =
            Identifier.fromNamespaceAndPath("nucleation", "region_field");
    private static final Brightness SHADER_BRIGHTNESS = new Brightness(15, 13);
    private static final Brightness FULL_BRIGHT = new Brightness(15, 15);

    static final int PACKED_HEADER_LEN = ProbeScopeModel.PACKED_HEADER_LEN;
    static final int PACKED_CHANNEL_META = ProbeScopeModel.PACKED_CHANNEL_META;
    static final int PACKED_CHANNEL_STRIDE = ProbeScopeModel.PACKED_CHANNEL_STRIDE;
    private static final double VIEW_DISTANCE_SQ = 112.0 * 112.0;

    static int channelColorRgb(int channelId) {
        return ProbeScopeModel.channelColorRgb(channelId);
    }

    static TextColor channelTextColor(int channelId) {
        return TextColor.fromRgb(channelColorRgb(channelId));
    }

    /** Crisp 0..15 redstone signal strength RGB (dim slate -> crimson -> amber -> gold -> emerald 15). */
    static int signalColorRgb(int power) {
        return HudKit.signalRgb(power);
    }

    static TextColor signalTextColor(int power) {
        return TextColor.fromRgb(signalColorRgb(power));
    }

    static int findRisingEdgeCol(int[] packed, int sampleBase, int minCol) {
        return ProbeScopeModel.findRisingEdgeCol(packed, sampleBase, minCol);
    }

    private static final class PinVisual {
        final int channelId;
        final BlockPos worldPos;
        final Display.ItemDisplay pinBox;
        final Display.TextDisplay badge;
        int lastPinColor = -1;
        int lastBadgeCur = Integer.MIN_VALUE;
        String lastBadgeLabel = null;
        int lastBadgeBrkState = -1; // 0=none, 1=armed, 2=hit
        int hitTick = 0; // game tick of the last breakpoint hit, mod 64: drives the iris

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

    // Live hardware breakpoint metadata mirrored from RegionEngine.
    private int breakpointChannel = 0;
    private boolean breakpointArmed = false;
    private int breakpointMode = 0;
    private int breakpointThreshold = 0;
    private boolean breakpointHit = false;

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

    ProbeScopeOverlay(BoundingBox regionBox) {
        this.regionBox = regionBox;
        this.originX = regionBox.minX();
        this.originY = regionBox.minY();
        this.originZ = regionBox.minZ();
    }

    public void setBreakpointState(int channelId, boolean armed, int mode, int threshold, boolean hit) {
        if (this.breakpointChannel != channelId
                || this.breakpointArmed != armed
                || this.breakpointMode != mode
                || this.breakpointThreshold != threshold
                || this.breakpointHit != hit) {
            this.breakpointChannel = channelId;
            this.breakpointArmed = armed;
            this.breakpointMode = mode;
            this.breakpointThreshold = threshold;
            this.breakpointHit = hit;
            this.lastPanelHash = Long.MIN_VALUE;
        }
    }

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

    public void setLabel(int channelId, String label) {
        if (label != null && !label.isBlank()) {
            labels.put(channelId, label);
            lastPanelHash = Long.MIN_VALUE;
        }
    }

    public String getLabel(int channelId) {
        return labels.getOrDefault(channelId, "CH" + channelId);
    }

    public int findChannelByLabel(String token) {
        if (token == null || token.isBlank()) {
            return -1;
        }
        String t = token.trim();
        for (Map.Entry<Integer, String> e : labels.entrySet()) {
            if (t.equalsIgnoreCase(e.getValue())) {
                return e.getKey();
            }
        }
        return -1;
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
        if (pins.isEmpty()) {
            shaderViewers.clear();
            textViewers.clear();
        }
    }

    public void clearPinsOnly(ServerLevel level) {
        destroyAllPins(level);
        lastPanelHash = Long.MIN_VALUE;
        if (!scopeVisible) {
            shaderViewers.clear();
            textViewers.clear();
        }
    }

    public void destroy(ServerLevel level) {
        this.scopeVisible = false;
        destroyScopeEntities(level);
        destroyAllPins(level);
        shaderViewers.clear();
        textViewers.clear();
    }

    /**
     * Synchronize packet-only probe pins, floating signal badges, and the unified
     * billboard Logic Analyzer panel from the latest packed native buffer.
     */
    public void tick(ServerLevel level, int[] packed, String regionName) {
        tickCounter++;
        int count = (packed != null && packed.length >= PACKED_HEADER_LEN) ? packed[0] : 0;
        if (count <= 0 && !scopeVisible) {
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
            int brkState = (breakpointChannel == chId)
                    ? (breakpointArmed ? 1 : (breakpointHit ? 2 : 0))
                    : 0;

            PinVisual pin = pins.get(chId);
            boolean pinNew = false;
            if (pin == null) {
                BlockPos wp = new BlockPos(wx, wy, wz);
                Display.ItemDisplay boxEnt = createPinBoxEntity(level, wp);
                Display.TextDisplay badgeEnt = createPinBadgeEntity(level, wp, brkState > 0);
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

            if (brkState == 2 && pin.lastBadgeBrkState != 2) {
                pin.hitTick = (int) (level.getGameTime() & 63L);
            }
            int pinColor = NucleationShaderSource.encodeProbePin(colorId, cur, brkState, brkState == 2 ? pin.hitTick : 0);
            if (pinColor != pin.lastPinColor) {
                pin.lastPinColor = pinColor;
                pin.pinBox.setItemStack(buildPinItem(pinColor));
                float s = brkState > 0 ? 1.065f : 1.045f;
                pin.pinBox.setTransformation(new Transformation(
                        new Vector3f(0.0f, 0.0f, 0.0f),
                        new Quaternionf(),
                        new Vector3f(s, s, s),
                        new Quaternionf()
                ));
                if (!pinNew) {
                    broadcastDirty(level, pin.pinBox, shaderViewers, newlyJoinedShader);
                }
            }

            if (cur != pin.lastBadgeCur || !label.equals(pin.lastBadgeLabel) || brkState != pin.lastBadgeBrkState) {
                pin.lastBadgeCur = cur;
                pin.lastBadgeLabel = label;
                pin.lastBadgeBrkState = brkState;
                // Normal & armed tags stay depth-occluded; triggered breakpoint HIT peeks through so it's unmistakable
                pin.badge.setFlags(brkState == 2
                        ? (byte) (Display.TextDisplay.FLAG_SHADOW | Display.TextDisplay.FLAG_SEE_THROUGH)
                        : Display.TextDisplay.FLAG_SHADOW);
                pin.badge.setBackgroundColor(switch (brkState) {
                    case 2 -> 0xCC24080C;
                    case 1 -> 0xB8181206;
                    default -> 0xA4070C14;
                });

                TextColor tc = channelTextColor(chId);
                TextColor sigCol = signalTextColor(cur);
                boolean showLabel = !label.isEmpty() && !label.equalsIgnoreCase("CH" + chId);
                String shortLabel = showLabel ? ProbeScopeModel.truncate(label, 8) : "";

                MutableComponent badgeText = Component.empty();
                if (brkState == 2) {
                    badgeText.append(Component.literal("🎯 HIT ").withStyle(ChatFormatting.RED, ChatFormatting.BOLD))
                            .append(Component.literal("CH" + chId).withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD));
                    if (showLabel) {
                        badgeText.append(Component.literal(" " + shortLabel).withStyle(ChatFormatting.WHITE));
                    }
                    badgeText.append(Component.literal(" · ").withStyle(ChatFormatting.DARK_GRAY))
                            .append(Component.literal(String.valueOf(cur))
                                    .withStyle(s -> s.withColor(sigCol).withBold(true)));
                } else if (brkState == 1) {
                    badgeText.append(Component.literal("🎯 ").withStyle(ChatFormatting.GOLD, ChatFormatting.BOLD))
                            .append(Component.literal(String.valueOf(chId)).withStyle(s -> s.withColor(tc).withBold(true)));
                    if (showLabel) {
                        badgeText.append(Component.literal(" " + shortLabel).withStyle(ChatFormatting.GRAY));
                    }
                    badgeText.append(Component.literal(" · ").withStyle(ChatFormatting.DARK_GRAY))
                            .append(Component.literal(String.valueOf(cur))
                                    .withStyle(s -> s.withColor(sigCol).withBold(true)));
                } else {
                    badgeText.append(Component.literal("●" + chId)
                            .withStyle(s -> s.withColor(tc).withBold(true)));
                    if (showLabel) {
                        badgeText.append(Component.literal(" " + shortLabel).withStyle(ChatFormatting.GRAY));
                    }
                    badgeText.append(Component.literal(" · ").withStyle(ChatFormatting.DARK_GRAY))
                            .append(Component.literal(String.valueOf(cur))
                                    .withStyle(s -> s.withColor(sigCol).withBold(true)));
                }
                pin.badge.setText(badgeText);
                if (!pinNew) {
                    broadcastDirty(level, pin.badge, textViewers, newlyJoinedText);
                }
            }
        }

        // 4. Unified billboard Logic Analyzer panel (only sends 1 packet when samples/trigger/breakpoint change).
        if (!scopeVisible && scopePanel != null) {
            destroyScopeEntities(level);
        } else if (scopeVisible && scopePos != null) {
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
            long hash = ProbeScopeModel.computePanelHash(
                    packed, regionName,
                    breakpointChannel, breakpointArmed, breakpointMode, breakpointThreshold,
                    this::getLabel);
            if (panelNew || hash != lastPanelHash) {
                lastPanelHash = hash;
                scopePanel.setText(buildLogicAnalyzerPanel(packed, regionName));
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

    private Component buildLogicAnalyzerPanel(int[] packed, String regionName) {
        ProbeScopeModel.FrameSnapshot frame = ProbeScopeModel.decode(packed);
        String badge = frame.modeBadge(breakpointChannel, breakpointArmed, breakpointMode, breakpointThreshold);
        ChatFormatting badgeCol = (breakpointChannel > 0 && breakpointHit && !breakpointArmed)
                ? ChatFormatting.RED
                : (breakpointChannel > 0 && (breakpointArmed || frame.frozen()))
                        ? ChatFormatting.GOLD
                        : (frame.frozen() ? ChatFormatting.YELLOW
                                : (frame.triggerChannel() > 0 ? ChatFormatting.GREEN : ChatFormatting.AQUA));

        MutableComponent out = Component.literal("⚡ ").withStyle(ChatFormatting.AQUA, ChatFormatting.BOLD)
                .append(Component.literal(regionName).withStyle(ChatFormatting.WHITE, ChatFormatting.BOLD))
                .append(Component.literal(" · Scope  ").withStyle(ChatFormatting.DARK_GRAY))
                .append(Component.literal(badge).withStyle(badgeCol, ChatFormatting.BOLD));

        if (frame.count() <= 0) {
            out.append(Component.literal("\nNo probes attached yet").withStyle(ChatFormatting.GRAY))
                    .append(Component.literal("\nAim at a block & run /nuc probe  ·  or use Probe Wand")
                            .withStyle(ChatFormatting.DARK_GRAY));
            return out;
        }

        for (ProbeScopeModel.ChannelSnapshot ch : frame.channels()) {
            TextColor tc = channelTextColor(ch.channelId());
            TextColor sigCol = signalTextColor(ch.current());
            String label = ProbeScopeModel.truncate(getLabel(ch.channelId()), 8);
            boolean isBrkHit = breakpointChannel == ch.channelId() && breakpointHit && !breakpointArmed;
            boolean isBrkArmed = breakpointChannel == ch.channelId() && breakpointArmed;

            out.append(Component.literal("\n"))
                    .append(Component.literal((isBrkHit || isBrkArmed) ? "🎯 " : "● ")
                            .withStyle(s -> s.withColor(
                                    isBrkHit ? TextColor.fromLegacyFormat(ChatFormatting.RED)
                                            : (isBrkArmed ? TextColor.fromLegacyFormat(ChatFormatting.GOLD) : tc))
                                    .withBold(true)))
                    .append(Component.literal(String.format(Locale.ROOT, "%-2d %-8s ", ch.channelId(), label))
                            .withStyle(isBrkHit ? ChatFormatting.YELLOW : ChatFormatting.WHITE))
                    .append(Component.literal(String.format(Locale.ROOT, "%2d ", ch.current()))
                            .withStyle(s -> s.withColor(sigCol).withBold(true)));

            // 32-column uniform-width waveform (pure ascii.png glyphs: ░ baseline/pad, ▄ mid, █ high, ▓ trigger)
            // so every row has identical pixel width and the Δt / status column lines up razor-straight!
            List<ProbeScopeModel.WaveRun> runs = ProbeScopeModel.buildWaveRuns(
                    packed, ch.sampleBase(), frame.triggerCol(), 0, ProbeScopeModel.SCOPE_COLUMNS, true);
            int colsRendered = 0;
            for (ProbeScopeModel.WaveRun run : runs) {
                String normalized = normalizeWaveformGlyphs(run.glyphs(), run.kind());
                colsRendered += normalized.length();
                if (run.kind() == 2) {
                    out.append(Component.literal(normalized).withStyle(ChatFormatting.YELLOW, ChatFormatting.BOLD));
                } else if (run.kind() == 1) {
                    out.append(Component.literal(normalized).withStyle(s -> s.withColor(tc)));
                } else {
                    out.append(Component.literal(normalized).withStyle(ChatFormatting.DARK_GRAY));
                }
            }
            int expectedCols = ProbeScopeModel.SCOPE_COLUMNS / 2;
            if (colsRendered < expectedCols) {
                out.append(Component.literal("░".repeat(expectedCols - colsRendered))
                        .withStyle(ChatFormatting.DARK_GRAY));
            }

            ChatFormatting deltaCol = switch (ch.deltaKind()) {
                case 0 -> ChatFormatting.YELLOW;
                case 1 -> ChatFormatting.GREEN;
                case 2 -> ChatFormatting.AQUA;
                default -> ChatFormatting.DARK_GRAY;
            };
            out.append(Component.literal(String.format(Locale.ROOT, "  %-4s ", ch.deltaLabel()))
                    .withStyle(deltaCol, ChatFormatting.BOLD))
                    .append(Component.literal(ch.metricLabel()).withStyle(ChatFormatting.GRAY));
        }

        out.append(Component.literal("\n64t (2t/col) · /nuc debug · /nuc scope arm | live | export · /nuc break")
                .withStyle(ChatFormatting.DARK_GRAY));
        return out;
    }

    private static String normalizeWaveformGlyphs(String raw, int kind) {
        if (raw == null || raw.isEmpty()) {
            return "";
        }
        StringBuilder sb = new StringBuilder(raw.length());
        for (int i = 0; i < raw.length(); i++) {
            char c = raw.charAt(i);
            if (kind == 2 || c == '┃') {
                sb.append('▓');
            } else if (kind == 0 || c == '▁') {
                sb.append('░');
            } else if (c == '▂' || c == '▃' || c == '▄') {
                sb.append('▄');
            } else {
                sb.append('█');
            }
        }
        return sb.toString();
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

    private Display.TextDisplay createPinBadgeEntity(ServerLevel level, BlockPos wp, boolean seeThrough) {
        Display.TextDisplay d = new Display.TextDisplay(EntityTypes.TEXT_DISPLAY, level);
        d.setPos(wp.getX() + 0.5, wp.getY() + 1.12, wp.getZ() + 0.5);
        d.setBillboardConstraints(Display.BillboardConstraints.CENTER);
        d.setBrightnessOverride(FULL_BRIGHT);
        d.setBackgroundColor(0xA4070C14);
        d.setFlags(Display.TextDisplay.FLAG_SHADOW);
        d.setLineWidth(140);
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                new Quaternionf(),
                new Vector3f(0.34f, 0.34f, 0.34f),
                new Quaternionf()
        ));
        d.setViewRange(3.5f);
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
        d.setBackgroundColor(0xE8070C16);
        d.setFlags((byte) (Display.TextDisplay.FLAG_SHADOW | Display.TextDisplay.FLAG_ALIGN_LEFT));
        d.setLineWidth(760);
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                new Quaternionf(),
                new Vector3f(0.56f, 0.56f, 0.56f),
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
                new CustomModelData(List.of(), List.of(), List.of(),
                        NucleationShaderSource.uniformBoxColors(encodedColor)));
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
        if (level == null || entityIds.isEmpty()) {
            return;
        }
        int[] arr = toIntArray(entityIds);
        ClientboundRemoveEntitiesPacket pkt = new ClientboundRemoveEntitiesPacket(arr);
        Set<UUID> notified = new HashSet<>(textViewers.size() + shaderViewers.size());
        for (UUID id : textViewers) {
            if (notified.add(id)) {
                ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                if (p != null) {
                    p.connection.send(pkt);
                }
            }
        }
        for (UUID id : shaderViewers) {
            if (notified.add(id)) {
                ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                if (p != null) {
                    p.connection.send(pkt);
                }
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
        List<SynchedEntityData.DataValue<?>> allVals = entity.getEntityData().getNonDefaultValues();
        ClientboundSetEntityDataPacket dataPkt = allVals != null && !allVals.isEmpty()
                ? new ClientboundSetEntityDataPacket(entity.getId(), allVals)
                : null;
        for (ServerPlayer p : level.players()) {
            if (!viewerIds.contains(p.getUUID())) {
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
        for (ServerPlayer p : level.players()) {
            if (!viewerIds.contains(p.getUUID())) {
                continue;
            }
            if (excludeNewlyJoined != null && excludeNewlyJoined.contains(p)) {
                continue;
            }
            p.connection.send(pkt);
        }
    }

    private void sendSpawn(ServerPlayer p, Display entity) {
        p.connection.send(new ClientboundAddEntityPacket(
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
        List<SynchedEntityData.DataValue<?>> allVals = entity.getEntityData().getNonDefaultValues();
        if (allVals != null && !allVals.isEmpty()) {
            p.connection.send(new ClientboundSetEntityDataPacket(entity.getId(), allVals));
        }
    }

    private static int[] toIntArray(List<Integer> list) {
        int[] arr = new int[list.size()];
        for (int i = 0; i < arr.length; i++) {
            arr[i] = list.get(i);
        }
        return arr;
    }
}
