package io.schemat.nucleation.tick;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import java.io.IOException;
import java.nio.file.Path;
import java.time.Instant;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import net.md_5.bungee.api.ChatColor;
import net.md_5.bungee.api.chat.ClickEvent;
import net.md_5.bungee.api.chat.ComponentBuilder;
import net.md_5.bungee.api.chat.HoverEvent;
import net.md_5.bungee.api.chat.TextComponent;
import net.md_5.bungee.api.chat.hover.content.Text;
import org.bukkit.Bukkit;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.command.Command;
import org.bukkit.command.CommandExecutor;
import org.bukkit.command.CommandSender;
import org.bukkit.command.TabCompleter;
import org.bukkit.entity.Player;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.meta.ItemMeta;
import org.bukkit.persistence.PersistentDataType;

/**
 * Full {@code /nucleation} (and {@code /nuc}) command &amp; tab-completion suite
 * with 1:1 UX parity with the Fabric edition.
 */
final class SpigotCommand implements CommandExecutor, TabCompleter {
    private static final List<String> ROOT_SUBS = List.of(
            "bind", "rebind", "unbind", "status", "list", "regions", "tps", "rate", "warp", "stop", "step",
            "pause", "resume", "save", "checkpoint", "rewind", "reset", "record", "back", "fwd", "scrub", "use",
            "visual", "sync", "flush", "budget", "shader", "probe", "scope", "break", "fuzz", "evolve",
            "hud", "update", "jit", "fastwire", "stretch", "autocompile", "keeploaded",
            "load", "paste", "normalize", "sdf", "shape", "voxelize", "export",
            "palette", "recolor", "blockinfo", "autostack", "stack", "diff", "inspect",
            "drc", "route", "autobus", "bus", "wand",
            "rotate", "nudge", "lock", "confirm", "cancel", "undo",
            "help"
    );

    private final NucleationSpigotPlugin plugin;

    SpigotCommand(NucleationSpigotPlugin plugin) {
        this.plugin = plugin;
    }

    @Override
    public boolean onCommand(CommandSender sender, Command cmd, String label, String[] args) {
        if (!hasPerm(sender, NucleationPermissions.USE)) {
            sender.sendMessage(ChatColor.RED + "[Nucleation] You lack permission (" + NucleationPermissions.USE + ").");
            return true;
        }
        if (args.length == 0) {
            return cmdOpenMenu(sender);
        }
        String sub = args[0].toLowerCase(Locale.ROOT);
        String needed = requiredPermissionFor(sub);
        if (needed != null && !hasPerm(sender, needed)) {
            sender.sendMessage(ChatColor.RED + "[Nucleation] You lack permission (" + needed + ").");
            return true;
        }
        try {
            return switch (sub) {
                case "help" -> cmdHelp(sender, args);
                case "status" -> cmdStatus(sender, arg(args, 1));
                case "list", "regions" -> cmdList(sender);
                case "bind" -> cmdBind(sender, args);
                case "rebind" -> cmdRebind(sender, arg(args, 1));
                case "unbind" -> cmdUnbind(sender, arg(args, 1));
                case "tps" -> cmdTps(sender, args);
                case "rate" -> cmdRate(sender, args);
                case "step" -> cmdStep(sender, args);
                case "warp" -> cmdWarp(sender, args);
                case "stop" -> cmdStopWarp(sender, arg(args, 1));
                case "pause" -> cmdPaused(sender, true, arg(args, 1));
                case "resume" -> cmdPaused(sender, false, arg(args, 1));
                case "save" -> cmdSaveOrCheckpoint(sender, args);
                case "checkpoint" -> cmdCheckpoint(sender, arg(args, 1));
                case "rewind", "reset" -> cmdRewind(sender, arg(args, 1));
                case "record" -> cmdRecord(sender, args);
                case "back" -> cmdBack(sender, args);
                case "fwd" -> cmdFwd(sender, args);
                case "scrub" -> cmdScrub(sender, args);
                case "use" -> cmdUse(sender, args);
                case "visual" -> cmdVisual(sender, args);
                case "sync" -> cmdSync(sender, arg(args, 1));
                case "flush" -> cmdFlush(sender, args);
                case "budget" -> cmdBudget(sender, args);
                case "shader" -> cmdShader(sender, args);
                case "probe" -> cmdProbe(sender, args);
                case "scope" -> cmdScope(sender, args);
                case "break" -> cmdBreak(sender, args);
                case "fuzz" -> cmdFuzz(sender, args);
                case "evolve" -> cmdEvolve(sender, args);
                case "hud" -> cmdHud(sender, args);
                case "update" -> cmdUpdate(sender, args);
                case "jit" -> cmdBoolFlag(sender, "Turbo mode", args, (r, v) -> r.setJitEnabled(v));
                case "fastwire" -> cmdBoolFlag(sender, "Fast-wire", args, (r, v) -> r.setFastWire(v));
                case "stretch" -> cmdBoolFlag(sender, "Boundary pulse-stretching", args, (r, v) -> r.setPulseStretch(v));
                case "autocompile" -> cmdBoolFlag(sender, "Auto-optimize", args, (r, v) -> r.setAutocompile(v));
                case "keeploaded" -> cmdBoolFlag(sender, "Chunk keep-loaded", args, (r, v) -> r.setKeepLoaded(v));
                case "load", "paste" -> SpigotCoreCommands.cmdLoad(plugin, sender, args);
                case "normalize" -> SpigotCoreCommands.cmdNormalize(plugin, sender, args);
                case "sdf" -> SpigotCoreCommands.cmdSdf(plugin, sender, args);
                case "shape" -> SpigotCoreCommands.cmdShape(plugin, sender, args);
                case "voxelize" -> SpigotCoreCommands.cmdVoxelize(plugin, sender, args);
                case "export" -> SpigotCoreCommands.cmdExport(plugin, sender, args);
                case "palette" -> SpigotCoreCommands.cmdPalette(plugin, sender, args);
                case "recolor" -> SpigotCoreCommands.cmdRecolor(plugin, sender, args);
                case "blockinfo" -> SpigotCoreCommands.cmdBlockInfo(plugin, sender, args);
                case "autostack", "stack" -> SpigotCoreCommands.cmdAutoStack(plugin, sender, args);
                case "diff" -> SpigotCoreCommands.cmdDiff(plugin, sender, args);
                case "inspect" -> SpigotCoreCommands.cmdInspect(plugin, sender, args);
                case "drc" -> SpigotCoreCommands.cmdDrc(plugin, sender, args);
                case "route", "autobus", "bus" -> SpigotCoreCommands.cmdRoute(plugin, sender, args);
                case "wand" -> SpigotWandManager.cmdWand(sender, args);
                case "rotate" -> SpigotCoreCommands.cmdRotate(sender, args);
                case "nudge" -> SpigotCoreCommands.cmdNudge(sender, args);
                case "lock" -> SpigotCoreCommands.cmdLock(sender);
                case "confirm" -> SpigotCoreCommands.cmdConfirm(sender, args);
                case "cancel" -> SpigotCoreCommands.cmdCancel(sender);
                case "undo" -> SpigotCoreCommands.cmdUndo(sender);
                default -> {
                    sender.sendMessage(ChatColor.RED + "[Nucleation] Unknown subcommand '" + sub + "'. Run /nuc help.");
                    yield true;
                }
            };
        } catch (Exception e) {
            sender.sendMessage(ChatColor.RED + "[Nucleation] Error: " + e.getMessage());
            return true;
        }
    }

    private static boolean hasPerm(CommandSender s, String node) {
        return s.hasPermission(NucleationPermissions.ADMIN) || s.hasPermission(node);
    }

    private static boolean bypassesLimits(CommandSender s) {
        return s.hasPermission(NucleationPermissions.ADMIN) || s.hasPermission(NucleationPermissions.BYPASS_LIMITS);
    }

    private static String requiredPermissionFor(String sub) {
        return switch (sub) {
            case "help", "status", "list", "regions", "hud", "blockinfo", "palette", "wand" -> NucleationPermissions.USE;
            case "bind", "rebind", "unbind" -> NucleationPermissions.BIND;
            case "tps", "rate", "step", "warp", "stop", "pause", "resume", "use" -> NucleationPermissions.SPEED;
            case "checkpoint", "rewind", "reset", "record", "back", "fwd", "scrub",
                 "visual", "sync", "flush", "budget", "shader", "probe", "scope", "break",
                 "jit", "fastwire", "stretch", "autocompile",
                 "export", "diff", "inspect", "drc" -> NucleationPermissions.DEBUG;
            case "load", "paste", "save", "normalize", "sdf", "shape", "voxelize", "recolor",
                 "autostack", "stack", "route", "autobus", "bus",
                 "rotate", "nudge", "lock", "confirm", "cancel", "undo" -> NucleationPermissions.PASTE;
            case "fuzz", "evolve" -> NucleationPermissions.LAB;
            case "update" -> NucleationPermissions.UPDATE;
            case "keeploaded" -> NucleationPermissions.ADMIN;
            default -> null;
        };
    }

    private Player asPlayer(CommandSender s) {
        return s instanceof Player p ? p : null;
    }

    private SpigotRegionEngine resolve(CommandSender s, String name) {
        SpigotRegionEngine r = SpigotRegionManager.resolveTarget(name, asPlayer(s));
        if (r == null) return null;
        PlotSquaredHook.requireRegionControl(asPlayer(s), r, plugin.getPluginConfig());
        return r;
    }

    /** "NaN" and "Infinity" parse as numbers, but saving them would make regions.json unwritable. */
    static double parseFinite(String text) {
        double v = Double.parseDouble(text);
        if (!Double.isFinite(v)) {
            throw new NumberFormatException("'" + text + "' is not a finite number");
        }
        return v;
    }

    private static String arg(String[] args, int idx) {
        return idx < args.length ? args[idx] : null;
    }

    private boolean cmdHelp(CommandSender s, String[] args) {
        String rawPage = args.length >= 2 ? args[1].toLowerCase(Locale.ROOT) : "sim";
        String page = switch (rawPage) {
            case "sim", "1" -> "sim";
            case "build", "2" -> "build";
            case "route", "bus", "3" -> "route";
            case "debug", "4" -> "debug";
            default -> "sim";
        };
        if (s instanceof Player p) {
            ComponentBuilder tabs = new ComponentBuilder("⚡ Nucleation Help  ").color(ChatColor.AQUA).bold(true);
            String[][] defs = {
                    {"sim", "Sim"},
                    {"build", "Build"},
                    {"route", "Route"},
                    {"debug", "Debug"}
            };
            for (int i = 0; i < defs.length; i++) {
                if (i > 0) tabs.append(" | ").color(ChatColor.DARK_GRAY).bold(false);
                boolean active = page.equals(defs[i][0]);
                TextComponent tab = new TextComponent("[" + defs[i][1] + "]");
                tab.setColor(active ? ChatColor.AQUA : ChatColor.GRAY);
                tab.setBold(active);
                tab.setClickEvent(new ClickEvent(ClickEvent.Action.RUN_COMMAND, "/nuc help " + defs[i][0]));
                tab.setHoverEvent(new HoverEvent(HoverEvent.Action.SHOW_TEXT,
                        new Text("Show " + defs[i][1] + " commands")));
                tabs.append(tab);
            }
            p.spigot().sendMessage(tabs.create());
        } else {
            s.sendMessage(ChatColor.AQUA + "" + ChatColor.BOLD + "⚡ Nucleation Help (" + page + ")"
                    + ChatColor.GRAY + " — pages: sim | build | route | debug");
        }
        switch (page) {
            case "build" -> {
                s.sendMessage(ChatColor.GRAY + "  /nuc load <file> | paste <file> - Load schematic ghost");
                s.sendMessage(ChatColor.GRAY + "  /nuc export <file> [fmt] [reg]  - Export mesh/schematic");
                s.sendMessage(ChatColor.GRAY + "  /nuc sdf <list|preset|expr> [r] - SDF hologram preview");
                s.sendMessage(ChatColor.GRAY + "  /nuc shape <type> <r> [h] [hol] - Parametric shape ghost");
                s.sendMessage(ChatColor.GRAY + "  /nuc voxelize <file> [sz] [pal] - Voxelize .glb/.obj");
                s.sendMessage(ChatColor.GRAY + "  /nuc palette <a b> [n] | recolor <pal> - OKLab color");
                s.sendMessage(ChatColor.GRAY + "  /nuc autostack [detect|resize]  - Resize repeats");
                s.sendMessage(ChatColor.GRAY + "  /nuc rotate|nudge|lock|confirm|cancel|undo - Ghost ctrl");
            }
            case "route" -> {
                s.sendMessage(ChatColor.GRAY + "  /nuc wand [bus|path|probe|stack|inspect] - Omni-Wand");
                s.sendMessage(ChatColor.GRAY + "  /nuc bus config | set <opt> <val> - Settings card");
                s.sendMessage(ChatColor.GRAY + "  /nuc bus wp <add|pop|clear|list>  - Control points");
                s.sendMessage(ChatColor.GRAY + "  /nuc route pin <src|dst> x y z    - Add pin by coords");
                s.sendMessage(ChatColor.GRAY + "  /nuc route go [margin] [eq:t|f]   - Route & equalize");
                s.sendMessage(ChatColor.GRAY + "  /nuc route list | undo | swap | clear - Manage pins");
                s.sendMessage(ChatColor.GRAY + "  /nuc drc [region]                 - Design-rule check");
                s.sendMessage(ChatColor.GRAY + "  /nuc diff <A> [B] [preset]        - Stained-glass diff");
                s.sendMessage(ChatColor.GRAY + "  /nuc inspect [region]             - Stats & redstone");
                s.sendMessage(ChatColor.GRAY + "  /nuc blockinfo [blockId]          - Blockpedia lookup");
            }
            case "debug" -> {
                s.sendMessage(ChatColor.GRAY + "  /nuc shader <style> [region]    - Visual overlay / off");
                s.sendMessage(ChatColor.GRAY + "  /nuc probe [wand|add|list|bus]  - Signal multimeter");
                s.sendMessage(ChatColor.GRAY + "  /nuc scope [off|trigger|export] - 64t logic analyzer");
                s.sendMessage(ChatColor.GRAY + "  /nuc break [here|ch|arm|clear]  - Hardware breakpoint");
                s.sendMessage(ChatColor.GRAY + "  /nuc fuzz <quick|seeds|replay>  - Multi-core fuzzer");
                s.sendMessage(ChatColor.GRAY + "  /nuc evolve [gens] [pop] [mode] - Timing optimizer");
                s.sendMessage(ChatColor.GRAY + "  /nuc stretch [true|false] [reg] - Fast pulse stretch");
                s.sendMessage(ChatColor.GRAY + "  /nuc checkpoint [reg] (snapshot) | /nuc export (file)");
            }
            default -> {
                s.sendMessage(ChatColor.GRAY + "  /nuc bind <name> [x1 y1 z1 x2 y2 z2] - Bind region");
                s.sendMessage(ChatColor.GRAY + "  /nuc list | status [region]     - Bound region controls");
                s.sendMessage(ChatColor.GRAY + "  /nuc rate <0.05..100000> [reg]  - Speed multiplier");
                s.sendMessage(ChatColor.GRAY + "  /nuc warp <ticks|idle> [reg]    - Async fast-forward");
                s.sendMessage(ChatColor.GRAY + "  /nuc pause | resume | step [n]  - Playback controls");
                s.sendMessage(ChatColor.GRAY + "  /nuc checkpoint | save [reg]    - Snapshot (rewindable)");
                s.sendMessage(ChatColor.GRAY + "  /nuc record [on|off] | back|fwd - Time-travel scrub");
                s.sendMessage(ChatColor.GRAY + "  /nuc visual <mode> | /nuc hud   - Filter & HUD modes");
            }
        }
        return true;
    }

