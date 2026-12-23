package io.schemat.nucleation.tick;

import java.lang.reflect.Method;
import java.util.Locale;
import java.util.Map;
import java.util.UUID;

/**
 * Canonical permission tree and optional reflection-based LuckPerms integration
 * shared by both Paper/Spigot and Fabric (zero compile-time LuckPerms dependency).
 *
 * <p>Supports:
 * <ul>
 *   <li>Granular permission nodes ({@code nucleation.use}, {@code nucleation.bind},
 *       {@code nucleation.speed}, {@code nucleation.debug}, {@code nucleation.lab},
 *       {@code nucleation.paste}, {@code nucleation.worker}, {@code nucleation.update},
 *       {@code nucleation.bypass.plot}, {@code nucleation.bypass.limits}, {@code nucleation.admin}).</li>
 *   <li>Per-rank dynamic limits via LuckPerms meta ({@code /lp group builder meta set nucleation.max-tps 200})
 *       OR numeric permission suffixes ({@code nucleation.limit.tps.200}).</li>
 * </ul>
 */
public final class NucleationPermissions {
    public static final String ADMIN         = "nucleation.admin";
    public static final String USE           = "nucleation.use";
    public static final String BIND          = "nucleation.bind";
    public static final String SPEED         = "nucleation.speed";
    public static final String DEBUG         = "nucleation.debug";
    public static final String LAB           = "nucleation.lab";
    public static final String PASTE         = "nucleation.paste";
    public static final String WORKER        = "nucleation.worker";
    public static final String UPDATE        = "nucleation.update";
    public static final String BYPASS_PLOT   = "nucleation.bypass.plot";
    public static final String BYPASS_LIMITS = "nucleation.bypass.limits";

    // LuckPerms meta keys (and matching nucleation.limit.<suffix>.<N> permission prefixes)
    public static final String META_MAX_REGIONS = "nucleation.max-regions";
    public static final String META_MAX_TPS     = "nucleation.max-tps";
    public static final String META_MAX_VOLUME  = "nucleation.max-volume";
    public static final String META_MAX_WARP    = "nucleation.max-warp";

    private static volatile boolean lpChecked = false;
    private static volatile Object lpApi = null;
    private static volatile Method lpGetUserManager = null;
    private static volatile Method lpGetUser = null;
    private static volatile Method lpGetCachedData = null;
    private static volatile Method lpGetMetaData = null;
    private static volatile Method lpGetPermissionData = null;
    private static volatile Method lpMetaGetValue = null;
    private static volatile Method lpCheckPerm = null;
    private static volatile Method lpPermGetMap = null;
    private static volatile Method lpTristateAsBoolean = null;
    private static volatile Method lpTristateAsNullableBool = null;

    private NucleationPermissions() {}

    /** Lazily detects LuckPerms at runtime via reflection (works identically on Paper, Spigot &amp; Fabric). */
    public static boolean isLuckPermsAvailable() {
        if (!lpChecked) {
            synchronized (NucleationPermissions.class) {
                if (!lpChecked) {
                    try {
                        Class<?> provider = Class.forName("net.luckperms.api.LuckPermsProvider");
                        Object api = provider.getMethod("get").invoke(null);
                        if (api != null) {
                            Method getUm = api.getClass().getMethod("getUserManager");
                            Object um = getUm.invoke(api);
                            Method getUser = um.getClass().getMethod("getUser", UUID.class);
                            Class<?> userClass = Class.forName("net.luckperms.api.model.user.User");
                            Method getCached = userClass.getMethod("getCachedData");
                            Class<?> cachedClass = Class.forName("net.luckperms.api.cacheddata.CachedDataManager");
                            Method getMeta = cachedClass.getMethod("getMetaData");
                            Method getPerm = cachedClass.getMethod("getPermissionData");
                            Class<?> metaClass = Class.forName("net.luckperms.api.cacheddata.CachedMetaData");
                            Method getVal = metaClass.getMethod("getMetaValue", String.class);
                            Class<?> permClass = Class.forName("net.luckperms.api.cacheddata.CachedPermissionData");
                            Method checkPerm = permClass.getMethod("checkPermission", String.class);
                            Method getMap = permClass.getMethod("getPermissionMap");
                            Class<?> triClass = Class.forName("net.luckperms.api.util.Tristate");
                            Method asBool = triClass.getMethod("asBoolean");
                            Method asNullBool = triClass.getMethod("asNullableBoolean");

                            lpGetUserManager = getUm;
                            lpGetUser = getUser;
                            lpGetCachedData = getCached;
                            lpGetMetaData = getMeta;
                            lpGetPermissionData = getPerm;
                            lpMetaGetValue = getVal;
                            lpCheckPerm = checkPerm;
                            lpPermGetMap = getMap;
                            lpTristateAsBoolean = asBool;
                            lpTristateAsNullableBool = asNullBool;
                            lpApi = api;
                        }
                    } catch (Throwable ignored) {
                        lpApi = null;
                    } finally {
                        lpChecked = true;
                    }
                }
            }
        }
        return lpApi != null;
    }

