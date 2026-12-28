package io.schemat.nucleation.tick;

import net.minecraft.commands.CommandPermissionLevels;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.server.level.ServerPlayer;

/**
 * Fabric permission &amp; per-rank limit bridge backed by {@link NucleationPermissions}.
 *
 * <p>When LuckPerms Fabric is installed, checks granular {@code nucleation.*} permission
 * nodes and per-rank meta limits ({@code nucleation.max-tps}, {@code nucleation.max-volume},
 * {@code nucleation.max-warp}, {@code nucleation.max-regions}). When LuckPerms is absent,
 * falls back seamlessly to vanilla OP level 2 ({@code LEVEL_GAMEMASTERS}).
 */
public final class FabricPermissions {
    private static final java.util.function.Predicate<CommandSourceStack> OP_LEVEL_2 =
            Commands.hasPermission(CommandPermissionLevels.LEVEL_GAMEMASTERS);

    private FabricPermissions() {}

    public static boolean has(CommandSourceStack src, String node) {
        if (src == null) return false;
        ServerPlayer p = src.getPlayer();
        if (p == null) {
            return OP_LEVEL_2.test(src);
        }
        if (NucleationPermissions.isLuckPermsAvailable()) {
            Boolean admin = NucleationPermissions.checkLuckPermsTristate(p.getUUID(), NucleationPermissions.ADMIN);
            if (Boolean.TRUE.equals(admin)) {
                return true;
            }
            Boolean specific = NucleationPermissions.checkLuckPermsTristate(p.getUUID(), node);
            if (specific != null) {
                return specific;
            }
        }
        return OP_LEVEL_2.test(src);
    }

    public static boolean has(ServerPlayer p, String node) {
        if (p == null) return false;
        if (NucleationPermissions.isLuckPermsAvailable()) {
            Boolean admin = NucleationPermissions.checkLuckPermsTristate(p.getUUID(), NucleationPermissions.ADMIN);
            if (Boolean.TRUE.equals(admin)) return true;
            Boolean specific = NucleationPermissions.checkLuckPermsTristate(p.getUUID(), node);
            if (specific != null) return specific;
        }
        return p.level().getServer().getPlayerList().isOp(p.nameAndId());
    }

    public static boolean bypassesLimits(CommandSourceStack src) {
        if (src == null) return true;
        ServerPlayer p = src.getPlayer();
        if (p == null) return true;
        if (NucleationPermissions.isLuckPermsAvailable()) {
            if (NucleationPermissions.hasLuckPerms(p.getUUID(), NucleationPermissions.ADMIN)
                    || NucleationPermissions.hasLuckPerms(p.getUUID(), NucleationPermissions.BYPASS_LIMITS)) {
                return true;
            }
            // If LuckPerms is active and player is NOT OP, enforce their LuckPerms rank limits
            if (!p.level().getServer().getPlayerList().isOp(p.nameAndId())) {
                return false;
            }
        }
        return OP_LEVEL_2.test(src);
    }

    public static double maxTps(CommandSourceStack src) {
        ServerPlayer p = src.getPlayer();
        if (p == null || bypassesLimits(src)) return 2_000_000.0;
        return NucleationPermissions.getMaxTps(p.getUUID(), NucleationConfig.get().defaultMaxTps);
    }

    public static long maxVolume(CommandSourceStack src) {
        ServerPlayer p = src.getPlayer();
        long hard = NucleationConfig.get().maxRegionVolume;
        if (p == null || bypassesLimits(src)) return hard;
        return Math.min(hard, NucleationPermissions.getMaxVolume(p.getUUID(), NucleationConfig.get().defaultMaxVolume));
    }

    public static long maxWarpTicks(CommandSourceStack src) {
        ServerPlayer p = src.getPlayer();
        long hard = NucleationConfig.get().maxWarpTicks;
        if (p == null || bypassesLimits(src)) return hard;
        return Math.min(hard, NucleationPermissions.getMaxWarpTicks(p.getUUID(), NucleationConfig.get().defaultMaxWarp));
    }
}
