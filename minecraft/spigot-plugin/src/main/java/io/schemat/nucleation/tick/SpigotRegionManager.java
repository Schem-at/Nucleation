package io.schemat.nucleation.tick;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.reflect.TypeToken;
import java.io.IOException;
import java.io.Reader;
import java.lang.reflect.Type;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collection;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.logging.Level;
import net.md_5.bungee.api.ChatColor;
import net.md_5.bungee.api.ChatMessageType;
import net.md_5.bungee.api.chat.TextComponent;
import org.bukkit.Bukkit;
import org.bukkit.Location;
import org.bukkit.World;
import org.bukkit.entity.Player;

/** Registry, tick scheduler, ActionBar HUD, and JSON persistence for bound Spigot regions. */
public final class SpigotRegionManager {
    private static final Gson GSON = new GsonBuilder().setPrettyPrinting().create();
    private static final Type LIST_TYPE = new TypeToken<List<SavedRegion>>() {}.getType();

    private static final Map<String, SpigotRegionEngine> REGIONS = new LinkedHashMap<>();
    /**
     * Saved regions that are not bound, because their world is not loaded or binding failed. They
     * are written back on every save so that a temporary problem does not erase them.
     */
    private static final List<SavedRegion> UNRESTORED = new ArrayList<>();
    private static volatile SpigotRegionEngine[] REGION_ARRAY = new SpigotRegionEngine[0];
    private static final Set<UUID> HUD_SUBSCRIBERS = ConcurrentHashMap.newKeySet();
    private static final ThreadLocal<Boolean> FLUSHING = ThreadLocal.withInitial(() -> Boolean.FALSE);
    private static final ThreadLocal<Boolean> REGION_RANDOM_TICKING = ThreadLocal.withInitial(() -> Boolean.FALSE);
    private static long hudTick = 0;

    private SpigotRegionManager() {}

    private static void rebuildArray() {
        REGION_ARRAY = REGIONS.values().toArray(SpigotRegionEngine[]::new);
    }

    public static void beginFlush() { FLUSHING.set(Boolean.TRUE); }
    public static void endFlush() { FLUSHING.set(Boolean.FALSE); }
    public static boolean isFlushing() { return Boolean.TRUE.equals(FLUSHING.get()); }
    public static void beginRegionRandomTick() { REGION_RANDOM_TICKING.set(Boolean.TRUE); }
    public static void endRegionRandomTick() { REGION_RANDOM_TICKING.set(Boolean.FALSE); }
    public static boolean isRegionRandomTicking() { return Boolean.TRUE.equals(REGION_RANDOM_TICKING.get()); }

    public static boolean toggleHud(UUID id) {
        if (!HUD_SUBSCRIBERS.add(id)) {
            HUD_SUBSCRIBERS.remove(id);
            return false;
        }
        return true;
    }

    public static void setHud(UUID id, boolean enabled) {
        if (enabled) HUD_SUBSCRIBERS.add(id);
        else HUD_SUBSCRIBERS.remove(id);
    }

    public static SpigotRegionEngine findContaining(World world, int x, int y, int z) {
        SpigotRegionEngine[] arr = REGION_ARRAY;
        if (arr.length == 0 || world == null) return null;
        String wn = world.getName();
        for (SpigotRegionEngine r : arr) {
            if (r.getWorldName().equals(wn) && r.contains(x, y, z)) {
                return r;
            }
        }
        return null;
    }

    public static SpigotRegionEngine findContainingWithHalo(World world, int x, int y, int z) {
        SpigotRegionEngine[] arr = REGION_ARRAY;
        if (arr.length == 0 || world == null) return null;
        String wn = world.getName();
        for (SpigotRegionEngine r : arr) {
            if (r.getWorldName().equals(wn) && r.containsWithHalo(x, y, z)) {
                return r;
            }
        }
        return null;
    }