    private boolean cmdBind(CommandSender sender, String[] args) {
        String name = args.length >= 2 ? args[1] : null;
        Player p = asPlayer(sender);
        SpigotConfig cfg = plugin.getPluginConfig();
        World world;
        IntBox box;
        if (args.length >= 8) {
            world = p != null ? p.getWorld() : Bukkit.getWorlds().get(0);
            int x1 = Integer.parseInt(args[2]);
            int y1 = Integer.parseInt(args[3]);
            int z1 = Integer.parseInt(args[4]);
            int x2 = Integer.parseInt(args[5]);
            int y2 = Integer.parseInt(args[6]);
            int z2 = Integer.parseInt(args[7]);
            box = IntBox.fromCorners(x1, y1, z1, x2, y2, z2);
        } else {
            if (p == null) {
                sender.sendMessage(ChatColor.RED + "Console must pass coordinates: /nuc bind <name> <x1> <y1> <z1> <x2> <y2> <z2>");
                return true;
            }
            boolean explicitPlot = "plot".equalsIgnoreCase(name);
            if (explicitPlot) {
                name = args.length >= 3 ? args[2] : null;
            }
            box = (!explicitPlot && (Bukkit.getPluginManager().getPlugin("WorldEdit") != null
                    || Bukkit.getPluginManager().getPlugin("FastAsyncWorldEdit") != null))
                    ? WorldEditHook.getSelection(p)
                    : null;
            if (box == null && PlotSquaredHook.isAvailable() && cfg.plotSquaredEnabled && (explicitPlot || cfg.plotAutoBindCurrent)) {
                PlotSquaredHook.PlotBounds pb = PlotSquaredHook.getCurrentPlotBounds(p);
                if (pb != null) {
                    box = pb.box();
                    if (name == null || name.isBlank()) {
                        name = pb.plotId();
                    }
                }
            }
            if (box == null) {
                sender.sendMessage(ChatColor.RED + (PlotSquaredHook.isAvailable()
                        ? "[Nucleation] Stand inside your PlotSquared plot, select a WorldEdit region (//pos1 & //pos2), or pass coordinates."
                        : "[Nucleation] Select a region with WorldEdit (//pos1 & //pos2) or pass coordinates."));
                return true;
            }
            world = p.getWorld();
        }
        if (name == null || name.isBlank()) {
            name = "default";
        }
        if (p != null) {
            SpigotRegionEngine replaced = SpigotRegionManager.get(name);
            if (replaced != null) {
                PlotSquaredHook.requireRegionControl(p, replaced, cfg);
            }
            String plotErr = PlotSquaredHook.checkBoxAccess(p, world, box, cfg);
            if (plotErr != null) {
                sender.sendMessage(ChatColor.RED + "[Nucleation] " + plotErr);
                return true;
            }
            if (!bypassesLimits(sender)) {
                long maxVol = Math.min(cfg.maxRegionVolume,
                        NucleationPermissions.getMaxVolume(p.getUniqueId(), cfg.defaultMaxVolume));
                if (box.volume() > maxVol) {
                    sender.sendMessage(ChatColor.RED + String.format(
                            Locale.ROOT, "[Nucleation] Region volume (%,d blocks) exceeds your rank limit (%,d blocks).",
                            box.volume(), maxVol));
                    return true;
                }
                boolean replacingOwn = SpigotRegionManager.get(name) != null
                        && p.getUniqueId().equals(SpigotRegionManager.get(name).getOwnerUuid());
                int maxRegs = NucleationPermissions.getMaxRegions(p.getUniqueId(), cfg.defaultMaxRegions);
                int curRegs = SpigotRegionManager.countOwnedBy(p.getUniqueId());
                if (!replacingOwn && curRegs >= maxRegs) {
                    sender.sendMessage(ChatColor.RED + String.format(
                            Locale.ROOT, "[Nucleation] You already own %d/%d active Nucleation region(s) (unbind one first).",
                            curRegs, maxRegs));
                    return true;
                }
            }
        }
        long t0 = System.nanoTime();
        SpigotRegionEngine r = SpigotRegionManager.bind(plugin, name, world, box, p != null ? p.getUniqueId() : null);
        double ms = (System.nanoTime() - t0) / 1e6;
        sender.sendMessage(ChatColor.GREEN + String.format(
                Locale.ROOT,
                "[Nucleation] Bound '%s' (%dx%dx%d = %,d blocks) in %.1f ms.",
                r.getName(), box.spanX(), box.spanY(), box.spanZ(), box.volume(), ms
        ));
        sendStatusLine(sender, r);
        return true;
    }

    private boolean cmdRebind(CommandSender sender, String name) {
        SpigotRegionEngine r = resolve(sender, name);
        if (r == null) {
            sender.sendMessage(ChatColor.RED + "[Nucleation] No matching region found.");
            return true;
        }
        World w = r.getWorld();
        IntBox box = r.getBox();
        String rName = r.getName();
        java.util.UUID oldOwner = r.getOwnerUuid();
        double oldRate = r.getRate();
        int oldVis = r.getVisualSkipMask();
        int oldShader = r.getShaderStyle();
        SpigotRegionEngine fresh = SpigotRegionManager.bind(plugin, rName, w, box, oldOwner);
        fresh.setRate(oldRate);
        fresh.setVisualSkipMask(oldVis);
        fresh.setShaderStyle(oldShader);
        SpigotRegionManager.saveRegions(plugin);
        sender.sendMessage(ChatColor.GREEN + "[Nucleation] Rebound '" + rName + "' from live world blocks.");
        return true;
    }

    private boolean cmdUnbind(CommandSender sender, String name) {
        if ("all".equalsIgnoreCase(name)) {
            if (!sender.hasPermission(NucleationPermissions.ADMIN)) {
                sender.sendMessage(ChatColor.RED + "[Nucleation] '/nuc unbind all' requires " + NucleationPermissions.ADMIN + ".");
                return true;
            }
            int n = SpigotRegionManager.unbindAll(plugin);
            sender.sendMessage(ChatColor.GREEN + "[Nucleation] Unbound " + n + " region(s) and returned them to vanilla.");
            return true;
        }
        SpigotRegionEngine r = resolve(sender, name);
        if (r == null) {
            sender.sendMessage(ChatColor.RED + "[Nucleation] No matching region found.");
            return true;
        }
        SpigotRegionManager.unbind(plugin, r.getName());
        sender.sendMessage(ChatColor.GREEN + "[Nucleation] Unbound '" + r.getName() + "' and synced back to vanilla.");
        return true;
    }

    private boolean cmdOpenMenu(CommandSender sender) {
        var all = SpigotRegionManager.all();
        if (all.isEmpty()) {
            sender.sendMessage(ChatColor.YELLOW + "[Nucleation] No bound regions. Use /nuc bind <name> (or /nuc help).");
            return true;
        }
        SpigotRegionEngine focused = findFocusedRegion(asPlayer(sender));
        if (focused != null) {
            sendStatusLine(sender, focused);
            return true;
        }
        return cmdList(sender);
    }

    private SpigotRegionEngine findFocusedRegion(Player player) {
        var all = SpigotRegionManager.all();
        if (all.size() == 1) {
            return all.iterator().next();
        }
        if (player == null) {
            return null;
        }
        Location loc = player.getLocation();
        SpigotRegionEngine inside = SpigotRegionManager.findContaining(
                loc.getWorld(), loc.getBlockX(), loc.getBlockY(), loc.getBlockZ());
        if (inside != null) {
            return inside;
        }
        Block target = player.getTargetBlockExact(32);
        if (target != null) {
            SpigotRegionEngine looked = SpigotRegionManager.findContaining(
                    target.getWorld(), target.getX(), target.getY(), target.getZ());
            if (looked != null) {
                return looked;
            }
        }
        return null;
    }

    private boolean cmdList(CommandSender sender) {
        var all = SpigotRegionManager.all();
        if (all.isEmpty()) {
            sender.sendMessage(ChatColor.YELLOW + "[Nucleation] No bound regions. Use /nuc bind <name> (or /nuc help).");
            return true;
        }
        sender.sendMessage(ChatColor.AQUA + "" + ChatColor.BOLD + "⚡ Nucleation Regions "
                + ChatColor.GRAY + "(" + all.size() + " bound — click [Open] for controls)");
        for (SpigotRegionEngine r : all) {
            SpigotRegionEngine.StepStats st = r.getLastStats();
            ChatColor tc = switch (st.tier()) {
                case 3 -> ChatColor.GREEN;
                case 2 -> ChatColor.AQUA;
                case 1 -> ChatColor.LIGHT_PURPLE;
                default -> ChatColor.GOLD;
            };
            String speed;
            if (r.isPaused()) {
                speed = ChatColor.RED + "Paused";
            } else {
                double target = r.getTargetTps();
                double actual = r.hasTpsMeasurement() ? r.getActualTps() : target;
                double pct = r.getHoldUpPct();
                ChatColor hc = (r.getRate() < 1.0 && pct >= 90.0) ? ChatColor.AQUA : SpigotRegionEngine.holdUpColor(pct);
                speed = hc + String.format(Locale.ROOT, "%s · %s/%s TPS (%.0f%%)",
                        SpigotRegionEngine.formatRate(r.getRate()),
                        SpigotRegionEngine.formatTps(actual),
                        SpigotRegionEngine.formatTps(target),
                        pct);
            }
            String n = r.getName();
            if (sender instanceof Player p) {
                ComponentBuilder row = new ComponentBuilder("  • ").color(ChatColor.DARK_GRAY)
                        .append(n).color(ChatColor.WHITE).bold(true)
                        .append(" ").bold(false)
                        .append(st.modeName()).color(tc)
                        .append(" · ").color(ChatColor.DARK_GRAY)
                        .append(speed)
                        .append("  ")
                        .append(btn("Open", "/nuc status " + n, "Open controls for '" + n + "'", ChatColor.AQUA))
                        .append(" ")
                        .append(btn(r.isPaused() ? "Play" : "Pause",
                                (r.isPaused() ? "/nuc resume " : "/nuc pause ") + n,
                                r.isPaused() ? "Resume '" + n + "'" : "Pause '" + n + "'",
                                r.isPaused() ? ChatColor.GREEN : ChatColor.YELLOW))
                        .append(" ")
                        .append(btn("Unbind", "/nuc unbind " + n, "Return '" + n + "' to vanilla", ChatColor.RED));
                p.spigot().sendMessage(row.create());
            } else {
                sender.sendMessage("  • " + n + " (" + st.modeName() + " · "
                        + (r.isPaused() ? "Paused" : SpigotRegionEngine.formatRate(r.getRate())) + ")");
            }
        }
        return true;
    }

    private boolean cmdStatus(CommandSender sender, String name) {
        if (name != null) {
            SpigotRegionEngine r = SpigotRegionManager.get(name);
            if (r == null) {
                sender.sendMessage(ChatColor.RED + "[Nucleation] Unknown region '" + name + "'.");
                return true;
            }
            sendStatusLine(sender, r);
            return true;
        }
        return cmdOpenMenu(sender);
    }

