package io.schemat.nucleation.tick.mixin;

import net.minecraft.world.entity.projectile.arrow.AbstractArrow;
import net.minecraft.world.level.block.state.BlockState;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Accessor;
import org.spongepowered.asm.mixin.gen.Invoker;

@Mixin(AbstractArrow.class)
public interface AbstractArrowAccessor {
    @Invoker("isInGround")
    boolean nucleation$isInGround();

    @Accessor("lastState")
    BlockState nucleation$getLastState();

    @Accessor("life")
    int nucleation$getLife();

    @Accessor("baseDamage")
    double nucleation$getBaseDamage();
}
