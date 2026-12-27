package io.schemat.nucleation.tick;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.locks.Condition;
import java.util.concurrent.locks.ReentrantLock;
import java.util.function.Consumer;
import net.md_5.bungee.api.ChatColor;
import net.md_5.bungee.api.ChatMessageType;
import net.md_5.bungee.api.chat.TextComponent;
import org.bukkit.Bukkit;
import org.bukkit.Chunk;
import org.bukkit.ChunkSnapshot;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.Sound;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.block.BlockFace;
import org.bukkit.block.BlockState;
import org.bukkit.block.Chest;
import org.bukkit.block.Container;
import org.bukkit.block.Crafter;
import org.bukkit.block.ShulkerBox;
import org.bukkit.block.data.BlockData;
import org.bukkit.block.data.Powerable;
import org.bukkit.block.data.type.Switch;
import org.bukkit.boss.BarColor;
import org.bukkit.boss.BarStyle;
import org.bukkit.boss.BossBar;
import org.bukkit.entity.AbstractArrow;
import org.bukkit.entity.AbstractWindCharge;
import org.bukkit.entity.Ageable;
import org.bukkit.entity.ArmorStand;
import org.bukkit.entity.Boat;
import org.bukkit.entity.Breeze;
import org.bukkit.entity.Entity;
import org.bukkit.entity.Item;
import org.bukkit.entity.Minecart;
import org.bukkit.entity.Player;
import org.bukkit.entity.SmallFireball;
import org.bukkit.entity.minecart.PoweredMinecart;
import org.bukkit.inventory.Inventory;
import org.bukkit.inventory.InventoryHolder;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.meta.BlockStateMeta;
import org.bukkit.inventory.meta.ItemMeta;
import org.bukkit.projectiles.ProjectileSource;
import org.bukkit.util.BoundingBox;
import org.bukkit.util.Vector;

/**
 * One bound 3D world region simulated natively by Rust {@code mc-tick} + Cranelift JIT
 * on Spigot / Paper / Purpur using pure Bukkit API (zero NMS).
 */
public final class SpigotRegionEngine {
    public record StepStats(
            long ticksRun,
            int stopReason,
            int tier,
            long compiledCompiles,
            long jitCodeBytes,
            long elapsedNs,
            long totalTicks
    ) {
        public String modeName() {
            return switch (tier) {
                case 3 -> "Cached";
                case 2 -> "Turbo";
                case 1 -> "Fast";
                default -> "Live";
            };
        }

        public String technicalTierName() {
            return switch (tier) {
                case 3 -> "Tier 3 · Transition Graph";
                case 2 -> "Tier 2 · Native JIT";
                case 1 -> "Tier 1 · Compiled Plan";
                default -> "Tier 0 · Dynamic";
            };
        }
    }

    private static final long INLINE_RATE_THRESHOLD = 8L;
    private static final long WORKER_SLICE_TARGET_NS = 2_000_000L;
    private static final int INITIAL_DIRECT_BUFFER_BYTES = 256 * 1024;
    public static final int DEFAULT_HISTORY_CAPACITY = 512;
    private static final BlockFace[] CARDINALS = {
            BlockFace.NORTH, BlockFace.SOUTH, BlockFace.EAST, BlockFace.WEST, BlockFace.UP, BlockFace.DOWN
    };

    private final NucleationSpigotPlugin plugin;
    private final String name;
    private final String worldName;
    private final IntBox box;
    private final IntBox haloBox;
    private final int originX, originY, originZ;
    private final int sizeX, sizeY, sizeZ;

    private final ReentrantLock nativeLock = new ReentrantLock();
    private final Condition workerWake = nativeLock.newCondition();
    private final AtomicBoolean yieldRequested = new AtomicBoolean(false);
    private volatile boolean closed = false;
    private Thread workerThread;

    private long handle;
    private ByteBuffer directBuf = ByteBuffer.allocateDirect(INITIAL_DIRECT_BUFFER_BYTES)
            .order(ByteOrder.nativeOrder());
    private final List<String> paletteDescriptors = new ArrayList<>();
    private final List<BlockData> paletteCache = new ArrayList<>();
    private final List<ItemStack> itemPaletteCache = new ArrayList<>();

    private volatile double rate = 1.0;
    private double rateAccumulator = 0.0;
    private volatile boolean paused = false;
    private volatile boolean jitEnabled = true;
    private volatile boolean fastWire = false;
    private volatile boolean pulseStretch = false;
    private volatile boolean autocompile = true;
    private volatile boolean keepLoaded = false;
    private volatile boolean hasCheckpoint = false;
    private volatile long checkpointTick = -1L;
    private volatile int flushInterval = 1;
    private volatile int visualSkipMask = NativeTickBridge.VISUAL_PRESET_ALL;
    private String[] prefetchedExitedItems = null;
    private String[] prefetchedExitedArrows = null;
    private String[] prefetchedExitedCarts = null;
    private boolean hasPrefetchedExited = false;
    private volatile int flushBudgetMs = 12;
    private long serverTickCounter = 0;
    private long lastEntitySyncTick = -1L;

    private final Map<Long, String> pendingInteriorEdits = new LinkedHashMap<>();
    private final Map<Long, String> pendingSilentInteriorEdits = new LinkedHashMap<>();
    private final RandomTickScheduler randomTickScheduler = new RandomTickScheduler();
    private static final java.lang.reflect.Method PAPER_BLOCK_RANDOM_TICK;
    static {
        java.lang.reflect.Method m = null;
        try {
            m = Block.class.getMethod("randomTick");
        } catch (NoSuchMethodException ignored) {}
        PAPER_BLOCK_RANDOM_TICK = m;
    }
    private final Map<Long, String> pendingHaloEdits = new LinkedHashMap<>();
    private final Map<Long, String> deferredHaloFollowup = new LinkedHashMap<>();
    private final Map<Long, BlockData> lastHaloBlockData = new HashMap<>();
    private final Set<Long> trackedHaloContainers = new HashSet<>();
    private final List<Block> deferredBoundaryBlocks = new ArrayList<>(32);
    private final List<BlockData> deferredBoundaryData = new ArrayList<>(32);
    private final List<Block> deferredComparatorBlocks = new ArrayList<>(16);
    private final List<Long> deferredHaloContainerKeys = new ArrayList<>(8);
    private final List<Long> pendingContainerSyncs = new ArrayList<>();
    private final Map<Long, String> lastSyncedContainerDigest = new HashMap<>();
    private final Map<UUID, double[]> lastSyncedPlayerPose = new HashMap<>();
    private final Map<Integer, UUID> nativeEntityToUuid = new LinkedHashMap<>();
    private volatile boolean hasOwnedEntities = false;
    private volatile boolean hasPlayerSensitiveBlocks = false;
    private int lastAnnouncedTier = -1;
    private boolean awaitingAutocompileNotice = false;

    private final SpigotShaderOverlay shaderOverlay;
    private final SpigotProbeScopeOverlay probeOverlay;
    private final SpigotPinnedHudOverlay pinnedHudOverlay;
    private final SpigotMapDisplaySyncer mapSyncer;
    private volatile UUID ownerUuid = null;
    private volatile int activeProbeCount = 0;
    private volatile boolean breakpointArmed = false;
    private volatile int breakpointChannel = 0;
    private volatile int breakpointMode = 0;
    private volatile int breakpointThreshold = 0;
    private volatile boolean lastProbeFrozen = false;
    private BossBar warpBossBar = null;

    private int[] overflowBlockDeltas = null;
    private int overflowCursor = 0;
    private int overflowCount = 0;

    private long queuedBgTicks = 0;
    private boolean activeWarp = false;
    private boolean warpStopOnQuiescent = false;
    private long warpRequestedTicks = 0;
    private long warpExecutedTicks = 0;
    private long warpStartNs = 0;
    private int warpStopReason = 0;
    private Consumer<String> warpCompletionCallback = null;
    private volatile String pendingWarpCompletionMessage = null;
    private long workerSliceTicks = 32;

    private static final int TPS_WINDOW = 20;
    private static final int ADV_WINDOW = 32;
    private final long[] sampleWallNs = new long[TPS_WINDOW];
    private final long[] sampleSimTicks = new long[TPS_WINDOW];
    private final long[] sampleFlushNs = new long[TPS_WINDOW];
    private final long[] sampleSimNs = new long[TPS_WINDOW];
    private final long[] advWallNs = new long[ADV_WINDOW];
    private final long[] advSimTicks = new long[ADV_WINDOW];
    private int advIdx = 0;
    private int advCount = 0;
    private long lastAdvTicks = -1L;
    private long lastAdvWallNs = 0L;
    private int sampleIdx = 0;
    private int sampleCount = 0;
    private volatile double actualTps = 0.0;
    private volatile double avgFlushMs = 0.0;
    private volatile double avgSimMs = 0.0;
    private volatile StepStats lastStats = new StepStats(0, 0, 0, 0, 0, 0, 0);
    private volatile int lastBlockDeltas = 0;
    private volatile long lastFlushNs = 0;

    private SpigotRegionEngine(
            NucleationSpigotPlugin plugin,
            String name,
            World world,
            IntBox box,
            long handle
    ) {
        this.plugin = plugin;
        this.name = name;
        this.worldName = world.getName();
        this.box = box;
        this.haloBox = box.inflatedBy(2);
        this.originX = box.minX();
        this.originY = box.minY();
        this.originZ = box.minZ();
        this.sizeX = box.spanX();
        this.sizeY = box.spanY();
        this.sizeZ = box.spanZ();
        this.handle = handle;
        this.shaderOverlay = new SpigotShaderOverlay(plugin, box);
        this.probeOverlay = new SpigotProbeScopeOverlay(plugin, box);
        this.pinnedHudOverlay = new SpigotPinnedHudOverlay(box);
        this.mapSyncer = new SpigotMapDisplaySyncer(box);
        this.mapSyncer.maybeRefreshMaps(world, 0L);

        SpigotConfig cfg = plugin.getPluginConfig();
        this.flushBudgetMs = cfg.defaultFlushBudgetMs;
        this.shaderOverlay.setStyle(cfg.defaultShaderStyleCode());
        int defaultVis = cfg.defaultVisualSkipMask();
        if (defaultVis != NativeTickBridge.VISUAL_PRESET_ALL) {
            this.visualSkipMask = defaultVis;
            NativeTickBridge.nativeSetVisualSkipMask(handle, defaultVis);
        }
        syncPalettes(Integer.MAX_VALUE, Integer.MAX_VALUE);
    }