    private void sendStatusLine(CommandSender sender, SpigotRegionEngine r) {
        SpigotRegionEngine.StepStats st = r.getLastStats();
        ChatColor tc = switch (st.tier()) {
            case 3 -> ChatColor.GREEN;
            case 2 -> ChatColor.AQUA;
            case 1 -> ChatColor.LIGHT_PURPLE;
            default -> ChatColor.GOLD;
        };
        double avgSimMs = r.getAvgSimMs();
        double avgFlushMs = r.getAvgFlushMs();
        double targetTps = r.getTargetTps();
        double actualTps = r.hasTpsMeasurement() ? r.getActualTps() : targetTps;
        double holdUpPct = r.getHoldUpPct();
        String bottleneck = r.getBottleneckLabel();
        double rate = r.getRate();
        String speed;
        if (r.isPaused()) {
            speed = ChatColor.RED + "Paused";
        } else {
            ChatColor hc = (rate < 1.0 && holdUpPct >= 90.0) ? ChatColor.AQUA : SpigotRegionEngine.holdUpColor(holdUpPct);
            speed = hc + "" + ChatColor.BOLD + String.format(Locale.ROOT, "%s  %s %s/%s TPS (%.0f%%)",
                    SpigotRegionEngine.formatRate(rate),
                    SpigotRegionEngine.formatHoldUpBar(holdUpPct),
                    SpigotRegionEngine.formatTps(actualTps),
                    SpigotRegionEngine.formatTps(targetTps),
                    holdUpPct);
        }
        String timingTag = (!"holding".equals(bottleneck) ? ChatColor.RED : ChatColor.GRAY)
                + String.format(Locale.ROOT, " • sim %.1fms · flush %.1fms%s",
                        avgSimMs, avgFlushMs, !"holding".equals(bottleneck) ? " [" + bottleneck + "]" : "");
        String mapInfo = r.getOverlappingMapCount() > 0
                ? ChatColor.AQUA + " • " + r.getOverlappingMapCount() + " map" + (r.getOverlappingMapCount() == 1 ? "" : "s")
                : "";
        String cp = r.hasCheckpoint() ? " • Saved @" + r.getCheckpointTick() : "";
        sender.sendMessage(tc + "⚡ " + ChatColor.WHITE + ChatColor.BOLD + r.getName()
                + ChatColor.GRAY + String.format(Locale.ROOT, "  %dx%dx%d • ",
                        r.getBox().spanX(), r.getBox().spanY(), r.getBox().spanZ())
                + tc + ChatColor.BOLD + st.modeName()
                + ChatColor.DARK_GRAY + " • " + speed
                + timingTag + mapInfo
                + ChatColor.GRAY + String.format(Locale.ROOT, " • Visuals:%s • Shader:%s%s",
                        r.describeVisualModeFriendly(), r.getShaderStyleName(), cp));

        if (sender instanceof Player p) {
            String n = r.getName();
            ComponentBuilder r1 = new ComponentBuilder("  Speed: ").color(ChatColor.DARK_GRAY);
            r1.append(btn(r.isPaused() ? "Resume" : "Pause",
                    (r.isPaused() ? "/nuc resume " : "/nuc pause ") + n,
                    r.isPaused() ? "Resume ticking" : "Pause ticking",
                    r.isPaused() ? ChatColor.GREEN : ChatColor.YELLOW));
            r1.append(" ").append(btn("+1t", "/nuc step 1 " + n, "Step 1 tick", ChatColor.AQUA));
            r1.append(" ").append(btn("0.1×", "/nuc rate 0.1 " + n, "Slow-mo (2 TPS)", ChatColor.AQUA));
            r1.append(" ").append(btn("0.25×", "/nuc rate 0.25 " + n, "Slow-mo (5 TPS)", ChatColor.AQUA));
            r1.append(" ").append(btn("0.5×", "/nuc rate 0.5 " + n, "Half speed (10 TPS)", ChatColor.AQUA));
            r1.append(" ").append(btn("1×", "/nuc rate 1 " + n, "Vanilla speed (20 TPS)", ChatColor.WHITE));
            r1.append(" ").append(btn("10×", "/nuc rate 10 " + n, "10× speed", ChatColor.WHITE));
            r1.append(" ").append(btn("100×", "/nuc rate 100 " + n, "100× speed", ChatColor.WHITE));
            r1.append(" ").append(btn("Warp 1k", "/nuc warp 1000 " + n, "Fast-forward 1,000 ticks", ChatColor.LIGHT_PURPLE));
            p.spigot().sendMessage(r1.create());

            String nextVis = switch (r.describeVisualMode()) {
                case "all" -> "nodust";
                case "nodust" -> "display";
                case "display" -> "map";
                default -> "all";
            };
            String nextShader = switch (r.getShaderStyle()) {
                case SpigotPackServer.STYLE_FIELD -> "frame";
                case SpigotPackServer.STYLE_FRAME -> "grid";
                case SpigotPackServer.STYLE_GRID -> "corners";
                case SpigotPackServer.STYLE_CORNERS -> "wavefront";
                case SpigotPackServer.STYLE_WAVEFRONT -> "heatmap";
                case SpigotPackServer.STYLE_HEATMAP -> "off";
                default -> "field";
            };
            long[] histInfo = r.getHistoryInfo();
            boolean recOn = histInfo[0] != 0L;
            ComponentBuilder r2 = new ComponentBuilder("  Tools: ").color(ChatColor.DARK_GRAY);
            r2.append(btn("Save", "/nuc save " + n, "Save state checkpoint", ChatColor.GREEN));
            r2.append(" ").append(btn("Rewind", "/nuc rewind " + n, "Restore last checkpoint", ChatColor.GOLD));
            r2.append(" ").append(btn(
                    recOn ? "Rec:ON" : "Rec",
                    (recOn ? "/nuc record off " : "/nuc record on ") + n,
                    recOn ? "Stop recording tick history (" + histInfo[1] + " frames)"
                            : "Start recording tick history for /nuc back & /nuc scrub",
                    recOn ? ChatColor.RED : ChatColor.GOLD
            ));
            r2.append(" ").append(btn("Vis:" + r.describeVisualModeFriendly(), "/nuc visual " + nextVis + " " + n, "Cycle visual filter", ChatColor.AQUA));
            r2.append(" ").append(btn("Shader:" + r.getShaderStyleName(), "/nuc shader " + nextShader + " " + n, "Cycle region shader", ChatColor.AQUA));
            r2.append(" ").append(btn(r.getProbeCount() > 0 ? "Probes:" + r.getProbeCount() : "Probe",
                    r.getProbeCount() > 0 ? "/nuc probe list " + n : "/nuc probe", "Multimeter probes", ChatColor.LIGHT_PURPLE));
            r2.append(" ").append(btn(r.isScopeVisible() ? "Scope:on" : "Scope",
                    r.isScopeVisible() ? "/nuc scope off " + n : "/nuc scope " + n, "Toggle 64t oscilloscope",
                    r.isScopeVisible() ? ChatColor.GREEN : ChatColor.AQUA));
            r2.append(" ").append(btn(r.isBreakpointArmed() ? "🎯 " + r.getBreakpointSummary() : "Break",
                    "/nuc break " + n, "Hardware breakpoint panel",
                    r.isBreakpointArmed() ? ChatColor.GOLD : ChatColor.YELLOW));
            r2.append(" ").append(btn("HUD", "/nuc hud", "Toggle composable HUD", ChatColor.YELLOW));
            if (SpigotRegionManager.all().size() > 1) {
                r2.append(" ").append(btn("All (" + SpigotRegionManager.all().size() + ")", "/nuc list", "Show all bound regions", ChatColor.GRAY));
            }
            r2.append(" ").append(btn("Unbind", "/nuc unbind " + n, "Return region to vanilla", ChatColor.RED));
            p.spigot().sendMessage(r2.create());
        }
    }

    private static TextComponent btn(String label, String command, String hover, ChatColor color) {
        TextComponent tc = new TextComponent("[" + label + "]");
        tc.setColor(color);
        tc.setBold(true);
        tc.setClickEvent(new ClickEvent(ClickEvent.Action.RUN_COMMAND, command));
        tc.setHoverEvent(new HoverEvent(HoverEvent.Action.SHOW_TEXT, new Text(hover)));
        return tc;
    }

    private boolean cmdRate(CommandSender s, String[] args) {
        if (args.length < 2) {
            s.sendMessage(ChatColor.RED + "Usage: /nuc rate <ticksPerServerTick> [region] (e.g. 0.1, 0.25, 0.5, 1, 10)");
            return true;
        }
        double rate = Double.parseDouble(args[1]);
        if (!Double.isFinite(rate) || rate < 0.0 || rate > 100_000.0) {
            s.sendMessage(ChatColor.RED + "[Nucleation] Rate must be between 0 and 100000 (e.g. 0.1, 0.25, 0.5, 1, 10).");
            return true;
        }
        SpigotRegionEngine r = resolve(s, arg(args, 2));
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        Player p = asPlayer(s);
        if (p != null && !bypassesLimits(s)) {
            double maxTps = NucleationPermissions.getMaxTps(p.getUniqueId(), plugin.getPluginConfig().defaultMaxTps);
            if (rate * 20.0 > maxTps + 1e-6) {
                s.sendMessage(ChatColor.RED + String.format(
                        Locale.ROOT, "[Nucleation] Target %s TPS exceeds your rank limit (%s TPS).",
                        SpigotRegionEngine.formatTps(rate * 20.0), SpigotRegionEngine.formatTps(maxTps)));
                return true;
            }
        }
        r.setRate(rate);
        SpigotRegionManager.saveRegions(plugin);
        double targetTps = rate * 20.0;
        String tpsStr = targetTps < 20.0
                ? String.format(Locale.ROOT, "%.1f TPS", targetTps)
                : String.format(Locale.ROOT, "%,.0f TPS", targetTps);
        s.sendMessage(ChatColor.GREEN + String.format(
                Locale.ROOT, "[Nucleation] '%s' speed set to %s (target %s).",
                r.getName(), SpigotRegionEngine.formatRate(rate), tpsStr));
        return true;
    }

    private boolean cmdStep(CommandSender s, String[] args) {
        // Runs on the server thread, so longer runs belong to /nuc warp.
        long ticks = args.length >= 2 ? Math.max(1L, Math.min(10_000L, Long.parseLong(args[1]))) : 1L;
        SpigotRegionEngine r = resolve(s, arg(args, 2));
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        SpigotRegionEngine.StepStats st = r.stepWhilePaused(ticks);
        s.sendMessage(ChatColor.AQUA + String.format(Locale.ROOT,
                "[Nucleation] Stepped '%s' by %,d tick(s) (tick %,d • %s • %d updates, paused).",
                r.getName(), st.ticksRun(), st.totalTicks(), st.modeName(), r.getLastBlockDeltas()));
        return true;
    }

    private boolean cmdWarp(CommandSender s, String[] args) {
        if (args.length < 2) {
            s.sendMessage(ChatColor.RED + "Usage: /nuc warp <ticks|idle> [maxTicks] [region]");
            return true;
        }
        boolean quiescent = "idle".equalsIgnoreCase(args[1]) || "quiescent".equalsIgnoreCase(args[1]);
        long ticks;
        String regionName;
        if (quiescent) {
            if (args.length >= 3 && isLong(args[2])) {
                ticks = Long.parseLong(args[2]);
                regionName = arg(args, 3);
            } else {
                ticks = 100_000L;
                regionName = arg(args, 2);
            }
        } else {
            ticks = Long.parseLong(args[1]);
            regionName = arg(args, 2);
        }
        SpigotRegionEngine r = resolve(s, regionName);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        long maxWarp = plugin.getPluginConfig().maxWarpTicks;
        Player p = asPlayer(s);
        if (p != null && !bypassesLimits(s)) {
            maxWarp = Math.min(maxWarp,
                    NucleationPermissions.getMaxWarpTicks(p.getUniqueId(), plugin.getPluginConfig().defaultMaxWarp));
        }
        if (ticks > maxWarp) {
            s.sendMessage(ChatColor.RED + "[Nucleation] Exceeds max warp limit (" + maxWarp + " ticks).");
            return true;
        }
        r.startAsyncWarp(ticks, quiescent, msg -> {
            s.sendMessage(ChatColor.LIGHT_PURPLE + msg);
            if (!(s instanceof Player)) {
                plugin.getLogger().info(ChatColor.stripColor(msg));
            }
        });
        s.sendMessage(ChatColor.LIGHT_PURPLE + String.format(Locale.ROOT,
                "[Nucleation] Warping '%s' for up to %,d ticks%s (/nuc stop to cancel).",
                r.getName(), ticks, quiescent ? " until settled" : ""));
        return true;
    }

    private boolean cmdStopWarp(CommandSender s, String name) {
        SpigotRegionEngine r = resolve(s, name);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        if (r.cancelWarp()) s.sendMessage(ChatColor.YELLOW + "[Nucleation] Cancelled active warp on '" + r.getName() + "'.");
        else s.sendMessage(ChatColor.GRAY + "[Nucleation] No active warp on '" + r.getName() + "'.");
        return true;
    }

    private boolean cmdPaused(CommandSender s, boolean paused, String name) {
        SpigotRegionEngine r = resolve(s, name);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        r.setPaused(paused);
        SpigotRegionManager.saveRegions(plugin);
        s.sendMessage(ChatColor.YELLOW + "[Nucleation] Region '" + r.getName() + "' " + (paused ? "paused." : "resumed."));
        return true;
    }

    private boolean cmdSaveOrCheckpoint(CommandSender s, String[] args) {
        if (args.length == 1 || (args.length == 2 && SpigotRegionManager.get(args[1]) != null && !args[1].contains("."))) {
            if (!hasPerm(s, NucleationPermissions.DEBUG)) {
                s.sendMessage(ChatColor.RED + "[Nucleation] You lack permission (" + NucleationPermissions.DEBUG + ").");
                return true;
            }
            return cmdCheckpoint(s, arg(args, 1));
        }
        return SpigotCoreCommands.cmdSave(plugin, s, args);
    }

    private boolean cmdCheckpoint(CommandSender s, String name) {
        SpigotRegionEngine r = resolve(s, name);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        long t0 = System.nanoTime();
        long tick = r.saveCheckpoint();
        s.sendMessage(ChatColor.GREEN + String.format(Locale.ROOT,
                "[Nucleation] Saved checkpoint on '%s' at tick %,d (%.2f ms).", r.getName(), tick, (System.nanoTime() - t0) / 1e6));
        return true;
    }

    private boolean cmdRewind(CommandSender s, String name) {
        SpigotRegionEngine r = resolve(s, name);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        long t0 = System.nanoTime();
        long tick = r.rewindCheckpoint();
        s.sendMessage(ChatColor.GOLD + String.format(Locale.ROOT,
                "[Nucleation] Rewound '%s' back to tick %,d in %.1f ms (%d blocks restored).",
                r.getName(), tick, (System.nanoTime() - t0) / 1e6, r.getLastBlockDeltas()));
        return true;
    }

    private boolean cmdRecord(CommandSender s, String[] args) {
        String action = "toggle";
        String regName = null;
        if (args.length >= 2) {
            String tok = args[1].toLowerCase(Locale.ROOT);
            if ("on".equals(tok) || "off".equals(tok) || "clear".equals(tok)) {
                action = tok;
                regName = arg(args, 2);
            } else {
                regName = args[1];
            }
        }
        SpigotRegionEngine r = resolve(s, regName);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        String n = r.getName();
        switch (action) {
            case "clear" -> {
                r.clearHistory();
                s.sendMessage(ChatColor.YELLOW + "[Nucleation] Cleared recorded tick history on '" + n + "'.");
            }
            case "on" -> {
                r.setHistoryRecording(true, SpigotRegionEngine.DEFAULT_HISTORY_CAPACITY);
                long[] info = r.getHistoryInfo();
                s.sendMessage(ChatColor.GOLD + String.format(Locale.ROOT,
                        "[Nucleation] Recording tick history on '%s' (up to %d ticks, starting at tick %,d). Use /nuc back to scrub.",
                        n, SpigotRegionEngine.DEFAULT_HISTORY_CAPACITY, info[3]));
            }
            case "off" -> {
                r.setHistoryRecording(false, SpigotRegionEngine.DEFAULT_HISTORY_CAPACITY);
                long[] info = r.getHistoryInfo();
                s.sendMessage(ChatColor.YELLOW + String.format(Locale.ROOT,
                        "[Nucleation] Stopped recording on '%s' (%d frame(s) retained for scrubbing; /nuc record clear to free).",
                        n, info[1]));
            }
            default -> {
                boolean next = !r.isHistoryRecording();
                r.setHistoryRecording(next, SpigotRegionEngine.DEFAULT_HISTORY_CAPACITY);
                long[] info = r.getHistoryInfo();
                if (next) {
                    s.sendMessage(ChatColor.GOLD + String.format(Locale.ROOT,
                            "[Nucleation] Recording tick history on '%s' (up to %d ticks, starting at tick %,d). Use /nuc back to scrub.",
                            n, SpigotRegionEngine.DEFAULT_HISTORY_CAPACITY, info[3]));
                } else {
                    s.sendMessage(ChatColor.YELLOW + String.format(Locale.ROOT,
                            "[Nucleation] Stopped recording on '%s' (%d frame(s) retained for scrubbing; /nuc record clear to free).",
                            n, info[1]));
                }
            }
        }
        return true;
    }

