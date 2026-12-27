package io.schemat.nucleation.tick;

import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.Collection;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import java.util.logging.Level;
import org.bukkit.Bukkit;
import org.bukkit.Location;
import org.bukkit.World;
import org.bukkit.entity.Player;

/**
 * Optional zero-compile-dependency reflection bridge for **PlotSquared v7**.
 *
 * <p>Provides:
 * <ul>
 *   <li>Plot boundary &amp; ownership checks so non-admin players can only bind/control
 *       Nucleation regions strictly inside plots they own or are trusted/added on.</li>
 *   <li>One-command plot auto-binding ({@code /nuc bind} with no WorldEdit selection
 *       automatically binds the player's current plot, including merged mega-plots!).</li>
 *   <li>Automatic PlotSquared EventBus lifecycle hooks: {@code /plot clear} and
 *       {@code /plot delete} cleanly unbind any overlapping Nucleation regions so zero
 *       zombie simulations or pinned displays remain behind.</li>
 * </ul>
 */
public final class PlotSquaredHook {
    public record PlotBounds(String plotId, IntBox box) {}

    private static volatile boolean available = false;
    private static volatile Object plotApiInstance = null;

    private static Method apiGetPlotAreas;      // PlotAPI.getPlotAreas(String)
    private static Method areaGetRegion;        // PlotArea.getRegion() -> CuboidRegion
    private static Method locAtMethod;          // com.plotsquared.core.location.Location.at(String, int, int, int)
    private static Method locGetPlotAbs;        // Location.getPlotAbs()
    private static Method locGetOwnedPlotAbs;   // Location.getOwnedPlotAbs()
    private static Method locIsPlotArea;        // Location.isPlotArea()
    private static Method plotGetId;            // Plot.getId()
    private static Method plotIsOwner;          // Plot.isOwner(UUID)
    private static Method plotIsAdded;          // Plot.isAdded(UUID)
    private static Method plotGetTrusted;       // Plot.getTrusted()
    private static Method plotGetRegions;       // Plot.getRegions() -> Set<CuboidRegion>
    private static Method plotGetArea;          // Plot.getArea()
    private static Method plotGetConnected;     // Plot.getConnectedPlots()

    private PlotSquaredHook() {}

    public static boolean isAvailable() {
        return available;
    }

    /** Initialize PlotSquared v7 hook & register PlotClearEvent / PlotDeleteEvent listener if installed. */
    public static void init(NucleationSpigotPlugin plugin) {
        if (Bukkit.getPluginManager().getPlugin("PlotSquared") == null) {
            available = false;
            return;
        }
        try {
            Class<?> apiClass = Class.forName("com.plotsquared.core.PlotAPI");
            Object api = apiClass.getDeclaredConstructor().newInstance();

            apiGetPlotAreas = apiClass.getMethod("getPlotAreas", String.class);
            areaGetRegion = Class.forName("com.plotsquared.core.plot.PlotArea").getMethod("getRegion");

            Class<?> locClass = Class.forName("com.plotsquared.core.location.Location");
            locAtMethod = locClass.getMethod("at", String.class, int.class, int.class, int.class);
            locGetPlotAbs = locClass.getMethod("getPlotAbs");
            try {
                locGetOwnedPlotAbs = locClass.getMethod("getOwnedPlotAbs");
            } catch (NoSuchMethodException e) {
                locGetOwnedPlotAbs = locGetPlotAbs;
            }
            locIsPlotArea = locClass.getMethod("isPlotArea");

            Class<?> plotClass = Class.forName("com.plotsquared.core.plot.Plot");
            plotGetId = plotClass.getMethod("getId");
            plotIsOwner = plotClass.getMethod("isOwner", UUID.class);
            plotIsAdded = plotClass.getMethod("isAdded", UUID.class);
            plotGetTrusted = plotClass.getMethod("getTrusted");
            plotGetRegions = plotClass.getMethod("getRegions");
            plotGetArea = plotClass.getMethod("getArea");
            try {
                plotGetConnected = plotClass.getMethod("getConnectedPlots");
            } catch (NoSuchMethodException ignored) {
                plotGetConnected = null;
            }

            plotApiInstance = api;
            available = true;
            registerLifecycleListeners(plugin, apiClass, api);
            plugin.getLogger().info("Detected PlotSquared — enabled plot-bound enforcement, auto-plot bind, and /plot clear auto-unbind.");
        } catch (Throwable t) {
            available = false;
            plugin.getLogger().warning("PlotSquared detected but hook failed (" + t.getMessage() + "); plot bounds are NOT enforced.");
        }
    }