    public static SpigotRegionEngine bind(
            NucleationSpigotPlugin plugin,
            String name,
            World world,
            IntBox box
    ) {
        NativeTickBridge.ensureLoaded();
        int ox = box.minX(), oy = box.minY(), oz = box.minZ();
        int sx = box.spanX(), sy = box.spanY(), sz = box.spanZ();
        long vol = box.volume();
        long maxVol = plugin.getPluginConfig().maxRegionVolume;
        if (vol <= 0 || vol > maxVol) {
            throw new IllegalArgumentException(
                    "Region volume " + vol + " must be between 1 and " + maxVol + " blocks.");
        }

        Map<BlockData, Integer> stateToPalette = new HashMap<>(256);
        List<String> palette = new ArrayList<>(256);
        stateToPalette.put(Material.AIR.createBlockData(), 0);
        palette.add("minecraft:air");

        IntBuffer blocks = new IntBuffer(4096);
        IntBuffer blockEntities = new IntBuffer(256);
        IntBuffer comparators = new IntBuffer(256);
        IntBuffer containerHeaders = new IntBuffer(256);
        Map<String, Integer> containerNameIds = new HashMap<>();
        List<String> containerNames = new ArrayList<>();
        IntBuffer containerSlots = new IntBuffer(512);
        Map<String, Integer> itemNameIds = new HashMap<>();
        List<String> itemNames = new ArrayList<>();

        IntBox haloBox = box.inflatedBy(2);
        Map<Long, BlockData> initialHaloBlocks = new HashMap<>();
        Set<Long> initialHaloContainers = new HashSet<>();
        Map<Long, String> initialContainerDigests = new HashMap<>();

        int haloMinX = ox - 2, haloMaxX = ox + sx + 1;
        int haloMinY = oy - 2, haloMaxY = oy + sy + 1;
        int haloMinZ = oz - 2, haloMaxZ = oz + sz + 1;

        int minCx = haloMinX >> 4, maxCx = haloMaxX >> 4;
        int minCz = haloMinZ >> 4, maxCz = haloMaxZ >> 4;
        int worldMinY = world.getMinHeight();
        int worldMaxY = world.getMaxHeight() - 1;
        int yClampedMin = Math.max(haloMinY, worldMinY);
        int yClampedMax = Math.min(haloMaxY, worldMaxY);
        int minSec = (yClampedMin - worldMinY) >> 4;
        int maxSec = (yClampedMax - worldMinY) >> 4;

        for (int cx = minCx; cx <= maxCx; cx++) {
            int xStart = Math.max(haloMinX, cx << 4);
            int xEnd = Math.min(haloMaxX, (cx << 4) + 15);
            for (int cz = minCz; cz <= maxCz; cz++) {
                int zStart = Math.max(haloMinZ, cz << 4);
                int zEnd = Math.min(haloMaxZ, (cz << 4) + 15);
                Chunk chunk = world.getChunkAt(cx, cz);
                ChunkSnapshot snap = chunk.getChunkSnapshot(false, false, false);

                // Skip empty 16x16x16 air sections in O(1) and cache BlockData -> palette ID
                // so BlockData.getAsString() only runs ONCE per unique block state!
                for (int sec = minSec; sec <= maxSec; sec++) {
                    if (snap.isSectionEmpty(sec)) {
                        continue;
                    }
                    int secY0 = worldMinY + (sec << 4);
                    int yStart = Math.max(yClampedMin, secY0);
                    int yEnd = Math.min(yClampedMax, secY0 + 15);
                    for (int wy = yStart; wy <= yEnd; wy++) {
                        int ly = wy - oy;
                        for (int wz = zStart; wz <= zEnd; wz++) {
                            int lz = wz - oz;
                            int szLocal = wz & 15;
                            for (int wx = xStart; wx <= xEnd; wx++) {
                                BlockData data = snap.getBlockData(wx & 15, wy, szLocal);
                                if (data.getMaterial().isAir()) {
                                    continue;
                                }
                                Integer pidx = stateToPalette.get(data);
                                if (pidx == null) {
                                    pidx = palette.size();
                                    stateToPalette.put(data, pidx);
                                    palette.add(data.getAsString());
                                }
                                blocks.add4(wx - ox, ly, lz, pidx);
                                if (!box.contains(wx, wy, wz)) {
                                    initialHaloBlocks.put(packPos(wx, wy, wz), data.clone());
                                }
                            }
                        }
                    }
                }

                // Scan tile entities once per chunk — include containers/comparators in the
                // 2-block outer halo so interior hoppers/comparators work seamlessly across the seam.
                for (BlockState tile : chunk.getTileEntities()) {
                    boolean inside = box.contains(tile.getX(), tile.getY(), tile.getZ());
                    if (!inside && !haloBox.contains(tile.getX(), tile.getY(), tile.getZ())) {
                        continue;
                    }
                    int lx = tile.getX() - ox;
                    int ly = tile.getY() - oy;
                    int lz = tile.getZ() - oz;
                    if (inside) {
                        blockEntities.add3(lx, ly, lz);
                    }

                    if (tile.getType() == Material.COMPARATOR
                            && tile.getBlockData() instanceof Powerable p && p.isPowered()) {
                        comparators.add4(lx, ly, lz, 15);
                    }
                    if (tile instanceof Container container) {
                        String blockName = tile.getType().getKey().toString();
                        int cnameIdx = containerNameIds.computeIfAbsent(blockName, k -> {
                            int id = containerNames.size();
                            containerNames.add(k);
                            return id;
                        });
                        int blockedMask = 0;
                        if (tile instanceof Crafter crafter) {
                            for (int s = 0; s < 9; s++) {
                                if (crafter.isSlotDisabled(s)) {
                                    blockedMask |= (1 << s);
                                }
                            }
                        }
                        Inventory inv = ownInventory(container);
                        int stackCount = 0;
                        int size = inv.getSize();
                        StringBuilder dig = new StringBuilder(64).append(blockName).append('#').append(blockedMask);
                        for (int slot = 0; slot < size; slot++) {
                            ItemStack stack = inv.getItem(slot);
                            if (stack != null && !stack.getType().isAir() && stack.getAmount() > 0) {
                                String itemId = encodeItemSpec(stack);
                                int itemIdx = itemNameIds.computeIfAbsent(itemId, k -> {
                                    int id = itemNames.size();
                                    itemNames.add(k);
                                    return id;
                                });
                                containerSlots.add3(slot, stack.getAmount(), itemIdx);
                                dig.append('|').append(slot).append(':').append(stack.getAmount()).append(':').append(itemId);
                                stackCount++;
                            }
                        }
                        containerHeaders.add6(lx, ly, lz, cnameIdx, blockedMask, stackCount);
                        long cKey = packPos(tile.getX(), tile.getY(), tile.getZ());
                        initialContainerDigests.put(cKey, dig.toString());
                        if (!inside) {
                            initialHaloContainers.add(cKey);
                        }
                    }
                }
            }
        }

        int[] originSizeDv = new int[]{ox, oy, oz, sx, sy, sz, 0};
        long handle = NativeTickBridge.nativeCreate(
                originSizeDv,
                palette.toArray(String[]::new),
                blocks.toArray(),
                blockEntities.toArray(),
                comparators.toArray(),
                containerHeaders.toArray(),
                containerNames.toArray(String[]::new),
                containerSlots.toArray(),
                itemNames.toArray(String[]::new),
                new int[0]
        );

        // Snapshot supported entities inside the region (Minecarts, ArmorStands, Fireballs, Boats, Breeze, Arrows, WindCharges, Items).
        BoundingBox aabb = new BoundingBox(ox, oy, oz, ox + sx, oy + sy, oz + sz);
        Map<Integer, UUID> trackedEntities = new LinkedHashMap<>();
        for (Entity ent : world.getNearbyEntities(aabb)) {
            if (ent instanceof Player || ent.isInsideVehicle()) {
                continue;
            }
            Location loc = ent.getLocation();
            Vector v = ent.getVelocity();
            double lx = loc.getX() - ox;
            double ly = loc.getY() - oy;
            double lz = loc.getZ() - oz;

            try {
                EntityLimits.requireSpeed(v.getX(), v.getY(), v.getZ());
                if (ent instanceof Minecart cart) {
                    String kind = cart.getType().getKey().toString();
                    int fuel = (cart instanceof PoweredMinecart pm) ? pm.getFuel() : 0;
                    double pushX = 0.0;
                    double pushZ = 0.0;
                    IntBuffer scBuf = new IntBuffer(16);
                    List<String> cartItems = new ArrayList<>();
                    if (cart instanceof InventoryHolder ih) {
                        Inventory inv = ih.getInventory();
                        for (int slot = 0; slot < inv.getSize(); slot++) {
                            ItemStack st = inv.getItem(slot);
                            if (st != null && !st.getType().isAir() && st.getAmount() > 0) {
                                scBuf.add2(slot, st.getAmount());
                                cartItems.add(encodeItemSpec(st));
                            }
                        }
                    }
                    List<String> passengerKinds = new ArrayList<>();
                    for (Entity rider : cart.getPassengers()) {
                        String rk = rider.getType().getKey().toString();
                        if ("minecraft:zombified_piglin".equals(rk)
                                && rider instanceof Ageable ag && !ag.isAdult()) {
                            rk = "minecraft:baby_zombified_piglin";
                        }
                        passengerKinds.add(rk);
                    }
                    int nid = NativeTickBridge.nativeAddMinecart(
                            handle,
                            kind,
                            lx, ly, lz,
                            v.getX(), v.getY(), v.getZ(),
                            loc.getYaw(),
                            !cart.hasGravity(),
                            cart.isOnGround(),
                            fuel, pushX, pushZ,
                            scBuf.toArray(),
                            cartItems.toArray(String[]::new),
                            passengerKinds.toArray(String[]::new)
                    );
                    if (nid >= 0) {
                        trackedEntities.put(nid, cart.getUniqueId());
                    }
                } else if (ent instanceof ArmorStand stand) {
                    double vx = Math.abs(v.getX()) < 1e-4 ? 0.0 : v.getX();
                    double vz = Math.abs(v.getZ()) < 1e-4 ? 0.0 : v.getZ();
                    double vy = (stand.isOnGround() && vx == 0.0 && vz == 0.0 && stand.hasGravity())
                            ? (-0.08 * (double) 0.98f)
                            : v.getY();
                    int nid = NativeTickBridge.nativeAddTrackedBody(
                            handle, "minecraft:armor_stand", lx, ly, lz, vx, vy, vz, false);
                    if (nid >= 0) {
                        trackedEntities.put(nid, stand.getUniqueId());
                    }
                } else if (ent instanceof SmallFireball) {
                    int nid = NativeTickBridge.nativeAddTrackedBody(
                            handle, "minecraft:small_fireball", lx, ly, lz, 0.0, 0.0, 0.0, false);
                    if (nid >= 0) {
                        trackedEntities.put(nid, ent.getUniqueId());
                    }
                } else if (ent instanceof AbstractArrow arrow) {
                    UUID owner = null;
                    ProjectileSource shooter = arrow.getShooter();
                    if (shooter instanceof Entity se) {
                        owner = se.getUniqueId();
                    }
                    int[] u = owner != null ? uuidToInts(owner) : new int[4];
                    Block attached = arrow.getAttachedBlock();
                    String inBlock = attached != null ? attached.getBlockData().getAsString() : "";
                    NativeTickBridge.nativeAddArrow(
                            handle,
                            lx, ly, lz,
                            v.getX(), v.getY(), v.getZ(),
                            owner != null, u[0], u[1], u[2], u[3],
                            arrow.isInBlock(),
                            inBlock,
                            0,
                            arrow.getPickupStatus().ordinal(),
                            arrow.getDamage(),
                            true
                    );
                } else if (ent instanceof AbstractWindCharge wc) {
                    UUID owner = null;
                    ProjectileSource shooter = wc.getShooter();
                    if (shooter instanceof Entity se) {
                        owner = se.getUniqueId();
                    }
                    int[] u = owner != null ? uuidToInts(owner) : new int[4];
                    NativeTickBridge.nativeAddWindCharge(
                            handle,
                            ent.getType().getKey().toString(),
                            lx, ly, lz,
                            v.getX(), v.getY(), v.getZ(),
                            0.1,
                            owner != null, u[0], u[1], u[2], u[3]
                    );
                } else if (ent instanceof Boat) {
                    List<String> passengerKinds = new ArrayList<>();
                    for (Entity rider : ent.getPassengers()) {
                        passengerKinds.add(rider.getType().getKey().toString());
                    }
                    double vx = Math.abs(v.getX()) < 1e-4 ? 0.0 : v.getX();
                    double vy = (ent.isOnGround() || Math.abs(v.getY()) < 0.08) ? 0.0 : v.getY();
                    double vz = Math.abs(v.getZ()) < 1e-4 ? 0.0 : v.getZ();
                    NativeTickBridge.nativeAddBodyWithPassengers(
                            handle,
                            ent.getType().getKey().toString(),
                            lx, ly, lz,
                            vx, vy, vz,
                            false,
                            passengerKinds.toArray(String[]::new)
                    );
                } else if (ent instanceof Breeze breeze) {
                    double vx = v.getX(), vy = v.getY(), vz = v.getZ();
                    if (Math.abs(vx) < 1e-4 && Math.abs(vz) < 1e-4
                            && (breeze.isOnGround() || !breeze.hasAI() || Math.abs(vy + 0.0784) < 0.01)) {
                        vx = 0.0;
                        vy = 0.0;
                        vz = 0.0;
                    }
                    NativeTickBridge.nativeAddBody(
                            handle, "minecraft:breeze", lx, ly, lz, vx, vy, vz, false);
                } else if (ent instanceof Item itemEnt) {
                    ItemStack stack = itemEnt.getItemStack();
                    if (!stack.getType().isAir()) {
                        NativeTickBridge.nativeAddItem(
                                handle,
                                stack.getType().getKey().toString(),
                                stack.getAmount(),
                                lx, ly, lz,
                                v.getX(), v.getY(), v.getZ(),
                                itemEnt.getPickupDelay(),
                                itemEnt.getTicksLived(),
                                itemEnt.isOnGround()
                        );
                    }
                }
            } catch (RuntimeException ex) {
                plugin.getLogger().warning("[nucleation] Skipped unsupported entity "
                        + ent.getType().getKey() + " in region '" + name + "': " + ex.getMessage());
            }
        }

        SpigotRegionEngine engine = new SpigotRegionEngine(plugin, name, world, box, handle);
        engine.lastHaloBlockData.putAll(initialHaloBlocks);
        engine.trackedHaloContainers.addAll(initialHaloContainers);
        engine.lastSyncedContainerDigest.putAll(initialContainerDigests);
        engine.nativeEntityToUuid.putAll(trackedEntities);
        if (!trackedEntities.isEmpty()) {
            engine.hasOwnedEntities = true;
        }
        for (String desc : palette) {
            if (isPlayerSensitiveDesc(desc)) {
                engine.hasPlayerSensitiveBlocks = true;
                break;
            }
        }
        for (Entity ent : world.getNearbyEntities(aabb)) {
            if (ent instanceof AbstractArrow || ent instanceof AbstractWindCharge || ent instanceof Breeze) {
                engine.hasOwnedEntities = true;
                break;
            }
        }
        return engine;
    }

    private static boolean isPlayerSensitiveDesc(String desc) {
        return desc.contains("pressure_plate")
                || desc.contains("tripwire")
                || desc.contains("sculk_sensor")
                || desc.contains("detector_rail");
    }

    // ---- Accessors & settings ----

    public String getName() { return name; }
    public String getWorldName() { return worldName; }
    public World getWorld() { return Bukkit.getWorld(worldName); }
    public IntBox getBox() { return box; }
    public boolean contains(int x, int y, int z) { return box.contains(x, y, z); }
    public boolean containsWithHalo(int x, int y, int z) { return haloBox.contains(x, y, z); }
    public double getRate() { return rate; }
    public boolean isPaused() { return paused; }
    public boolean isJitEnabled() { return jitEnabled; }
    public boolean isFastWire() { return fastWire; }
    public boolean isPulseStretch() { return pulseStretch; }
    public void setPulseStretch(boolean enabled) {
        this.pulseStretch = enabled;
        withNativeLock(() -> { if (handle != 0) NativeTickBridge.nativeSetPulseStretch(handle, enabled); });
    }
    public boolean isAutocompileEnabled() { return autocompile; }
    public boolean isKeepLoaded() { return keepLoaded; }
    public boolean hasCheckpoint() { return hasCheckpoint; }
    public long getCheckpointTick() { return checkpointTick; }
    public int getFlushInterval() { return flushInterval; }
    public int getFlushBudgetMs() { return flushBudgetMs; }
    public int getVisualSkipMask() { return visualSkipMask; }
    public StepStats getLastStats() { return lastStats; }
    public int getLastBlockDeltas() { return lastBlockDeltas; }
    public long getLastFlushNs() { return lastFlushNs; }
    public boolean isWarpActive() { return activeWarp; }
    public long getWarpRequestedTicks() { return warpRequestedTicks; }
    public long getWarpExecutedTicks() { return warpExecutedTicks; }
    public int getPendingOverflowBlocks() { return Math.max(0, overflowCount - overflowCursor); }
    public int getShaderStyle() { return shaderOverlay.getStyle(); }
    public String getShaderStyleName() { return shaderOverlay.getStyleName(); }
    public boolean isShaderActivityEnabled() { return shaderOverlay.isActivityHighlightEnabled(); }
    public UUID getOwnerUuid() { return ownerUuid; }
    public void setOwnerUuid(UUID ownerUuid) { this.ownerUuid = ownerUuid; }

    public int getProbeCount() { return activeProbeCount; }
    public boolean isScopeVisible() { return probeOverlay.isScopeVisible(); }
    public String getProbeLabel(int chId) { return probeOverlay.getLabel(chId); }

    public void setRate(double rate) {
        double clamped = Double.isFinite(rate) ? Math.max(0.0, Math.min(100_000.0, rate)) : 1.0;
        this.rate = clamped;
        this.rateAccumulator = 0.0;
        resetTpsWindow();
        if (this.rate > INLINE_RATE_THRESHOLD) {
            ensureWorkerStarted();
        }
    }

    private void resetTpsWindow() {
        this.sampleIdx = 0;
        this.sampleCount = 0;
        this.advIdx = 0;
        this.advCount = 0;
        this.lastAdvTicks = -1L;
        this.lastAdvWallNs = 0L;
        this.actualTps = 0.0;
    }

    private void recordTpsSample() {
        long nowNs = System.nanoTime();
        long curTicks = lastStats.totalTicks();
        int slot = sampleIdx;
        sampleWallNs[slot] = nowNs;
        sampleSimTicks[slot] = curTicks;
        sampleFlushNs[slot] = lastFlushNs;
        sampleSimNs[slot] = lastStats.elapsedNs();
        sampleIdx = (slot + 1) % TPS_WINDOW;
        if (sampleCount < TPS_WINDOW) sampleCount++;

        if (lastAdvTicks < 0L || curTicks < lastAdvTicks) {
            advIdx = 0;
            advCount = 1;
            advWallNs[0] = nowNs;
            advSimTicks[0] = curTicks;
            lastAdvTicks = curTicks;
            lastAdvWallNs = nowNs;
        } else if (curTicks > lastAdvTicks) {
            advIdx = (advIdx + 1) % ADV_WINDOW;
            advWallNs[advIdx] = nowNs;
            advSimTicks[advIdx] = curTicks;
            if (advCount < ADV_WINDOW) advCount++;
            lastAdvTicks = curTicks;
            lastAdvWallNs = nowNs;
            if (advCount >= 2) {
                int oldest = advIdx;
                for (int i = 1; i < advCount; i++) {
                    int cand = (advIdx - i + ADV_WINDOW) % ADV_WINDOW;
                    oldest = cand;
                    if (nowNs - advWallNs[cand] >= 1_500_000_000L) break;
                }
                double dtSec = (nowNs - advWallNs[oldest]) / 1e9;
                long dTicks = Math.max(0L, curTicks - advSimTicks[oldest]);
                if (dtSec > 0.02) {
                    double rawTps = dTicks / dtSec;
                    this.actualTps = (this.actualTps <= 0.0) ? rawTps : (this.actualTps * 0.55 + rawTps * 0.45);
                }
            }
        } else if (!paused && advCount >= 2) {
            double graceSec = Math.max(1.0, 2.0 / Math.max(0.1, getTargetTps()));
            if ((nowNs - lastAdvWallNs) / 1e9 > graceSec) {
                int oldest = (advIdx - advCount + 1 + ADV_WINDOW) % ADV_WINDOW;
                double dtSec = (nowNs - advWallNs[oldest]) / 1e9;
                long dTicks = Math.max(0L, curTicks - advSimTicks[oldest]);
                this.actualTps = dtSec > 0.02 ? (dTicks / dtSec) : 0.0;
            }
        }

        long sumFlush = 0L, sumSim = 0L;
        for (int i = 0; i < sampleCount; i++) {
            int idx = (sampleIdx - 1 - i + TPS_WINDOW) % TPS_WINDOW;
            sumFlush += sampleFlushNs[idx];
            sumSim += sampleSimNs[idx];
        }
        this.avgFlushMs = (sumFlush / (double) sampleCount) / 1e6;
        this.avgSimMs = (sumSim / (double) sampleCount) / 1e6;
    }