    private boolean cmdBack(CommandSender s, String[] args) {
        long ticks = 1L;
        String regName = null;
        if (args.length >= 2) {
            if (isLong(args[1])) {
                ticks = Math.max(1L, Long.parseLong(args[1]));
                regName = arg(args, 2);
            } else {
                regName = args[1];
            }
        }
        return performScrub(s, -ticks, true, regName);
    }

    private boolean cmdFwd(CommandSender s, String[] args) {
        long ticks = 1L;
        String regName = null;
        if (args.length >= 2) {
            if (isLong(args[1])) {
                ticks = Math.max(1L, Long.parseLong(args[1]));
                regName = arg(args, 2);
            } else {
                regName = args[1];
            }
        }
        return performScrub(s, ticks, true, regName);
    }

    private boolean cmdScrub(CommandSender s, String[] args) {
        if (args.length < 2 || !isLong(args[1])) {
            s.sendMessage(ChatColor.RED + "Usage: /nuc scrub <frameIndex> [region]");
            return true;
        }
        long frameIndex = Long.parseLong(args[1]);
        return performScrub(s, frameIndex, false, arg(args, 2));
    }

    private boolean performScrub(CommandSender s, long target, boolean relative, String regName) {
        SpigotRegionEngine r = resolve(s, regName);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        long restored = r.scrubHistory(target, relative);
        if (restored < 0L) {
            long[] info = r.getHistoryInfo();
            if (info[1] <= 0L) {
                s.sendMessage(ChatColor.RED + "[Nucleation] No recorded tick history on '" + r.getName() + "'. Enable with /nuc record on.");
            } else {
                s.sendMessage(ChatColor.RED + String.format(Locale.ROOT,
                        "[Nucleation] Frame %d out of range 0..%d on '%s'.",
                        target, Math.max(0L, info[1] - 1L), r.getName()));
            }
            return true;
        }
        sendScrubTimeline(s, r, restored);
        return true;
    }

    private void sendScrubTimeline(CommandSender s, SpigotRegionEngine r, long restoredTick) {
        long[] info = r.getHistoryInfo();
        boolean rec = info[0] != 0L;
        long frameCount = info[1];
        long cursor = info[2];
        long maxFrame = Math.max(0L, frameCount - 1L);
        long firstTick = info[3];
        long lastTick = info[4];
        String n = r.getName();

        String label = String.format(Locale.ROOT, "⏮ Frame %d/%d (tick %,d)", cursor, maxFrame, restoredTick);
        if (s instanceof Player p) {
            String hover = String.format(Locale.ROOT,
                    "Region: %s\nFrames: 0..%d (%d total)\nSim ticks: %,d..%,d\nRecording: %s",
                    n, maxFrame, frameCount, firstTick, lastTick, rec ? "ON" : "OFF");
            TextComponent head = new TextComponent(label);
            head.setColor(ChatColor.GOLD);
            head.setBold(true);
            head.setHoverEvent(new HoverEvent(HoverEvent.Action.SHOW_TEXT, new Text(hover)));

            ComponentBuilder cb = new ComponentBuilder()
                    .append(head)
                    .append(" ").append(btn("◀-10", "/nuc back 10 " + n, "Scrub back 10 ticks", ChatColor.AQUA))
                    .append(" ").append(btn("◀-1", "/nuc back 1 " + n, "Scrub back 1 tick", ChatColor.AQUA))
                    .append(" ").append(btn("▶+1", "/nuc fwd 1 " + n, "Scrub forward 1 tick", ChatColor.AQUA))
                    .append(" ").append(btn("▶+10", "/nuc fwd 10 " + n, "Scrub forward 10 ticks", ChatColor.AQUA))
                    .append(" ").append(btn("Resume", "/nuc resume " + n, "Resume simulation from this tick", ChatColor.GREEN));
            p.spigot().sendMessage(cb.create());
        } else {
            s.sendMessage(ChatColor.GOLD + label + ChatColor.GRAY + " [" + n + "]");
        }
    }

    private boolean cmdUse(CommandSender s, String[] args) {
        if (args.length < 4) {
            s.sendMessage(ChatColor.RED + "Usage: /nuc use <x> <y> <z>");
            return true;
        }
        World w = asPlayer(s) != null ? asPlayer(s).getWorld() : Bukkit.getWorlds().get(0);
        int x = Integer.parseInt(args[1]);
        int y = Integer.parseInt(args[2]);
        int z = Integer.parseInt(args[3]);
        SpigotRegionEngine r = SpigotRegionManager.findContaining(w, x, y, z);
        if (r == null) {
            s.sendMessage(ChatColor.RED + "[Nucleation] Block at " + x + "," + y + "," + z + " is not inside any bound region.");
            return true;
        }
        PlotSquaredHook.requireRegionControl(asPlayer(s), r, plugin.getPluginConfig());
        r.onPlayerUseBlock(w, w.getBlockAt(x, y, z));
        s.sendMessage(ChatColor.GREEN + "[Nucleation] Triggered block at " + x + "," + y + "," + z + " on '" + r.getName() + "'.");
        return true;
    }

    private boolean cmdVisual(CommandSender s, String[] args) {
        if (args.length < 2) {
            s.sendMessage(ChatColor.RED + "Usage: /nuc visual <all|nodust|display|map> [region]");
            return true;
        }
        String mode = args[1].toLowerCase(Locale.ROOT);
        int mask = switch (mode) {
            case "all" -> NativeTickBridge.VISUAL_PRESET_ALL;
            case "nodust" -> NativeTickBridge.VISUAL_PRESET_NODUST;
            case "display", "displays" -> NativeTickBridge.VISUAL_PRESET_DISPLAY;
            case "map", "maps" -> NativeTickBridge.VISUAL_PRESET_MAP;
            default -> -1;
        };
        if (mask < 0) {
            s.sendMessage(ChatColor.RED + "[Nucleation] Valid visual presets: all, nodust, display, map.");
            return true;
        }
        SpigotRegionEngine r = resolve(s, arg(args, 2));
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        r.setVisualSkipMask(mask);
        SpigotRegionManager.saveRegions(plugin);
        s.sendMessage(ChatColor.AQUA + "[Nucleation] Region '" + r.getName() + "' visuals set to '" + mode + "'.");
        return true;
    }

    private boolean cmdSync(CommandSender s, String name) {
        SpigotRegionEngine r = resolve(s, name);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        long t0 = System.nanoTime();
        int n = r.forceSync();
        String mapSuffix = r.getOverlappingMapCount() > 0
                ? String.format(Locale.ROOT, " + %d map(s) (%d px)", r.getOverlappingMapCount(), r.getLastMapPixelsUpdated())
                : "";
        s.sendMessage(ChatColor.GREEN + String.format(Locale.ROOT,
                "[Nucleation] Synced '%s': flushed %,d block(s)%s in %.2f ms.", r.getName(), n, mapSuffix, (System.nanoTime() - t0) / 1e6));
        return true;
    }

    private boolean cmdFlush(CommandSender s, String[] args) {
        if (args.length < 2) { s.sendMessage(ChatColor.RED + "Usage: /nuc flush <interval> [region]"); return true; }
        SpigotRegionEngine r = resolve(s, arg(args, 2));
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        int iv = Integer.parseInt(args[1]);
        r.setFlushInterval(iv);
        SpigotRegionManager.saveRegions(plugin);
        s.sendMessage(ChatColor.GREEN + "[Nucleation] Flush interval on '" + r.getName() + "' set to every " + iv + " tick(s).");
        return true;
    }

    private boolean cmdBudget(CommandSender s, String[] args) {
        if (args.length < 2) { s.sendMessage(ChatColor.RED + "Usage: /nuc budget <ms> [region]"); return true; }
        SpigotRegionEngine r = resolve(s, arg(args, 2));
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        int ms = Integer.parseInt(args[1]);
        r.setFlushBudgetMs(ms);
        SpigotRegionManager.saveRegions(plugin);
        s.sendMessage(ChatColor.GREEN + "[Nucleation] Flush budget on '" + r.getName() + "' set to " + (ms == 0 ? "unlimited" : ms + " ms/tick") + ".");
        return true;
    }

    private boolean cmdShader(CommandSender s, String[] args) {
        final String validStyles = "field, frame, grid, corners, wavefront, heatmap, optics, plasma, crystal, singularity, mandelbulb, activity, off, pack";
        if (args.length < 2) {
            s.sendMessage(ChatColor.RED + "Usage: /nuc shader <style> [region] (or [region] <style>)");
            s.sendMessage(ChatColor.GRAY + "Valid styles: " + validStyles);
            return true;
        }
        String mode = args[1].toLowerCase(Locale.ROOT);
        String regArg = arg(args, 2);
        String extraArg = arg(args, 3);
        if (args.length >= 3 && !isShaderToken(mode) && SpigotRegionManager.get(args[1]) != null) {
            regArg = args[1];
            mode = args[2].toLowerCase(Locale.ROOT);
            extraArg = arg(args, 3);
        }
        if ("pack".equals(mode)) {
            Player p = asPlayer(s);
            if (p == null) { s.sendMessage(ChatColor.RED + "Players only."); return true; }
            if (!SpigotPackServer.isReady()) { s.sendMessage(ChatColor.RED + "[Nucleation] Shader pack HTTP server is not running."); return true; }
            SpigotPackServer.pushToPlayer(p);
            s.sendMessage(ChatColor.AQUA + "[Nucleation] Pushed shader pack (" + SpigotPackServer.getPackUrl() + ").");
            return true;
        }
        if ("activity".equals(mode)) {
            Boolean explicit = null;
            String regName = regArg;
            if ("true".equalsIgnoreCase(regName) || "false".equalsIgnoreCase(regName)) {
                explicit = Boolean.parseBoolean(regName);
                regName = extraArg;
            }
            SpigotRegionEngine r = resolve(s, regName);
            if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
            boolean next = explicit != null ? explicit : !r.isShaderActivityEnabled();
            r.setShaderActivityEnabled(next);
            SpigotRegionManager.saveRegions(plugin);
            s.sendMessage(ChatColor.AQUA + "[Nucleation] Activity highlight on '" + r.getName() + "' " + (next ? "enabled." : "disabled."));
            return true;
        }
        int style = shaderStyleCode(mode);
        if (style < 0) {
            s.sendMessage(ChatColor.RED + "[Nucleation] Unknown shader style '" + mode + "'. Valid: " + validStyles);
            return true;
        }
        SpigotRegionEngine r = resolve(s, regArg);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        r.setShaderStyle(style);
        SpigotRegionManager.saveRegions(plugin);
        s.sendMessage(ChatColor.AQUA + "[Nucleation] Shader on '" + r.getName() + "' set to '" + r.getShaderStyleName() + "'.");
        return true;
    }

    private static int shaderStyleCode(String mode) {
        return switch (mode) {
            case "field" -> SpigotPackServer.STYLE_FIELD;
            case "frame" -> SpigotPackServer.STYLE_FRAME;
            case "grid" -> SpigotPackServer.STYLE_GRID;
            case "corners" -> SpigotPackServer.STYLE_CORNERS;
            case "wavefront" -> SpigotPackServer.STYLE_WAVEFRONT;
            case "heatmap" -> SpigotPackServer.STYLE_HEATMAP;
            case "optics" -> SpigotPackServer.STYLE_OPTICS;
            case "plasma" -> SpigotPackServer.STYLE_PLASMA;
            case "crystal" -> SpigotPackServer.STYLE_CRYSTAL;
            case "singularity" -> SpigotPackServer.STYLE_SINGULARITY;
            case "mandelbulb" -> SpigotPackServer.STYLE_MANDELBULB;
            case "off" -> SpigotPackServer.STYLE_OFF;
            default -> -1;
        };
    }

    private static boolean isShaderToken(String mode) {
        return "pack".equals(mode) || "activity".equals(mode) || shaderStyleCode(mode) >= 0;
    }

