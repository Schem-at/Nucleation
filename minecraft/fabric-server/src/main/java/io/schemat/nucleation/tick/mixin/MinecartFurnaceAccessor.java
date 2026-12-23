package io.schemat.nucleation.tick.mixin;

import net.minecraft.world.entity.vehicle.minecart.MinecartFurnace;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Accessor;

@Mixin(MinecartFurnace.class)
public interface MinecartFurnaceAccessor {
    @Accessor("fuel")
    int nucleation$getFuel();
}
