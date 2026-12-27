# Flagship cruiser

A 72-block reversible flying machine with a dock at each end. Let go of the lever and it flies 48 blocks, docks, turns round by itself, and comes home.

![The cruiser at its home dock, with the far dock 48 blocks away](flagship_cruiser.png)

| | |
|---|---|
| Ship | 72 blocks: two lanes of three segments, twelve blocks each |
| Pistons | Six sticky pistons. Every stroke moves exactly 12 of the 12 blocks allowed |
| Speed | One block every 10 game ticks, 2 blocks a second |
| Range | 48 blocks between docks |
| Cargo | A minecart in the open bay, carried by the honey deck |
| Whole build | `flagship_cruiser.schem`, with its own test inside |

## Fly it

Paste it **without block updates**; in WorldEdit, `//perf` controls them. A paste that updates blocks fires every observer at once and leaves the bow one block out of its dock.

The lever at the home dock holds the ship while it is on.

- **One round trip:** turn it off, and on again before the ship is back.
- **Shuttle:** turn it off and leave it. The ship goes back and forth for good.

The far dock has the same lever, off, for holding the ship there.

## How it works

**Interleaving.** Slime does not stick to honey. The two materials alternate along the ship and across it, so touching segments never drag each other.

```text
north lane   honey stern | slime engine room | honey bow
south lane   slime stern | honey engine room | slime bow
```

**The stride.** The engine room has a piston at each end, both fired by one observer when the segment lands. One shoves the leading segment ahead. The other reaches back and pulls the trailing one up. The bow's own piston then moves the engine room, and the cycle repeats.

**Glazed terracotta.** It sticks to nothing, so it normally cannot ride a machine that reverses. Here each piece is caught, fore and aft, between two blocks of its own segment.

**The docks.** Obsidian stops the ship. A copper bulb remembers whether it is in, and a comparator reads the bulb. Two seconds later an observer sends a two-tick pulse through obsidian into the ship's piston. Westbound, the bow piston gets a second pulse 8 ticks after the first.

## What is proven

All of it in `mc-tick`, not in the game itself.

- No block is left behind, over a round trip or two and a half laps of the shuttle.
- No stroke fails under way. A docking ship does try its next stroke and is refused by the obsidian, which is how it stops: two refusals at the far dock and four at home per trip.
- After a round trip every block of the build is back in its first state, and nothing is pending.
- Given only the ship, [`dock_solver`](../../crates/mc-lab/src/slimestone/docking.rs) picks the same pistons and the same 8-tick delay.
- Cast in slime alone, the ship is stuck. [`optimize_adhesion`](../../crates/mc-lab/src/slimestone/optimizer.rs) recolours it into six islands, and it makes the same trip.

There is no room for more cargo blocks: every segment is at the limit. Only honey carries the cart; on the slime lane it is left behind. A player standing on the honey deck has not been tested.

## Files

| File | |
|---|---|
| `flagship_cruiser.schem` | The build, with its test in the `NucleationTest` tag |
| `flagship_cruiser.slime` | The same blocks as [slime IR](../../crates/mc-lab/src/slimestone/ir.rs) text |
| `flagship_cruiser.test.json` | The test, readable |
| `build.sh` | Rebuilds all three from [`flagship_cruiser.rs`](../../crates/mc-lab/tests/flagship_cruiser.rs) and runs the test |

```bash
nucleation test research/slimestone-cruiser/flagship_cruiser.schem
cargo test -p mc-lab --test flagship_cruiser
```