    private boolean cmdProbe(CommandSender s, String[] args) {
        if (args.length == 1) {
            return probeLookingAt(s, null);
        }
        String sub = args[1].toLowerCase(Locale.ROOT);
        if ("wand".equals(sub)) {
            Player p = asPlayer(s);
            if (p == null) { s.sendMessage(ChatColor.RED + "Players only."); return true; }
            SpigotWandManager.giveWand(p, NucleationWandState.WandMode.PROBE);
            return true;
        }
        if ("rename".equals(sub)) {
            if (args.length < 4) { s.sendMessage(ChatColor.RED + "Usage: /nuc probe rename <channel> <label> [region]"); return true; }
            int ch = Integer.parseInt(args[2]);
            String label = args[3];
            SpigotRegionEngine r = resolve(s, arg(args, 4));
            if (r == null) { s.sendMessage(ChatColor.RED + "✖ No matching region found."); return true; }
            if (r.renameProbe(r.getWorld(), ch, label)) {
                SpigotRegionManager.saveRegions(plugin);
                s.sendMessage(ChatColor.AQUA + "⚡ " + ChatColor.WHITE + r.getName() + ChatColor.GRAY + " · Renamed CH" + ch + " → " + label);
            } else {
                s.sendMessage(ChatColor.RED + "✖ No probe CH" + ch + " on '" + r.getName() + "'.");
            }
            return true;
        }
        if ("bus".equals(sub)) {
            Player p = asPlayer(s);
            if (p == null) { s.sendMessage(ChatColor.RED + "Players only."); return true; }
            String label = arg(args, 2);
            if (label == null || label.isBlank()) { s.sendMessage(ChatColor.RED + "Usage: /nuc probe bus <label> [bits]"); return true; }
            int bits = 8;
            if (args.length >= 4) {
                try { bits = Integer.parseInt(args[3]); } catch (NumberFormatException ignored) {}
            }
            Block target = p.getTargetBlockExact(12);
            if (target == null || target.getType().isAir()) {
                s.sendMessage(ChatColor.RED + "[Nucleation] Look directly at the first block of the bus (within 12 blocks).");
                return true;
            }
            SpigotRegionEngine r = SpigotRegionManager.findContaining(target.getWorld(), target.getX(), target.getY(), target.getZ());
            if (r == null) {
                s.sendMessage(ChatColor.RED + "[Nucleation] That block is outside any bound region.");
                return true;
            }
            PlotSquaredHook.requireRegionControl(p, r, plugin.getPluginConfig());
            // Right-hand horizontal axis perpendicular to player facing
            org.bukkit.block.BlockFace facing = p.getFacing();
            int dx = 0, dz = 0;
            switch (facing) {
                case NORTH -> dx = 1;
                case SOUTH -> dx = -1;
                case EAST -> dz = 1;
                case WEST -> dz = -1;
                default -> dx = 1;
            }
            List<Integer> chs = r.addBusProbes(target.getWorld(), target.getX(), target.getY(), target.getZ(), dx, dz, label, bits);
            if (chs.isEmpty()) {
                s.sendMessage(ChatColor.RED + "[Nucleation] No non-air blocks found along bus.");
                return true;
            }
            SpigotRegionManager.saveRegions(plugin);
            s.sendMessage(ChatColor.GREEN + "⚡ " + r.getName() + " · Attached " + chs.size()
                    + "-bit bus '" + label + "' (CH" + chs.get(0) + "..CH" + chs.get(chs.size() - 1) + ")");
            return true;
        }
        if ("list".equals(sub)) {
            return probeList(s, arg(args, 2));
        }
        if ("clear".equals(sub)) {
            SpigotRegionEngine r = resolve(s, arg(args, 2));
            if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
            r.clearProbes();
            SpigotRegionManager.saveRegions(plugin);
            s.sendMessage(ChatColor.GREEN + "[Nucleation] Cleared all probes on '" + r.getName() + "'.");
            return true;
        }
        if ("remove".equals(sub)) {
            if (args.length < 3) { s.sendMessage(ChatColor.RED + "Usage: /nuc probe remove <channel> [region]"); return true; }
            int ch = Integer.parseInt(args[2]);
            SpigotRegionEngine r = resolve(s, arg(args, 3));
            if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
            if (r.removeProbe(r.getWorld(), ch)) {
                SpigotRegionManager.saveRegions(plugin);
                s.sendMessage(ChatColor.GREEN + "[Nucleation] Removed CH" + ch + " from '" + r.getName() + "'.");
            } else {
                s.sendMessage(ChatColor.RED + "[Nucleation] No probe CH" + ch + " on '" + r.getName() + "'.");
            }
            return true;
        }
        if ("add".equals(sub)) {
            if (args.length < 3) { s.sendMessage(ChatColor.RED + "Usage: /nuc probe add <label> [x y z]"); return true; }
            String label = args[2];
            if (args.length >= 6) {
                World w = asPlayer(s) != null ? asPlayer(s).getWorld() : Bukkit.getWorlds().get(0);
                return probeAtPos(s, w, Integer.parseInt(args[3]), Integer.parseInt(args[4]), Integer.parseInt(args[5]), label);
            }
            return probeLookingAt(s, label);
        }
        if (args.length >= 4 && isLong(args[1])) {
            World w = asPlayer(s) != null ? asPlayer(s).getWorld() : Bukkit.getWorlds().get(0);
            return probeAtPos(s, w, Integer.parseInt(args[1]), Integer.parseInt(args[2]), Integer.parseInt(args[3]), null);
        }
        return probeLookingAt(s, args[1]);
    }

    private boolean probeLookingAt(CommandSender s, String explicitLabel) {
        Player p = asPlayer(s);
        if (p == null) {
            s.sendMessage(ChatColor.RED + "Console must specify coords: /nuc probe add <label> <x> <y> <z>");
            return true;
        }
        Block target = p.getTargetBlockExact(24);
        if (target == null) {
            s.sendMessage(ChatColor.RED + "[Nucleation] Look at a block inside a bound region (within 24 blocks) and run /nuc probe.");
            return true;
        }
        return probeAtPos(s, target.getWorld(), target.getX(), target.getY(), target.getZ(), explicitLabel);
    }

    private boolean probeAtPos(CommandSender s, World world, int x, int y, int z, String explicitLabel) {
        SpigotRegionEngine r = SpigotRegionManager.findContaining(world, x, y, z);
        if (r == null) {
            s.sendMessage(ChatColor.RED + "[Nucleation] Block at " + x + ", " + y + ", " + z + " is not inside any bound region.");
            return true;
        }
        PlotSquaredHook.requireRegionControl(asPlayer(s), r, plugin.getPluginConfig());
        String label = explicitLabel;
        if (label == null || label.isBlank()) {
            label = abbreviateBlockName(world.getBlockAt(x, y, z).getType().getKey().getKey());
        }
        int chId = r.addProbe(world, x, y, z, label);
        SpigotRegionManager.saveRegions(plugin);
        ChatColor cc = SpigotProbeScopeOverlay.channelChatColor(chId);
        if (s instanceof Player p) {
            String n = r.getName();
            ComponentBuilder cb = new ComponentBuilder("⚡ ").color(ChatColor.AQUA).bold(true)
                    .append(n).color(ChatColor.WHITE).bold(true)
                    .append(" · ").color(ChatColor.DARK_GRAY).bold(false)
                    .append("CH" + chId + " " + label).color(cc).bold(true)
                    .append(" attached @ " + x + "," + y + "," + z + "  ").color(ChatColor.GRAY).bold(false)
                    .append(btn("🎯 Break", "/nuc break " + chId + " rising " + n, "Arm rising-edge breakpoint on CH" + chId, ChatColor.GOLD))
                    .append(" ")
                    .append(btn("Scope", "/nuc scope " + n, "Place floating 3D Logic Analyzer", ChatColor.AQUA))
                    .append(" ")
                    .append(btn("List", "/nuc probe list " + n, "Show multimeter table", ChatColor.GREEN));
            p.spigot().sendMessage(cb.create());
        } else {
            s.sendMessage("⚡ " + r.getName() + " · CH" + chId + " " + label + " attached @ " + x + "," + y + "," + z);
        }
        return true;
    }

    private boolean probeList(CommandSender s, String name) {
        SpigotRegionEngine r = resolve(s, name);
        if (r == null) { s.sendMessage(ChatColor.RED + "✖ No matching region found."); return true; }
        int[] packed = r.fetchProbesPacked();
        ProbeScopeModel.FrameSnapshot frame = ProbeScopeModel.decode(packed);
        String n = r.getName();
        if (frame.count() <= 0) {
            if (s instanceof Player p) {
                ComponentBuilder empty = new ComponentBuilder("⚡ ").color(ChatColor.AQUA).bold(true)
                        .append(n).color(ChatColor.WHITE).bold(true)
                        .append(" · No probes attached  ").color(ChatColor.GRAY).bold(false)
                        .append(btn("+ Probe", "/nuc probe", "Attach probe to looked-at block", ChatColor.AQUA))
                        .append(" ")
                        .append(btn("Wand", "/nuc probe wand", "Right-click: probe · Sneak+click: breakpoint", ChatColor.YELLOW));
                p.spigot().sendMessage(empty.create());
            } else {
                s.sendMessage(ChatColor.GRAY + "⚡ " + n + " · No probes attached.");
            }
            return true;
        }

        String badge = frame.modeBadge(
                r.getBreakpointChannel(), r.isBreakpointArmed(), r.getBreakpointMode(), r.getBreakpointThreshold());
        if (s instanceof Player p) {
            ComponentBuilder hdr = new ComponentBuilder("⚡ ").color(ChatColor.AQUA).bold(true)
                    .append(n).color(ChatColor.WHITE).bold(true)
                    .append(" · Probes (" + frame.count() + ") ").color(ChatColor.GRAY).bold(false)
                    .append(badge + "  ").color(r.isBreakpointArmed() ? ChatColor.GOLD : ChatColor.AQUA).bold(true)
                    .append(btn(r.isScopeVisible() ? "Scope:ON" : "Scope",
                            r.isScopeVisible() ? "/nuc scope off " + n : "/nuc scope " + n,
                            "Toggle 3D Logic Analyzer", r.isScopeVisible() ? ChatColor.GREEN : ChatColor.AQUA))
                    .append(" ")
                    .append(btn("Break", "/nuc break " + n, "Open breakpoint panel", ChatColor.GOLD))
                    .append(" ")
                    .append(btn("VCD", "/nuc scope export " + n, "Export 64-tick VCD trace", ChatColor.LIGHT_PURPLE))
                    .append(" ")
                    .append(btn("Clear", "/nuc probe clear " + n, "Remove all probes", ChatColor.RED));
            p.spigot().sendMessage(hdr.create());
        } else {
            s.sendMessage("⚡ " + n + " · Probes (" + frame.count() + ") " + badge);
        }

        int ox = r.getBox().minX(), oy = r.getBox().minY(), oz = r.getBox().minZ();
        for (ProbeScopeModel.ChannelSnapshot ch : frame.channels()) {
            int chId = ch.channelId();
            int wx = ox + ch.relX(), wy = oy + ch.relY(), wz = oz + ch.relZ();
            String label = r.getProbeLabel(chId);
            ChatColor cc = SpigotProbeScopeOverlay.channelChatColor(chId);
            boolean isBrk = r.getBreakpointChannel() == chId && (r.isBreakpointArmed() || r.isBreakpointHit());
            List<ProbeScopeModel.WaveRun> runs = ProbeScopeModel.buildWaveRuns(
                    packed, ch.sampleBase(), -1, ProbeScopeModel.SCOPE_COLUMNS - 16, 16, false);
            ChatColor deltaCol = switch (ch.deltaKind()) {
                case 0 -> ChatColor.YELLOW;
                case 1 -> ChatColor.GREEN;
                case 2 -> ChatColor.AQUA;
                default -> ChatColor.DARK_GRAY;
            };
            if (s instanceof Player p) {
                String hover = String.format(Locale.ROOT,
                        "CH%d · %s\nPos: (%d, %d, %d)\nSignal: %d · %s · Δt %s\nEdges: %d · Duty: %.0f%%",
                        chId, label, wx, wy, wz, ch.current(), ch.metricLabel(), ch.deltaLabel(), ch.edges(), ch.dutyX10() / 10.0);
                ComponentBuilder row = new ComponentBuilder("  ")
                        .append(isBrk ? "🎯 " : "● ").color(isBrk ? ChatColor.GOLD : cc).bold(true);
                TextComponent namePart = new TextComponent(String.format(Locale.ROOT, "CH%-2d %-9s ", chId, ProbeScopeModel.truncate(label, 9)));
                namePart.setColor(ChatColor.WHITE);
                namePart.setClickEvent(new ClickEvent(ClickEvent.Action.SUGGEST_COMMAND, "/nuc probe rename " + chId + " "));
                namePart.setHoverEvent(new HoverEvent(HoverEvent.Action.SHOW_TEXT, new Text(hover)));
                row.append(namePart)
                        .append(String.format(Locale.ROOT, "%2d ", ch.current()))
                        .color(ch.current() > 0 ? ChatColor.GREEN : ChatColor.DARK_GRAY).bold(true);
                for (ProbeScopeModel.WaveRun run : runs) {
                    row.append(run.glyphs()).color(run.kind() == 1 ? cc : ChatColor.DARK_GRAY).bold(false);
                }
                row.append(" " + ch.deltaLabel()).color(deltaCol).bold(true)
                        .append(" " + ch.metricLabel() + " ").color(ChatColor.GRAY).bold(false)
                        .append(btn("🎯", isBrk ? "/nuc break clear " + n : "/nuc break " + chId + " rising " + n,
                                isBrk ? "Disarm breakpoint" : "Arm rising-edge breakpoint on CH" + chId,
                                isBrk ? ChatColor.GOLD : ChatColor.YELLOW))
                        .append(" ")
                        .append(btn("Trig", "/nuc scope trigger " + chId + " single " + n, "Single-shot scope trigger on CH" + chId, ChatColor.AQUA))
                        .append(" ")
                        .append(btn("×", "/nuc probe remove " + chId + " " + n, "Remove CH" + chId, ChatColor.RED));
                p.spigot().sendMessage(row.create());
            } else {
                StringBuilder wave = new StringBuilder(16);
                for (ProbeScopeModel.WaveRun run : runs) wave.append(run.glyphs());
                s.sendMessage(String.format(Locale.ROOT, "  CH%-2d %-9s %2d %s %s %s (%d,%d,%d)",
                        chId, label, ch.current(), wave, ch.deltaLabel(), ch.metricLabel(), wx, wy, wz));
            }
        }
        return true;
    }