    /** Forward an external block update to EVERY region whose 2-block halo covers it. */
    public static void onExternalSetBlock(
            World world, int wx, int wy, int wz, org.bukkit.block.data.BlockData data
    ) {
        SpigotRegionEngine[] arr = REGION_ARRAY;
        if (arr.length == 0 || world == null) return;
        String wn = world.getName();
        for (SpigotRegionEngine r : arr) {
            if (r.getWorldName().equals(wn) && r.containsWithHalo(wx, wy, wz)) {
                r.onExternalSetBlock(wx, wy, wz, data);
            }
        }
    }

    /** Forward a deduplicated external physics update to regions whose outer 2-block halo covers it. */
    public static void onExternalHaloPhysics(
            World world, int wx, int wy, int wz, org.bukkit.block.data.BlockData data
    ) {
        SpigotRegionEngine[] arr = REGION_ARRAY;
        if (arr.length == 0 || world == null) return;
        String wn = world.getName();
        for (SpigotRegionEngine r : arr) {
            if (r.getWorldName().equals(wn) && r.containsWithHalo(wx, wy, wz) && !r.contains(wx, wy, wz)) {
                r.onExternalHaloPhysics(wx, wy, wz, data);
            }
        }
    }

    /** Sync an externally modified container (interior or halo) into every overlapping region. */
    public static void onExternalContainerChanged(
            World world, int wx, int wy, int wz, boolean notifyPlayer
    ) {
        SpigotRegionEngine[] arr = REGION_ARRAY;
        if (arr.length == 0 || world == null) return;
        String wn = world.getName();
        for (SpigotRegionEngine r : arr) {
            if (r.getWorldName().equals(wn) && r.containsWithHalo(wx, wy, wz)) {
                r.syncContainerFromWorld(world, wx, wy, wz, notifyPlayer && r.contains(wx, wy, wz));
            }
        }
    }

    /** Forward a boundary-face change flushed by {@code source} to any other region whose halo covers it. */
    public static void onRegionBoundaryChanged(
            World world, int wx, int wy, int wz, org.bukkit.block.data.BlockData data, SpigotRegionEngine source
    ) {
        SpigotRegionEngine[] arr = REGION_ARRAY;
        if (arr.length <= 1 || world == null) return;
        String wn = world.getName();
        for (SpigotRegionEngine r : arr) {
            if (r != source && r.getWorldName().equals(wn) && r.containsWithHalo(wx, wy, wz)) {
                r.onExternalSetBlock(wx, wy, wz, data);
            }
        }
    }

    /** Forward a halo container change flushed by {@code source} to any other region whose halo covers it. */
    public static void onRegionContainerChanged(
            World world, int wx, int wy, int wz, SpigotRegionEngine source
    ) {
        SpigotRegionEngine[] arr = REGION_ARRAY;
        if (arr.length <= 1 || world == null) return;
        String wn = world.getName();
        for (SpigotRegionEngine r : arr) {
            if (r != source && r.getWorldName().equals(wn) && r.containsWithHalo(wx, wy, wz)) {
                r.syncContainerFromWorld(world, wx, wy, wz, false);
            }
        }
    }

    /** Whether a region other than {@code except} wants this chunk kept loaded. */
    static boolean isChunkKeptLoaded(World world, int cx, int cz, SpigotRegionEngine except) {
        for (SpigotRegionEngine r : REGIONS.values()) {
            IntBox b = r.getBox();
            if (r != except && r.isKeepLoaded() && r.getWorldName().equals(world.getName())
                    && cx >= b.minX() >> 4 && cx <= b.maxX() >> 4
                    && cz >= b.minZ() >> 4 && cz <= b.maxZ() >> 4) {
                return true;
            }
        }
        return false;
    }

    public static int countOwnedBy(UUID ownerUuid) {
        if (ownerUuid == null) return 0;
        int n = 0;
        for (SpigotRegionEngine r : REGIONS.values()) {
            if (ownerUuid.equals(r.getOwnerUuid())) n++;
        }
        return n;
    }