    public double getTargetTps() { return paused ? 0.0 : rate * 20.0; }
    public double getActualTps() { return actualTps; }
    public boolean hasTpsMeasurement() { return sampleCount >= 6; }
    public double getHoldUpPct() {
        double target = getTargetTps();
        if (paused || target <= 0.0 || sampleCount < 6) return 100.0;
        return Math.max(0.0, Math.min(100.0, (actualTps / target) * 100.0));
    }
    public double getAvgFlushMs() { return avgFlushMs; }
    public double getAvgSimMs() { return avgSimMs; }
    public int getOverlappingMapCount() { return mapSyncer.getOverlappingMapCount(); }
    public List<Integer> getOverlappingMapIds() { return mapSyncer.getOverlappingMapIds(); }
    public int getLastMapPixelsUpdated() { return mapSyncer.getLastPixelsUpdated(); }
    public long getLastMapSyncNs() { return mapSyncer.getLastSyncNs(); }
    public int forceSyncMaps(World world) { return mapSyncer.forceSyncRegionMaps(world); }

    public String getBottleneckLabel() {
        if (getPendingOverflowBlocks() > 0) return "flush queue";
        if (!paused && hasTpsMeasurement() && getHoldUpPct() < 90.0) {
            return (avgFlushMs >= 3.0 && avgFlushMs >= avgSimMs) ? "flush-bound" : "sim-bound";
        }
        return "holding";
    }

    public static String formatTps(double tps) {
        if (tps >= 1_000_000.0) return String.format(Locale.ROOT, "%.2fM", tps / 1_000_000.0);
        if (tps >= 10_000.0) return String.format(Locale.ROOT, "%.1fk", tps / 1_000.0);
        if (tps >= 1_000.0) return String.format(Locale.ROOT, "%.2fk", tps / 1_000.0);
        if (tps >= 20.0 || Math.abs(tps - Math.rint(tps)) < 0.05) return String.format(Locale.ROOT, "%.0f", tps);
        return String.format(Locale.ROOT, "%.1f", tps);
    }

    public static ChatColor holdUpColor(double pct) {
        if (pct >= 95.0) return ChatColor.GREEN;
        if (pct >= 65.0) return ChatColor.YELLOW;
        return ChatColor.RED;
    }

    public static String formatHoldUpBar(double pct) {
        int filled = (int) Math.round(Math.max(0.0, Math.min(100.0, pct)) / 20.0);
        StringBuilder sb = new StringBuilder(5);
        for (int i = 0; i < 5; i++) sb.append(i < filled ? '█' : '░');
        return sb.toString();
    }

    public static String formatRate(double rate) {
        if (rate <= 0.0) {
            return "0×";
        }
        double rounded = Math.rint(rate);
        if (Math.abs(rate - rounded) < 1e-6) {
            return String.format(Locale.ROOT, "%d×", (long) rounded);
        }
        String s = String.format(Locale.ROOT, "%.3f", rate);
        int end = s.length();
        while (end > 0 && s.charAt(end - 1) == '0') end--;
        if (end > 0 && s.charAt(end - 1) == '.') end--;
        return s.substring(0, end) + "×";
    }

    public void setPaused(boolean paused) {
        this.paused = paused;
        if (!paused && !breakpointArmed && lastProbeFrozen) {
            this.lastProbeFrozen = false;
            syncBreakpointToOverlay();
        }
        resetTpsWindow();
    }
    public void setFlushInterval(int interval) { this.flushInterval = Math.max(1, interval); }
    public void setFlushBudgetMs(int budgetMs) { this.flushBudgetMs = Math.max(0, budgetMs); }

    public void setShaderStyle(int style) {
        shaderOverlay.setStyle(style);
        boolean track = shaderOverlay.isVoxelOverlayActive();
        withNativeLock(() -> {
            if (handle != 0) {
                NativeTickBridge.nativeSetActivityTracking(handle, track);
            }
        });
        if (track) {
            World w = getWorld();
            if (w != null) {
                refreshActivityVoxels(w);
            }
        }
    }