    private boolean cmdScope(CommandSender s, String[] args) {
        if (args.length >= 2 && "off".equalsIgnoreCase(args[1])) {
            SpigotRegionEngine r = resolve(s, arg(args, 2));
            if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
            r.hideScope();
            SpigotRegionManager.saveRegions(plugin);
            s.sendMessage(ChatColor.YELLOW + "[Nucleation] Hidden oscilloscope for '" + r.getName() + "' (probe pins stay active).");
            return true;
        }
        if (args.length >= 2 && "export".equalsIgnoreCase(args[1])) {
            SpigotRegionEngine r = resolve(s, arg(args, 2));
            if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
            if (r.getProbeCount() == 0) { s.sendMessage(ChatColor.RED + "[Nucleation] No probes attached to export."); return true; }
            Path out = plugin.getDataFolder().toPath().resolve("traces").resolve(AtomicFiles.safeName(r.getName()) + "-" + Instant.now().getEpochSecond() + ".vcd");
            try {
                r.exportProbesVcd(out);
                s.sendMessage(ChatColor.GREEN + "[Nucleation] Exported 64-tick VCD waveform (" + r.getProbeCount() + " ch) to " + out.toAbsolutePath());
            } catch (IOException e) {
                s.sendMessage(ChatColor.RED + "[Nucleation] VCD export failed: " + e.getMessage());
            }
            return true;
        }
        if (args.length >= 2 && "arm".equalsIgnoreCase(args[1])) {
            SpigotRegionEngine r = resolve(s, arg(args, 2));
            if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
            r.rearmProbeTrigger(r.getWorld());
            s.sendMessage(ChatColor.GREEN + "[Nucleation] Re-armed scope trigger on '" + r.getName() + "'.");
            return true;
        }
        if (args.length >= 2 && "trigger".equalsIgnoreCase(args[1])) {
            if (args.length < 3) { s.sendMessage(ChatColor.RED + "Usage: /nuc scope trigger <free|ch> [rising|falling|gt N|lt N|eq N] [single] [region]"); return true; }
            if ("free".equalsIgnoreCase(args[2])) {
                SpigotRegionEngine r = resolve(s, arg(args, 3));
                if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
                r.setProbeTriggerEx(r.getWorld(), 0, 0, 0, false);
                s.sendMessage(ChatColor.AQUA + "[Nucleation] Scope on '" + r.getName() + "' set to Free-Run.");
                return true;
            }
            int mode = 0, thr = 0, idx = 3;
            if (idx < args.length) {
                String tok = args[idx].toLowerCase(Locale.ROOT);
                if ("rising".equals(tok)) { mode = 0; idx++; }
                else if ("falling".equals(tok)) { mode = 1; idx++; }
                else if ("gt".equals(tok) && idx + 1 < args.length) { mode = 2; thr = Integer.parseInt(args[idx + 1]); idx += 2; }
                else if ("lt".equals(tok) && idx + 1 < args.length) { mode = 3; thr = Integer.parseInt(args[idx + 1]); idx += 2; }
                else if ("eq".equals(tok) && idx + 1 < args.length) { mode = 4; thr = Integer.parseInt(args[idx + 1]); idx += 2; }
            }
            boolean single = idx < args.length && "single".equalsIgnoreCase(args[idx]);
            if (single) idx++;
            SpigotRegionEngine r = resolve(s, arg(args, idx));
            if (r == null) { s.sendMessage(ChatColor.RED + "✖ No matching region found."); return true; }
            int ch = r.resolveProbeChannel(args[2]);
            if (ch <= 0) { s.sendMessage(ChatColor.RED + "✖ No probe '" + args[2] + "' on '" + r.getName() + "'."); return true; }
            r.setProbeTriggerEx(r.getWorld(), ch, mode, thr, single);
            String mDesc = ProbeScopeModel.formatConditionWord(mode, thr);
            s.sendMessage(ChatColor.GREEN + "⚡ " + r.getName() + " · Trigger armed: "
                    + (single ? "single-shot " : "auto ") + mDesc + " on CH" + ch + " (" + r.getProbeLabel(ch) + ")");
            return true;
        }
        if (args.length >= 5 && isLong(args[1])) {
            double x = parseFinite(args[1]);
            double y = parseFinite(args[2]);
            double z = parseFinite(args[3]);
            float yaw = (float) parseFinite(args[4]) % 360.0f;
            SpigotRegionEngine r = resolve(s, arg(args, 5));
            if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
            r.placeScope(r.getWorld(), x, y, z, yaw);
            SpigotRegionManager.saveRegions(plugin);
            s.sendMessage(ChatColor.AQUA + "[Nucleation] Placed floating 64-tick oscilloscope for '" + r.getName() + "' (" + r.getProbeCount() + " ch).");
            return true;
        }
        Player p = asPlayer(s);
        if (p == null) {
            s.sendMessage(ChatColor.RED + "Console must specify coords: /nuc scope <x> <y> <z> <yaw> [region]");
            return true;
        }
        SpigotRegionEngine r = resolve(s, arg(args, 1));
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        Location eye = p.getEyeLocation();
        float yaw = eye.getYaw();
        double rad = Math.toRadians(yaw);
        int[] packed = r.fetchProbesPacked();
        boolean autoArmed = false;
        if (packed.length >= SpigotProbeScopeOverlay.PACKED_HEADER_LEN + SpigotProbeScopeOverlay.PACKED_CHANNEL_STRIDE
                && packed[0] > 0 && packed[1] == 0) {
            r.setProbeTriggerEx(r.getWorld(), packed[SpigotProbeScopeOverlay.PACKED_HEADER_LEN], 0, 0, true);
            autoArmed = true;
        }
        r.placeScope(r.getWorld(), eye.getX() - Math.sin(rad) * 3.6, eye.getY(), eye.getZ() + Math.cos(rad) * 3.6, yaw);
        SpigotRegionManager.saveRegions(plugin);
        String n = r.getName();
        String hint = r.getProbeCount() == 0
                ? " Look at blocks and run /nuc probe to attach channels."
                : (autoArmed ? " Armed single-shot capture on CH1 (" + r.getProbeCount() + " ch)."
                        : " Tracking " + r.getProbeCount() + " channel(s).");
        ComponentBuilder cb = new ComponentBuilder("⚡ Logic Analyzer placed for '" + n + "'." + hint + " ").color(ChatColor.AQUA)
                .append(btn("Re-arm", "/nuc scope arm " + n, "Arm next single-shot edge capture", ChatColor.GREEN))
                .append(" ").append(btn("Live", "/nuc scope trigger free " + n, "Switch to live scrolling mode", ChatColor.YELLOW))
                .append(" ").append(btn("VCD", "/nuc scope export " + n, "Export 64-tick waveform to .vcd", ChatColor.LIGHT_PURPLE))
                .append(" ").append(btn("Hide", "/nuc scope off " + n, "Hide Logic Analyzer panel", ChatColor.GRAY));
        p.spigot().sendMessage(cb.create());
        return true;
    }

    private boolean cmdFuzz(CommandSender s, String[] args) {
        if (args.length < 2) {
            s.sendMessage(ChatColor.RED + "Usage: /nuc fuzz <quick|seeds N|locationality WxHxL|spam csv|replay seed> [door|storage|shulker|farm] [region]");
            return true;
        }
        String mode = args[1].toLowerCase(Locale.ROOT);
        if ("replay".equals(mode)) {
            if (args.length < 3) {
                s.sendMessage(ChatColor.RED + "Usage: /nuc fuzz replay <seed> [region]");
                return true;
            }
            long seed = Long.parseLong(args[2]);
            SpigotRegionEngine r = resolve(s, arg(args, 3));
            if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
            int[] fired = r.replayFuzzSeed(seed, true);
            String suf = fired != null ? " and triggered input at " + fired[0] + "," + fired[1] + "," + fired[2] : "";
            s.sendMessage(ChatColor.GOLD + "[Nucleation] Rewound '" + r.getName() + "', loaded RNG seed " + seed + suf + ".");
            return true;
        }
        int seeds = 1, ox = 1, oy = 1, oz = 1;
        int[] spam = new int[0];
        boolean stopFirst = false;
        int presetIdx = 3;
        if ("quick".equals(mode)) {
            seeds = 64;
            stopFirst = true;
            presetIdx = 2;
        } else if ("seeds".equals(mode)) {
            if (args.length < 3) { s.sendMessage(ChatColor.RED + "Usage: /nuc fuzz seeds <count> [preset] [region]"); return true; }
            seeds = Math.max(1, Math.min(1_000_000, Integer.parseInt(args[2])));
        } else if ("locationality".equals(mode)) {
            if (args.length < 3) { s.sendMessage(ChatColor.RED + "Usage: /nuc fuzz locationality <WxHxL> [preset] [region]"); return true; }
            String[] g = args[2].toLowerCase(Locale.ROOT).split("x");
            if (g.length != 3) { s.sendMessage(ChatColor.RED + "Grid must be WxHxL (e.g. 4x1x4)."); return true; }
            ox = Math.max(1, Integer.parseInt(g[0]));
            oy = Math.max(1, Integer.parseInt(g[1]));
            oz = Math.max(1, Integer.parseInt(g[2]));
        } else if ("spam".equals(mode)) {
            if (args.length < 3) { s.sendMessage(ChatColor.RED + "Usage: /nuc fuzz spam <delaysCsv> [preset] [region]"); return true; }
            String[] d = args[2].split(",");
            spam = new int[d.length];
            for (int i = 0; i < d.length; i++) spam[i] = Math.max(1, Integer.parseInt(d[i].trim()));
        } else {
            s.sendMessage(ChatColor.RED + "Unknown fuzz mode '" + mode + "'. Valid: quick, seeds, locationality, spam, replay.");
            return true;
        }
        String preset = "door";
        String regName = arg(args, presetIdx);
        if (regName != null && ("door".equalsIgnoreCase(regName) || "storage".equalsIgnoreCase(regName)
                || "shulker".equalsIgnoreCase(regName) || "farm".equalsIgnoreCase(regName))) {
            preset = regName.toLowerCase(Locale.ROOT);
            regName = arg(args, presetIdx + 1);
        }
        SpigotRegionEngine r = resolve(s, regName);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        int uses = ("storage".equals(preset) || "shulker".equals(preset) || "farm".equals(preset)) ? 1 : 2;
        final String finalPreset = preset;
        r.startAsyncFuzz(preset, seeds, 0L, ox, oy, oz, spam, uses, 40L, 120L, stopFirst, asPlayer(s), obj -> {
            int total = obj.has("totalRuns") ? obj.get("totalRuns").getAsInt() : 0;
            int passed = obj.has("passed") ? obj.get("passed").getAsInt() : 0;
            int failed = obj.has("failed") ? obj.get("failed").getAsInt() : 0;
            double failureRate = obj.has("failureRate") ? obj.get("failureRate").getAsDouble()
                    : (total > 0 ? (double) failed / total : 0.0);
            double wilsonLow = obj.has("wilsonLow") ? obj.get("wilsonLow").getAsDouble() : 0.0;
            double wilsonHigh = obj.has("wilsonHigh") ? obj.get("wilsonHigh").getAsDouble() : 0.0;
            double ms = obj.has("elapsedMs") ? obj.get("elapsedMs").getAsDouble() : 0.0;
            double rps = obj.has("runsPerSec") ? obj.get("runsPerSec").getAsDouble() : 0.0;
            ChatColor col = failed == 0 ? ChatColor.GREEN : ChatColor.RED;
            String ciText = "";
            if (total >= 32) {
                if (failed == 0) {
                    ciText = ChatColor.GREEN + String.format(Locale.ROOT, "  •  0 failures [95%% CI < %.2f%%]", wilsonHigh * 100.0);
                } else {
                    ciText = ChatColor.GOLD + String.format(
                            Locale.ROOT,
                            "  •  fail rate %.2f%% [95%% CI: %.2f%%–%.2f%%]",
                            failureRate * 100.0, wilsonLow * 100.0, wilsonHigh * 100.0);
                }
            }
            String reportLine = ChatColor.AQUA + "" + ChatColor.BOLD + "⚡ Fuzz Report: "
                    + ChatColor.WHITE + ChatColor.BOLD + r.getName()
                    + ChatColor.GRAY + " (" + finalPreset + ")  •  "
                    + col + ChatColor.BOLD + passed + "/" + total + " passed"
                    + ciText
                    + ChatColor.GRAY + String.format(Locale.ROOT, "  •  %.0f ms (%.1f runs/s)", ms, rps);
            s.sendMessage(reportLine);
            if (!(s instanceof Player)) {
                plugin.getLogger().info(ChatColor.stripColor(reportLine));
            }
            if (failed > 0 && obj.has("clusters") && obj.get("clusters").isJsonArray()) {
                JsonArray arr = obj.getAsJsonArray("clusters");
                for (int i = 0; i < arr.size(); i++) {
                    JsonObject c = arr.get(i).getAsJsonObject();
                    String sig = c.has("signature") ? c.get("signature").getAsString() : "failure";
                    int cnt = c.has("count") ? c.get("count").getAsInt() : 1;
                    long seed = (c.has("seed") && !c.get("seed").isJsonNull()) ? c.get("seed").getAsLong() : 0L;
                    if (s instanceof Player pl) {
                        ComponentBuilder cb = new ComponentBuilder("  • [" + cnt + "×] " + sig + "  ").color(ChatColor.RED)
                                .append(btn("Replay Seed " + seed, "/nuc fuzz replay " + seed + " " + r.getName(),
                                        "Rewind, load failing RNG seed " + seed + ", and trigger live!", ChatColor.GOLD));
                        pl.spigot().sendMessage(cb.create());
                    } else {
                        String clusterLine = "  • [" + cnt + "×] " + sig + " (replay: /nuc fuzz replay " + seed + " " + r.getName() + ")";
                        s.sendMessage(clusterLine);
                        plugin.getLogger().info(clusterLine);
                    }
                }
            }
        });
        s.sendMessage(ChatColor.AQUA + String.format(Locale.ROOT,
                "[Nucleation] Fuzzing '%s' (%s: %d seed(s), %dx%dx%d origins) across all CPU cores...",
                r.getName(), preset, seeds, ox, oy, oz));
        return true;
    }