    public static int unbindOverlapping(NucleationSpigotPlugin plugin, String worldName, IntBox area) {
        if (worldName == null || area == null) return 0;
        List<String> toRemove = new ArrayList<>();
        for (SpigotRegionEngine r : REGIONS.values()) {
            if (worldName.equals(r.getWorldName()) && r.getBox().intersects(area)) {
                toRemove.add(r.getName());
            }
        }
        for (String name : toRemove) {
            SpigotRegionEngine r = REGIONS.remove(name);
            if (r != null) r.unbind();
        }
        if (!toRemove.isEmpty()) {
            rebuildArray();
            if (plugin != null) saveRegions(plugin);
        }
        return toRemove.size();
    }

    public static SpigotRegionEngine bind(NucleationSpigotPlugin plugin, String name, World world, IntBox box) {
        return bind(plugin, name, world, box, null);
    }

    public static SpigotRegionEngine bind(NucleationSpigotPlugin plugin, String name, World world, IntBox box, UUID ownerUuid) {
        // Check everything first: a refused request must not cost the region it would replace.
        long maxVolume = plugin.getPluginConfig().maxRegionVolume;
        if (box.volume() > maxVolume) {
            throw new IllegalArgumentException("Region is larger than the limit of " + maxVolume + " blocks.");
        }
        for (SpigotRegionEngine other : REGIONS.values()) {
            if (!other.getName().equals(name) && other.getWorldName().equals(world.getName()) && other.getBox().intersects(box)) {
                throw new IllegalArgumentException("Region '" + name + "' overlaps existing region '" + other.getName() + "'.");
            }
        }
        SpigotRegionEngine existing = REGIONS.remove(name);
        if (existing != null) {
            rebuildArray();
            existing.unbind();
        }
        SpigotRegionEngine engine = SpigotRegionEngine.bind(plugin, name, world, box);
        engine.setOwnerUuid(ownerUuid);
        REGIONS.put(name, engine);
        rebuildArray();
        saveRegions(plugin);
        return engine;
    }

    public static boolean unbind(NucleationSpigotPlugin plugin, String name) {
        SpigotRegionEngine r = REGIONS.remove(name);
        boolean forgotten = UNRESTORED.removeIf(sr -> name.equals(sr.name));
        if (r == null && !forgotten) return false;
        rebuildArray();
        if (r != null) r.unbind();
        saveRegions(plugin);
        return true;
    }

    public static int unbindAll(NucleationSpigotPlugin plugin) {
        int n = REGIONS.size();
        for (SpigotRegionEngine r : REGIONS.values()) {
            r.unbind();
        }
        REGIONS.clear();
        UNRESTORED.clear();
        rebuildArray();
        if (plugin != null) saveRegions(plugin);
        return n;
    }

    public static void shutdownAll() {
        for (SpigotRegionEngine r : REGIONS.values()) {
            r.unbind();
        }
        REGIONS.clear();
        UNRESTORED.clear();
        rebuildArray();
        HUD_SUBSCRIBERS.clear();
    }

    public static SpigotRegionEngine get(String name) { return REGIONS.get(name); }
    public static Collection<SpigotRegionEngine> all() { return REGIONS.values(); }
    public static List<String> names() { return new ArrayList<>(REGIONS.keySet()); }

    public static SpigotRegionEngine resolveTarget(String explicitName, Player player) {
        if (explicitName != null && !explicitName.isEmpty()) {
            return REGIONS.get(explicitName);
        }
        if (player != null) {
            Location loc = player.getLocation();
            SpigotRegionEngine inside = findContaining(loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ());
            if (inside != null) return inside;
            SpigotRegionEngine nearest = null;
            double bestDistSq = 128.0 * 128.0;
            for (SpigotRegionEngine r : REGION_ARRAY) {
                if (!r.getWorldName().equals(loc.getWorld().getName())) continue;
                IntBox b = r.getBox();
                double dx = loc.getX() - (b.minX() + b.spanX() * 0.5);
                double dy = loc.getY() - (b.minY() + b.spanY() * 0.5);
                double dz = loc.getZ() - (b.minZ() + b.spanZ() * 0.5);
                double d2 = dx * dx + dy * dy + dz * dz;
                if (d2 < bestDistSq) {
                    bestDistSq = d2;
                    nearest = r;
                }
            }
            if (nearest != null) return nearest;
        }
        return REGIONS.size() == 1 ? REGIONS.values().iterator().next() : null;
    }

