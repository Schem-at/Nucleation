package io.schemat.nucleation.tick;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.reflect.TypeToken;
import io.schemat.nucleation.tick.mixin.AbstractArrowAccessor;
import java.io.IOException;
import java.io.Reader;
import java.lang.reflect.Type;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collection;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.item.ItemEntity;
import net.minecraft.world.entity.projectile.arrow.AbstractArrow;
import net.minecraft.world.entity.projectile.arrow.Arrow;
import net.minecraft.world.entity.vehicle.minecart.AbstractMinecart;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.level.storage.LevelResource;
import net.minecraft.world.phys.Vec3;

/**
 * Manages all active Nucleation-accelerated regions across server dimensions,
 * including 1-block boundary-halo mirroring, live player container tracking,
 * per-player ActionBar HUD updates, and JSON persistence across restarts.
 */
public final class NucleationRegionManager {
    private record WatchedContainer(ResourceKey<Level> dimension, BlockPos pos) {}

    private static final class SavedProbeEntry {
        int x, y, z;
        String label;
    }

    private static final class SavedRegionEntry {
        String name;
        String dimension;
        int minX, minY, minZ;
        int maxX, maxY, maxZ;
        double rate = 1.0;
        boolean paused = false;
        boolean jitEnabled = true;
        boolean fastWire = false;
        boolean pulseStretch = false;
        boolean autocompile = true;
        boolean keepLoaded = false;
        boolean autoFollow = false;
        int flushInterval = 1;
        int visualSkipMask = NativeTickBridge.VISUAL_PRESET_ALL;
        int flushBudgetMs = 12;
        int shaderStyle = NucleationPackServer.STYLE_FRAME;
        boolean shaderActivity = false;
        String snbtPath = null;
        /** For a region loaded from {@code snbtPath}, once it has been shut down properly. */
        SavedEntities entities = null;
        List<SavedProbeEntry> probes;
        boolean scopeVisible = false;
        double scopeX, scopeY, scopeZ;
        float scopeYaw = 0.0f;
        List<PinnedHudOverlay.SavedPin> pinnedHuds;
    }

    private static final Gson GSON = new GsonBuilder().setPrettyPrinting().create();
    private static final Type ENTRY_LIST_TYPE = new TypeToken<List<SavedRegionEntry>>() {}.getType();
    private static final String REGIONS_FILENAME = "nucleation-regions.json";

    private static final Map<String, RegionEngine> REGIONS = new LinkedHashMap<>();
    /**
     * Saved regions that could not be restored on this start, for example because their dimension
     * or schematic is missing. They are written back on every save so that a temporary problem
     * does not erase them. Binding or unbinding the same name replaces or removes them.
     */
    private static final List<SavedRegionEntry> UNRESTORED = new ArrayList<>();
    /** Zero-allocation snapshot array for hot per-block hooks (setBlock / scheduleTick). */
    private static volatile RegionEngine[] REGION_ARRAY = new RegionEngine[0];
    private static final Map<UUID, WatchedContainer> WATCHED_CONTAINERS = new LinkedHashMap<>();
    /** Entities that just exited a region and must not be re-adopted by that same region until they leave it. */
    private static final Map<UUID, RegionEngine> EXIT_GRACE = new HashMap<>();
    private static final ThreadLocal<Boolean> FLUSHING = ThreadLocal.withInitial(() -> Boolean.FALSE);
    private static final ThreadLocal<Boolean> REGION_RANDOM_TICKING = ThreadLocal.withInitial(() -> Boolean.FALSE);
    private static long hudTickCounter = 0;

    private static void rebuildRegionArray() {
        REGION_ARRAY = REGIONS.values().toArray(RegionEngine[]::new);
        NucleationClientSync.markDirty();
    }

    private NucleationRegionManager() {}

    public static void beginFlush() {
        FLUSHING.set(Boolean.TRUE);
    }

    public static void endFlush() {
        FLUSHING.set(Boolean.FALSE);
    }

    public static boolean isFlushing() {
        return Boolean.TRUE.equals(FLUSHING.get());
    }

    public static void beginRegionRandomTick() {
        REGION_RANDOM_TICKING.set(Boolean.TRUE);
    }

    public static void endRegionRandomTick() {
        REGION_RANDOM_TICKING.set(Boolean.FALSE);
    }

    public static boolean isRegionRandomTicking() {
        return Boolean.TRUE.equals(REGION_RANDOM_TICKING.get());
    }