    /**
     * Checks a LuckPerms permission node directly for an online player UUID.
     * Returns {@code null} if LuckPerms is not installed or the node is unset (UNDEFINED),
     * letting callers fall back to vanilla OP level or Bukkit permissions.
     */
    public static Boolean checkLuckPermsTristate(UUID playerUuid, String node) {
        if (playerUuid == null || node == null || !isLuckPermsAvailable()) {
            return null;
        }
        try {
            Object um = lpGetUserManager.invoke(lpApi);
            Object user = lpGetUser.invoke(um, playerUuid);
            if (user == null) {
                return null;
            }
            Object cached = lpGetCachedData.invoke(user);
            Object permData = lpGetPermissionData.invoke(cached);
            Object tristate = lpCheckPerm.invoke(permData, node);
            return (Boolean) lpTristateAsNullableBool.invoke(tristate);
        } catch (Throwable ignored) {
            return null;
        }
    }

    /** Checks a LuckPerms node (returning {@code true} if explicitly granted, {@code false} otherwise). */
    public static boolean hasLuckPerms(UUID playerUuid, String node) {
        Boolean b = checkLuckPermsTristate(playerUuid, node);
        return Boolean.TRUE.equals(b);
    }

    /**
     * Reads a numeric rank limit for {@code playerUuid} from LuckPerms:
     * <ol>
     *   <li>LuckPerms meta key (e.g. {@code nucleation.max-tps = 200})</li>
     *   <li>Highest granted permission matching {@code permPrefix + "<number>"}
     *       (e.g. {@code nucleation.limit.tps.200})</li>
     *   <li>Otherwise returns {@code defaultValue}.</li>
     * </ol>
     */
    public static double getNumericLimit(UUID playerUuid, String metaKey, String permPrefix, double defaultValue) {
        if (playerUuid == null || !isLuckPermsAvailable()) {
            return defaultValue;
        }
        try {
            Object um = lpGetUserManager.invoke(lpApi);
            Object user = lpGetUser.invoke(um, playerUuid);
            if (user == null) {
                return defaultValue;
            }
            Object cached = lpGetCachedData.invoke(user);
            // 1. Check LuckPerms meta key first
            Object metaData = lpGetMetaData.invoke(cached);
            Object rawMeta = lpMetaGetValue.invoke(metaData, metaKey);
            if (rawMeta instanceof String s && !s.isBlank()) {
                try {
                    double parsed = Double.parseDouble(s.trim());
                    if (Double.isFinite(parsed) && parsed > 0.0) {
                        return parsed;
                    }
                } catch (NumberFormatException ignored) {}
            }
            // 2. Scan granted permission map for highest `permPrefix.<N>`
            Object permData = lpGetPermissionData.invoke(cached);
            @SuppressWarnings("unchecked")
            Map<String, Boolean> map = (Map<String, Boolean>) lpPermGetMap.invoke(permData);
            if (map != null && permPrefix != null && !permPrefix.isEmpty()) {
                String pfx = permPrefix.toLowerCase(Locale.ROOT);
                double best = -1.0;
                for (Map.Entry<String, Boolean> e : map.entrySet()) {
                    if (!Boolean.TRUE.equals(e.getValue())) continue;
                    String k = e.getKey().toLowerCase(Locale.ROOT);
                    if (k.startsWith(pfx)) {
                        try {
                            double v = Double.parseDouble(k.substring(pfx.length()));
                            if (Double.isFinite(v) && v > best) {
                                best = v;
                            }
                        } catch (NumberFormatException ignored) {}
                    }
                }
                if (best > 0.0) {
                    return best;
                }
            }
        } catch (Throwable ignored) {}
        return defaultValue;
    }

    public static int getMaxRegions(UUID playerUuid, int defaultMax) {
        return (int) Math.round(getNumericLimit(playerUuid, META_MAX_REGIONS, "nucleation.limit.regions.", defaultMax));
    }

    public static double getMaxTps(UUID playerUuid, double defaultMax) {
        return getNumericLimit(playerUuid, META_MAX_TPS, "nucleation.limit.tps.", defaultMax);
    }

    public static long getMaxVolume(UUID playerUuid, long defaultMax) {
        return Math.round(getNumericLimit(playerUuid, META_MAX_VOLUME, "nucleation.limit.volume.", defaultMax));
    }

    public static long getMaxWarpTicks(UUID playerUuid, long defaultMax) {
        return Math.round(getNumericLimit(playerUuid, META_MAX_WARP, "nucleation.limit.warp.", defaultMax));
    }
}