    public static void tickAll() {
        SpigotRegionEngine[] arr = REGION_ARRAY;
        for (SpigotRegionEngine r : arr) {
            try {
                r.onServerTick();
            } catch (RuntimeException e) {
                // One broken region must not stop the others.
                Bukkit.getLogger().log(Level.SEVERE,
                        "[Nucleation] Error stepping region '" + r.getName() + "'; pausing it.", e);
                r.setPaused(true);
            }
        }
        SpigotHudManager.onServerTick();
    }

    // ---- Persistence ----

    public static void saveRegions(NucleationSpigotPlugin plugin) {
        try {
            Path file = plugin.getDataFolder().toPath().resolve("regions.json");
            List<SavedRegion> list = new ArrayList<>();
            for (SpigotRegionEngine r : REGIONS.values()) {
                IntBox b = r.getBox();
                SavedRegion sr = new SavedRegion();
                sr.name = r.getName();
                sr.world = r.getWorldName();
                sr.ownerUuid = r.getOwnerUuid() != null ? r.getOwnerUuid().toString() : null;
                sr.minX = b.minX(); sr.minY = b.minY(); sr.minZ = b.minZ();
                sr.maxX = b.maxX(); sr.maxY = b.maxY(); sr.maxZ = b.maxZ();
                sr.rate = r.getRate();
                sr.paused = r.isPaused();
                sr.jitEnabled = r.isJitEnabled();
                sr.fastWire = r.isFastWire();
                sr.pulseStretch = r.isPulseStretch();
                sr.autocompile = r.isAutocompileEnabled();
                sr.keepLoaded = r.isKeepLoaded();
                sr.flushInterval = r.getFlushInterval();
                sr.visualSkipMask = r.getVisualSkipMask();
                sr.flushBudgetMs = r.getFlushBudgetMs();
                sr.shaderStyle = r.getShaderStyle();
                sr.shaderActivity = r.isShaderActivityEnabled();
                List<SpigotProbeScopeOverlay.SavedProbe> savedProbes = r.exportSavedProbes();
                if (!savedProbes.isEmpty()) {
                    sr.probes = new ArrayList<>(savedProbes.size());
                    for (SpigotProbeScopeOverlay.SavedProbe sp : savedProbes) {
                        SavedProbeEntry spe = new SavedProbeEntry();
                        spe.x = sp.x(); spe.y = sp.y(); spe.z = sp.z(); spe.label = sp.label();
                        sr.probes.add(spe);
                    }
                }
                if (r.isScopeVisible()) {
                    sr.scopeVisible = true;
                    sr.scopeX = r.getScopeX();
                    sr.scopeY = r.getScopeY();
                    sr.scopeZ = r.getScopeZ();
                    sr.scopeYaw = r.getScopeYaw();
                }
                List<SpigotPinnedHudOverlay.SavedPin> pins = r.exportPinnedHuds();
                if (!pins.isEmpty()) {
                    sr.pinnedHuds = pins;
                }
                list.add(sr);
            }
            for (SavedRegion sr : UNRESTORED) {
                if (!REGIONS.containsKey(sr.name)) {
                    list.add(sr);
                }
            }
            AtomicFiles.writeString(file, GSON.toJson(list, LIST_TYPE));
        } catch (Exception e) {
            plugin.getLogger().warning("Failed to save regions.json: " + e.getMessage());
        }
    }

    public static void loadRegions(NucleationSpigotPlugin plugin) {
        UNRESTORED.clear();
        Path file = plugin.getDataFolder().toPath().resolve("regions.json");
        if (!Files.isRegularFile(file)) return;
        List<SavedRegion> list;
        try (Reader reader = Files.newBufferedReader(file)) {
            list = GSON.fromJson(reader, LIST_TYPE);
        } catch (IOException | RuntimeException e) {
            plugin.getLogger().severe("Failed to read regions.json: " + e.getMessage());
            try {
                plugin.getLogger().severe("Kept the unreadable file as " + AtomicFiles.setAside(file));
            } catch (IOException e2) {
                plugin.getLogger().severe("Could not set it aside: " + e2.getMessage());
            }
            return;
        }
        if (list == null) return;
        for (SavedRegion sr : list) {
            if (sr != null && sr.name != null && sr.world != null) {
                UNRESTORED.add(sr);
            }
        }
        restorePending(plugin);
    }

