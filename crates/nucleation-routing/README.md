<div align="center">

# nucleation-routing

**Place-and-route for redstone: route nets, check them, and time them.**

[Example](#route-one-net) · [Modules](#modules) · [Using it](#ways-to-use-it) · [Checks](#checks) · [Auto-Bus in game](../../minecraft/README.md#auto-bus-router)

<img src="../../docs/media/autobus-route.gif" width="640" alt="An 8-bit color-coded redstone bus being placed lane by lane past a tower, then lighting eight lamps">

</div>

This crate supplies the Minecraft rules: what dust connects to, what holds it up, how far a signal travels, and which wires short. The search algorithms are in [`pnr-core`](../pnr-core), which knows nothing about Minecraft.

It works on a `Workspace`, a map from positions to block-state strings, so it doesn't depend on the `nucleation` crate. It has no file access, threads or unseeded randomness, and it builds for `wasm32-unknown-unknown`.

## Route one net

```rust
use nucleation_routing::{drc, Aabb, DrcOptions, Pos, RedstoneRouter, Workspace};

fn main() {
    let mut ws = Workspace::new();
    let (src, dst) = (Pos::new(0, 1, 0), Pos::new(24, 1, 6));
    for p in [src, dst] {
        ws.stone(Pos::new(p.x, p.y - 1, p.z), "plain").unwrap();
        ws.dust(p, "net0").unwrap();
    }

    let mut router = RedstoneRouter::new();
    router.bounds = Some(Aabb::new(Pos::new(-4, 0, -4), Pos::new(28, 8, 10)));
    let route = router.route(&mut ws, src, dst, "net0", &[]).unwrap();

    // Nothing drives the wire yet, so skip the signal-decay check.
    let opts = DrcOptions { skip_decay: true, ..Default::default() };
    println!("{} cells, {} violations", route.cells, drc(&ws, &opts).len());
}
```

<p align="center">
<img src="../../docs/media/kogge-stone-adder32.png" width="860" alt="A 32-bit Kogge-Stone adder in redstone">
<br><sub>What it scales to: a <a href="../../benchmarks/schematics/combinational/kogge_stone_adder32.schem">32-bit Kogge-Stone adder</a> from the <a href="../../research/redstone-eda/README.md">EDA toolchain</a>, 154,153 blocks including the chest that holds its tests.</sub>
</p>

Routing is transactional: if a route fails, the workspace is unchanged. Use `route_all` for several nets that compete for space, and `route_bus` for ports that share a `BusSpec`.

## Modules

| Module | What it does |
|---|---|
| [`router`](src/router.rs), [`fabric`](src/fabric.rs) | Finds paths, then places dust, supports and repeaters by the design rules |
| [`budget`](src/budget.rs), [`via`](src/via.rs) | Signal range, repeater spacing, stair limits, and vertical torch ladders |
| [`bus`](src/bus.rs), [`pivot`](src/pivot.rs), [`crosswire`](src/crosswire.rs) | Multi-bit ports, tiles that turn a bus, tiles that cross two lines |
| [`drc`](src/drc.rs) | Reports `Short`, `Floating`, `UnattachedWallTorch`, `RepeaterCycle` and `PowerStarved` |
| [`lvs`](src/lvs.rs) | Compares the netlist you meant with the one that was built |
| [`sta`](src/sta.rs) | Static timing in redstone ticks |
| [`cell`](src/cell.rs), [`region`](src/region.rs), [`workspace`](src/workspace.rs) | Stampable cells, keep-in and keep-out zones, block storage with rollback |

## Ways to use it

- **From Rust with schematics:** enable `routing` on the [`nucleation`](../nucleation/README.md) crate. `nucleation::routing` converts to and from `UniversalSchematic`.
- **In Minecraft:** `/nuc bus` and `/nuc drc`, described under [Auto-Bus](../../minecraft/README.md#auto-bus-router).
- **From an agent:** the [MCP server](../../services/mcp/README.md).

The crate isn't published separately.

## Checks

From the repository root:

```bash
cargo test --locked -p nucleation-routing                                # rules, router, pivots
cargo test --locked -p nucleation-routing --features mc-tick             # also run pivot tiles in mc-tick
cargo check --locked -p nucleation-routing --target wasm32-unknown-unknown
cargo bench -p nucleation-routing --bench parallel_nets                  # many-net scaling
tools/check_routing.sh                                                   # this crate, pnr-core and the integration
```

Each design rule in `fabric` came from a circuit that failed in simulation and has a regression test.