    private void refreshActivityVoxels(World world) {
        if (!shaderOverlay.isVoxelOverlayActive() || world == null || handle == 0) {
            return;
        }
        if (!shaderOverlay.hasPotentialVoxelViewers(world)) {
            return;
        }
        if (rate > 1 && (serverTickCounter & 1) == 1) {
            return;
        }
        int mode = shaderOverlay.getActivityMode();
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle != 0) {
                packedOut[0] = NativeTickBridge.nativeFetchActivityVoxels(
                        handle, mode, SpigotShaderOverlay.MAX_ACTIVITY_VOXELS);
            }
        });
        shaderOverlay.updateActivityVoxels(world, packedOut[0]);
    }

    public void setShaderActivityEnabled(boolean enabled) { shaderOverlay.setActivityHighlightEnabled(enabled); }

    public void setJitEnabled(boolean enabled) {
        this.jitEnabled = enabled;
        withNativeLock(() -> { if (handle != 0) NativeTickBridge.nativeSetJitEnabled(handle, enabled); });
    }

    public void setFastWire(boolean enabled) {
        this.fastWire = enabled;
        withNativeLock(() -> { if (handle != 0) NativeTickBridge.nativeSetFastWire(handle, enabled); });
    }

    public void setAutocompile(boolean enabled) {
        this.autocompile = enabled;
        withNativeLock(() -> { if (handle != 0) NativeTickBridge.nativeSetAutocompile(handle, enabled); });
    }

    public void setVisualSkipMask(int mask) {
        this.visualSkipMask = mask;
        withNativeLock(() -> { if (handle != 0) NativeTickBridge.nativeSetVisualSkipMask(handle, mask); });
    }

    public void setKeepLoaded(boolean enabled) {
        this.keepLoaded = enabled;
        World w = getWorld();
        if (w == null) return;
        for (int cx = box.minX() >> 4; cx <= box.maxX() >> 4; cx++) {
            for (int cz = box.minZ() >> 4; cz <= box.maxZ() >> 4; cz++) {
                // Tickets belong to this plugin, so chunks forced by others stay as they are.
                if (enabled) {
                    w.addPluginChunkTicket(cx, cz, plugin);
                } else if (!SpigotRegionManager.isChunkKeptLoaded(w, cx, cz, this)) {
                    w.removePluginChunkTicket(cx, cz, plugin);
                }
            }
        }
    }

    public String describeVisualMode() {
        int m = visualSkipMask;
        if (m == NativeTickBridge.VISUAL_PRESET_ALL) return "all";
        if (m == NativeTickBridge.VISUAL_PRESET_NODUST) return "nodust";
        if (m == NativeTickBridge.VISUAL_PRESET_DISPLAY) return "display";
        if (m == NativeTickBridge.VISUAL_PRESET_MAP) return "map";
        List<String> parts = new ArrayList<>();
        if ((m & NativeTickBridge.VISUAL_SKIP_WIRE) != 0) parts.add("wire");
        if ((m & NativeTickBridge.VISUAL_SKIP_DIODES) != 0) parts.add("diodes");
        if ((m & NativeTickBridge.VISUAL_SKIP_TORCHES) != 0) parts.add("torches");
        if ((m & NativeTickBridge.VISUAL_SKIP_INTERNAL) != 0) parts.add("internal");
        if ((m & NativeTickBridge.VISUAL_MAP_ONLY) != 0) parts.add("maponly");
        return parts.isEmpty() ? ("custom(0x" + Integer.toHexString(m) + ")") : ("skip:" + String.join("+", parts));
    }

    public String describeVisualModeFriendly() {
        return switch (describeVisualMode()) {
            case "all" -> "All";
            case "nodust" -> "No Dust";
            case "display" -> "Displays";
            case "map" -> "Maps Only";
            default -> describeVisualMode();
        };
    }

    public String getRefusal() {
        final String[] out = new String[1];
        withNativeLock(() -> { if (handle != 0) out[0] = NativeTickBridge.nativeGetRefusal(handle); });
        return out[0];
    }

    public long saveCheckpoint() {
        final long[] tick = new long[1];
        withNativeLock(() -> {
            if (handle != 0) {
                flushPendingEditsLocked();
                tick[0] = NativeTickBridge.nativeSaveCheckpoint(handle);
            }
        });
        this.hasCheckpoint = true;
        this.checkpointTick = tick[0];
        return tick[0];
    }

    public long rewindCheckpoint() {
        World world = getWorld();
        final long[] tick = new long[1];
        withNativeLock(() -> {
            if (handle == 0) return;
            pendingInteriorEdits.clear();
            pendingHaloEdits.clear();
            deferredHaloFollowup.clear();
            tick[0] = NativeTickBridge.nativeRestoreCheckpoint(handle);
            drainIntoDirectBufferLocked(0L, false, true, true);
        });
        if (world != null) {
            applyDirectBufferToWorld(world, true);
            refreshProbeOverlay(world);
        }
        return tick[0];
    }

    /** Returns the ticks that will be kept, which the limits in the config may reduce. */
    public int setHistoryRecording(boolean enabled, int capacity) {
        SpigotConfig cfg = plugin.getPluginConfig();
        int granted = HistoryLimits.capacity(capacity,
                box.maxX() - box.minX() + 1, box.maxY() - box.minY() + 1, box.maxZ() - box.minZ() + 1,
                cfg.historyMaxFrames, cfg.historyMaxMemoryMb);
        withNativeLock(() -> {
            if (handle == 0) return;
            flushPendingEditsLocked();
            NativeTickBridge.nativeSetHistoryRecording(handle, enabled, granted);
        });
        return granted;
    }

    public void clearHistory() {
        withNativeLock(() -> {
            if (handle != 0) NativeTickBridge.nativeClearHistory(handle);
        });
    }

    /** Returns {@code [recording?1:0, frameCount, cursorIdx, firstSimTick, lastSimTick]}. */
    public long[] getHistoryInfo() {
        final long[][] out = new long[1][];
        withNativeLock(() -> {
            if (handle != 0) out[0] = NativeTickBridge.nativeGetHistoryInfo(handle);
        });
        if (out[0] == null || out[0].length < 5) {
            return new long[]{0L, 0L, -1L, -1L, -1L};
        }
        return out[0];
    }

    public boolean isHistoryRecording() {
        return getHistoryInfo()[0] != 0L;
    }

    public long getHistoryFrameCount() {
        return getHistoryInfo()[1];
    }

    // ---- Composable 3D Pinned HUDs ----

    public SpigotPinnedHudOverlay.SavedPin pinHudSurface(World world, Player player, String face, float scale, String preset) {
        SpigotPinnedHudOverlay.SavedPin pin = pinnedHudOverlay.pinToSurface(world, player, face, scale, preset);
        pinnedHudOverlay.forceTick(world, this);
        return pin;
    }

    public SpigotPinnedHudOverlay.SavedPin pinHudWorld(World world, Player player, float scale, String preset) {
        SpigotPinnedHudOverlay.SavedPin pin = pinnedHudOverlay.pinInWorld(world, player, scale, preset);
        pinnedHudOverlay.forceTick(world, this);
        return pin;
    }

    public int setPinnedHudScale(World world, float scale) {
        int n = pinnedHudOverlay.setScale(scale);
        if (n > 0 && world != null) pinnedHudOverlay.forceTick(world, this);
        return n;
    }

    public int setPinnedHudPreset(World world, String preset) {
        int n = pinnedHudOverlay.setPreset(preset);
        if (n > 0 && world != null) pinnedHudOverlay.forceTick(world, this);
        return n;
    }

    public int setPinnedHudWidget(World world, int bit, Boolean explicit) {
        int n = pinnedHudOverlay.setWidget(bit, explicit);
        if (n > 0 && world != null) pinnedHudOverlay.forceTick(world, this);
        return n;
    }

    public int getPinnedHudEffectiveMask() {
        return pinnedHudOverlay.getFirstEffectiveMask();
    }

    public int clearPinnedHuds() {
        return pinnedHudOverlay.clearAll();
    }

    public List<SpigotPinnedHudOverlay.SavedPin> exportPinnedHuds() {
        return pinnedHudOverlay.exportSavedPins();
    }

    public void restorePinnedHuds(List<SpigotPinnedHudOverlay.SavedPin> saved) {
        pinnedHudOverlay.restoreSavedPins(saved);
    }

    // ---- Hardware Debugger Breakpoints & Bus Probing ----

    public boolean isBreakpointArmed() { return breakpointArmed; }
    public boolean isBreakpointHit() { return breakpointChannel > 0 && !breakpointArmed && lastProbeFrozen; }
    public int getBreakpointChannel() { return breakpointChannel; }
    public int getBreakpointMode() { return breakpointMode; }
    public int getBreakpointThreshold() { return breakpointThreshold; }

    public String getBreakpointSummary() {
        return ProbeScopeModel.formatBreakpointSummary(breakpointChannel, breakpointMode, breakpointThreshold);
    }

    private void syncBreakpointToOverlay() {
        probeOverlay.setBreakpointState(
                breakpointChannel, breakpointArmed, breakpointMode, breakpointThreshold,
                breakpointChannel > 0 && !breakpointArmed && lastProbeFrozen);
    }

    public String armBreakpoint(World world, int chId, int mode, int threshold) {
        if (!hasProbeChannel(chId)) {
            return null;
        }
        if (!isHistoryRecording()) {
            setHistoryRecording(true, 1024);
        }
        this.breakpointChannel = chId;
        this.breakpointMode = mode;
        this.breakpointThreshold = threshold;
        this.lastProbeFrozen = false;
        this.breakpointArmed = true;
        syncBreakpointToOverlay();
        // Bit 0x80 enables immediate-halt hardware breakpoint mode in mc-tick-jni (stops stepping on exact hit tick)
        setProbeTriggerEx(world, chId, (mode & 0x7F) | 0x80, threshold, true);
        return getBreakpointSummary();
    }

    public boolean rearmBreakpoint(World world) {
        if (breakpointChannel <= 0 || !hasProbeChannel(breakpointChannel)) return false;
        this.lastProbeFrozen = false;
        this.breakpointArmed = true;
        syncBreakpointToOverlay();
        rearmProbeTrigger(world);
        if (paused) setPaused(false);
        return true;
    }

    public void clearBreakpoint(World world) {
        this.breakpointArmed = false;
        this.breakpointChannel = 0;
        this.lastProbeFrozen = false;
        syncBreakpointToOverlay();
        setProbeTriggerEx(world, 0, 0, 0, false);
    }

    public List<Integer> addBusProbes(World world, int sx, int sy, int sz, int dx, int dz, String baseLabel, int maxBits) {
        int limit = Math.max(1, Math.min(16, maxBits));
        List<Integer> added = new ArrayList<>(limit);
        int x = sx, z = sz;
        for (int i = 0; i < limit; i++) {
            if (!box.contains(x, sy, z)) break;
            if (world.getBlockAt(x, sy, z).getType().isAir()) {
                int nx = x + dx, nz = z + dz;
                if (i > 0 && box.contains(nx, sy, nz) && !world.getBlockAt(nx, sy, nz).getType().isAir()) {
                    x = nx; z = nz;
                } else {
                    break;
                }
            }
            int ch = addProbe(world, x, sy, z, baseLabel + "[" + i + "]");
            added.add(ch);
            x += dx; z += dz;
        }
        return added;
    }

    /**
     * Pause this region, scrub tick history to {@code target} (relative delta if {@code relative},
     * else 0-based frame index), and flush all reverted blocks/containers/entities immediately.
     *
     * @return restored simulation tick, or {@code -1} if unavailable or out of range
     */
    public long scrubHistory(long target, boolean relative) {
        World world = getWorld();
        final long[] restored = new long[]{-1L};
        final boolean[] fullSync = new boolean[]{true};
        withNativeLock(() -> {
            if (handle == 0) return;
            pendingInteriorEdits.clear();
            pendingHaloEdits.clear();
            deferredHaloFollowup.clear();
            activeWarp = false;
            queuedBgTicks = 0;
            if (relative && target > 0L) {
                long[] info = NativeTickBridge.nativeGetHistoryInfo(handle);
                long frameCount = (info != null && info.length >= 3) ? info[1] : 0L;
                long cursor = (info != null && info.length >= 3) ? info[2] : -1L;
                if (frameCount <= 0L) {
                    this.paused = true;
                    resetTpsWindow();
                    flushPendingEditsLocked();
                    if (world != null) syncPlayersLocked(world);
                    drainIntoDirectBufferLocked(target, false, true, false);
                    fullSync[0] = false;
                    restored[0] = directBuf.getLong(48);
                    return;
                }
                long availFwd = Math.max(0L, (frameCount - 1L) - cursor);
                if (availFwd > 0L) {
                    long r = NativeTickBridge.nativeScrubHistory(handle, Math.min(target, availFwd), true);
                    if (r < 0L) return;
                    restored[0] = r;
                } else {
                    restored[0] = lastStats.totalTicks();
                }
                long extra = target - availFwd;
                this.paused = true;
                resetTpsWindow();
                overflowBlockDeltas = null;
                overflowCursor = 0;
                overflowCount = 0;
                if (extra > 0L) {
                    if (world != null) syncPlayersLocked(world);
                    drainIntoDirectBufferLocked(extra, false, true, availFwd > 0L);
                    fullSync[0] = availFwd > 0L;
                    restored[0] = directBuf.getLong(48);
                } else {
                    drainIntoDirectBufferLocked(0L, false, true, true);
                }
                return;
            }
            restored[0] = NativeTickBridge.nativeScrubHistory(handle, target, relative);
            if (restored[0] < 0L) return;
            this.paused = true;
            resetTpsWindow();
            overflowBlockDeltas = null;
            overflowCursor = 0;
            overflowCount = 0;
            drainIntoDirectBufferLocked(0L, false, true, true);
        });
        if (restored[0] < 0L) {
            return -1L;
        }
        clearWarpBossBar();
        if (world != null) {
            applyDirectBufferToWorld(world, fullSync[0]);
            refreshProbeOverlay(world);
            shaderOverlay.triggerEditRipple();
        }
        return restored[0];
    }

    public int forceSync() {
        World world = getWorld();
        if (world == null) return 0;
        withNativeLock(() -> {
            if (handle == 0) return;
            flushPendingEditsLocked();
            drainIntoDirectBufferLocked(0L, false, true, true);
        });
        applyDirectBufferToWorld(world, true);
        if (mapSyncer.hasOverlappingMaps()) {
            mapSyncer.forceSyncRegionMaps(world);
        }
        return lastBlockDeltas;
    }

    public StepStats stepWhilePaused(long ticks) {
        this.paused = true;
        World world = getWorld();
        if (world == null) return lastStats;
        StepStats st = stepAndFlushInline(world, ticks, false);
        refreshProbeOverlay(world);
        return st;
    }

    public void startAsyncWarp(long ticks, boolean stopOnQuiescent, Consumer<String> onComplete) {
        ensureWorkerStarted();
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            flushPendingEditsLocked();
            this.activeWarp = true;
            this.warpStopOnQuiescent = stopOnQuiescent;
            this.warpRequestedTicks = ticks;
            this.warpExecutedTicks = 0;
            this.warpStartNs = System.nanoTime();
            this.warpStopReason = 0;
            this.warpCompletionCallback = onComplete;
            this.pendingWarpCompletionMessage = null;
            workerWake.signal();
        } finally {
            nativeLock.unlock();
        }
    }

    public boolean cancelWarp() {
        final boolean[] was = new boolean[1];
        withNativeLock(() -> {
            if (activeWarp) {
                was[0] = true;
                activeWarp = false;
                warpCompletionCallback = null;
                pendingWarpCompletionMessage = null;
            }
        });
        if (was[0]) {
            clearWarpBossBar();
        }
        return was[0];
    }

    // ---- Main server tick ----

    public void onServerTick() {
        if (closed || handle == 0) return;
        World world = getWorld();
        if (world == null) return;

        serverTickCounter++;
        mapSyncer.maybeRefreshMaps(world, serverTickCounter);
        if (mapSyncer.hasOverlappingMaps()) {
            mapSyncer.syncNewPlayers(world);
        }
        shaderOverlay.tick(world, lastStats.tier(), activeWarp, paused, rate < 1.0 && rate > 0.0, isBreakpointHit());
        pinnedHudOverlay.tick(world, this);
        refreshActivityVoxels(world);
        updateWarpBossBar(world);

        boolean flushHaloNow = paused || rate >= 1.0;
        int syncedEdits = 0;
        if (!pendingInteriorEdits.isEmpty()
                || !pendingSilentInteriorEdits.isEmpty()
                || (flushHaloNow && !pendingHaloEdits.isEmpty())) {
            yieldRequested.set(true);
            nativeLock.lock();
            try {
                yieldRequested.set(false);
                if (handle != 0) {
                    syncedEdits = flushPendingEditsLocked(flushHaloNow);
                }
            } finally {
                nativeLock.unlock();
            }
        }
        if (!pendingContainerSyncs.isEmpty()) {
            List<Long> toSync = new ArrayList<>(pendingContainerSyncs);
            pendingContainerSyncs.clear();
            for (long k : toSync) {
                syncContainerFromWorld(world, unpackX(k), unpackY(k), unpackZ(k), false);
            }
        }
        if (!trackedHaloContainers.isEmpty()) {
            List<Long> haloCheck = new ArrayList<>(trackedHaloContainers);
            for (long k : haloCheck) {
                syncContainerFromWorld(world, unpackX(k), unpackY(k), unpackZ(k), false);
            }
        }
        if (syncedEdits > 0) {
            shaderOverlay.triggerEditRipple();
            awaitingAutocompileNotice = autocompile;
            String suffix = autocompile ? " (optimizing...)" : "";
            sendNearbyActionBar(world,
                    ChatColor.GOLD + "⚡ " + ChatColor.WHITE + ChatColor.BOLD + name
                            + ChatColor.YELLOW + String.format(Locale.ROOT, "  •  Synced %d edit%s%s",
                            syncedEdits, syncedEdits == 1 ? "" : "s", suffix));
        }

        int curTier = lastStats.tier();
        if (awaitingAutocompileNotice && curTier > 0 && curTier != lastAnnouncedTier) {
            awaitingAutocompileNotice = false;
            ChatColor tc = switch (curTier) {
                case 3 -> ChatColor.GREEN;
                case 2 -> ChatColor.AQUA;
                default -> ChatColor.LIGHT_PURPLE;
            };
            sendNearbyActionBar(world,
                    tc + "⚡ " + ChatColor.WHITE + ChatColor.BOLD + name
                            + ChatColor.GRAY + "  •  Ready (" + tc + ChatColor.BOLD + lastStats.modeName()
                            + ChatColor.GRAY + ")");
        }
        lastAnnouncedTier = curTier;

        if (overflowCursor < overflowCount) {
            long budgetEnd = flushBudgetMs > 0
                    ? System.nanoTime() + flushBudgetMs * 1_000_000L
                    : Long.MAX_VALUE;
            flushOverflowBlockDeltas(world, budgetEnd);
            if (overflowCursor < overflowCount) {
                if (activeWarp || (!paused && rate > INLINE_RATE_THRESHOLD)) {
                    ensureWorkerStarted();
                    if (nativeLock.tryLock()) {
                        try {
                            if (!activeWarp && !paused && rate > 0.0) {
                                long rateTicks = Math.max(1L, Math.round(rate));
                                queuedBgTicks = Math.min(Math.max(rateTicks * 2L, 64L), queuedBgTicks + rateTicks);
                            }
                            if (activeWarp || queuedBgTicks > 0) {
                                workerWake.signal();
                            }
                        } finally {
                            nativeLock.unlock();
                        }
                    }
                }
                recordTpsSample();
                return;
            }
        }

        boolean shouldFlush = (serverTickCounter % flushInterval == 0)
                || (pendingWarpCompletionMessage != null);

        boolean useAsync = activeWarp
                || pendingWarpCompletionMessage != null
                || (!paused && rate > INLINE_RATE_THRESHOLD);
        if (!useAsync) {
            if (paused || rate <= 0.0) {
                if (mapSyncer.hasDirtyColumns()) {
                    mapSyncer.flushDirtyPixels(world);
                }
                recordTpsSample();
                refreshProbeOverlay(world);
                return;
            }
            rateAccumulator += rate;
            long ticksDue = (long) Math.floor(rateAccumulator + 1e-9);
            if (ticksDue <= 0L) {
                if (mapSyncer.hasDirtyColumns()) {
                    mapSyncer.flushDirtyPixels(world);
                }
                recordTpsSample();
                refreshProbeOverlay(world);
                return;
            }
            rateAccumulator = Math.max(0.0, rateAccumulator - ticksDue);
            stepAndFlushInline(world, ticksDue, false);
            recordTpsSample();
            refreshProbeOverlay(world);
            return;
        }

        ensureWorkerStarted();
        String completionMsg = null;
        Consumer<String> completionCb = null;
        boolean hasFrame = false;

        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) return;
            syncPlayersLocked(world);

            if (!activeWarp && !paused && rate > 0.0) {
                long rateTicks = Math.max(1L, Math.round(rate));
                queuedBgTicks = Math.min(rateTicks * 2L, queuedBgTicks + rateTicks);
            }
            if (shouldFlush) {
                drainIntoDirectBufferLocked(0L, false, true, false);
                hasFrame = true;
            }
            if (pendingWarpCompletionMessage != null) {
                completionMsg = pendingWarpCompletionMessage;
                completionCb = warpCompletionCallback;
                pendingWarpCompletionMessage = null;
                warpCompletionCallback = null;
                clearWarpBossBar();
            }
            if (activeWarp || queuedBgTicks > 0) {
                workerWake.signal();
            }
        } finally {
            nativeLock.unlock();
        }

        if (hasFrame) {
            applyDirectBufferToWorld(world, false);
        }
        recordTpsSample();
        refreshProbeOverlay(world);
        if (completionMsg != null && completionCb != null) {
            completionCb.accept(completionMsg);
        }
    }

    public StepStats stepAndFlushInline(World world, long ticks, boolean stopOnQuiescent) {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) return lastStats;
            flushPendingEditsLocked();
            syncPlayersLocked(world);
            drainIntoDirectBufferLocked(ticks, stopOnQuiescent, true, false);
            if (lastStats.stopReason() == 5) {
                this.paused = true;
                this.queuedBgTicks = 0L;
            }
        } finally {
            nativeLock.unlock();
        }
        applyDirectBufferToWorld(world, false);
        return lastStats;
    }

    public boolean onPlayerUseBlock(World world, Block clicked) {
        if (!box.contains(clicked)) return false;
        if (!pendingContainerSyncs.isEmpty()) {
            List<Long> toSync = new ArrayList<>(pendingContainerSyncs);
            pendingContainerSyncs.clear();
            for (long k : toSync) {
                syncContainerFromWorld(world, unpackX(k), unpackY(k), unpackZ(k), false);
            }
        }
        if (!trackedHaloContainers.isEmpty()) {
            List<Long> haloCheck = new ArrayList<>(trackedHaloContainers);
            for (long k : haloCheck) {
                syncContainerFromWorld(world, unpackX(k), unpackY(k), unpackZ(k), false);
            }
        }
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            if (handle == 0) return false;
            flushPendingEditsLocked();
            NativeTickBridge.nativeUseBlock(
                    handle,
                    clicked.getX() - originX,
                    clicked.getY() - originY,
                    clicked.getZ() - originZ
            );
            drainIntoDirectBufferLocked(0L, false, true, false);
        } finally {
            nativeLock.unlock();
        }
        applyDirectBufferToWorld(world, false);

        Material mat = clicked.getType();
        if (mat == Material.LEVER) {
            float pitch = (clicked.getBlockData() instanceof Powerable p && p.isPowered()) ? 0.6f : 0.5f;
            world.playSound(clicked.getLocation().add(0.5, 0.5, 0.5), Sound.BLOCK_LEVER_CLICK, 0.3f, pitch);
        } else if (mat.name().endsWith("_BUTTON")) {
            world.playSound(clicked.getLocation().add(0.5, 0.5, 0.5), Sound.BLOCK_STONE_BUTTON_CLICK_ON, 0.3f, 0.6f);
        }
        return true;
    }

    private static boolean isRedstoneActiveDesc(String desc) {
        if (desc == null) return false;
        if (desc.startsWith("minecraft:redstone_block")) return true;
        if (desc.contains("powered=true") || desc.contains("lit=true")) return true;
        int pIdx = desc.indexOf("power=");
        if (pIdx >= 0 && pIdx + 6 < desc.length()) {
            char c = desc.charAt(pIdx + 6);
            return c != '0' || (pIdx + 7 < desc.length() && Character.isDigit(desc.charAt(pIdx + 7)));
        }
        return false;
    }

    /**
     * Deduplicated synchronous halo block-change hook fired from {@code BlockPhysicsEvent}
     * (catches {@code /setblock}, vanilla observers, levers, pistons, etc. in the 2-block outer halo).
     */
    public void onExternalHaloPhysics(int wx, int wy, int wz, BlockData newData) {
        if (!haloBox.contains(wx, wy, wz) || box.contains(wx, wy, wz)) return;
        long key = packPos(wx, wy, wz);
        BlockData prev = lastHaloBlockData.get(key);
        if (prev != null ? newData.equals(prev) : newData.getMaterial().isAir()) {
            return;
        }
        onExternalSetBlock(wx, wy, wz, newData);
    }

    public void onExternalSetBlock(int wx, int wy, int wz, BlockData newData) {
        if (!haloBox.contains(wx, wy, wz)) return;
        if (mapSyncer.hasOverlappingMaps()) {
            mapSyncer.invalidateColumn(wx, wz);
        }
        long key = packPos(wx, wy, wz);
        String desc = newData.getAsString();
        if (box.contains(wx, wy, wz)) {
            if (SpigotRegionManager.isRegionRandomTicking()) {
                pendingSilentInteriorEdits.put(key, desc);
            } else {
                pendingInteriorEdits.put(key, desc);
            }
            if (isContainerMaterial(newData.getMaterial())) {
                pendingContainerSyncs.add(key);
            }
            if (!hasPlayerSensitiveBlocks && isPlayerSensitiveDesc(newData.getMaterial().getKey().getKey())) {
                hasPlayerSensitiveBlocks = true;
            }
            return;
        }
        if (newData.getMaterial().isAir()) {
            lastHaloBlockData.remove(key);
        } else {
            lastHaloBlockData.put(key, newData.clone());
        }
        if (isContainerMaterial(newData.getMaterial())) {
            trackedHaloContainers.add(key);
        } else {
            trackedHaloContainers.remove(key);
            lastSyncedContainerDigest.remove(key);
        }
        if (rate < 1.0 && !paused) {
            String queued = pendingHaloEdits.get(key);
            if (queued != null && isRedstoneActiveDesc(queued) && !isRedstoneActiveDesc(desc)) {
                deferredHaloFollowup.put(key, desc);
                return;
            }
            deferredHaloFollowup.remove(key);
        }
        pendingHaloEdits.put(key, desc);
        if (isContainerMaterial(newData.getMaterial())) {
            pendingContainerSyncs.add(key);
        }
    }

    public void syncContainerFromWorld(World world, int wx, int wy, int wz, boolean notifyPlayer) {
        if (!haloBox.contains(wx, wy, wz)) return;
        boolean inside = box.contains(wx, wy, wz);
        long key = packPos(wx, wy, wz);
        BlockState tile = world.getBlockAt(wx, wy, wz).getState();
        if (!(tile instanceof Container container)) {
            trackedHaloContainers.remove(key);
            lastSyncedContainerDigest.remove(key);
            return;
        }
        if (!inside) {
            trackedHaloContainers.add(key);
        }
        String blockName = tile.getType().getKey().toString();
        int blockedMask = 0;
        if (tile instanceof Crafter crafter) {
            for (int s = 0; s < 9; s++) {
                if (crafter.isSlotDisabled(s)) blockedMask |= (1 << s);
            }
        }
        Inventory inv = ownInventory(container);
        int size = inv.getSize();
        List<String> ids = new ArrayList<>();
        IntBuffer sc = new IntBuffer(size * 2);
        for (int slot = 0; slot < size; slot++) {
            ItemStack stack = inv.getItem(slot);
            if (stack != null && !stack.getType().isAir() && stack.getAmount() > 0) {
                ids.add(encodeItemSpec(stack));
                sc.add2(slot, stack.getAmount());
            }
        }
        int[] scArr = sc.toArray();
        String[] idArr = ids.toArray(String[]::new);
        StringBuilder dig = new StringBuilder(64).append(blockName).append('#').append(blockedMask);
        for (int i = 0; i < idArr.length; i++) {
            dig.append('|').append(scArr[i * 2]).append(':').append(scArr[i * 2 + 1]).append(':').append(idArr[i]);
        }
        String digest = dig.toString();
        if (digest.equals(lastSyncedContainerDigest.get(key))) return;
        lastSyncedContainerDigest.put(key, digest);

        final int finalMask = blockedMask;
        withNativeLock(() -> {
            if (handle != 0) {
                flushPendingEditsLocked();
                NativeTickBridge.nativeSyncContainer(
                        handle, wx - originX, wy - originY, wz - originZ,
                        blockName, finalMask, scArr, idArr
                );
            }
        });
        if (inside) {
            shaderOverlay.triggerEditRipple();
            if (notifyPlayer) {
                String shortName = tile.getType().getKey().getKey().replace('_', ' ');
                sendNearbyActionBar(world,
                        ChatColor.GREEN + "⚡ " + ChatColor.WHITE + ChatColor.BOLD + name
                                + ChatColor.GREEN + String.format(Locale.ROOT, "  •  Synced %s (%d stack%s)",
                                shortName, idArr.length, idArr.length == 1 ? "" : "s"));
            }
        }
    }

    // ---- Unlimited-channel probes & floating oscilloscope ----

    public int addProbe(World world, int wx, int wy, int wz, String label) {
        if (!box.contains(wx, wy, wz)) {
            throw new IllegalArgumentException("Position outside region '" + name + "'.");
        }
        final int[] chOut = new int[1];
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle == 0) return;
            flushPendingEditsLocked();
            chOut[0] = NativeTickBridge.nativeAddProbe(handle, wx - originX, wy - originY, wz - originZ);
            packedOut[0] = NativeTickBridge.nativeFetchProbes(handle);
        });
        int chId = chOut[0];
        if (chId > 0) {
            probeOverlay.setLabel(chId, label);
            if (packedOut[0] != null && packedOut[0].length > 0) {
                activeProbeCount = packedOut[0][0];
                if (world != null) probeOverlay.tick(world, packedOut[0], name);
            }
        }
        return chId;
    }

    public boolean removeProbe(World world, int chId) {
        final boolean[] removed = new boolean[1];
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle == 0) return;
            removed[0] = NativeTickBridge.nativeRemoveProbe(handle, chId);
            packedOut[0] = NativeTickBridge.nativeFetchProbes(handle);
        });
        if (removed[0]) {
            probeOverlay.removeLabel(chId);
            if (breakpointChannel == chId) {
                breakpointArmed = false;
                breakpointChannel = 0;
                lastProbeFrozen = false;
                syncBreakpointToOverlay();
            }
            activeProbeCount = (packedOut[0] != null && packedOut[0].length > 0) ? packedOut[0][0] : 0;
            if (world != null) probeOverlay.tick(world, packedOut[0], name);
        }
        return removed[0];
    }

    public boolean renameProbe(World world, int chId, String label) {
        if (!hasProbeChannel(chId) || label == null || label.isBlank()) return false;
        probeOverlay.setLabel(chId, label.trim());
        refreshProbeOverlay(world);
        return true;
    }

    public boolean hasProbeChannel(int chId) {
        if (chId <= 0) return false;
        int[] packed = fetchProbesPacked();
        int count = packed.length >= SpigotProbeScopeOverlay.PACKED_HEADER_LEN ? packed[0] : 0;
        for (int i = 0; i < count; i++) {
            int base = SpigotProbeScopeOverlay.PACKED_HEADER_LEN + i * SpigotProbeScopeOverlay.PACKED_CHANNEL_STRIDE;
            if (base + SpigotProbeScopeOverlay.PACKED_CHANNEL_STRIDE > packed.length) break;
            if (packed[base] == chId) return true;
        }
        return false;
    }

    public int resolveProbeChannel(String token) {
        if (token == null || token.isBlank()) return -1;
        String t = token.trim();
        String digits = t.toLowerCase(Locale.ROOT).startsWith("ch") ? t.substring(2) : t;
        try {
            int parsed = Integer.parseInt(digits);
            if (hasProbeChannel(parsed)) return parsed;
        } catch (NumberFormatException ignored) {}
        int byLabel = probeOverlay.findChannelByLabel(t);
        return (byLabel > 0 && hasProbeChannel(byLabel)) ? byLabel : -1;
    }

    public void clearProbes() {
        withNativeLock(() -> { if (handle != 0) NativeTickBridge.nativeClearProbes(handle); });
        activeProbeCount = 0;
        breakpointArmed = false;
        breakpointChannel = 0;
        lastProbeFrozen = false;
        syncBreakpointToOverlay();
        probeOverlay.clearLabels();
        probeOverlay.clearPinsOnly();
        World w = getWorld();
        if (w != null && probeOverlay.isScopeVisible()) {
            probeOverlay.tick(w, new int[]{0, 0, -1, 0, 0, 0}, name);
        }
    }

    public void setProbeTrigger(World world, int chId, boolean singleShot) {
        setProbeTriggerEx(world, chId, 0, 0, singleShot);
    }

    public void setProbeTriggerEx(World world, int chId, int mode, int threshold, boolean singleShot) {
        if (chId <= 0) {
            this.breakpointArmed = false;
            this.lastProbeFrozen = false;
            syncBreakpointToOverlay();
        }
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle == 0) return;
            NativeTickBridge.nativeSetProbeTriggerEx(handle, chId, mode, threshold, singleShot);
            packedOut[0] = NativeTickBridge.nativeFetchProbes(handle);
        });
        if (world != null && packedOut[0] != null) probeOverlay.tick(world, packedOut[0], name);
    }

    public int findProbeChannelAt(int wx, int wy, int wz) {
        return probeOverlay.findChannelAt(wx, wy, wz);
    }

    public double getScopeX() { return probeOverlay.getScopeX(); }
    public double getScopeY() { return probeOverlay.getScopeY(); }
    public double getScopeZ() { return probeOverlay.getScopeZ(); }
    public float getScopeYaw() { return probeOverlay.getScopeYaw(); }

    public List<SpigotProbeScopeOverlay.SavedProbe> exportSavedProbes() {
        return probeOverlay.exportSavedProbes();
    }

    public String exportProbesVcdString() {
        int[] packed = fetchProbesPacked();
        int count = packed.length >= SpigotProbeScopeOverlay.PACKED_HEADER_LEN ? packed[0] : 0;
        String[] labels = new String[count];
        for (int i = 0; i < count; i++) {
            int chId = packed[SpigotProbeScopeOverlay.PACKED_HEADER_LEN + i * SpigotProbeScopeOverlay.PACKED_CHANNEL_STRIDE];
            labels[i] = probeOverlay.getLabel(chId);
        }
        final String[] vcdOut = new String[1];
        withNativeLock(() -> {
            if (handle != 0) vcdOut[0] = NativeTickBridge.nativeExportProbesVcd(handle, name, labels);
        });
        return vcdOut[0] != null ? vcdOut[0] : "";
    }

    public Path exportProbesVcd(Path outFile) throws IOException {
        String vcd = exportProbesVcdString();
        Files.createDirectories(outFile.getParent());
        Files.writeString(outFile, vcd, StandardCharsets.UTF_8);
        return outFile;
    }

    private volatile int[] lastFuzzInputWorldPos = null;
    private final AtomicBoolean fuzzRunning = new AtomicBoolean(false);

    public void startAsyncFuzz(
            String preset, int seeds, long seedStart, int oxSpan, int oySpan, int ozSpan,
            int[] spamDelays, int uses, long dwell, long ticks, boolean stopFirst,
            Player initiator, Consumer<JsonObject> onComplete
    ) {
        if (!fuzzRunning.compareAndSet(false, true)) {
            throw new IllegalStateException("A fuzz sweep is already running on '" + name + "'.");
        }
        saveCheckpoint();
        final long[] snapHolder = new long[1];
        try {
            withNativeLock(() -> {
                if (handle != 0) {
                    flushPendingEditsLocked();
                    snapHolder[0] = NativeTickBridge.nativeExportFuzzSnapshot(handle);
                }
            });
        } catch (RuntimeException e) {
            fuzzRunning.set(false);
            throw e;
        }
        long snapHandle = snapHolder[0];
        if (snapHandle == 0) {
            fuzzRunning.set(false);
            throw new IllegalStateException("Region handle closed.");
        }
        BossBar bar = Bukkit.createBossBar("⚡ Fuzzing " + name + " (" + preset + ") across all CPU cores...", BarColor.BLUE, BarStyle.SOLID);
        bar.setProgress(0.35);
        if (initiator != null) bar.addPlayer(initiator);
        int[] delays = spamDelays != null ? spamDelays : new int[0];

        Thread t = new Thread(() -> {
            String json = null;
            String failure = null;
            try {
                json = NativeTickBridge.nativeRunFuzzSnapshot(
                        snapHandle, preset, seeds, seedStart, oxSpan, oySpan, ozSpan,
                        delays, false, 0, 0, 0, uses, dwell, ticks, stopFirst);
            } catch (RuntimeException e) {
                failure = String.valueOf(e.getMessage());
            } finally {
                NativeTickBridge.nativeFreeFuzzSnapshot(snapHandle);
                fuzzRunning.set(false);
            }
            final String finalJson = json;
            final String finalFailure = failure;
            // Bukkit refuses to schedule once the plugin is disabled.
            if (!plugin.isEnabled()) return;
            Bukkit.getScheduler().runTask(plugin, () -> {
                bar.removeAll();
                if (finalFailure != null) {
                    reportBackgroundFailure(initiator, "Fuzz", finalFailure);
                    return;
                }
                try {
                    JsonObject obj = JsonParser.parseString(finalJson).getAsJsonObject();
                    if (obj.has("inputPos") && obj.get("inputPos").isJsonArray()) {
                        JsonArray arr = obj.getAsJsonArray("inputPos");
                        if (arr.size() == 3) {
                            lastFuzzInputWorldPos = new int[]{
                                    originX + arr.get(0).getAsInt(),
                                    originY + arr.get(1).getAsInt(),
                                    originZ + arr.get(2).getAsInt()
                            };
                        }
                    }
                    onComplete.accept(obj);
                } catch (Exception e) {
                    plugin.getLogger().severe("Failed to parse fuzz report: " + e.getMessage());
                }
            });
        }, "nucleation-spigot-fuzz-" + name);
        t.setDaemon(true);
        t.start();
    }

    private void reportBackgroundFailure(Player initiator, String what, String reason) {
        plugin.getLogger().severe(what + " run on '" + name + "' failed: " + reason);
        if (initiator != null && initiator.isOnline()) {
            initiator.sendMessage(ChatColor.RED + "[Nucleation] " + what + " run on '" + name + "' failed: " + reason);
        }
    }

    public int[] replayFuzzSeed(long seed, boolean triggerInput) {
        if (hasCheckpoint) rewindCheckpoint();
        withNativeLock(() -> { if (handle != 0) NativeTickBridge.nativeSetRngSeed(handle, seed); });
        World w = getWorld();
        if (triggerInput && w != null && lastFuzzInputWorldPos != null) {
            int[] p = lastFuzzInputWorldPos;
            if (box.contains(p[0], p[1], p[2])) {
                onPlayerUseBlock(w, w.getBlockAt(p[0], p[1], p[2]));
                return p;
            }
        }
        return null;
    }

    public record EvolvedBlockChange(int x, int y, int z, String from, String to) {}

    private final AtomicBoolean evolveRunning = new AtomicBoolean(false);
    private volatile List<EvolvedBlockChange> lastEvolveChanges = List.of();

    public boolean isEvolveRunning() {
        return evolveRunning.get();
    }

    public int getPendingEvolveChangeCount() {
        return lastEvolveChanges.size();
    }

    public void startAsyncEvolve(
            String preset, int generations, int population, long seed,
            Player initiator, Consumer<JsonObject> onComplete
    ) {
        if (!evolveRunning.compareAndSet(false, true)) {
            throw new IllegalStateException("An evolution run is already active on '" + name + "'.");
        }
        final long[] snapHolder = new long[1];
        try {
            withNativeLock(() -> {
                if (handle != 0) {
                    flushPendingEditsLocked();
                    snapHolder[0] = NativeTickBridge.nativeExportEvolveSnapshot(handle);
                }
            });
        } catch (RuntimeException e) {
            evolveRunning.set(false);
            throw e;
        }
        long snapHandle = snapHolder[0];
        if (snapHandle == 0) {
            evolveRunning.set(false);
            throw new IllegalStateException("Region handle closed.");
        }
        BossBar bar = Bukkit.createBossBar(
                "🧬 Evolving " + name + " (" + preset + ", " + generations + "g × " + population + ")...",
                BarColor.PURPLE, BarStyle.SOLID);
        bar.setProgress(0.35);
        if (initiator != null) bar.addPlayer(initiator);

        Thread t = new Thread(() -> {
            String json = null;
            String failure = null;
            try {
                json = NativeTickBridge.nativeRunEvolveSnapshot(
                        snapHandle, preset, generations, population, seed, false, 0, 0, 0);
            } catch (RuntimeException e) {
                failure = String.valueOf(e.getMessage());
            } finally {
                NativeTickBridge.nativeFreeEvolveSnapshot(snapHandle);
                evolveRunning.set(false);
            }
            final String finalJson = json;
            final String finalFailure = failure;
            // Bukkit refuses to schedule once the plugin is disabled.
            if (!plugin.isEnabled()) return;
            Bukkit.getScheduler().runTask(plugin, () -> {
                bar.removeAll();
                if (finalFailure != null) {
                    reportBackgroundFailure(initiator, "Evolution", finalFailure);
                    return;
                }
                try {
                    JsonObject obj = JsonParser.parseString(finalJson).getAsJsonObject();
                    List<EvolvedBlockChange> parsed = new ArrayList<>();
                    if (obj.has("changedBlocks") && obj.get("changedBlocks").isJsonArray()) {
                        JsonArray arr = obj.getAsJsonArray("changedBlocks");
                        for (int i = 0; i < arr.size(); i++) {
                            JsonObject c = arr.get(i).getAsJsonObject();
                            parsed.add(new EvolvedBlockChange(
                                    c.get("x").getAsInt(),
                                    c.get("y").getAsInt(),
                                    c.get("z").getAsInt(),
                                    c.has("from") ? c.get("from").getAsString() : "",
                                    c.get("to").getAsString()
                            ));
                        }
                    }
                    lastEvolveChanges = List.copyOf(parsed);
                    onComplete.accept(obj);
                } catch (Exception e) {
                    plugin.getLogger().severe("Failed to parse evolve report: " + e.getMessage());
                }
            });
        }, "nucleation-spigot-evolve-" + name);
        t.setDaemon(true);
        t.start();
    }

    public int applyEvolveWinner() {
        List<EvolvedBlockChange> changes = lastEvolveChanges;
        if (changes == null || changes.isEmpty()) {
            return 0;
        }
        saveCheckpoint();
        int n = changes.size();
        int[] coords = new int[n * 3];
        String[] descriptors = new String[n];
        for (int i = 0; i < n; i++) {
            EvolvedBlockChange c = changes.get(i);
            coords[i * 3] = c.x();
            coords[i * 3 + 1] = c.y();
            coords[i * 3 + 2] = c.z();
            descriptors[i] = c.to();
        }
        final int[] applied = new int[1];
        withNativeLock(() -> {
            if (handle == 0) return;
            flushPendingEditsLocked();
            applied[0] = NativeTickBridge.nativeApplyBlocksBatch(handle, coords, descriptors);
            drainIntoDirectBufferLocked(0L, false, true, true);
        });
        World world = getWorld();
        if (world != null) {
            applyDirectBufferToWorld(world, true);
            refreshProbeOverlay(world);
        }
        return applied[0];
    }

    public void rearmProbeTrigger(World world) {
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> {
            if (handle == 0) return;
            NativeTickBridge.nativeRearmProbeTrigger(handle);
            packedOut[0] = NativeTickBridge.nativeFetchProbes(handle);
        });
        if (world != null && packedOut[0] != null) probeOverlay.tick(world, packedOut[0], name);
    }

    public void placeScope(World world, double x, double y, double z, float yaw) {
        probeOverlay.placeScope(x, y, z, yaw);
        refreshProbeOverlay(world);
    }

    public void hideScope() {
        probeOverlay.hideScope();
    }

    public int[] fetchProbesPacked() {
        final int[][] packedOut = new int[1][];
        withNativeLock(() -> { if (handle != 0) packedOut[0] = NativeTickBridge.nativeFetchProbes(handle); });
        return packedOut[0] != null ? packedOut[0] : new int[]{0, 0, -1, 0, 0, 0};
    }

    private void refreshProbeOverlay(World world) {
        if ((activeProbeCount <= 0 && !probeOverlay.isScopeVisible()) || world == null || handle == 0) return;
        if (!breakpointArmed && !probeOverlay.hasPotentialViewers(world)) return;
        if (!breakpointArmed && rate > 1 && (serverTickCounter & 1) == 1) return;
        int[] packed = fetchProbesPacked();
        activeProbeCount = packed.length > 0 ? packed[0] : 0;
        if (breakpointArmed && packed.length >= 6) {
            boolean frozen = (packed[3] & 4) != 0;
            if (frozen && !lastProbeFrozen) {
                lastProbeFrozen = true;
                breakpointArmed = false;
                syncBreakpointToOverlay();
                if (activeWarp) cancelWarp();
                if (!paused) setPaused(true);
                notifyBreakpointHit(world);
            }
        }
        probeOverlay.tick(world, packed, name);
    }

    private void notifyBreakpointHit(World world) {
        long hitTick = lastStats.totalTicks();
        String chLabel = probeOverlay.getLabel(breakpointChannel);
        String cond = getBreakpointSummary();
        IntBox notify = box.inflatedBy(96);
        net.md_5.bungee.api.chat.TextComponent msg = new net.md_5.bungee.api.chat.TextComponent(
                ChatColor.GOLD + "" + ChatColor.BOLD + "🎯 " + ChatColor.WHITE + ChatColor.BOLD + name
                        + ChatColor.GRAY + " · Breakpoint hit: " + ChatColor.YELLOW + ChatColor.BOLD + cond
                        + ChatColor.GRAY + " (" + chLabel + ") @ #" + hitTick + "  ");
        msg.addExtra(SpigotHudManager.actionPill("◀ -1t", "/nuc back 1 " + name, "Scrub back 1 tick", ChatColor.AQUA));
        msg.addExtra(" ");
        msg.addExtra(SpigotHudManager.actionPill("◀ -5t", "/nuc back 5 " + name, "Scrub back 5 ticks", ChatColor.AQUA));
        msg.addExtra(" ");
        msg.addExtra(SpigotHudManager.actionPill("▶ +1t", "/nuc step 1 " + name, "Step forward 1 tick", ChatColor.GREEN));
        msg.addExtra(" ");
        msg.addExtra(SpigotHudManager.actionPill("▶ Resume", "/nuc resume " + name, "Resume running", ChatColor.GREEN));
        msg.addExtra(" ");
        msg.addExtra(SpigotHudManager.actionPill("🎯 Re-arm", "/nuc break arm " + name, "Re-arm breakpoint & resume", ChatColor.GOLD));
        msg.addExtra(" ");
        msg.addExtra(SpigotHudManager.actionPill("📤 VCD", "/nuc scope export " + name, "Export waveform to VCD", ChatColor.LIGHT_PURPLE));
        for (Player p : world.getPlayers()) {
            Location l = p.getLocation();
            if (notify.contains(l.getBlockX(), l.getBlockY(), l.getBlockZ())) {
                p.spigot().sendMessage(msg);
                SpigotHudManager.showBreakpointToast(p, name, breakpointChannel, chLabel, hitTick);
            }
        }
    }

    public void unbind() {
        closed = true;
        clearWarpBossBar();
        mapSyncer.close();
        shaderOverlay.destroy();
        probeOverlay.destroy();
        pinnedHudOverlay.clearAll();
        activeProbeCount = 0;
        if (keepLoaded) {
            setKeepLoaded(false);
        }
        World world = getWorld();
        yieldRequested.set(true);
        nativeLock.lock();
        boolean hasFinal = false;
        try {
            activeWarp = false;
            queuedBgTicks = 0;
            workerWake.signalAll();
            if (handle != 0 && world != null) {
                flushPendingEditsLocked();
                drainIntoDirectBufferLocked(0L, false, true, true);
                hasFinal = true;
            }
        } finally {
            nativeLock.unlock();
        }
        if (workerThread != null) {
            try { workerThread.join(1000L); } catch (InterruptedException ignored) { Thread.currentThread().interrupt(); }
        }
        if (world != null) {
            if (overflowCursor < overflowCount) {
                flushOverflowBlockDeltas(world, Long.MAX_VALUE);
            }
            if (hasFinal) {
                applyDirectBufferToWorld(world, true);
            }
        }
        nativeLock.lock();
        try {
            long h = handle;
            handle = 0;
            if (h != 0) NativeTickBridge.nativeDestroy(h);
        } finally {
            nativeLock.unlock();
        }
    }

    // ---- Background worker & DirectByteBuffer flushing ----

    private void ensureWorkerStarted() {
        if (workerThread != null || closed) return;
        workerThread = new Thread(this::workerLoop, "nucleation-spigot-worker-" + name);
        workerThread.setDaemon(true);
        workerThread.start();
    }

    private void workerLoop() {
        while (!closed) {
            long sliceTicks;
            boolean stopOnQuiescent;
            nativeLock.lock();
            try {
                while (!closed && (yieldRequested.get() || (!activeWarp && queuedBgTicks <= 0))) {
                    try {
                        if (yieldRequested.get()) workerWake.awaitNanos(50_000L);
                        else workerWake.await();
                    } catch (InterruptedException e) {
                        if (closed) return;
                    }
                }
                if (closed || handle == 0) return;
                if (activeWarp) {
                    long rem = warpRequestedTicks - warpExecutedTicks;
                    if (rem <= 0) {
                        finishWarpLocked();
                        continue;
                    }
                    sliceTicks = Math.min(rem, workerSliceTicks);
                    stopOnQuiescent = warpStopOnQuiescent;
                } else {
                    sliceTicks = Math.min(queuedBgTicks, workerSliceTicks);
                    stopOnQuiescent = false;
                }

                long[] raw = NativeTickBridge.nativeStep(handle, sliceTicks, stopOnQuiescent);
                long ran = raw[0];
                int stopReason = (int) raw[1];
                long elapsedNs = raw[5];

                if (elapsedNs > 0 && ran > 0) {
                    long nsPerTick = Math.max(1L, elapsedNs / ran);
                    workerSliceTicks = Math.max(4L, Math.min(65_536L, WORKER_SLICE_TARGET_NS / nsPerTick));
                }
                lastStats = new StepStats(ran, stopReason, (int) raw[2], raw[3], raw[4], elapsedNs, raw[6]);

                if (activeWarp) {
                    warpExecutedTicks += ran;
                    warpStopReason = stopReason;
                    if (warpExecutedTicks >= warpRequestedTicks
                            || (warpStopOnQuiescent && stopReason == 1)
                            || stopReason == 3 || stopReason == 4 || stopReason == 5) {
                        finishWarpLocked();
                        if (stopReason == 5) {
                            paused = true;
                            queuedBgTicks = 0;
                        }
                    }
                } else {
                    queuedBgTicks = Math.max(0L, queuedBgTicks - ran);
                    if (stopReason == 3 || stopReason == 4 || stopReason == 5) {
                        paused = true;
                        queuedBgTicks = 0;
                    }
                }
            } catch (RuntimeException e) {
                plugin.getLogger().severe("Worker error on region '" + name + "'; pausing: " + e.getMessage());
                paused = true;
                activeWarp = false;
                queuedBgTicks = 0;
            } finally {
                nativeLock.unlock();
            }
        }
    }

    private void finishWarpLocked() {
        long elapsedNs = System.nanoTime() - warpStartNs;
        double totalMs = elapsedNs / 1e6;
        double tps = elapsedNs > 0 ? (warpExecutedTicks * 1e9 / elapsedNs) : 0.0;
        String stopName = switch (warpStopReason) {
            case 1 -> "Settled";
            case 2 -> "Time limit";
            case 3 -> "Loop guard";
            case 4 -> "Unsupported block";
            default -> "Done";
        };
        pendingWarpCompletionMessage = String.format(
                Locale.ROOT,
                "[Nucleation] Warp on '%s' finished: %,d ticks (%s • %s) in %.1f ms (%,.0f TPS).",
                name, warpExecutedTicks, stopName, lastStats.modeName(), totalMs, tps
        );
        activeWarp = false;
    }

    private int flushPendingEditsLocked() {
        return flushPendingEditsLocked(true);
    }

    private int flushPendingEditsLocked(boolean includeHalo) {
        if (handle == 0) return 0;
        int interiorCount = pendingInteriorEdits.size();
        int silentCount = pendingSilentInteriorEdits.size();
        int haloCount = includeHalo ? pendingHaloEdits.size() : 0;
        int total = interiorCount + silentCount + haloCount;
        if (total == 0) return 0;
        if (total == 1) {
            Map<Long, String> src = interiorCount == 1
                    ? pendingInteriorEdits
                    : (silentCount == 1 ? pendingSilentInteriorEdits : pendingHaloEdits);
            Map.Entry<Long, String> only = src.entrySet().iterator().next();
            long k = only.getKey();
            String desc = only.getValue();
            src.clear();
            NativeTickBridge.nativeSetBlock(handle, unpackX(k) - originX, unpackY(k) - originY, unpackZ(k) - originZ, desc);
            if (includeHalo && !deferredHaloFollowup.isEmpty()) {
                pendingHaloEdits.putAll(deferredHaloFollowup);
                deferredHaloFollowup.clear();
            }
            return interiorCount;
        }
        int[] coords = new int[total * 3];
        String[] descs = new String[total];
        int i = 0;
        for (Map.Entry<Long, String> e : pendingInteriorEdits.entrySet()) {
            long k = e.getKey();
            coords[i * 3] = unpackX(k) - originX;
            coords[i * 3 + 1] = unpackY(k) - originY;
            coords[i * 3 + 2] = unpackZ(k) - originZ;
            descs[i++] = e.getValue();
        }
        pendingInteriorEdits.clear();
        for (Map.Entry<Long, String> e : pendingSilentInteriorEdits.entrySet()) {
            long k = e.getKey();
            coords[i * 3] = unpackX(k) - originX;
            coords[i * 3 + 1] = unpackY(k) - originY;
            coords[i * 3 + 2] = unpackZ(k) - originZ;
            descs[i++] = e.getValue();
        }
        pendingSilentInteriorEdits.clear();
        if (includeHalo) {
            for (Map.Entry<Long, String> e : pendingHaloEdits.entrySet()) {
                long k = e.getKey();
                coords[i * 3] = unpackX(k) - originX;
                coords[i * 3 + 1] = unpackY(k) - originY;
                coords[i * 3 + 2] = unpackZ(k) - originZ;
                descs[i++] = e.getValue();
            }
            pendingHaloEdits.clear();
        }
        NativeTickBridge.nativeSetBlocksBatch(handle, coords, descs);
        if (includeHalo && !deferredHaloFollowup.isEmpty()) {
            pendingHaloEdits.putAll(deferredHaloFollowup);
            deferredHaloFollowup.clear();
        }
        return interiorCount;
    }

    private void syncPlayersLocked(World world) {
        if (!hasOwnedEntities && !hasPlayerSensitiveBlocks) return;
        List<Player> players = world.getPlayers();
        if (players.isEmpty()) {
            lastSyncedPlayerPose.clear();
            return;
        }
        IntBox nearbyBox = hasOwnedEntities ? null : box.inflatedBy(48);
        for (int i = 0, n = players.size(); i < n; i++) {
            Player player = players.get(i);
            Location loc = player.getLocation();
            if (nearbyBox != null && !nearbyBox.contains(loc)) continue;
            UUID uuid = player.getUniqueId();
            double lx = loc.getX() - originX;
            double ly = loc.getY() - originY;
            double lz = loc.getZ() - originZ;
            float yaw = loc.getYaw();
            float pitch = loc.getPitch();
            double[] prev = lastSyncedPlayerPose.get(uuid);
            if (prev != null && prev[0] == lx && prev[1] == ly && prev[2] == lz
                    && prev[3] == yaw && prev[4] == pitch) {
                continue;
            }
            if (prev == null) {
                prev = new double[5];
                lastSyncedPlayerPose.put(uuid, prev);
            }
            prev[0] = lx; prev[1] = ly; prev[2] = lz; prev[3] = yaw; prev[4] = pitch;
            long msb = uuid.getMostSignificantBits();
            long lsb = uuid.getLeastSignificantBits();
            NativeTickBridge.nativeSetPlayer(
                    handle, (int) (msb >>> 32), (int) msb, (int) (lsb >>> 32), (int) lsb,
                    lx, ly, lz, yaw, pitch);
        }
    }

    private void drainIntoDirectBufferLocked(long ticks, boolean stopOnQuiescent, boolean drainDeltas, boolean forceFullSync) {
        int needed = NativeTickBridge.nativeStepIntoBuffer(
                handle, ticks, stopOnQuiescent, drainDeltas, forceFullSync, directBuf);
        if (needed > 0) {
            directBuf = ByteBuffer.allocateDirect(Math.max(directBuf.capacity() * 2, needed + 4096))
                    .order(ByteOrder.nativeOrder());
            int retry = NativeTickBridge.nativeStepIntoBuffer(
                    handle, 0L, false, drainDeltas, forceFullSync, directBuf);
            if (retry != 0) {
                throw new IllegalStateException("DirectByteBuffer retry failed: needed=" + retry);
            }
        }
        if (drainDeltas) {
            this.prefetchedExitedItems = NativeTickBridge.nativeDrainExitedItems(handle);
            this.prefetchedExitedArrows = NativeTickBridge.nativeDrainExitedArrows(handle);
            this.prefetchedExitedCarts = !nativeEntityToUuid.isEmpty()
                    ? NativeTickBridge.nativeDrainExitedMinecarts(handle) : null;
            this.hasPrefetchedExited = true;
        }
    }

    private void syncPalettes(int expectedBlockPalLen, int expectedItemPalLen) {
        if (expectedBlockPalLen > paletteDescriptors.size()) {
            String[] added = NativeTickBridge.nativeFetchPaletteSince(handle, paletteDescriptors.size());
            if (added != null) {
                for (String desc : added) {
                    paletteDescriptors.add(desc);
                    paletteCache.add(null);
                }
            }
        }
        if (expectedItemPalLen > itemPaletteCache.size()) {
            String[] addedItems = NativeTickBridge.nativeFetchItemPaletteSince(handle, itemPaletteCache.size());
            if (addedItems != null) {
                for (String spec : addedItems) {
                    itemPaletteCache.add(decodeItemTemplate(spec));
                }
            }
        }
    }

    private BlockData resolveBlockData(int sid) {
        BlockData cached = paletteCache.get(sid);
        if (cached != null) {
            return cached;
        }
        String desc = paletteDescriptors.get(sid);
        BlockData parsed;
        try {
            parsed = Bukkit.createBlockData(desc);
        } catch (IllegalArgumentException e) {
            parsed = Material.AIR.createBlockData();
        }
        paletteCache.set(sid, parsed);
        return parsed;
    }

    private void applyDirectBufferToWorld(World world, boolean ignoreBudget) {
        long t0 = System.nanoTime();
        ByteBuffer buf = this.directBuf;

        long ticksRun = buf.getLong(0);
        int stopReason = (int) buf.getLong(8);
        int tier = (int) buf.getLong(16);
        long compiledCompiles = buf.getLong(24);
        long jitCodeBytes = buf.getLong(32);
        long elapsedNs = buf.getLong(40);
        long totalTicks = buf.getLong(48);
        int blockPalLen = (int) buf.getLong(56);
        int itemPalLen = (int) buf.getLong(64);
        int blockDeltaCount = (int) buf.getLong(72);
        int compDeltaCount = (int) buf.getLong(80);
        int invDeltaCount = (int) buf.getLong(88);

        if (ticksRun > 0 || lastStats.totalTicks() == 0
                || (ignoreBudget && totalTicks != lastStats.totalTicks())) {
            lastStats = new StepStats(ticksRun, stopReason, tier, compiledCompiles, jitCodeBytes, elapsedNs, totalTicks);
        }
        lastBlockDeltas = blockDeltaCount;
        long randomTickDelta = randomTickScheduler.consumeSimTickDelta(totalTicks, ignoreBudget);
        boolean warpBurst = activeWarp || pendingWarpCompletionMessage != null;
        boolean entitiesNeedSync = ticksRun > 0 || ignoreBudget || totalTicks != lastEntitySyncTick;
        if (blockDeltaCount == 0 && compDeltaCount == 0 && invDeltaCount == 0) {
            if (entitiesNeedSync) {
                drainAndHandOffExitedEntities(world);
                if (!nativeEntityToUuid.isEmpty()) {
                    syncNativeEntitiesToWorld(world);
                }
                lastEntitySyncTick = totalTicks;
            }
            if (randomTickDelta > 0L) {
                runRegionRandomTicks(world, randomTickDelta, warpBurst);
            }
            lastFlushNs = System.nanoTime() - t0;
            return;
        }
        if (blockPalLen > paletteCache.size() || itemPalLen > itemPaletteCache.size()) {
            withNativeLock(() -> { if (handle != 0) syncPalettes(blockPalLen, itemPalLen); });
        }
        // Older blocks still waiting for flush budget must land before newer ones.
        if (overflowCursor < overflowCount) {
            flushOverflowBlockDeltas(world, Long.MAX_VALUE);
        }

        long budgetDeadline = (!ignoreBudget && flushBudgetMs > 0 && blockDeltaCount > 256)
                ? (t0 + flushBudgetMs * 1_000_000L)
                : Long.MAX_VALUE;
        int off = NativeTickBridge.BUFFER_HEADER_BYTES;

        SpigotRegionManager.beginFlush();
        try {
            Chunk cachedChunk = null;
            int cachedCx = Integer.MIN_VALUE;
            int cachedCz = Integer.MIN_VALUE;
            boolean trackActivity = shaderOverlay.isActivityHighlightEnabled();
            int actMinX = Integer.MAX_VALUE, actMinY = Integer.MAX_VALUE, actMinZ = Integer.MAX_VALUE;
            int actMaxX = Integer.MIN_VALUE, actMaxY = Integer.MIN_VALUE, actMaxZ = Integer.MIN_VALUE;
            boolean hasMaps = mapSyncer.hasOverlappingMaps();

            for (int i = 0; i < blockDeltaCount; i++) {
                if (budgetDeadline != Long.MAX_VALUE && (i & 63) == 63 && System.nanoTime() >= budgetDeadline) {
                    int remaining = blockDeltaCount - i;
                    int[] stash = new int[remaining * 4];
                    int sOff = off;
                    for (int k = 0; k < stash.length; k++) {
                        stash[k] = buf.getInt(sOff);
                        sOff += 4;
                    }
                    this.overflowBlockDeltas = stash;
                    this.overflowCursor = 0;
                    this.overflowCount = remaining;
                    off += remaining * 16;
                    break;
                }
                int lx = buf.getInt(off);
                int ly = buf.getInt(off + 4);
                int lz = buf.getInt(off + 8);
                int sid = buf.getInt(off + 12);
                off += 16;

                if (sid < 0 || sid >= paletteCache.size()) continue;
                int wx = originX + lx, wy = originY + ly, wz = originZ + lz;
                int cx = wx >> 4, cz = wz >> 4;
                if (cx != cachedCx || cz != cachedCz) {
                    cachedChunk = world.getChunkAt(cx, cz);
                    cachedCx = cx;
                    cachedCz = cz;
                }
                Block b = cachedChunk.getBlock(wx & 15, wy, wz & 15);
                BlockData newData = resolveBlockData(sid);
                boolean isBoundary = lx == 0 || lx == sizeX - 1
                        || ly == 0 || ly == sizeY - 1
                        || lz == 0 || lz == sizeZ - 1;
                boolean checkMap = hasMaps && !mapSyncer.canSkipBlockDeltaFast(wx, wy, wz);
                BlockData oldData = (checkMap || isBoundary) ? b.getBlockData() : null;
                if (isBoundary) {
                    // Defer boundary block writes until AFTER endFlush() so setBlockData(newData, true)
                    // transitions oldData -> newData with full vanilla neighborChanged + shape updates
                    // onto outside redstone/observers while RegionListener suppresses interior physics!
                    if (!oldData.equals(newData)) {
                        if (oldData.getMaterial() != newData.getMaterial() && isContainerMaterial(newData.getMaterial())) {
                            // Newly placed container on boundary must exist before invDelta loop below.
                            b.setBlockData(newData, false);
                        }
                        deferredBoundaryBlocks.add(b);
                        deferredBoundaryData.add(newData);
                    }
                } else {
                    b.setBlockData(newData, false);
                }
                if (checkMap) {
                    mapSyncer.onBlockChanged(world, wx, wy, wz, oldData, newData);
                }

                if (trackActivity) {
                    if (wx < actMinX) actMinX = wx;
                    if (wy < actMinY) actMinY = wy;
                    if (wz < actMinZ) actMinZ = wz;
                    if (wx > actMaxX) actMaxX = wx;
                    if (wy > actMaxY) actMaxY = wy;
                    if (wz > actMaxZ) actMaxZ = wz;
                }
            }
            if (trackActivity && actMinX <= actMaxX) {
                shaderOverlay.recordActiveBounds(actMinX, actMinY, actMinZ, actMaxX, actMaxY, actMaxZ);
            }

            // Boundary comparator analog updates: wake adjacent vanilla dust/repeaters/comparators.
            for (int i = 0; i < compDeltaCount; i++) {
                int lx = buf.getInt(off);
                int ly = buf.getInt(off + 4);
                int lz = buf.getInt(off + 8);
                off += 16;
                if (lx == 0 || lx == sizeX - 1 || ly == 0 || ly == sizeY - 1 || lz == 0 || lz == sizeZ - 1) {
                    deferredComparatorBlocks.add(world.getBlockAt(originX + lx, originY + ly, originZ + lz));
                }
            }

            // Apply container inventory slot deltas (interior + halo boundary containers).
            Set<Long> touchedContainers = invDeltaCount > 0 ? new HashSet<>() : null;
            for (int i = 0; i < invDeltaCount; i++) {
                int lx = buf.getInt(off);
                int ly = buf.getInt(off + 4);
                int lz = buf.getInt(off + 8);
                int slot = buf.getInt(off + 12);
                int count = buf.getInt(off + 16);
                int itemIdx = buf.getInt(off + 20);
                off += 24;
                int wx = originX + lx, wy = originY + ly, wz = originZ + lz;
                BlockState tile = world.getBlockAt(wx, wy, wz).getState();
                if (tile instanceof Container c) {
                    Inventory inv = ownInventory(c);
                    if (slot >= 0 && slot < inv.getSize()) {
                        if (count <= 0 || itemIdx < 0 || itemIdx >= itemPaletteCache.size()) {
                            inv.setItem(slot, null);
                        } else {
                            ItemStack copy = itemPaletteCache.get(itemIdx).clone();
                            copy.setAmount(count);
                            inv.setItem(slot, copy);
                        }
                        touchedContainers.add(packPos(wx, wy, wz));
                    }
                }
            }
            if (touchedContainers != null) {
                for (long cKey : touchedContainers) {
                    int wx = unpackX(cKey), wy = unpackY(cKey), wz = unpackZ(cKey);
                    Block cb = world.getBlockAt(wx, wy, wz);
                    BlockState tile = cb.getState();
                    if (tile instanceof Container c) {
                        lastSyncedContainerDigest.put(cKey, computeContainerDigest(tile, c));
                    } else {
                        lastSyncedContainerDigest.remove(cKey);
                    }
                    if (!box.contains(wx, wy, wz)) {
                        deferredHaloContainerKeys.add(cKey);
                        deferredComparatorBlocks.add(cb);
                    } else {
                        int lx = wx - originX, ly = wy - originY, lz = wz - originZ;
                        if (lx == 0 || lx == sizeX - 1 || ly == 0 || ly == sizeY - 1 || lz == 0 || lz == sizeZ - 1) {
                            deferredComparatorBlocks.add(cb);
                        }
                    }
                }
            }
        } finally {
            SpigotRegionManager.endFlush();
        }
        dispatchDeferredBoundaryUpdates(world);
        if (mapSyncer.hasOverlappingMaps() && overflowCursor >= overflowCount) {
            mapSyncer.flushDirtyPixels(world);
        }
        if (entitiesNeedSync) {
            drainAndHandOffExitedEntities(world);
            if (!nativeEntityToUuid.isEmpty()) {
                syncNativeEntitiesToWorld(world);
            }
            lastEntitySyncTick = totalTicks;
        }
        if (randomTickDelta > 0L) {
            runRegionRandomTicks(world, randomTickDelta, warpBurst);
        }
        lastFlushNs = System.nanoTime() - t0;
    }

    /**
     * Runs region-scaled random ticks on Paper servers (which expose {@code Block.randomTick()}),
     * scaled linearly by {@code deltaSimTicks} and the world's {@code randomTickSpeed} gamerule.
     */
    private void runRegionRandomTicks(World world, long deltaSimTicks, boolean warpBurst) {
        if (PAPER_BLOCK_RANDOM_TICK == null || deltaSimTicks <= 0L || closed || handle == 0 || world == null) {
            return;
        }
        Integer speedObj = world.getGameRuleValue(org.bukkit.GameRule.RANDOM_TICK_SPEED);
        int randomTickSpeed = speedObj != null ? speedObj : 0;
        if (randomTickSpeed <= 0) {
            return;
        }
        int spanX = box.maxX() - box.minX() + 1;
        int spanY = box.maxY() - box.minY() + 1;
        int spanZ = box.maxZ() - box.minZ() + 1;
        long totalVol = (long) spanX * spanY * spanZ;
        int plannedPicks = randomTickScheduler.planBlockPicks(deltaSimTicks, randomTickSpeed, totalVol, warpBurst);
        if (plannedPicks <= 0) {
            return;
        }
        long maxNanos = warpBurst ? RandomTickScheduler.MAX_NANOS_ON_WARP : RandomTickScheduler.MAX_NANOS_PER_TICK;
        long deadline = System.nanoTime() + maxNanos;
        java.util.concurrent.ThreadLocalRandom rng = java.util.concurrent.ThreadLocalRandom.current();
        int executedPicks = 0;

        SpigotRegionManager.beginRegionRandomTick();
        try {
            for (int i = 0; i < plannedPicks; i++) {
                if ((i & 63) == 63 && System.nanoTime() >= deadline) {
                    break;
                }
                int rx = box.minX() + rng.nextInt(spanX);
                int ry = box.minY() + rng.nextInt(spanY);
                int rz = box.minZ() + rng.nextInt(spanZ);
                if (!world.isChunkLoaded(rx >> 4, rz >> 4)) {
                    executedPicks++;
                    continue;
                }
                Block blk = world.getBlockAt(rx, ry, rz);
                if (!blk.getType().isAir()) {
                    try {
                        PAPER_BLOCK_RANDOM_TICK.invoke(blk);
                    } catch (Throwable ignored) {}
                }
                executedPicks++;
            }
        } finally {
            SpigotRegionManager.endRegionRandomTick();
        }
        randomTickScheduler.consumeExecutedBlockPicks(executedPicks);

        if (!pendingSilentInteriorEdits.isEmpty()) {
            yieldRequested.set(true);
            nativeLock.lock();
            try {
                yieldRequested.set(false);
                if (handle != 0) {
                    flushPendingEditsLocked(false);
                }
            } finally {
                nativeLock.unlock();
            }
            if (mapSyncer.hasOverlappingMaps()) {
                mapSyncer.flushDirtyPixels(world);
            }
        }
    }

    private void drainAndHandOffExitedEntities(World world) {
        if (closed || handle == 0 || world == null) return;
        final String[][] exitedItems = new String[1][];
        final String[][] exitedArrows = new String[1][];
        final String[][] exitedCarts = new String[1][];
        if (hasPrefetchedExited) {
            exitedItems[0] = this.prefetchedExitedItems;
            exitedArrows[0] = this.prefetchedExitedArrows;
            exitedCarts[0] = this.prefetchedExitedCarts;
            this.prefetchedExitedItems = null;
            this.prefetchedExitedArrows = null;
            this.prefetchedExitedCarts = null;
            this.hasPrefetchedExited = false;
        } else {
            withNativeLock(() -> {
                if (handle != 0) {
                    exitedItems[0] = NativeTickBridge.nativeDrainExitedItems(handle);
                    exitedArrows[0] = NativeTickBridge.nativeDrainExitedArrows(handle);
                    if (!nativeEntityToUuid.isEmpty()) {
                        exitedCarts[0] = NativeTickBridge.nativeDrainExitedMinecarts(handle);
                    }
                }
            });
        }
        if (exitedItems[0] != null) {
            for (String spec : exitedItems[0]) {
                if (spec == null || spec.isEmpty()) continue;
                String[] p = spec.split("\\|");
                if (p.length < 10) continue;
                try {
                    String itemId = p[0];
                    int count = Integer.parseInt(p[1]);
                    double wx = originX + Double.parseDouble(p[2]);
                    double wy = originY + Double.parseDouble(p[3]);
                    double wz = originZ + Double.parseDouble(p[4]);
                    double vx = Double.parseDouble(p[5]);
                    double vy = Double.parseDouble(p[6]);
                    double vz = Double.parseDouble(p[7]);
                    int pickupDelay = Integer.parseInt(p[9]);
                    Material mat = Material.matchMaterial(itemId);
                    if (mat != null && count > 0) {
                        org.bukkit.entity.Item dropped = world.dropItem(
                                new Location(world, wx, wy, wz),
                                new ItemStack(mat, Math.min(64, count)));
                        dropped.setVelocity(new Vector(vx, vy, vz));
                        dropped.setPickupDelay(Math.max(0, pickupDelay));
                    }
                } catch (RuntimeException ignored) {}
            }
        }
        if (exitedArrows[0] != null) {
            for (String spec : exitedArrows[0]) {
                if (spec == null || spec.isEmpty()) continue;
                String[] p = spec.split("\\|", -1);
                if (p.length < 14) continue;
                try {
                    double wx = originX + Double.parseDouble(p[1]);
                    double wy = originY + Double.parseDouble(p[2]);
                    double wz = originZ + Double.parseDouble(p[3]);
                    double vx = Double.parseDouble(p[4]);
                    double vy = Double.parseDouble(p[5]);
                    double vz = Double.parseDouble(p[6]);
                    int pickup = Integer.parseInt(p[7]);
                    double damage = Double.parseDouble(p[8]);
                    org.bukkit.entity.Arrow arrow = world.spawn(
                            new Location(world, wx, wy, wz), org.bukkit.entity.Arrow.class);
                    arrow.setVelocity(new Vector(vx, vy, vz));
                    arrow.setDamage(damage);
                    arrow.setPickupStatus(switch (pickup) {
                        case 1 -> AbstractArrow.PickupStatus.ALLOWED;
                        case 2 -> AbstractArrow.PickupStatus.CREATIVE_ONLY;
                        default -> AbstractArrow.PickupStatus.DISALLOWED;
                    });
                } catch (RuntimeException ignored) {}
            }
        }
        if (exitedCarts[0] != null) {
            for (String spec : exitedCarts[0]) {
                if (spec == null || spec.isEmpty()) continue;
                String[] p = spec.split("\\|", -1);
                if (p.length < 9) continue;
                try {
                    int nid = Integer.parseInt(p[0]);
                    double wx = originX + Double.parseDouble(p[1]);
                    double wy = originY + Double.parseDouble(p[2]);
                    double wz = originZ + Double.parseDouble(p[3]);
                    double vx = Double.parseDouble(p[4]);
                    double vy = Double.parseDouble(p[5]);
                    double vz = Double.parseDouble(p[6]);
                    float yaw = Float.parseFloat(p[7]);
                    UUID uuid = nativeEntityToUuid.remove(nid);
                    if (uuid == null) continue;
                    Entity ent = Bukkit.getEntity(uuid);
                    if (ent != null && ent.isValid()) {
                        int bx = (int) Math.floor(wx), by = (int) Math.floor(wy), bz = (int) Math.floor(wz);
                        if (box.contains(bx, by, bz)) {
                            if (vx > 1e-6 && bx == box.maxX()) wx = (box.maxX() + 1) + 1e-3;
                            else if (vx < -1e-6 && bx == box.minX()) wx = box.minX() - 1e-3;
                            if (vz > 1e-6 && bz == box.maxZ()) wz = (box.maxZ() + 1) + 1e-3;
                            else if (vz < -1e-6 && bz == box.minZ()) wz = box.minZ() - 1e-3;
                        }
                        ent.setGravity(true);
                        ent.teleport(new Location(world, wx, wy, wz, yaw, 0f));
                        ent.setVelocity(new Vector(vx, vy, vz));
                    }
                } catch (RuntimeException ignored) {}
            }
            hasOwnedEntities = !nativeEntityToUuid.isEmpty();
        }
    }

    private void syncNativeEntitiesToWorld(World world) {
        if (nativeEntityToUuid.isEmpty() || handle == 0) {
            return;
        }
        final double[][] holder = new double[1][];
        withNativeLock(() -> {
            if (handle != 0) {
                holder[0] = NativeTickBridge.nativeFetchEntities(handle);
            }
        });
        double[] packed = holder[0];
        if (packed == null || packed.length < 7) {
            return;
        }
        for (int i = 0; i + 6 < packed.length; i += 7) {
            int nid = (int) packed[i];
            UUID uuid = nativeEntityToUuid.get(nid);
            if (uuid == null) continue;
            Entity ent = Bukkit.getEntity(uuid);
            if (ent == null || !ent.isValid()) continue;
            double wx = originX + packed[i + 1];
            double wy = originY + packed[i + 2];
            double wz = originZ + packed[i + 3];
            double vx = packed[i + 4];
            double vy = packed[i + 5];
            double vz = packed[i + 6];
            if (!Double.isFinite(wx) || !Double.isFinite(wy) || !Double.isFinite(wz)) continue;
            Location cur = ent.getLocation();
            if (Math.abs(cur.getX() - wx) > 1e-5 || Math.abs(cur.getY() - wy) > 1e-5 || Math.abs(cur.getZ() - wz) > 1e-5) {
                ent.teleport(new Location(world, wx, wy, wz, cur.getYaw(), cur.getPitch()));
            }
            if (Double.isFinite(vx) && Double.isFinite(vy) && Double.isFinite(vz)) {
                ent.setVelocity(new Vector(vx, vy, vz));
            }
        }
    }

    private void flushOverflowBlockDeltas(World world, long budgetEnd) {
        if (overflowBlockDeltas == null || overflowCursor >= overflowCount) return;
        SpigotRegionManager.beginFlush();
        try {
            Chunk cachedChunk = null;
            int cachedCx = Integer.MIN_VALUE;
            int cachedCz = Integer.MIN_VALUE;
            boolean hasMaps = mapSyncer.hasOverlappingMaps();
            while (overflowCursor < overflowCount) {
                if (budgetEnd != Long.MAX_VALUE && (overflowCursor & 255) == 255 && System.nanoTime() >= budgetEnd) {
                    return;
                }
                int base = overflowCursor * 4;
                int lx = overflowBlockDeltas[base];
                int ly = overflowBlockDeltas[base + 1];
                int lz = overflowBlockDeltas[base + 2];
                int sid = overflowBlockDeltas[base + 3];
                overflowCursor++;
                if (sid >= 0 && sid < paletteCache.size()) {
                    int wx = originX + lx, wy = originY + ly, wz = originZ + lz;
                    int cx = wx >> 4, cz = wz >> 4;
                    if (cx != cachedCx || cz != cachedCz) {
                        cachedChunk = world.getChunkAt(cx, cz);
                        cachedCx = cx;
                        cachedCz = cz;
                    }
                    Block b = cachedChunk.getBlock(wx & 15, wy, wz & 15);
                    BlockData nd = resolveBlockData(sid);
                    boolean isBoundary = lx == 0 || lx == sizeX - 1
                            || ly == 0 || ly == sizeY - 1
                            || lz == 0 || lz == sizeZ - 1;
                    boolean checkMap = hasMaps && !mapSyncer.canSkipBlockDeltaFast(wx, wy, wz);
                    BlockData oldData = (checkMap || isBoundary) ? b.getBlockData() : null;
                    if (isBoundary) {
                        if (!oldData.equals(nd)) {
                            deferredBoundaryBlocks.add(b);
                            deferredBoundaryData.add(nd);
                        }
                    } else {
                        b.setBlockData(nd, false);
                    }
                    if (checkMap) {
                        mapSyncer.onBlockChanged(world, wx, wy, wz, oldData, nd);
                    }
                }
            }
        } finally {
            SpigotRegionManager.endFlush();
        }
        dispatchDeferredBoundaryUpdates(world);
        if (mapSyncer.hasOverlappingMaps() && overflowCursor >= overflowCount) {
            mapSyncer.flushDirtyPixels(world);
        }
        overflowBlockDeltas = null;
        overflowCursor = 0;
        overflowCount = 0;
    }

    private static String computeContainerDigest(BlockState tile, Container container) {
        String blockName = tile.getType().getKey().toString();
        int blockedMask = 0;
        if (tile instanceof Crafter crafter) {
            for (int s = 0; s < 9; s++) {
                if (crafter.isSlotDisabled(s)) blockedMask |= (1 << s);
            }
        }
        Inventory inv = ownInventory(container);
        StringBuilder dig = new StringBuilder(64).append(blockName).append('#').append(blockedMask);
        for (int slot = 0, size = inv.getSize(); slot < size; slot++) {
            ItemStack stack = inv.getItem(slot);
            if (stack != null && !stack.getType().isAir() && stack.getAmount() > 0) {
                dig.append('|').append(slot).append(':').append(stack.getAmount()).append(':').append(encodeItemSpec(stack));
            }
        }
        return dig.toString();
    }

    private void dispatchDeferredBoundaryUpdates(World world) {
        int bCount = deferredBoundaryBlocks.size();
        int cCount = deferredComparatorBlocks.size();
        int hCount = deferredHaloContainerKeys.size();
        if (bCount == 0 && cCount == 0 && hCount == 0) return;

        Block[] blocks = bCount > 0 ? deferredBoundaryBlocks.toArray(new Block[0]) : null;
        BlockData[] datas = bCount > 0 ? deferredBoundaryData.toArray(new BlockData[0]) : null;
        Block[] compBlocks = cCount > 0 ? deferredComparatorBlocks.toArray(new Block[0]) : null;
        long[] haloKeys = null;
        if (hCount > 0) {
            haloKeys = new long[hCount];
            for (int i = 0; i < hCount; i++) haloKeys[i] = deferredHaloContainerKeys.get(i);
        }
        deferredBoundaryBlocks.clear();
        deferredBoundaryData.clear();
        deferredComparatorBlocks.clear();
        deferredHaloContainerKeys.clear();

        if (blocks != null) {
            for (int i = 0; i < blocks.length; i++) {
                Block b = blocks[i];
                BlockData newData = datas[i];
                if (!b.getBlockData().equals(newData)) {
                    b.setBlockData(newData, true);
                } else {
                    b.getState().update(true, true);
                }
                SpigotRegionManager.onRegionBoundaryChanged(world, b.getX(), b.getY(), b.getZ(), newData, this);
                for (BlockFace f : CARDINALS) {
                    Block nb = b.getRelative(f);
                    if (!box.contains(nb) && nb.getType().isOccluding()) {
                        nb.getState().update(true, true);
                    }
                }
            }
        }
        if (compBlocks != null) {
            for (Block cb : compBlocks) {
                cb.getState().update(true, true);
            }
        }
        if (haloKeys != null) {
            for (long hk : haloKeys) {
                SpigotRegionManager.onRegionContainerChanged(
                        world, unpackX(hk), unpackY(hk), unpackZ(hk), this);
            }
        }
    }

    private void updateWarpBossBar(World world) {
        if (!activeWarp) {
            if (warpBossBar != null) clearWarpBossBar();
            return;
        }
        if (warpBossBar == null) {
            warpBossBar = Bukkit.createBossBar("⚡ Warping " + name + "...", BarColor.PURPLE, BarStyle.SEGMENTED_10);
        }
        double prog = warpRequestedTicks > 0 ? Math.min(1.0, (double) warpExecutedTicks / warpRequestedTicks) : 0.0;
        warpBossBar.setProgress(prog);
        long elapsed = Math.max(1L, System.nanoTime() - warpStartNs);
        double tps = warpExecutedTicks * 1e9 / elapsed;
        warpBossBar.setTitle(String.format(
                Locale.ROOT, "⚡ Warping %s  •  %,d / %,d ticks (%,.0f TPS · %s)",
                name, warpExecutedTicks, warpRequestedTicks, tps, lastStats.modeName()));
        for (Player p : world.getPlayers()) {
            if (box.inflatedBy(128).contains(p.getLocation())) {
                warpBossBar.addPlayer(p);
            }
        }
    }

    private void clearWarpBossBar() {
        if (warpBossBar != null) {
            warpBossBar.removeAll();
            warpBossBar = null;
        }
    }

    private void sendNearbyActionBar(World world, String message) {
        IntBox notifyBox = box.inflatedBy(48);
        TextComponent comp = new TextComponent(message);
        for (Player p : world.getPlayers()) {
            if (notifyBox.contains(p.getLocation())) {
                p.spigot().sendMessage(ChatMessageType.ACTION_BAR, comp);
            }
        }
    }

    private void withNativeLock(Runnable r) {
        yieldRequested.set(true);
        nativeLock.lock();
        try {
            yieldRequested.set(false);
            r.run();
        } finally {
            nativeLock.unlock();
        }
    }

    // ---- Encoding helpers ----

    private static String encodeItemSpec(ItemStack stack) {
        String baseId = stack.getType().getKey().toString();
        ItemMeta meta = stack.getItemMeta();
        if (meta instanceof BlockStateMeta bsm && bsm.getBlockState() instanceof ShulkerBox shulker) {
            Inventory inner = shulker.getInventory();
            StringBuilder sb = new StringBuilder();
            boolean first = true;
            for (int s = 0; s < inner.getSize(); s++) {
                ItemStack it = inner.getItem(s);
                if (it == null || it.getType().isAir() || it.getAmount() <= 0) continue;
                if (first) {
                    sb.append(baseId).append('|');
                    first = false;
                } else {
                    sb.append(',');
                }
                sb.append(s).append(':').append(it.getAmount()).append(':').append(it.getType().getKey());
            }
            if (!first) return sb.toString();
        }
        return baseId;
    }

    private static ItemStack decodeItemTemplate(String spec) {
        int sep = spec.indexOf('|');
        String baseId = sep < 0 ? spec : spec.substring(0, sep);
        Material mat = materialFromKey(baseId);
        ItemStack stack = new ItemStack(mat, 1);
        if (sep >= 0 && stack.getItemMeta() instanceof BlockStateMeta bsm
                && bsm.getBlockState() instanceof ShulkerBox shulker) {
            Inventory inv = shulker.getInventory();
            for (String entry : spec.substring(sep + 1).split(",")) {
                int c1 = entry.indexOf(':');
                int c2 = c1 >= 0 ? entry.indexOf(':', c1 + 1) : -1;
                if (c1 <= 0 || c2 <= c1 + 1) continue;
                int slot = Integer.parseInt(entry.substring(0, c1));
                int count = Integer.parseInt(entry.substring(c1 + 1, c2));
                Material innerMat = materialFromKey(entry.substring(c2 + 1));
                if (slot >= 0 && slot < inv.getSize() && count > 0 && !innerMat.isAir()) {
                    inv.setItem(slot, new ItemStack(innerMat, count));
                }
            }
            bsm.setBlockState(shulker);
            stack.setItemMeta(bsm);
        }
        return stack;
    }

    private static Material materialFromKey(String id) {
        NamespacedKey key = NamespacedKey.fromString(id);
        Material m = key != null ? Material.matchMaterial(key.getKey()) : null;
        return m != null ? m : Material.STONE;
    }

    /**
     * The slots stored in this very block. For half of a double chest getInventory() returns both
     * halves, which would count every item twice.
     */
    static Inventory ownInventory(Container container) {
        return container instanceof Chest chest ? chest.getBlockInventory() : container.getInventory();
    }

    static boolean isContainerMaterial(Material m) {
        String n = m.name();
        return n.contains("CHEST") || n.contains("BARREL") || n.contains("HOPPER")
                || n.contains("DROPPER") || n.contains("DISPENSER") || n.contains("SHULKER_BOX")
                || n.contains("FURNACE") || n.equals("SMOKER") || n.equals("CRAFTER")
                || n.equals("BREWING_STAND") || n.equals("CHISELED_BOOKSHELF");
    }

    private static int[] uuidToInts(UUID u) {
        long msb = u.getMostSignificantBits();
        long lsb = u.getLeastSignificantBits();
        return new int[]{(int) (msb >>> 32), (int) msb, (int) (lsb >>> 32), (int) lsb};
    }

    private static long packPos(int x, int y, int z) {
        return (((long) x & 0x3FFFFFFL) << 38) | (((long) z & 0x3FFFFFFL) << 12) | ((long) y & 0xFFFL);
    }

    private static int unpackX(long k) { return (int) (k >> 38); }
    private static int unpackY(long k) { return (int) ((k << 52) >> 52); }
    private static int unpackZ(long k) { return (int) ((k << 26) >> 38); }

    private static final class IntBuffer {
        private int[] data;
        private int len = 0;

        IntBuffer(int cap) { this.data = new int[Math.max(16, cap)]; }
        private void grow(int need) {
            if (len + need > data.length) {
                data = Arrays.copyOf(data, Math.max(data.length * 2, len + need));
            }
        }
        void add2(int a, int b) { grow(2); data[len++] = a; data[len++] = b; }
        void add3(int a, int b, int c) { grow(3); data[len++] = a; data[len++] = b; data[len++] = c; }
        void add4(int a, int b, int c, int d) { grow(4); data[len++] = a; data[len++] = b; data[len++] = c; data[len++] = d; }
        void add6(int a, int b, int c, int d, int e, int f) {
            grow(6); data[len++] = a; data[len++] = b; data[len++] = c; data[len++] = d; data[len++] = e; data[len++] = f;
        }
        int[] toArray() { return Arrays.copyOf(data, len); }
    }
}