    /** Binds saved regions whose world is loaded. Runs at startup and whenever a world loads. */
    static void restorePending(NucleationSpigotPlugin plugin) {
        int restored = 0;
        for (SavedRegion sr : List.copyOf(UNRESTORED)) {
            World w = Bukkit.getWorld(sr.world);
            if (w == null || REGIONS.containsKey(sr.name)) continue;
            try {
                REGIONS.put(sr.name, restore(plugin, sr, w));
                UNRESTORED.remove(sr);
                restored++;
            } catch (RuntimeException e) {
                plugin.getLogger().warning("Could not restore region '" + sr.name + "': " + e.getMessage());
            }
        }
        if (restored > 0) {
            rebuildArray();
            plugin.getLogger().info("Restored " + restored + " persisted region(s) from regions.json");
        }
    }

    private static SpigotRegionEngine restore(NucleationSpigotPlugin plugin, SavedRegion sr, World w) {
        IntBox box = new IntBox(sr.minX, sr.minY, sr.minZ, sr.maxX, sr.maxY, sr.maxZ);
        SpigotRegionEngine eng = SpigotRegionEngine.bind(plugin, sr.name, w, box);
        if (sr.ownerUuid != null && !sr.ownerUuid.isBlank()) {
            try { eng.setOwnerUuid(UUID.fromString(sr.ownerUuid)); } catch (IllegalArgumentException ignored) {}
        }
        eng.setRate(sr.rate);
        eng.setPaused(sr.paused);
        eng.setJitEnabled(sr.jitEnabled);
        eng.setFastWire(sr.fastWire);
        eng.setPulseStretch(sr.pulseStretch);
        eng.setAutocompile(sr.autocompile);
        eng.setKeepLoaded(sr.keepLoaded);
        eng.setFlushInterval(sr.flushInterval);
        eng.setVisualSkipMask(sr.visualSkipMask);
        eng.setFlushBudgetMs(sr.flushBudgetMs);
        eng.setShaderStyle(sr.shaderStyle);
        eng.setShaderActivityEnabled(sr.shaderActivity);
        if (sr.probes != null) {
            for (SavedProbeEntry spe : sr.probes) {
                if (eng.contains(spe.x, spe.y, spe.z)) {
                    eng.addProbe(w, spe.x, spe.y, spe.z, spe.label);
                }
            }
        }
        if (sr.scopeVisible) {
            eng.placeScope(w, sr.scopeX, sr.scopeY, sr.scopeZ, sr.scopeYaw);
        }
        if (sr.pinnedHuds != null && !sr.pinnedHuds.isEmpty()) {
            eng.restorePinnedHuds(sr.pinnedHuds);
        }
        return eng;
    }

    private static final class SavedProbeEntry {
        int x, y, z;
        String label;
    }

    private static final class SavedRegion {
        String name;
        String world;
        String ownerUuid;
        int minX, minY, minZ, maxX, maxY, maxZ;
        double rate = 1.0;
        boolean paused = false;
        boolean jitEnabled = true;
        boolean fastWire = false;
        boolean pulseStretch = false;
        boolean autocompile = true;
        boolean keepLoaded = false;
        int flushInterval = 1;
        int visualSkipMask = 0;
        int flushBudgetMs = 12;
        int shaderStyle = SpigotPackServer.STYLE_FRAME;
        boolean shaderActivity = false;
        List<SavedProbeEntry> probes;
        boolean scopeVisible = false;
        double scopeX, scopeY, scopeZ;
        float scopeYaw = 0.0f;
        List<SpigotPinnedHudOverlay.SavedPin> pinnedHuds;
    }
}