    private boolean cmdEvolve(CommandSender s, String[] args) {
        if (args.length >= 2 && "apply".equalsIgnoreCase(args[1])) {
            SpigotRegionEngine r = resolve(s, arg(args, 2));
            if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
            int applied = r.applyEvolveWinner();
            if (applied == 0) {
                s.sendMessage(ChatColor.RED + "[Nucleation] No pending evolved edits on '" + r.getName() + "'. Run /nuc evolve first.");
                return true;
            }
            if (s instanceof Player pl) {
                ComponentBuilder cb = new ComponentBuilder(
                        "[Nucleation] Saved checkpoint and applied " + applied + " evolved block edit(s) live to '"
                                + r.getName() + "'. ").color(ChatColor.GREEN)
                        .append(btn("Rewind", "/nuc rewind " + r.getName(),
                                "Undo applied changes and restore the pre-apply checkpoint", ChatColor.GOLD));
                pl.spigot().sendMessage(cb.create());
            } else {
                s.sendMessage(ChatColor.GREEN + "[Nucleation] Saved checkpoint and applied " + applied
                        + " evolved block edit(s) live to '" + r.getName() + "'.");
            }
            return true;
        }

        int generations = 20;
        int population = 32;
        String preset = "fast";
        String regName = null;
        int idx = 1;
        if (idx < args.length && isLong(args[idx])) {
            generations = Math.max(1, Math.min(200, Integer.parseInt(args[idx++])));
        }
        if (idx < args.length && isLong(args[idx])) {
            population = Math.max(4, Math.min(256, Integer.parseInt(args[idx++])));
        }
        if (idx < args.length && isEvolvePreset(args[idx])) {
            preset = args[idx++].toLowerCase(Locale.ROOT);
        }
        if (idx < args.length) {
            regName = args[idx];
        }

        SpigotRegionEngine r = resolve(s, regName);
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        final String finalPreset = preset;
        final String rName = r.getName();
        r.startAsyncEvolve(finalPreset, generations, population, 0L, asPlayer(s), obj -> {
            int geneCount = obj.has("geneCount") ? obj.get("geneCount").getAsInt() : 0;
            int gens = obj.has("generations") ? obj.get("generations").getAsInt() : 0;
            int evals = obj.has("totalEvaluations") ? obj.get("totalEvaluations").getAsInt() : 0;
            double ms = obj.has("elapsedMs") ? obj.get("elapsedMs").getAsDouble() : 0.0;
            double eps = obj.has("evalsPerSec") ? obj.get("evalsPerSec").getAsDouble() : 0.0;
            String backend = obj.has("backend") ? obj.get("backend").getAsString() : "Pooled-mc-tick";
            long baseTicks = obj.has("baselineSettleTicks") ? obj.get("baselineSettleTicks").getAsLong() : 0L;
            long bestTicks = obj.has("bestSettleTicks") ? obj.get("bestSettleTicks").getAsLong() : 0L;
            int baseDelay = obj.has("baselineDelaySum") ? obj.get("baselineDelaySum").getAsInt() : 0;
            int bestDelay = obj.has("bestDelaySum") ? obj.get("bestDelaySum").getAsInt() : 0;
            boolean basePass = !obj.has("baselinePassed") || obj.get("baselinePassed").getAsBoolean();
            boolean bestPass = !obj.has("bestPassed") || obj.get("bestPassed").getAsBoolean();
            JsonArray changes = (obj.has("changedBlocks") && obj.get("changedBlocks").isJsonArray())
                    ? obj.getAsJsonArray("changedBlocks")
                    : new JsonArray();

            String header = ChatColor.LIGHT_PURPLE + "" + ChatColor.BOLD + "🧬 Evolve Report: "
                    + ChatColor.WHITE + ChatColor.BOLD + rName
                    + ChatColor.GRAY + " (" + finalPreset + " • " + backend + ")  •  "
                    + String.format(Locale.ROOT, "%dg / %d evals • %.0f ms (%.0f evals/s)", gens, evals, ms, eps);
            s.sendMessage(header);
            if (!(s instanceof Player)) {
                plugin.getLogger().info(ChatColor.stripColor(header));
            }
            if (geneCount == 0) {
                s.sendMessage(ChatColor.YELLOW + "  No tunable repeaters or comparators found in region.");
                return;
            }
            String tickSummary;
            if (bestTicks < baseTicks && baseTicks > 0) {
                double pct = ((double) (baseTicks - bestTicks) / (double) baseTicks) * 100.0;
                tickSummary = String.format(Locale.ROOT, "%dt → %dt (-%.0f%%)", baseTicks, bestTicks, pct);
            } else {
                tickSummary = baseTicks + "t → " + bestTicks + "t";
            }
            String statusTag = (!basePass && bestPass) ? "REPAIRED! " : (bestPass ? "" : "UNRESOLVED ");
            if (s instanceof Player pl) {
                ComponentBuilder cb = new ComponentBuilder("  • ").color(ChatColor.GRAY);
                if (!statusTag.isEmpty()) {
                    cb.append(statusTag).color(bestPass ? ChatColor.GREEN : ChatColor.RED).bold(true);
                }
                cb.append("Settle: ").color(ChatColor.GRAY).bold(false)
                        .append(tickSummary).color(bestTicks < baseTicks ? ChatColor.GREEN : ChatColor.WHITE).bold(true)
                        .append("  •  Delay sum: ").color(ChatColor.GRAY).bold(false)
                        .append(baseDelay + " → " + bestDelay).color(bestDelay < baseDelay ? ChatColor.AQUA : ChatColor.WHITE).bold(true)
                        .append("  •  " + changes.size() + " edit(s) ").color(ChatColor.GRAY).bold(false);
                if (!changes.isEmpty()) {
                    cb.append(btn("Apply Winner", "/nuc evolve apply " + rName,
                            "Save a checkpoint and apply all " + changes.size() + " optimized block state(s) live!", ChatColor.GREEN))
                            .append(" ");
                }
                cb.append(btn("Rewind", "/nuc rewind " + rName,
                        "Restore the checkpoint saved before applying changes", ChatColor.GOLD));
                pl.spigot().sendMessage(cb.create());
            } else {
                String line = "  • " + statusTag + "Settle: " + tickSummary + "  •  Delay sum: "
                        + baseDelay + " → " + bestDelay + "  •  " + changes.size()
                        + " edit(s) (apply: /nuc evolve apply " + rName + ")";
                s.sendMessage(line);
                plugin.getLogger().info(line);
            }
            int preview = Math.min(changes.size(), 5);
            for (int i = 0; i < preview; i++) {
                JsonObject c = changes.get(i).getAsJsonObject();
                String from = summarizeBlockStateDiff(c.has("from") ? c.get("from").getAsString() : "");
                String to = summarizeBlockStateDiff(c.has("to") ? c.get("to").getAsString() : "");
                s.sendMessage(ChatColor.DARK_GRAY + String.format(Locale.ROOT, "    (%d,%d,%d): %s → %s",
                        c.get("x").getAsInt(), c.get("y").getAsInt(), c.get("z").getAsInt(), from, to));
            }
            if (changes.size() > preview) {
                s.sendMessage(ChatColor.DARK_GRAY + "    ... and " + (changes.size() - preview) + " more block edit(s)");
            }
        });
        s.sendMessage(ChatColor.LIGHT_PURPLE + String.format(Locale.ROOT,
                "[Nucleation] Evolving '%s' (%s: %d generations × %d pop) across all CPU cores...",
                rName, finalPreset, generations, population));
        return true;
    }

    private static boolean isEvolvePreset(String s) {
        return "fast".equalsIgnoreCase(s) || "door".equalsIgnoreCase(s)
                || "storage".equalsIgnoreCase(s) || "shulker".equalsIgnoreCase(s)
                || "repair".equalsIgnoreCase(s);
    }

    private static String summarizeBlockStateDiff(String desc) {
        if (desc.startsWith("minecraft:repeater")) {
            int idx = desc.indexOf("delay=");
            if (idx >= 0 && idx + 6 < desc.length()) {
                return "repeater[delay=" + desc.charAt(idx + 6) + "]";
            }
        } else if (desc.startsWith("minecraft:comparator")) {
            if (desc.contains("mode=subtract")) return "comparator[subtract]";
            if (desc.contains("mode=compare")) return "comparator[compare]";
        }
        return desc.replace("minecraft:", "");
    }

    static String abbreviateBlockName(String key) {
        return ProbeScopeModel.abbreviateBlockName(key);
    }

    private boolean cmdTps(CommandSender s, String[] args) {
        if (args.length < 2) { s.sendMessage(ChatColor.RED + "Usage: /nuc tps <0.2..2000000|reset> [region]"); return true; }
        SpigotRegionEngine r = resolve(s, arg(args, 2));
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        double rate;
        if ("reset".equalsIgnoreCase(args[1])) {
            rate = 1.0;
        } else {
            double tps = parseFinite(args[1]);
            Player p = asPlayer(s);
            if (p != null && !bypassesLimits(s)) {
                double maxTps = NucleationPermissions.getMaxTps(p.getUniqueId(), plugin.getPluginConfig().defaultMaxTps);
                if (tps > maxTps + 1e-6) {
                    s.sendMessage(ChatColor.RED + String.format(
                            Locale.ROOT, "[Nucleation] Target %s TPS exceeds your rank limit (%s TPS).",
                            SpigotRegionEngine.formatTps(tps), SpigotRegionEngine.formatTps(maxTps)));
                    return true;
                }
            }
            rate = Math.max(0.01, Math.min(100_000.0, tps / 20.0));
        }
        r.setRate(rate);
        SpigotRegionManager.saveRegions(plugin);
        s.sendMessage(ChatColor.GREEN + "⚡ " + r.getName() + " · "
                + SpigotRegionEngine.formatTps(rate * 20.0) + " TPS (" + SpigotRegionEngine.formatRate(rate) + ")");
        return true;
    }

    private void sendBreakpointPanel(CommandSender s, SpigotRegionEngine r) {
        String n = r.getName();
        if (r.isBreakpointArmed()) {
            String lbl = r.getProbeLabel(r.getBreakpointChannel());
            if (s instanceof Player p) {
                ComponentBuilder cb = new ComponentBuilder("⚡ ").color(ChatColor.AQUA).bold(true)
                        .append(n).color(ChatColor.WHITE).bold(true)
                        .append(" · 🎯 ARMED ").color(ChatColor.GOLD).bold(true)
                        .append(r.getBreakpointSummary() + " (" + lbl + ")  ").color(ChatColor.WHITE).bold(false)
                        .append(btn("Scope", "/nuc scope " + n, "Show 3D Logic Analyzer", ChatColor.AQUA))
                        .append(" ")
                        .append(btn("✕ Disarm", "/nuc break clear " + n, "Disarm breakpoint", ChatColor.RED));
                p.spigot().sendMessage(cb.create());
            } else {
                s.sendMessage("⚡ " + n + " · 🎯 ARMED " + r.getBreakpointSummary() + " (" + lbl + ")");
            }
            return;
        }
        if (r.isBreakpointHit()) {
            String lbl = r.getProbeLabel(r.getBreakpointChannel());
            if (s instanceof Player p) {
                ComponentBuilder cb = new ComponentBuilder("⚡ ").color(ChatColor.AQUA).bold(true)
                        .append(n).color(ChatColor.WHITE).bold(true)
                        .append(" · 🎯 HIT ").color(ChatColor.YELLOW).bold(true)
                        .append(r.getBreakpointSummary() + " (" + lbl + ") @ #" + r.getLastStats().totalTicks() + "  ").color(ChatColor.GRAY).bold(false)
                        .append(btn("◀ -1t", "/nuc back 1 " + n, "Scrub back 1 tick", ChatColor.AQUA))
                        .append(" ")
                        .append(btn("◀ -5t", "/nuc back 5 " + n, "Scrub back 5 ticks", ChatColor.AQUA))
                        .append(" ")
                        .append(btn("▶ +1t", "/nuc step 1 " + n, "Step forward 1 tick", ChatColor.GREEN))
                        .append(" ")
                        .append(btn("▶ Resume", "/nuc resume " + n, "Resume running", ChatColor.GREEN))
                        .append(" ")
                        .append(btn("🎯 Re-arm", "/nuc break arm " + n, "Re-arm breakpoint & resume", ChatColor.GOLD))
                        .append(" ")
                        .append(btn("✕ Clear", "/nuc break clear " + n, "Clear breakpoint", ChatColor.RED));
                p.spigot().sendMessage(cb.create());
            } else {
                s.sendMessage("⚡ " + n + " · 🎯 HIT " + r.getBreakpointSummary() + " @ #" + r.getLastStats().totalTicks());
            }
            return;
        }

        ProbeScopeModel.FrameSnapshot frame = ProbeScopeModel.decode(r.fetchProbesPacked());
        if (s instanceof Player p) {
            ComponentBuilder hdr = new ComponentBuilder("⚡ ").color(ChatColor.AQUA).bold(true)
                    .append(n).color(ChatColor.WHITE).bold(true)
                    .append(" · Breakpoints").color(ChatColor.WHITE).bold(true)
                    .append(" · idle  ").color(ChatColor.GRAY).bold(false)
                    .append(btn("🎯 Break Here", "/nuc break here", "Auto-probe & arm rising-edge breakpoint on looked-at block", ChatColor.GOLD))
                    .append(" ")
                    .append(btn("Wand", "/nuc probe wand", "Right-click: probe · Sneak+click: breakpoint", ChatColor.AQUA));
            p.spigot().sendMessage(hdr.create());
            if (frame.count() <= 0) {
                s.sendMessage(ChatColor.GRAY + "  Attach a probe first, or look at a block and click [🎯 Break Here].");
                return;
            }
            ComponentBuilder pick = new ComponentBuilder("  Arm: ").color(ChatColor.DARK_GRAY);
            int shown = Math.min(frame.channels().size(), 6);
            for (int i = 0; i < shown; i++) {
                ProbeScopeModel.ChannelSnapshot ch = frame.channels().get(i);
                String lbl = ProbeScopeModel.truncate(r.getProbeLabel(ch.channelId()), 7);
                if (i > 0) pick.append(" ");
                pick.append(btn("CH" + ch.channelId() + " " + lbl + " ↑",
                        "/nuc break " + ch.channelId() + " rising " + n,
                        "Pause on rising edge of CH" + ch.channelId() + " (" + lbl + ")", ChatColor.YELLOW));
            }
            p.spigot().sendMessage(pick.create());
        } else {
            s.sendMessage("⚡ " + n + " · Breakpoints idle (" + frame.count() + " probe(s)). Use /nuc break <ch|label> [rising|falling|gt|lt|eq]");
        }
    }

