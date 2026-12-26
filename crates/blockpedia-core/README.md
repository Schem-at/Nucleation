# blockpedia-core

**Vanilla block facts for the simulator and the router, with no runtime dependencies.**

Ask how a block state behaves: does it conduct redstone, can dust sit on it, what does a piston do to it? The answers are compiled in from game data, so a lookup needs no files, network or game.

```rust
use blockpedia_core::physics::{descriptor, item_max_stack_size};

fn main() {
    let glass = descriptor("minecraft:glass").unwrap();
    assert!(!glass.redstone_conductor());

    let slab = descriptor("oak_slab[type=top]").unwrap();
    assert!(slab.sturdy_up());

    assert_eq!(item_max_stack_size("ender_pearl"), Some(16));
    assert!(descriptor("minecraft:not_a_block").is_none());
}
```

<p align="center">
<img src="../../docs/media/signal-heatmap.png" width="620" alt="Signal strength falling from 15 to 0 along a dust line">
<br><sub>Facts like conduction and support decide how far a signal travels.</sub>
</p>

Names without a namespace mean `minecraft:`. Missing properties use the block's default. Unknown blocks return `None`.

| Function | Returns |
|---|---|
| `descriptor("name[key=value]")` | `Physics` for one block state |
| `lookup(name, get)` | The same, with your own property getter |
| `is_air(id)` | A fast check that skips the full lookup |
| `get_item(id)` / `item_max_stack_size(id)` | Item facts |
| `placement_rules(id)` | The items it takes to place a block |

`Physics` has methods for conduction, collision, support, dust connections, piston reaction, gravity, tags, note-block instrument and blast resistance.

## Where the code and data are

This crate holds almost no source. It compiles files that belong to the [`nucleation`](../nucleation/README.md) crate, so both use the same tables:

| Path | Role |
|---|---|
| [`crates/nucleation/src/blockpedia/physics.rs`](../nucleation/src/blockpedia/physics.rs) | The lookup code |
| [`crates/nucleation/src/blockpedia/compile_physics.rs`](../nucleation/src/blockpedia/compile_physics.rs) | The build script that turns data into Rust tables |
| [`crates/nucleation/data/blockpedia`](../nucleation/data/blockpedia) | Compressed game data; `DATA_VERSION` names the Minecraft version |

[`mc-tick`](../mc-tick/README.md), [`nucleation-routing`](../nucleation-routing/README.md) and [`nucleation-hdl`](../nucleation-hdl) depend on it, which keeps them independent of the full library. It isn't published. For block search, colors and palettes, use the [block database](../../docs/features/block-database.md) in `nucleation`.

## Check and refresh

From the repository root:

```bash
cargo check --locked -p blockpedia-core
cargo test --locked --test blockpedia_physics --test blockpedia_placement     # tests live in nucleation
```

[Refreshing the block data](../../docs/features/block-database.md) covers updating to a new Minecraft version.
