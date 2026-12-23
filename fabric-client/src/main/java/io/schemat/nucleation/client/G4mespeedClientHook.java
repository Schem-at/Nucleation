package io.schemat.nucleation.client;

import net.fabricmc.loader.api.FabricLoader;

import java.lang.reflect.Field;
import java.lang.reflect.Method;

/**
 * Optional zero-dependency reflection hook into G4mespeed 1.6.1 on the client.
 *
 * <p>Smooth piston interpolation hooks automatically via Mixin priority ordering
 * ({@link io.schemat.nucleation.client.mixin.PistonMovingBlockEntityMixin}
 * feeds each region's local {@code partialTick} straight into G4mespeed's
 * {@code GSPistonMovingBlockEntityMixin}). This hook additionally reads
 * G4mespeed's {@code cShiftPitch} client setting so positional sounds inside
 * slow-mo regions respect the player's G4mespeed audio preference.
 */
public final class G4mespeedClientHook {
    private static final boolean LOADED = FabricLoader.getInstance().isModLoaded("g4mespeed");

    private static volatile boolean initialized = false;
    private static volatile Method getInstanceMethod;
    private static volatile Method getTpsModuleMethod;
    private static volatile Field shiftPitchField;
    private static volatile Method settingGetMethod;

    private G4mespeedClientHook() {}

    public static boolean isG4mespeedLoaded() {
        return LOADED;
    }

    public static void init() {
        if (initialized || !LOADED) {
            return;
        }
        initialized = true;
        try {
            Class<?> ctrlCls = Class.forName("com.g4mesoft.core.client.GSClientController");
            getInstanceMethod = ctrlCls.getMethod("getInstance");
            getTpsModuleMethod = ctrlCls.getMethod("getTpsModule");
            Class<?> tpsCls = Class.forName("com.g4mesoft.module.tps.GSTpsModule");
            shiftPitchField = tpsCls.getField("cShiftPitch");
            settingGetMethod = shiftPitchField.getType().getMethod("get");
        } catch (ReflectiveOperationException e) {
            NucleationClientMod.LOGGER.warn(
                    "[nucleation-client] G4mespeed detected, but optional setting hook unavailable ({}).",
                    e.getMessage());
        }
    }

    public static boolean isShiftPitchEnabled() {
        if (!LOADED || settingGetMethod == null) {
            return false;
        }
        try {
            Object ctrl = getInstanceMethod.invoke(null);
            if (ctrl == null) {
                return false;
            }
            Object tpsMod = getTpsModuleMethod.invoke(ctrl);
            if (tpsMod == null) {
                return false;
            }
            Object setting = shiftPitchField.get(tpsMod);
            if (setting == null) {
                return false;
            }
            Object val = settingGetMethod.invoke(setting);
            return Boolean.TRUE.equals(val);
        } catch (ReflectiveOperationException ignored) {
            return false;
        }
    }
}
