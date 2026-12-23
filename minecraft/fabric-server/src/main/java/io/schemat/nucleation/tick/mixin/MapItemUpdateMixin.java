package io.schemat.nucleation.tick.mixin;

import io.schemat.nucleation.tick.MapDisplaySyncer;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.item.MapItem;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.saveddata.maps.MapItemSavedData;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Skips redundant vanilla {@link MapItem#update} 20 Hz full-map rescans when a
 * map's entire 128x128 footprint is actively managed by a Nucleation region's
 * incremental {@link MapDisplaySyncer} (e.g. a player or Carpet bot holding
 * an animated map-art display). {@code MapItemSavedData.tickCarriedBy} still
 * runs normally so player markers, item-frame markers, and initial syncs are
 * unaffected.
 */
@Mixin(MapItem.class)
public abstract class MapItemUpdateMixin {
    @Inject(method = "update", at = @At("HEAD"), cancellable = true)
    private void nucleation$skipFullyManagedMapUpdate(
            Level level,
            Entity viewer,
            MapItemSavedData data,
            CallbackInfo ci
    ) {
        if (data != null && MapDisplaySyncer.isFullyManagedMap(data)) {
            ci.cancel();
        }
    }
}