    private boolean cmdBreak(CommandSender s, String[] args) {
        if (args.length == 1) {
            SpigotRegionEngine r = resolve(s, null);
            if (r == null) { s.sendMessage(ChatColor.RED + "✖ No matching region found."); return true; }
            sendBreakpointPanel(s, r);
            return true;
        }
        String a1 = args[1].toLowerCase(Locale.ROOT);
        if ("arm".equals(a1)) {
            SpigotRegionEngine r = resolve(s, arg(args, 2));
            if (r == null) { s.sendMessage(ChatColor.RED + "✖ No matching region found."); return true; }
            if (!r.rearmBreakpoint(r.getWorld())) {
                s.sendMessage(ChatColor.RED + "✖ No active probe breakpoint on '" + r.getName() + "'.");
                return true;
            }
            s.sendMessage(ChatColor.GOLD + "🎯 " + r.getName() + " · Re-armed " + r.getBreakpointSummary() + " & resumed");
            return true;
        }
        if ("clear".equals(a1) || "off".equals(a1)) {
            SpigotRegionEngine r = resolve(s, arg(args, 2));
            if (r == null) { s.sendMessage(ChatColor.RED + "✖ No matching region found."); return true; }
            r.clearBreakpoint(r.getWorld());
            s.sendMessage(ChatColor.GREEN + "⚡ " + r.getName() + " · Breakpoint disarmed");
            return true;
        }
        if ("here".equals(a1)) {
            Player p = asPlayer(s);
            if (p == null) { s.sendMessage(ChatColor.RED + "Players only."); return true; }
            Block target = p.getTargetBlockExact(24);
            if (target == null || target.getType().isAir()) {
                s.sendMessage(ChatColor.RED + "✖ Look at a block inside a bound region (within 24 blocks).");
                return true;
            }
            SpigotRegionEngine r = SpigotRegionManager.findContaining(target.getWorld(), target.getX(), target.getY(), target.getZ());
            if (r == null) { s.sendMessage(ChatColor.RED + "✖ That block is outside any bound region."); return true; }
            String deny = PlotSquaredHook.checkRegionControl(p, r, plugin.getPluginConfig());
            if (deny != null) { s.sendMessage(ChatColor.RED + "✖ " + deny); return true; }
            int mode = 0, thr = 0;
            if (args.length >= 3) {
                switch (args[2].toLowerCase(Locale.ROOT)) {
                    case "falling" -> mode = 1;
                    case "gt" -> { mode = 2; thr = Integer.parseInt(args[3]); }
                    case "lt" -> { mode = 3; thr = Integer.parseInt(args[3]); }
                    case "eq" -> { mode = 4; thr = Integer.parseInt(args[3]); }
                }
            }
            int ch = r.findProbeChannelAt(target.getX(), target.getY(), target.getZ());
            if (ch <= 0) {
                ch = r.addProbe(target.getWorld(), target.getX(), target.getY(), target.getZ(),
                        ProbeScopeModel.abbreviateBlockName(target.getType().getKey().getKey()));
                SpigotRegionManager.saveRegions(plugin);
            }
            r.armBreakpoint(r.getWorld(), ch, mode, thr);
            sendBreakpointPanel(s, r);
            return true;
        }
        // If args.length == 2 and args[1] is a region name (not a probe channel), show that region's panel
        if (args.length == 2) {
            SpigotRegionEngine focused = resolve(s, null);
            if (focused == null || focused.resolveProbeChannel(args[1]) <= 0) {
                SpigotRegionEngine byReg = SpigotRegionManager.get(args[1]);
                if (byReg != null) {
                    sendBreakpointPanel(s, byReg);
                    return true;
                }
            }
        }
        int mode = 0;
        int thr = 0;
        String regionName = null;
        if (args.length >= 3) {
            String m = args[2].toLowerCase(Locale.ROOT);
            switch (m) {
                case "rising" -> { mode = 0; regionName = arg(args, 3); }
                case "falling" -> { mode = 1; regionName = arg(args, 3); }
                case "gt" -> { mode = 2; thr = Integer.parseInt(args[3]); regionName = arg(args, 4); }
                case "lt" -> { mode = 3; thr = Integer.parseInt(args[3]); regionName = arg(args, 4); }
                case "eq" -> { mode = 4; thr = Integer.parseInt(args[3]); regionName = arg(args, 4); }
                default -> regionName = args[2];
            }
        }
        SpigotRegionEngine r = resolve(s, regionName);
        if (r == null) { s.sendMessage(ChatColor.RED + "✖ No matching region found."); return true; }
        int ch = r.resolveProbeChannel(args[1]);
        if (ch <= 0) {
            s.sendMessage(ChatColor.RED + "✖ No probe '" + args[1] + "' on '" + r.getName() + "' — attach one or run /nuc break here.");
            return true;
        }
        r.armBreakpoint(r.getWorld(), ch, mode, thr);
        sendBreakpointPanel(s, r);
        return true;
    }

    private boolean cmdUpdate(CommandSender s, String[] args) {
        String sub = args.length >= 2 ? args[1].toLowerCase(Locale.ROOT) : "check";
        if ("apply".equals(sub)) {
            boolean ci = args.length >= 3 && "ci".equalsIgnoreCase(args[2]);
            SpigotUpdater.applyAsync(plugin, s, ci);
            return true;
        }
        boolean ci = "ci".equals(sub);
        SpigotUpdater.checkAsync(plugin, s, ci);
        return true;
    }

    private boolean cmdHud(CommandSender s, String[] args) {
        Player p = asPlayer(s);
        if (p == null) { s.sendMessage(ChatColor.RED + "Players only."); return true; }
        if (args.length == 1) {
            SpigotHudManager.HudMode active = SpigotHudManager.toggle(p);
            SpigotHudManager.sendHudStatus(p, active, SpigotHudManager.getWidgetMask(p.getUniqueId()));
            return true;
        }
        String sub = args[1].toLowerCase(Locale.ROOT);
        switch (sub) {
            case "off", "false" -> {
                SpigotHudManager.setMode(p, SpigotHudManager.HudMode.OFF);
                SpigotHudManager.sendHudStatus(p, SpigotHudManager.HudMode.OFF, SpigotHudManager.getWidgetMask(p.getUniqueId()));
            }
            case "on", "true", "compact", "minimal" -> {
                int mask = SpigotHudManager.setPreset(p, "compact");
                SpigotHudManager.sendHudStatus(p, SpigotHudManager.getMode(p.getUniqueId()), mask);
            }
            case "cockpit", "bar" -> {
                int mask = SpigotHudManager.setPreset(p, "cockpit");
                SpigotHudManager.sendHudStatus(p, SpigotHudManager.getMode(p.getUniqueId()), mask);
            }
            case "debug", "full" -> {
                int mask = SpigotHudManager.setPreset(p, "debug");
                SpigotHudManager.sendHudStatus(p, SpigotHudManager.getMode(p.getUniqueId()), mask);
            }
            case "probes", "timing" -> {
                int mask = SpigotHudManager.setPreset(p, sub);
                SpigotHudManager.sendHudStatus(p, SpigotHudManager.getMode(p.getUniqueId()), mask);
            }
            case "preset" -> {
                String pr = arg(args, 2);
                int mask = SpigotHudManager.setPreset(p, pr != null ? pr : "cockpit");
                SpigotHudManager.sendHudStatus(p, SpigotHudManager.getMode(p.getUniqueId()), mask);
            }
            case "widget" -> {
                String wName = arg(args, 2);
                int bit = HudProfile.parseWidgetBit(wName);
                if (bit == 0) {
                    s.sendMessage(ChatColor.RED + "Usage: /nuc hud widget <speed|scope|probes|timing|status> [on|off]");
                    return true;
                }
                Boolean exp = null;
                if (args.length >= 4) exp = "on".equalsIgnoreCase(args[3]) || "true".equalsIgnoreCase(args[3]);
                int mask = SpigotHudManager.setWidget(p, bit, exp);
                SpigotHudManager.sendHudStatus(p, SpigotHudManager.getMode(p.getUniqueId()), mask);
            }
            case "boss" -> {
                SpigotHudManager.setMode(p, SpigotHudManager.HudMode.BOSS);
                SpigotHudManager.sendHudStatus(p, SpigotHudManager.HudMode.BOSS, SpigotHudManager.getWidgetMask(p.getUniqueId()));
            }
            case "unpin" -> {
                SpigotRegionEngine r = resolve(s, arg(args, 2));
                if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
                int n = r.clearPinnedHuds();
                SpigotRegionManager.saveRegions(plugin);
                s.sendMessage(ChatColor.GREEN + "⚡ " + r.getName() + " · Removed " + n + " pinned 3D HUD(s)");
            }
            case "pin" -> {
                String pSub = args.length >= 3 ? args[2].toLowerCase(Locale.ROOT) : "";
                if ("off".equals(pSub)) {
                    SpigotRegionEngine r = resolve(s, arg(args, 3));
                    if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
                    r.clearPinnedHuds();
                    SpigotRegionManager.saveRegions(plugin);
                    s.sendMessage(ChatColor.GREEN + "⚡ " + r.getName() + " · Unpinned 3D HUDs");
                } else if ("here".equals(pSub)) {
                    SpigotRegionEngine r = resolve(s, arg(args, 3));
                    if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
                    SpigotPinnedHudOverlay.SavedPin pin = r.pinHudWorld(r.getWorld(), p, -1.0f, "cockpit");
                    SpigotRegionManager.saveRegions(plugin);
                    SpigotHudManager.sendPinnedControls(p, r.getName(), "Pinned floating 3D HUD", pin.effectiveWidgetMask());
                } else if ("preset".equals(pSub)) {
                    String pr = arg(args, 3);
                    SpigotRegionEngine r = resolve(s, arg(args, 4));
                    if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
                    r.setPinnedHudPreset(r.getWorld(), pr != null ? pr : "cockpit");
                    SpigotRegionManager.saveRegions(plugin);
                    SpigotHudManager.sendPinnedControls(p, r.getName(), "Pinned HUD → " + HudProfile.normalizePreset(pr), r.getPinnedHudEffectiveMask());
                } else if ("widget".equals(pSub)) {
                    int bit = HudProfile.parseWidgetBit(arg(args, 3));
                    if (bit == 0) { s.sendMessage(ChatColor.RED + "Usage: /nuc hud pin widget <speed|scope|probes|timing|status> [on|off] [region]"); return true; }
                    Boolean exp = args.length >= 5 ? ("on".equalsIgnoreCase(args[4]) || "true".equalsIgnoreCase(args[4])) : null;
                    SpigotRegionEngine r = resolve(s, arg(args, 5));
                    if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
                    r.setPinnedHudWidget(r.getWorld(), bit, exp);
                    SpigotRegionManager.saveRegions(plugin);
                    SpigotHudManager.sendPinnedControls(p, r.getName(), "Pinned widgets updated", r.getPinnedHudEffectiveMask());
                } else if ("scale".equals(pSub)) {
                    float sc = (float) parseFinite(args[3]);
                    SpigotRegionEngine r = resolve(s, arg(args, 4));
                    if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
                    r.setPinnedHudScale(r.getWorld(), sc);
                    SpigotRegionManager.saveRegions(plugin);
                    s.sendMessage(ChatColor.GREEN + "⚡ " + r.getName() + " · Pinned HUD scale → " + sc + "×");
                } else if ("face".equals(pSub)) {
                    String face = arg(args, 3);
                    SpigotRegionEngine r = resolve(s, arg(args, 4));
                    if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
                    SpigotPinnedHudOverlay.SavedPin pin = r.pinHudSurface(r.getWorld(), p, face, -1.0f, "cockpit");
                    SpigotRegionManager.saveRegions(plugin);
                    SpigotHudManager.sendPinnedControls(p, r.getName(), "Pinned onto " + pin.face + " surface", pin.effectiveWidgetMask());
                } else {
                    SpigotRegionEngine r = resolve(s, pSub.isEmpty() ? null : args[2]);
                    if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
                    SpigotPinnedHudOverlay.SavedPin pin = r.pinHudSurface(r.getWorld(), p, null, -1.0f, "cockpit");
                    SpigotRegionManager.saveRegions(plugin);
                    SpigotHudManager.sendPinnedControls(p, r.getName(), "Pinned onto " + pin.face + " surface", pin.effectiveWidgetMask());
                }
            }
            default -> {
                s.sendMessage(ChatColor.RED + "Usage: /nuc hud [compact|cockpit|debug|probes|timing|boss|off|widget|pin|unpin]");
            }
        }
        return true;
    }

    private boolean cmdBoolFlag(CommandSender s, String label, String[] args, java.util.function.BiConsumer<SpigotRegionEngine, Boolean> fn) {
        if (args.length < 2) { s.sendMessage(ChatColor.RED + "Usage: /nuc " + args[0] + " <true|false> [region]"); return true; }
        boolean val = Boolean.parseBoolean(args[1]);
        SpigotRegionEngine r = resolve(s, arg(args, 2));
        if (r == null) { s.sendMessage(ChatColor.RED + "[Nucleation] No matching region found."); return true; }
        fn.accept(r, val);
        SpigotRegionManager.saveRegions(plugin);
        s.sendMessage(ChatColor.GREEN + "[Nucleation] " + label + " on '" + r.getName() + "' " + (val ? "enabled." : "disabled."));
        return true;
    }

    private static boolean isLong(String s) {
        try { Long.parseLong(s); return true; } catch (NumberFormatException e) { return false; }
    }

    @Override
    public List<String> onTabComplete(CommandSender sender, Command cmd, String alias, String[] args) {
        if (args.length == 1) {
            return prefixFilter(ROOT_SUBS, args[0]);
        }
        String sub = args[0].toLowerCase(Locale.ROOT);
        if ("wand".equals(sub)) {
            return prefixFilter(SpigotWandManager.tabComplete(args), args[args.length - 1]);
        }
        List<String> coreTabs = SpigotCoreCommands.tabComplete(plugin, sub, args);
        if (!coreTabs.isEmpty()) {
            return prefixFilter(coreTabs, args[args.length - 1]);
        }
        if (args.length == 2) {
            return switch (sub) {
                case "help" -> prefixFilter(List.of("sim", "build", "route", "debug"), args[1]);
                case "visual" -> prefixFilter(List.of("all", "nodust", "display", "map"), args[1]);
                case "shader" -> prefixFilter(List.of("field", "frame", "grid", "corners", "wavefront", "heatmap", "optics", "plasma", "crystal", "singularity", "mandelbulb", "activity", "off", "pack"), args[1]);
                case "probe" -> prefixFilter(List.of("wand", "add", "bus", "rename", "list", "remove", "clear"), args[1]);
                case "scope" -> prefixFilter(List.of("off", "trigger", "arm", "export"), args[1]);
                case "break" -> prefixFilter(List.of("here", "arm", "clear", "1", "2"), args[1]);
                case "update" -> prefixFilter(List.of("check", "apply", "ci"), args[1]);
                case "fuzz" -> prefixFilter(List.of("quick", "seeds", "locationality", "spam", "replay"), args[1]);
                case "evolve" -> prefixFilter(List.of("apply", "10", "20", "40"), args[1]);
                case "rate" -> prefixFilter(List.of("0.1", "0.25", "0.5", "1", "10", "100"), args[1]);
                case "tps" -> prefixFilter(List.of("2", "5", "20", "200", "2000", "reset"), args[1]);
                case "warp" -> prefixFilter(List.of("idle", "100", "1000", "10000"), args[1]);
                case "record" -> prefixFilter(List.of("on", "off", "clear"), args[1]);
                case "back", "fwd" -> prefixFilter(List.of("1", "5", "10", "20"), args[1]);
                case "scrub" -> prefixFilter(List.of("0"), args[1]);
                case "hud" -> prefixFilter(List.of("compact", "cockpit", "debug", "probes", "timing", "boss", "widget", "pin", "unpin", "off"), args[1]);
                case "jit", "fastwire", "stretch", "autocompile", "keeploaded" -> prefixFilter(List.of("true", "false"), args[1]);
                default -> prefixFilter(SpigotRegionManager.names(), args[1]);
            };
        }
        if ("evolve".equals(sub) && !"apply".equalsIgnoreCase(args[1])) {
            if (args.length == 3) {
                return prefixFilter(List.of("16", "32", "64"), args[2]);
            }
            if (args.length == 4) {
                return prefixFilter(List.of("fast", "door", "storage", "shulker", "repair"), args[3]);
            }
        }
        return prefixFilter(SpigotRegionManager.names(), args[args.length - 1]);
    }

    private static List<String> prefixFilter(List<String> options, String prefix) {
        String p = prefix.toLowerCase(Locale.ROOT);
        List<String> out = new ArrayList<>();
        for (String o : options) {
            if (o.toLowerCase(Locale.ROOT).startsWith(p)) out.add(o);
        }
        return out;
    }
}
