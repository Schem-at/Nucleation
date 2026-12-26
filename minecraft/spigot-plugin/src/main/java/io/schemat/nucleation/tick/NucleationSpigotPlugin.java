package io.schemat.nucleation.tick;

import org.bukkit.NamespacedKey;
import org.bukkit.Bukkit;
import org.bukkit.command.PluginCommand;
import org.bukkit.plugin.java.JavaPlugin;
import org.bukkit.scheduler.BukkitTask;

/**
 * Spigot / Paper / Purpur entrypoint for the Nucleation Tick Engine plugin.
 *
 * <p>100% pure Bukkit/Spigot API (zero NMS), bundling the identical Rust
 * {@code mc-tick} + Cranelift JIT native libraries used by the Fabric mod.
 */
public final class NucleationSpigotPlugin extends JavaPlugin {
    private SpigotConfig pluginConfig;
    private BukkitTask tickTask;
    private NamespacedKey probeWandKey;
    private NamespacedKey autoBusWandKey;

    public SpigotConfig getPluginConfig() {
        return pluginConfig;
    }

    public NamespacedKey getProbeWandKey() {
        return probeWandKey;
    }

    public NamespacedKey getAutoBusWandKey() {
        return autoBusWandKey;
    }

    @Override
    public void onEnable() {
        saveDefaultConfig();
        this.pluginConfig = new SpigotConfig(getConfig());
        this.probeWandKey = new NamespacedKey(this, "probe_wand");
        this.autoBusWandKey = new NamespacedKey(this, "autobus_wand");
        NativeTickBridge.setPluginDataDir(getDataFolder().toPath());

        try {
            NativeTickBridge.ensureLoaded();
            getLogger().info("Loaded native mc-tick + Cranelift JIT backend from " + NativeTickBridge.getLoadedFrom());
        } catch (Throwable t) {
            getLogger().severe("Failed to load native mc-tick JNI library: " + t.getMessage());
            getServer().getPluginManager().disablePlugin(this);
            return;
        }

        SpigotPlacementManager.init(this);
        SpigotWandManager.init(this);
        SpigotAutoBusWand.init(this);
        SpigotPackServer.start(this, pluginConfig);
        getServer().getPluginManager().registerEvents(new RegionListener(this), this);
        if (Bukkit.getPluginManager().getPlugin("WorldEdit") != null
                || Bukkit.getPluginManager().getPlugin("FastAsyncWorldEdit") != null) {
            WorldEditHook.registerLiveSync(this);
        }
        if (pluginConfig.plotSquaredEnabled) {
            PlotSquaredHook.init(this);
        }
        if (NucleationPermissions.isLuckPermsAvailable()) {
            getLogger().info("Detected LuckPerms — enabled granular per-rank permissions and meta limits.");
        }

        SpigotCommand cmdExec = new SpigotCommand(this);
        PluginCommand cmd = getCommand("nucleation");
        if (cmd != null) {
            cmd.setExecutor(cmdExec);
            cmd.setTabCompleter(cmdExec);
        }

        SpigotRegionManager.loadRegions(this);
        this.tickTask = Bukkit.getScheduler().runTaskTimer(this, SpigotRegionManager::tickAll, 1L, 1L);
        SpigotUpdater.checkOnStartup(this);
    }

    @Override
    public void onDisable() {
        if (tickTask != null) {
            tickTask.cancel();
            tickTask = null;
        }
        SpigotHudManager.clearAll();
        SpigotAutoBusWand.shutdownAll();
        SpigotWandManager.shutdownAll();
        SpigotCoreCommands.shutdownAll();
        SpigotPlacementManager.shutdownAll();
        SpigotRegionManager.shutdownAll();
        SpigotPackServer.stop();
    }
}