    public static boolean hasRegionInColumn(Level level, int blockX, int blockZ) {
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length == 0 || level == null) {
            return false;
        }
        ResourceKey<Level> dim = level.dimension();
        for (int i = 0; i < regions.length; i++) {
            RegionEngine r = regions[i];
            if (r.getDimension().equals(dim) && r.containsColumn(blockX, blockZ)) {
                return true;
            }
        }
        return false;
    }

    public static boolean isHudEnabled(UUID playerUuid) {
        return NucleationHudManager.isEnabled(playerUuid);
    }

    public static boolean isTickSuppressed(Level level, BlockPos pos) {
        return findContaining(level, pos) != null;
    }

    public static boolean isEntityOwned(ServerLevel level, Entity entity) {
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length == 0 || entity == null) {
            return false;
        }
        ResourceKey<Level> dim = level.dimension();
        UUID uuid = entity.getUUID();
        for (int i = 0; i < regions.length; i++) {
            RegionEngine region = regions[i];
            if (region.getDimension().equals(dim) && region.ownsEntity(uuid)) {
                return true;
            }
        }
        return false;
    }

    /**
     * Returns true when a non-player entity inside a lossless SNBT-managed region
     * is NOT one of the region's synced mirror entities (e.g. stale chunk-loaded
     * ghost entities from a prior session or stray dropped items). Discarding them
     * before their first vanilla tick prevents ghost hopper-minecarts or items from
     * mutating pressure plates or jukeboxes inside the region.
     */
    public static boolean shouldDiscardForeignEntity(ServerLevel level, Entity entity) {
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length == 0 || entity == null) {
            return false;
        }
        ResourceKey<Level> dim = level.dimension();
        BlockPos pos = entity.blockPosition();
        UUID uuid = entity.getUUID();
        for (int i = 0; i < regions.length; i++) {
            RegionEngine region = regions[i];
            if (region.isSnbtManaged()
                    && region.getDimension().equals(dim)
                    && region.containsWithHalo(pos)
                    && !region.ownsEntity(uuid)) {
                return true;
            }
        }
        return false;
    }

    public static void recordExitGrace(UUID entityUuid, RegionEngine source) {
        if (entityUuid == null || source == null) {
            return;
        }
        if (EXIT_GRACE.size() > 1024) {
            EXIT_GRACE.clear();
        }
        EXIT_GRACE.put(entityUuid, source);
    }

    /**
     * Seamlessly adopt a vanilla {@link ItemEntity}, {@link AbstractMinecart},
     * or airborne {@link AbstractArrow} that enters a bound region so entities
     * cross smoothly from the vanilla world (or an adjacent region) into native
     * accelerated physics.
     */
    public static boolean tryAdoptIncomingEntity(ServerLevel level, Entity entity) {
        if (entity == null || !entity.isAlive() || isFlushing()) {
            return false;
        }
        boolean isArrow = entity instanceof AbstractArrow;
        if (!(entity instanceof ItemEntity) && !(entity instanceof AbstractMinecart) && !isArrow) {
            return false;
        }
        if (isArrow && ((AbstractArrowAccessor) entity).nucleation$isInGround()) {
            return false;
        }
        RegionEngine target = findContaining(level, entity.blockPosition());
        RegionEngine graceSource = EXIT_GRACE.get(entity.getUUID());
        if (graceSource != null) {
            if (target == graceSource) {
                return false;
            }
            EXIT_GRACE.remove(entity.getUUID());
        }
        if (target == null || target.isSnbtManaged() || target.ownsEntity(entity.getUUID())) {
            return false;
        }
        return target.adoptIncomingEntity(level, entity);
    }

    /**
     * Hand off an airborne arrow that exited {@code source}'s bounds (or is
     * about to strike a host-owned halo block): inject directly into another
     * region if it landed inside one, else spawn a real vanilla {@link Arrow}.
     */
    public static void handOffExitedArrow(
            ServerLevel level,
            double wx, double wy, double wz,
            double vx, double vy, double vz,
            int pickup, double damage,
            boolean hasOwner, int u0, int u1, int u2, int u3,
            RegionEngine source
    ) {
        if (level == null || !Double.isFinite(wx) || !Double.isFinite(wy) || !Double.isFinite(wz)) {
            return;
        }
        BlockPos bp = BlockPos.containing(wx, wy, wz);
        RegionEngine dest = findContaining(level, bp);
        if (dest != null && dest != source && !dest.isSnbtManaged()) {
            dest.injectNativeArrow(wx, wy, wz, vx, vy, vz, hasOwner, u0, u1, u2, u3, pickup, damage);
            return;
        }
        Arrow arrow = new Arrow(level, wx, wy, wz, new ItemStack(Items.ARROW), null);
        arrow.setDeltaMovement(vx, vy, vz);
        arrow.setBaseDamage(damage);
        arrow.pickup = AbstractArrow.Pickup.byOrdinal(Math.max(0, Math.min(2, pickup)));
        if (hasOwner) {
            long msb = ((long) u0 << 32) | (u1 & 0xFFFFFFFFL);
            long lsb = ((long) u2 << 32) | (u3 & 0xFFFFFFFFL);
            Entity owner = level.getEntity(new UUID(msb, lsb));
            if (owner != null) {
                arrow.setOwner(owner);
            }
        }
        arrow.needsSync = true;
        recordExitGrace(arrow.getUUID(), source);
        level.addFreshEntity(arrow);
    }

    /**
     * Hand off an item entity that exited {@code source}'s bounds: if it landed
     * inside another Nucleation region, inject it directly there; otherwise spawn
     * a real vanilla {@link ItemEntity} with exact position and momentum.
     */
    public static void handOffExitedItem(
            ServerLevel level,
            String itemId,
            int count,
            double wx,
            double wy,
            double wz,
            double vx,
            double vy,
            double vz,
            int age,
            int pickupDelay,
            RegionEngine source
    ) {
        if (level == null || count <= 0 || itemId == null || itemId.isEmpty()) {
            return;
        }
        BlockPos bp = BlockPos.containing(wx, wy, wz);
        RegionEngine dest = findContaining(level, bp);
        if (dest != null && dest != source && !dest.isSnbtManaged()) {
            dest.injectNativeItem(itemId, count, wx, wy, wz, vx, vy, vz, pickupDelay, age, false);
            return;
        }
        Item item = BuiltInRegistries.ITEM.getOptional(Identifier.parse(itemId)).orElse(null);
        if (item == null) {
            return;
        }
        ItemStack stack = new ItemStack(item, Math.min(64, count));
        ItemEntity ent = new ItemEntity(level, wx, wy, wz, stack, vx, vy, vz);
        ent.setPickUpDelay(Math.max(0, Math.min(32767, pickupDelay)));
        level.addFreshEntity(ent);
    }

    /**
     * Notify any other region whose interior or 2-block halo contains {@code pos}
     * after {@code source} wrote a boundary/halo container delta (e.g. a hopper
     * pushing into or pulling from a shared chest across the seam).
     */
    public static void onRegionContainerChanged(ServerLevel level, BlockPos pos, RegionEngine source) {
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length <= 1) {
            return;
        }
        ResourceKey<Level> dim = level.dimension();
        for (int i = 0; i < regions.length; i++) {
            RegionEngine region = regions[i];
            if (region != source && region.getDimension().equals(dim) && region.containsWithHalo(pos)) {
                region.onExternalContainerChanged(pos);
            }
        }
    }

    public static RegionEngine findContaining(Level level, BlockPos pos) {
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length == 0 || level.isClientSide()) {
            return null;
        }
        ResourceKey<Level> dim = level.dimension();
        for (int i = 0; i < regions.length; i++) {
            RegionEngine region = regions[i];
            if (region.getDimension().equals(dim) && region.contains(pos)) {
                return region;
            }
        }
        return null;
    }

    /**
     * Find the Nucleation region a player is currently controlling — first
     * checking strict containment, then a 4-block margin around the region
     * (so standing right beside a contraption or control panel works seamlessly).
     */
    public static RegionEngine findForPlayer(ServerPlayer player) {
        if (player == null) {
            return null;
        }
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length == 0) {
            return null;
        }
        BlockPos pos = player.blockPosition();
        ResourceKey<Level> dim = player.level().dimension();
        RegionEngine bestMargin = null;
        double bestDistSq = Double.MAX_VALUE;
        for (int i = 0; i < regions.length; i++) {
            RegionEngine region = regions[i];
            if (!region.getDimension().equals(dim)) {
                continue;
            }
            if (region.contains(pos)) {
                return region;
            }
            BoundingBox b = region.getBox();
            int dx = pos.getX() < b.minX() ? b.minX() - pos.getX() : (pos.getX() > b.maxX() ? pos.getX() - b.maxX() : 0);
            int dy = pos.getY() < b.minY() ? b.minY() - pos.getY() : (pos.getY() > b.maxY() ? pos.getY() - b.maxY() : 0);
            int dz = pos.getZ() < b.minZ() ? b.minZ() - pos.getZ() : (pos.getZ() > b.maxZ() ? pos.getZ() - b.maxZ() : 0);
            if (dx <= 4 && dy <= 4 && dz <= 4) {
                double d2 = (double) dx * dx + (double) dy * dy + (double) dz * dz;
                if (d2 < bestDistSq) {
                    bestDistSq = d2;
                    bestMargin = region;
                }
            }
        }
        return bestMargin;
    }

    public static boolean onPlayerUseBlock(ServerLevel level, BlockPos pos, BlockState clickedState) {
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length == 0) {
            return false;
        }
        ResourceKey<Level> dim = level.dimension();
        for (int i = 0; i < regions.length; i++) {
            RegionEngine region = regions[i];
            if (region.getDimension().equals(dim) && region.contains(pos)) {
                return region.onPlayerUseBlock(level, pos, clickedState);
            }
        }
        return false;
    }

    /**
     * Track a container that a player opened inside a bound region so live
     * inventory/crafter edits sync back to native while open and when closed.
     */
    public static void trackPlayerContainer(ServerPlayer player, ServerLevel level, BlockPos pos) {
        if (REGION_ARRAY.length == 0) {
            return;
        }
        WATCHED_CONTAINERS.put(player.getUUID(), new WatchedContainer(level.dimension(), pos.immutable()));
    }

    /**
     * Queue a live container inventory sync when any external edit (GUI click,
     * drag-split, {@code /item}, {@code /data}, NBT placement) mutates a
     * {@link net.minecraft.world.Container} inside a bound region or its 2-block halo.
     */
    public static void onExternalContainerChanged(ServerLevel level, BlockPos pos) {
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length == 0) {
            return;
        }
        ResourceKey<Level> dim = level.dimension();
        for (int i = 0; i < regions.length; i++) {
            RegionEngine region = regions[i];
            if (region.getDimension().equals(dim) && region.containsWithHalo(pos)) {
                region.onExternalContainerChanged(pos);
            }
        }
    }

    /**
     * Forward external block edits inside the region OR on its 2-block outer
     * boundary halo so signals from vanilla blocks outside cross cleanly in.
     */
    public static void onExternalSetBlock(Level level, BlockPos pos, BlockState state) {
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length == 0 || level.isClientSide()) {
            return;
        }
        ResourceKey<Level> dim = level.dimension();
        for (int i = 0; i < regions.length; i++) {
            RegionEngine region = regions[i];
            if (region.getDimension().equals(dim) && region.containsWithHalo(pos)) {
                region.onExternalSetBlock(pos, state);
            }
        }
    }

    /**
     * Forward a boundary-face block update flushed by {@code source} directly
     * into any other region whose 2-block halo covers {@code pos}.
     */
    public static void onRegionBoundaryChanged(
            ServerLevel level,
            BlockPos pos,
            BlockState state,
            RegionEngine source
    ) {
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length <= 1) {
            return;
        }
        ResourceKey<Level> dim = level.dimension();
        for (int i = 0; i < regions.length; i++) {
            RegionEngine region = regions[i];
            if (region != source && region.getDimension().equals(dim) && region.containsWithHalo(pos)) {
                region.onExternalSetBlock(pos, state);
            }
        }
    }

    /**
     * Throws unless {@code box} could be bound as {@code name}. Call it before unbinding a region
     * or changing blocks, so that a refused request leaves everything as it was.
     */
    static void checkCanBind(String name, ResourceKey<Level> dim, BoundingBox box) {
        RegionEngine.checkVolume(box);
        for (RegionEngine other : REGIONS.values()) {
            if (!other.getName().equals(name) && other.getDimension().equals(dim)
                    && other.getBox().intersects(box)) {
                throw new IllegalArgumentException(
                        "Region '" + name + "' overlaps existing region '" + other.getName() + "'.");
            }
        }
    }

    private static void unbindForReplacement(String name, MinecraftServer server) {
        RegionEngine existing = REGIONS.remove(name);
        if (existing != null) {
            rebuildRegionArray();
            existing.unbind(server.getLevel(existing.getDimension()));
        }
    }

    public static RegionEngine bind(String name, ServerLevel level, BoundingBox box) {
        checkCanBind(name, level.dimension(), box);
        unbindForReplacement(name, level.getServer());
        RegionEngine engine = RegionEngine.bind(name, level, box);
        REGIONS.put(name, engine);
        rebuildRegionArray();
        saveRegions(level.getServer());
        return engine;
    }

    /**
     * Load a lossless Vanilla Structure {@code .snbt} file into {@code level} at {@code origin}
     * and register it as a managed region (preserving original DataVersion and NaN minecarts).
     */
    public static RegionEngine loadFromSnbt(String name, ServerLevel level, BlockPos origin, Path snbtFile)
            throws IOException {
        String snbt = Files.readString(snbtFile);
        RegionEngine engine = RegionEngine.loadFromSnbt(
                name, level, origin, snbt, snbtFile.toAbsolutePath().toString(), box -> {
                    checkCanBind(name, level.dimension(), box);
                    unbindForReplacement(name, level.getServer());
                });
        REGIONS.put(name, engine);
        rebuildRegionArray();
        saveRegions(level.getServer());
        return engine;
    }

    /** Re-snapshot an existing region from {@code ServerLevel}, preserving all settings. */
    public static RegionEngine rebind(String name, MinecraftServer server) {
        return reloadWithBackend(name, server, NucleationWorkerManager.openDefaultBackend());
    }

    public static RegionEngine reloadWithBackend(String name, MinecraftServer server, RegionBackend targetBackend) {
        RegionEngine old = REGIONS.get(name);
        if (old == null) {
            targetBackend.close();
            return null;
        }
        ServerLevel level = server.getLevel(old.getDimension());
        if (level == null) {
            targetBackend.close();
            throw new IllegalStateException("Dimension for '" + name + "' is not loaded.");
        }
        BoundingBox box = old.getBox();
        double rate = old.getRate();
        boolean paused = old.isPaused();
        boolean jit = old.isJitEnabled();
        boolean fastWire = old.isFastWire();
        boolean pulseStretch = old.isPulseStretch();
        boolean autocompile = old.isAutocompileEnabled();
        boolean keepLoaded = old.isKeepLoaded();
        int flushInterval = old.getFlushInterval();
        int visualMask = old.getVisualSkipMask();
        int flushBudgetMs = old.getFlushBudgetMs();
        int shaderStyle = old.getShaderStyle();
        boolean shaderActivity = old.isShaderActivityEnabled();
        List<ProbeScopeOverlay.SavedProbe> savedProbes = old.exportSavedProbes();
        List<PinnedHudOverlay.SavedPin> savedPins = old.exportPinnedHuds();

        REGIONS.remove(name);
        rebuildRegionArray();
        old.unbind(level);

        RegionEngine fresh;
        try {
            fresh = restoreFromWorld(
                    name, level, box, old.getSourceSnbtPath(), old.getFinalEntities(), targetBackend);
        } catch (RuntimeException ex) {
            targetBackend.close();
            // Never lose a region on a failed remote migration: restore it cleanly on local JNI!
            if (targetBackend.isRemote()) {
                try {
                    RegionEngine restored = restoreFromWorld(name, level, box,
                            old.getSourceSnbtPath(), old.getFinalEntities(), LocalJniBackend.INSTANCE);
                    restored.setRate(rate);
                    restored.setPaused(paused);
                    restored.setShaderStyle(level, shaderStyle);
                    if (!savedPins.isEmpty()) {
                        restored.restorePinnedHuds(level, savedPins);
                    }
                    REGIONS.put(name, restored);
                    rebuildRegionArray();
                } catch (RuntimeException ignored) {
                }
            }
            throw ex;
        }
        fresh.setRate(rate);
        fresh.setPaused(paused);
        fresh.setJitEnabled(jit);
        fresh.setFastWire(fastWire);
        fresh.setPulseStretch(pulseStretch);
        fresh.setAutocompile(autocompile);
        fresh.setKeepLoaded(level, keepLoaded);
        fresh.setAutoFollow(old.isAutoFollow());
        fresh.setFlushInterval(flushInterval);
        fresh.setVisualSkipMask(visualMask);
        fresh.setFlushBudgetMs(flushBudgetMs);
        fresh.setShaderStyle(level, shaderStyle);
        fresh.setShaderActivityEnabled(level, shaderActivity);
        for (ProbeScopeOverlay.SavedProbe sp : savedProbes) {
            BlockPos pp = new BlockPos(sp.x(), sp.y(), sp.z());
            if (fresh.contains(pp)) {
                fresh.addProbe(level, pp, sp.label());
            }
        }
        if (!savedPins.isEmpty()) {
            fresh.restorePinnedHuds(level, savedPins);
        }
        REGIONS.put(name, fresh);
        rebuildRegionArray();
        saveRegions(server);
        return fresh;
    }

    /**
     * Continues a region from what it left in the world. A region that came from an {@code .snbt}
     * is never loaded from that file again: that would undo everything it has done since.
     */
    private static RegionEngine restoreFromWorld(
            String name, ServerLevel level, BoundingBox box, String snbtPath, SavedEntities entities,
            RegionBackend backend) {
        if (snbtPath == null) {
            return RegionEngine.bind(name, level, box, backend);
        }
        if (entities == null) {
            // A crash, a lost worker, or a file saved by an older version.
            NucleationTickMod.LOGGER.warn("[nucleation-tick] Region '{}' was not shut down properly. It continues "
                    + "from the blocks and entities in the world; to start over, load {} again.", name, snbtPath);
            return RegionEngine.bind(name, level, box, backend);
        }
        return RegionEngine.restoreSnbtManaged(name, level, box, snbtPath, entities, backend);
    }

    public static RegionEngine unbind(String name, MinecraftServer server) {
        RegionEngine removed = REGIONS.remove(name);
        boolean forgotten = UNRESTORED.removeIf(e -> name.equals(e.name));
        if (removed != null) {
            rebuildRegionArray();
            removed.unbind(server.getLevel(removed.getDimension()));
        }
        if (removed != null || forgotten) {
            saveRegions(server);
        }
        return removed;
    }

    public static int unbindAll(MinecraftServer server) {
        List<RegionEngine> copy = new ArrayList<>(REGIONS.values());
        REGIONS.clear();
        UNRESTORED.clear();
        rebuildRegionArray();
        WATCHED_CONTAINERS.clear();
        for (RegionEngine r : copy) {
            r.unbind(server != null ? server.getLevel(r.getDimension()) : null);
        }
        if (server != null) {
            saveRegions(server);
        }
        return copy.size();
    }

    public static RegionEngine get(String name) {
        return REGIONS.get(name);
    }

    /**
     * Resolve a region by explicit name, or if omitted: the region the player
     * is standing in (or within 32 blocks of), or the sole bound region, or {@code "default"}.
     */
    public static RegionEngine resolveTarget(String name, ServerPlayer player) {
        if (name != null && !name.isEmpty()) {
            return REGIONS.get(name);
        }
        if (player != null && !REGIONS.isEmpty()) {
            ResourceKey<Level> dim = player.level().dimension();
            BlockPos pos = player.blockPosition();
            for (RegionEngine r : REGIONS.values()) {
                if (r.getDimension().equals(dim) && r.contains(pos)) {
                    return r;
                }
            }
            RegionEngine nearest = null;
            double bestDistSq = 32.0 * 32.0;
            for (RegionEngine r : REGIONS.values()) {
                if (!r.getDimension().equals(dim)) {
                    continue;
                }
                BoundingBox b = r.getBox();
                int cx = Math.max(b.minX(), Math.min(pos.getX(), b.maxX()));
                int cy = Math.max(b.minY(), Math.min(pos.getY(), b.maxY()));
                int cz = Math.max(b.minZ(), Math.min(pos.getZ(), b.maxZ()));
                double d2 = pos.distSqr(new BlockPos(cx, cy, cz));
                if (d2 <= bestDistSq) {
                    bestDistSq = d2;
                    nearest = r;
                }
            }
            if (nearest != null) {
                return nearest;
            }
        }
        if (REGIONS.size() == 1) {
            return REGIONS.values().iterator().next();
        }
        return REGIONS.get("default");
    }

    public static RegionEngine getSingleOrNamed(String name) {
        return resolveTarget(name, null);
    }

    public static Collection<RegionEngine> all() {
        return REGIONS.values();
    }

    public static Set<String> names() {
        return REGIONS.keySet();
    }

    public static void saveRegions(MinecraftServer server) {
        if (server == null) {
            return;
        }
        writeEntries(server, collectEntries());
    }

    private static List<SavedRegionEntry> collectEntries() {
        List<SavedRegionEntry> list = new ArrayList<>(REGIONS.size());
        for (RegionEngine r : REGIONS.values()) {
            SavedRegionEntry e = new SavedRegionEntry();
            e.name = r.getName();
            e.dimension = r.getDimension().identifier().toString();
            BoundingBox b = r.getBox();
            e.minX = b.minX();
            e.minY = b.minY();
            e.minZ = b.minZ();
            e.maxX = b.maxX();
            e.maxY = b.maxY();
            e.maxZ = b.maxZ();
            e.rate = r.getRate();
            e.paused = r.isPaused();
            e.jitEnabled = r.isJitEnabled();
            e.fastWire = r.isFastWire();
            e.pulseStretch = r.isPulseStretch();
            e.autocompile = r.isAutocompileEnabled();
            e.keepLoaded = r.isKeepLoaded();
            e.autoFollow = r.isAutoFollow();
            e.flushInterval = r.getFlushInterval();
            e.visualSkipMask = r.getVisualSkipMask();
            e.flushBudgetMs = r.getFlushBudgetMs();
            e.shaderStyle = r.getShaderStyle();
            e.shaderActivity = r.isShaderActivityEnabled();
            e.snbtPath = r.getSourceSnbtPath();
            List<ProbeScopeOverlay.SavedProbe> savedProbes = r.exportSavedProbes();
            if (!savedProbes.isEmpty()) {
                e.probes = new ArrayList<>(savedProbes.size());
                for (ProbeScopeOverlay.SavedProbe sp : savedProbes) {
                    SavedProbeEntry spe = new SavedProbeEntry();
                    spe.x = sp.x();
                    spe.y = sp.y();
                    spe.z = sp.z();
                    spe.label = sp.label();
                    e.probes.add(spe);
                }
            }
            if (r.isScopeVisible() && r.getScopePos() != null) {
                e.scopeVisible = true;
                e.scopeX = r.getScopePos().x;
                e.scopeY = r.getScopePos().y;
                e.scopeZ = r.getScopePos().z;
                e.scopeYaw = r.getScopeYaw();
            }
            List<PinnedHudOverlay.SavedPin> pinnedHuds = r.exportPinnedHuds();
            if (!pinnedHuds.isEmpty()) {
                e.pinnedHuds = pinnedHuds;
            }
            list.add(e);
        }
        for (SavedRegionEntry e : UNRESTORED) {
            if (!REGIONS.containsKey(e.name)) {
                list.add(e);
            }
        }
        return list;
    }

    private static void writeEntries(MinecraftServer server, List<SavedRegionEntry> list) {
        Path path = server.getWorldPath(LevelResource.ROOT).resolve(REGIONS_FILENAME);
        try {
            if (list.isEmpty()) {
                Files.deleteIfExists(path);
                return;
            }
            AtomicFiles.writeString(path, GSON.toJson(list, ENTRY_LIST_TYPE));
        } catch (IOException | RuntimeException ex) {
            NucleationTickMod.LOGGER.warn("[nucleation-tick] Failed to save regions to {}: {}", path, ex.getMessage());
        }
    }

    public static void onServerStarted(MinecraftServer server) {
        NucleationWorkerManager.configureFromStartup();
        UNRESTORED.clear();
        Path path = server.getWorldPath(LevelResource.ROOT).resolve(REGIONS_FILENAME);
        if (!Files.exists(path)) {
            return;
        }
        List<SavedRegionEntry> saved;
        try (Reader reader = Files.newBufferedReader(path)) {
            saved = GSON.fromJson(reader, ENTRY_LIST_TYPE);
        } catch (Exception ex) {
            NucleationTickMod.LOGGER.error("[nucleation-tick] Failed to load {}: {}", path, ex.getMessage());
            try {
                NucleationTickMod.LOGGER.error("[nucleation-tick] Kept the unreadable file as {}",
                        AtomicFiles.setAside(path));
            } catch (IOException e) {
                NucleationTickMod.LOGGER.error("[nucleation-tick] Could not set it aside: {}", e.getMessage());
            }
            return;
        }
        if (saved == null || saved.isEmpty()) {
            return;
        }
        int restored = 0;
        for (SavedRegionEntry e : saved) {
            if (e == null || e.name == null || e.dimension == null) {
                continue;
            }
            try {
                ResourceKey<Level> dimKey = ResourceKey.create(Registries.DIMENSION, Identifier.parse(e.dimension));
                ServerLevel level = server.getLevel(dimKey);
                if (level == null) {
                    NucleationTickMod.LOGGER.warn("[nucleation-tick] Skipping persisted region '{}': unknown dimension {}",
                            e.name, e.dimension);
                    UNRESTORED.add(e);
                    continue;
                }
                BoundingBox box = new BoundingBox(e.minX, e.minY, e.minZ, e.maxX, e.maxY, e.maxZ);
                // Ensure chunks are loaded during bind snapshot.
                for (int cx = box.minX() >> 4; cx <= box.maxX() >> 4; cx++) {
                    for (int cz = box.minZ() >> 4; cz <= box.maxZ() >> 4; cz++) {
                        level.getChunk(cx, cz);
                    }
                }
                RegionEngine engine;
                RegionBackend backend = NucleationWorkerManager.openDefaultBackend();
                try {
                    engine = restoreFromWorld(e.name, level, box, e.snbtPath, e.entities, backend);
                } catch (RuntimeException ex) {
                    backend.close();
                    throw ex;
                }
                engine.setRate(e.rate);
                engine.setPaused(e.paused);
                engine.setJitEnabled(e.jitEnabled);
                engine.setFastWire(e.fastWire);
                engine.setPulseStretch(e.pulseStretch);
                engine.setAutocompile(e.autocompile);
                engine.setKeepLoaded(level, e.keepLoaded);
                engine.setAutoFollow(e.autoFollow);
                engine.setFlushInterval(e.flushInterval);
                engine.setVisualSkipMask(e.visualSkipMask);
                engine.setFlushBudgetMs(e.flushBudgetMs);
                engine.setShaderStyle(level, e.shaderStyle);
                engine.setShaderActivityEnabled(level, e.shaderActivity);
                if (e.probes != null) {
                    for (SavedProbeEntry spe : e.probes) {
                        BlockPos pp = new BlockPos(spe.x, spe.y, spe.z);
                        if (engine.contains(pp)) {
                            engine.addProbe(level, pp, spe.label);
                        }
                    }
                }
                if (e.scopeVisible) {
                    engine.placeScope(level, new Vec3(e.scopeX, e.scopeY, e.scopeZ), e.scopeYaw);
                }
                if (e.pinnedHuds != null && !e.pinnedHuds.isEmpty()) {
                    engine.restorePinnedHuds(level, e.pinnedHuds);
                }
                REGIONS.put(e.name, engine);
                restored++;
            } catch (Exception ex) {
                NucleationTickMod.LOGGER.warn("[nucleation-tick] Failed to restore region '{}': {}",
                        e.name, ex.getMessage());
                UNRESTORED.add(e);
            }
        }
        if (restored > 0) {
            rebuildRegionArray();
            NucleationTickMod.LOGGER.info("[nucleation-tick] Restored {} persisted region(s) from {}",
                    restored, path.getFileName());
        }
    }

    public static void onServerTick(MinecraftServer server) {
        RegionEngine[] regions = REGION_ARRAY;
        if (regions.length == 0) {
            return;
        }
        hudTickCounter++;

        // Sync any container currently open (every 2 ticks) or just closed (immediately).
        if (!WATCHED_CONTAINERS.isEmpty()) {
            Iterator<Map.Entry<UUID, WatchedContainer>> it = WATCHED_CONTAINERS.entrySet().iterator();
            while (it.hasNext()) {
                Map.Entry<UUID, WatchedContainer> entry = it.next();
                ServerPlayer player = server.getPlayerList().getPlayer(entry.getKey());
                boolean closed = (player == null || player.containerMenu == player.inventoryMenu);
                if (closed || (hudTickCounter & 1) == 0) {
                    WatchedContainer wc = entry.getValue();
                    ServerLevel level = server.getLevel(wc.dimension());
                    if (level != null) {
                        for (int i = 0; i < regions.length; i++) {
                            RegionEngine region = regions[i];
                            if (region.getDimension().equals(wc.dimension()) && region.containsWithHalo(wc.pos())) {
                                region.syncContainerFromLevel(level, wc.pos());
                            }
                        }
                    }
                }
                if (closed) {
                    it.remove();
                }
            }
        }

        for (int i = 0; i < regions.length; i++) {
            RegionEngine region = regions[i];
            ServerLevel level = server.getLevel(region.getDimension());
            if (level == null) {
                continue;
            }
            try {
                region.onServerTick(level);
                if (region.consumeNeedsRemoteRecovery()) {
                    recoverRemoteRegion(region, server);
                }
            } catch (RuntimeException e) {
                NucleationTickMod.LOGGER.error(
                        "[nucleation-tick] Error stepping region '{}'; pausing region.",
                        region.getName(), e);
                region.setPaused(true);
            }
        }

        // Update live per-player telemetry HUDs (Sidebar / BossBar / ActionBar).
        NucleationHudManager.onServerTick(server);
    }

    private static void recoverRemoteRegion(RegionEngine failed, MinecraftServer server) {
        String name = failed.getName();
        RegionBackend next = LocalJniBackend.INSTANCE;
        if (NucleationWorkerManager.isConfigured()) {
            try {
                next = NucleationWorkerManager.openRemoteBackend();
            } catch (Exception e) {
                NucleationTickMod.LOGGER.warn(
                        "[nucleation-tick] Remote worker unavailable while recovering '{}'; falling back to local JNI.",
                        name);
            }
        }
        try {
            RegionEngine fresh = reloadWithBackend(name, server, next);
            if (fresh != null) {
                NucleationTickMod.LOGGER.info(
                        "[nucleation-tick] Auto-recovered region '{}' onto {}",
                        name, fresh.getBackendDescription());
            }
        } catch (Exception e) {
            NucleationTickMod.LOGGER.error(
                    "[nucleation-tick] Failed to auto-recover region '{}': {}", name, e.getMessage());
        }
    }

    public static void onServerStopping(MinecraftServer server) {
        // Save persisted state BEFORE unbinding so bound regions auto-restore on next boot!
        List<SavedRegionEntry> entries = collectEntries();
        if (server != null) {
            writeEntries(server, entries);
        }
        List<RegionEngine> copy = new ArrayList<>(REGIONS.values());
        REGIONS.clear();
        rebuildRegionArray();
        WATCHED_CONTAINERS.clear();
        NucleationHudManager.clearAll();
        for (RegionEngine r : copy) {
            r.unbind(server != null ? server.getLevel(r.getDimension()) : null);
        }
        // Only now is it known where the entities of regions loaded from .snbt ended up.
        boolean anyEntities = false;
        for (RegionEngine r : copy) {
            if (r.getFinalEntities() != null) {
                for (SavedRegionEntry e : entries) {
                    if (r.getName().equals(e.name)) {
                        e.entities = r.getFinalEntities();
                        anyEntities = true;
                    }
                }
            }
        }
        if (server != null && anyEntities) {
            writeEntries(server, entries);
        }
    }
}