    /**
     * Checks whether {@code world} at ({@code x, y, z}) lies inside a PlotSquared plot world.
     */
    public static boolean isInPlotWorld(World world, int x, int y, int z) {
        if (!available || world == null) return false;
        try {
            Object psLoc = locAtMethod.invoke(null, world.getName(), x, y, z);
            return Boolean.TRUE.equals(locIsPlotArea.invoke(psLoc));
        } catch (Throwable ignored) {
            return false;
        }
    }

    /**
     * Returns the bounding box of the PlotSquared plot the player is currently standing in
     * (supporting merged mega-plots), or {@code null} if not standing inside a plot.
     */
    public static PlotBounds getCurrentPlotBounds(Player player) {
        if (!available || player == null) return null;
        Location loc = player.getLocation();
        World world = loc.getWorld();
        if (world == null) return null;
        try {
            Object psLoc = locAtMethod.invoke(null, world.getName(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ());
            Object plot = locGetOwnedPlotAbs.invoke(psLoc);
            if (plot == null) {
                plot = locGetPlotAbs.invoke(psLoc);
            }
            if (plot == null) return null;
            IntBox box = extractPlotBoundingBox(plot, world);
            if (box == null) return null;
            Object id = plotGetId.invoke(plot);
            String safeId = id != null ? ("plot_" + id.toString().replace(';', '_').replace(',', '_')) : "plot";
            return new PlotBounds(safeId, box);
        } catch (Throwable ignored) {
            return null;
        }
    }

    /**
     * Validates that {@code player} is allowed to bind or modify {@code box} in {@code world}
     * under PlotSquared rules. Returns {@code null} if allowed, or a user-facing error reason if denied.
     */
    public static String checkBoxAccess(Player player, World world, IntBox box, SpigotConfig cfg) {
        if (!available || cfg == null || !cfg.plotSquaredEnabled || !cfg.plotEnforceBounds || player == null || world == null) {
            return null;
        }
        if (player.hasPermission(NucleationPermissions.ADMIN) || player.hasPermission(NucleationPermissions.BYPASS_PLOT)) {
            return null;
        }
        return checkPlots(player, world, box, cfg).refusal();
    }

    /** Checks every column of {@code box}. If PlotSquared cannot answer, the player is refused. */
    private static PlotCoverage.Result checkPlots(Player player, World world, IntBox box, SpigotConfig cfg) {
        int y = (int) (((long) box.minY() + box.maxY()) / 2);
        UUID uuid = player.getUniqueId();
        try {
            return PlotCoverage.check(
                    new PlotCoverage.Rect(box.minX(), box.minZ(), box.maxX(), box.maxZ()),
                    new PlotCoverage.Lookup() {
                        @Override
                        public Collection<PlotCoverage.Rect> areas() throws Exception {
                            List<PlotCoverage.Rect> areas = new ArrayList<>();
                            for (Object area : (Collection<?>) apiGetPlotAreas.invoke(plotApiInstance, world.getName())) {
                                areas.add(columnsOf(areaGetRegion.invoke(area)));
                            }
                            return areas;
                        }

                        @Override
                        public PlotCoverage.Plot plotAt(int x, int z) throws Exception {
                            Object plot = locGetPlotAbs.invoke(locAtMethod.invoke(null, world.getName(), x, y, z));
                            if (plot == null) {
                                return null;
                            }
                            if (!canPlayerUsePlot(plot, uuid, cfg.plotAllowMembers)) {
                                return new PlotCoverage.Plot("You are not an owner or trusted member of PlotSquared plot "
                                        + plotGetId.invoke(plot) + ".", List.of());
                            }
                            List<PlotCoverage.Rect> regions = new ArrayList<>();
                            for (Object region : (Collection<?>) plotGetRegions.invoke(plot)) {
                                regions.add(columnsOf(region));
                            }
                            return new PlotCoverage.Plot(null, regions);
                        }
                    });
        } catch (Exception | LinkageError e) {
            Bukkit.getLogger().log(Level.WARNING, "[Nucleation] Could not check PlotSquared plots", e);
            return new PlotCoverage.Result("Could not check the PlotSquared plots here; see the server log.", true);
        }
    }

    /** The X and Z extent of a WorldEdit CuboidRegion. */
    private static PlotCoverage.Rect columnsOf(Object region) throws ReflectiveOperationException {
        Object min = region.getClass().getMethod("getMinimumPoint").invoke(region);
        Object max = region.getClass().getMethod("getMaximumPoint").invoke(region);
        return new PlotCoverage.Rect(coordinate(min, 'x'), coordinate(min, 'z'), coordinate(max, 'x'), coordinate(max, 'z'));
    }

    /** Reads {@code x()}, {@code y()} or {@code z()} of a BlockVector3, by its older name if need be. */
    private static int coordinate(Object vector, char axis) throws ReflectiveOperationException {
        Method m;
        try {
            m = vector.getClass().getMethod(String.valueOf(axis));
        } catch (NoSuchMethodException e) {
            m = vector.getClass().getMethod("getBlock" + Character.toUpperCase(axis));
        }
        return (Integer) m.invoke(vector);
    }

    /**
     * Validates that {@code player} is allowed to control an existing region (rate, warp, pause, probes, HUD pin, etc.).
     * Returns {@code null} if allowed, or an error message if denied.
     */
    public static String checkRegionControl(Player player, SpigotRegionEngine region, SpigotConfig cfg) {
        if (player == null || region == null) return null;
        if (player.hasPermission(NucleationPermissions.ADMIN) || player.hasPermission(NucleationPermissions.BYPASS_PLOT)) {
            return null;
        }
        World w = region.getWorld();
        if (w == null) return null;
        IntBox box = region.getBox();
        boolean onlyPlots;
        if (available && cfg != null && cfg.plotSquaredEnabled && cfg.plotEnforceBounds) {
            PlotCoverage.Result plots = checkPlots(player, w, box, cfg);
            if (plots.refusal() != null) {
                return plots.refusal();
            }
            onlyPlots = plots.onlyPlots();
        } else {
            onlyPlots = isInPlotWorld(w, box.minX(), box.minY(), box.minZ());
        }
        // Where plots do not decide: if region has an explicit owner, enforce owner match
        if (!onlyPlots) {
            UUID owner = region.getOwnerUuid();
            if (owner != null && !owner.equals(player.getUniqueId())) {
                return "Region '" + region.getName() + "' is owned by another player.";
            }
        }
        return null;
    }

    /** Throws unless {@code player} may control {@code region}. The console, a null player, always may. */
    static void requireRegionControl(Player player, SpigotRegionEngine region, SpigotConfig cfg) {
        String denied = checkRegionControl(player, region, cfg);
        if (denied != null) {
            throw new SecurityException(denied);
        }
    }

    private static boolean canPlayerUsePlot(Object plot, UUID uuid, boolean allowMembers) throws Exception {
        if (Boolean.TRUE.equals(plotIsOwner.invoke(plot, uuid))) {
            return true;
        }
        if (allowMembers) {
            return Boolean.TRUE.equals(plotIsAdded.invoke(plot, uuid));
        }
        @SuppressWarnings("unchecked")
        Set<UUID> trusted = (Set<UUID>) plotGetTrusted.invoke(plot);
        return trusted != null && trusted.contains(uuid);
    }

    private static IntBox extractPlotBoundingBox(Object plot, World world) {
        try {
            @SuppressWarnings("unchecked")
            Collection<?> regions = (Collection<?>) plotGetRegions.invoke(plot);
            if (regions == null || regions.isEmpty()) return null;
            int minX = Integer.MAX_VALUE, minY = Integer.MAX_VALUE, minZ = Integer.MAX_VALUE;
            int maxX = Integer.MIN_VALUE, maxY = Integer.MIN_VALUE, maxZ = Integer.MIN_VALUE;
            for (Object reg : regions) {
                Object minPt = reg.getClass().getMethod("getMinimumPoint").invoke(reg);
                Object maxPt = reg.getClass().getMethod("getMaximumPoint").invoke(reg);
                int rMinX = coordinate(minPt, 'x');
                int rMinY = coordinate(minPt, 'y');
                int rMinZ = coordinate(minPt, 'z');
                int rMaxX = coordinate(maxPt, 'x');
                int rMaxY = coordinate(maxPt, 'y');
                int rMaxZ = coordinate(maxPt, 'z');
                minX = Math.min(minX, rMinX);
                minY = Math.min(minY, rMinY);
                minZ = Math.min(minZ, rMinZ);
                maxX = Math.max(maxX, rMaxX);
                maxY = Math.max(maxY, rMaxY);
                maxZ = Math.max(maxZ, rMaxZ);
            }
            if (minX > maxX) return null;
            minY = Math.max(world.getMinHeight(), minY);
            maxY = Math.min(world.getMaxHeight() - 1, maxY);
            return new IntBox(minX, minY, minZ, maxX, maxY, maxZ);
        } catch (Throwable ignored) {
            return null;
        }
    }

    /**
     * Dynamically hooks PlotSquared's Guava EventBus (if available) to automatically
     * unbind any Nucleation regions inside a plot when `/plot clear` or `/plot delete` runs.
     */
    private static void registerLifecycleListeners(NucleationSpigotPlugin plugin, Class<?> apiClass, Object api) {
        try {
            // Check if Guava @Subscribe is present (bundled by PlotSquared v7)
            Class.forName("com.google.common.eventbus.Subscribe");
            Object listener = new PlotLifecycleListener(plugin);
            apiClass.getMethod("registerListener", Object.class).invoke(api, listener);
        } catch (Throwable t) {
            plugin.getLogger().fine("PlotSquared EventBus listener skipped: " + t.getMessage());
        }
    }

    /**
     * Public listener class subscribed to PlotSquared's Guava EventBus.
     * Uses reflection on incoming event objects so zero PlotSquared classes are required at compile time.
     */
    public static final class PlotLifecycleListener {
        private final NucleationSpigotPlugin plugin;

        PlotLifecycleListener(NucleationSpigotPlugin plugin) {
            this.plugin = plugin;
        }

        @com.google.common.eventbus.Subscribe
        public void onPlotEvent(Object event) {
            if (event == null || !plugin.getPluginConfig().plotAutoUnbindOnClear) return;
            String simple = event.getClass().getSimpleName();
            if (!"PlotClearEvent".equals(simple)
                    && !"PlotDeleteEvent".equals(simple)
                    && !"PlotUnlinkEvent".equals(simple)) {
                return;
            }
            try {
                Object plot = event.getClass().getMethod("getPlot").invoke(event);
                if (plot == null) return;
                Object area = plotGetArea.invoke(plot);
                String worldName = area != null ? String.valueOf(area.getClass().getMethod("getWorldName").invoke(area)) : null;
                if (worldName == null) return;
                World world = Bukkit.getWorld(worldName);
                if (world == null) return;
                IntBox plotBox = extractPlotBoundingBox(plot, world);
                if (plotBox == null) return;

                Bukkit.getScheduler().runTask(plugin, () -> {
                    int removed = SpigotRegionManager.unbindOverlapping(plugin, worldName, plotBox);
                    if (removed > 0) {
                        plugin.getLogger().info("Auto-unbound " + removed
                                + " Nucleation region(s) due to PlotSquared " + simple + " in " + worldName);
                    }
                });
            } catch (Throwable ignored) {}
        }
    }
}
