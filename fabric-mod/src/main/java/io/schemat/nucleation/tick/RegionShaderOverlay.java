package io.schemat.nucleation.tick;

import com.mojang.math.Transformation;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import net.minecraft.core.component.DataComponents;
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
 * Packet-only {@link Display.ItemDisplay} containment-field shader overlay for one
 * bound Nucleation region. Never saved to chunk NBT and zero world pollution.
 */
final class RegionShaderOverlay {
    private static final Identifier MODEL_ID = Identifier.fromNamespaceAndPath("nucleation", "region_field");
    private static final Brightness SHADER_BRIGHTNESS = new Brightness(15, 13);

    private final BoundingBox box;
    private final Set<UUID> viewers = new HashSet<>();
    private Display.ItemDisplay entity;
    private int style = NucleationPackServer.STYLE_FIELD;
    private int lastEncodedColor = -1;

    RegionShaderOverlay(BoundingBox box) {
        this.box = box;
    }

    public int getStyle() {
        return style;
    }

    public String getStyleName() {
        return switch (style) {
            case NucleationPackServer.STYLE_FIELD -> "field";
            case NucleationPackServer.STYLE_FRAME -> "frame";
            case NucleationPackServer.STYLE_GRID -> "grid";
            default -> "off";
        };
    }

    public void setStyle(int newStyle, ServerLevel level) {
        if (this.style == newStyle) {
            return;
        }
        this.style = newStyle;
        this.lastEncodedColor = -1;
        if (newStyle == NucleationPackServer.STYLE_OFF && level != null) {
            destroy(level);
        }
    }

    public void tick(ServerLevel level, int tier, boolean warping, boolean paused) {
        if (style == NucleationPackServer.STYLE_OFF || !NucleationPackServer.isReady()) {
            if (!viewers.isEmpty()) {
                destroy(level);
            }
            return;
        }
        int stateCode = paused
                ? NucleationPackServer.STATE_PAUSED
                : (warping ? NucleationPackServer.STATE_WARPING : tier);
        int encoded = NucleationPackServer.encodeColor(style, stateCode, 15);

        ensureEntity(level);
        boolean metadataChanged = false;
        if (encoded != lastEncodedColor) {
            lastEncodedColor = encoded;
            entity.setItemStack(buildShaderItem(encoded));
            metadataChanged = true;
        }

        BoundingBox viewBox = box.inflatedBy(160);
        Set<UUID> shouldSee = new HashSet<>();
        for (ServerPlayer player : level.players()) {
            if (NucleationPackServer.hasPackLoaded(player.getUUID()) && viewBox.isInside(player.blockPosition())) {
                shouldSee.add(player.getUUID());
            }
        }

        // Remove from players who moved out of range or disconnected.
        if (!viewers.isEmpty()) {
            var it = viewers.iterator();
            while (it.hasNext()) {
                UUID id = it.next();
                if (!shouldSee.contains(id)) {
                    it.remove();
                    ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                    if (p != null) {
                        p.connection.send(new ClientboundRemoveEntitiesPacket(entity.getId()));
                    }
                }
            }
        }

        List<SynchedEntityData.DataValue<?>> allData = entity.getEntityData().getNonDefaultValues();
        for (ServerPlayer player : level.players()) {
            UUID id = player.getUUID();
            if (!shouldSee.contains(id)) {
                continue;
            }
            if (viewers.add(id)) {
                player.connection.send(new ClientboundAddEntityPacket(
                        entity.getId(),
                        entity.getUUID(),
                        entity.getX(),
                        entity.getY(),
                        entity.getZ(),
                        0.0f,
                        0.0f,
                        entity.getType(),
                        0,
                        Vec3.ZERO,
                        0.0
                ));
                if (allData != null && !allData.isEmpty()) {
                    player.connection.send(new ClientboundSetEntityDataPacket(entity.getId(), allData));
                }
            } else if (metadataChanged && allData != null && !allData.isEmpty()) {
                player.connection.send(new ClientboundSetEntityDataPacket(entity.getId(), allData));
            }
        }
    }

    public void destroy(ServerLevel level) {
        if (entity != null && level != null && !viewers.isEmpty()) {
            ClientboundRemoveEntitiesPacket pkt = new ClientboundRemoveEntitiesPacket(entity.getId());
            for (UUID id : viewers) {
                ServerPlayer p = level.getServer().getPlayerList().getPlayer(id);
                if (p != null) {
                    p.connection.send(pkt);
                }
            }
        }
        viewers.clear();
        entity = null;
        lastEncodedColor = -1;
    }

    private void ensureEntity(ServerLevel level) {
        if (entity != null) {
            return;
        }
        Display.ItemDisplay d = new Display.ItemDisplay(EntityTypes.ITEM_DISPLAY, level);
        double cx = box.minX() + box.getXSpan() * 0.5;
        double cy = box.minY() + box.getYSpan() * 0.5;
        double cz = box.minZ() + box.getZSpan() * 0.5;
        d.setPos(cx, cy, cz);
        d.setItemTransform(ItemDisplayContext.NONE);
        d.setBrightnessOverride(SHADER_BRIGHTNESS);
        d.setTransformation(new Transformation(
                new Vector3f(0.0f, 0.0f, 0.0f),
                new Quaternionf(),
                new Vector3f(box.getXSpan() + 0.04f, box.getYSpan() + 0.04f, box.getZSpan() + 0.04f),
                new Quaternionf()
        ));
        d.setViewRange(8.0f);
        d.setWidth(0.0f);
        d.setHeight(0.0f);
        d.setShadowRadius(0.0f);
        d.setShadowStrength(0.0f);
        this.entity = d;
    }

    private static ItemStack buildShaderItem(int encodedColor) {
        ItemStack stack = new ItemStack(Items.PAPER);
        stack.set(DataComponents.ITEM_MODEL, MODEL_ID);
        stack.set(DataComponents.CUSTOM_MODEL_DATA, new CustomModelData(
                List.of(),
                List.of(),
                List.of(),
                List.of(encodedColor)
        ));
        return stack;
    }
}
