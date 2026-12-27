# Flagship builds

Two slimestone machines, each a schematic that carries its own test: a [cruiser](#the-cruiser) that crosses 48 blocks of open water and comes back, and an [elevator](#the-elevator) that stops where it is called.

Paste either one **without block updates**; in WorldEdit, `//perf` controls them. A paste that updates blocks fires every observer at once.

## The cruiser

A 72-block reversible flying machine with a dock at each end. Let go of the lever and it flies 48 blocks, docks, turns round by itself, and comes home.

![The cruiser leaves its dock, crosses to the far one, turns round and carries its minecart home](flagship_cruiser.gif)

| | |
|---|---|
| Ship | 72 blocks: two lanes of three segments, twelve blocks each |
| Pistons | Six sticky pistons. Every stroke moves exactly 12 of the 12 blocks allowed |
| Speed | One block every 10 game ticks, 2 blocks a second |
| Range | 48 blocks between docks |
| Cargo | A minecart in the open bay, carried by the honey deck |
| Whole build | `flagship_cruiser.schem`, with its own test inside |

The GIF is one round trip in `mc-tick`, about six times as fast as the game. [A still of the whole build](flagship_cruiser.png) shows both docks.

### Fly it

The lever at the home dock holds the ship while it is on.

- **One round trip:** turn it off, and on again before the ship is back.
- **Shuttle:** turn it off and leave it. The ship goes back and forth for good.

The far dock has the same lever, off, for holding the ship there.

### How it works

**Interleaving.** Slime does not stick to honey. The two materials alternate along the ship and across it, so touching segments never drag each other.

```text
north lane   honey stern | slime engine room | honey bow
south lane   slime stern | honey engine room | slime bow
```

**The stride.** The engine room has a piston at each end, both fired by one observer when the segment lands. One shoves the leading segment ahead. The other reaches back and pulls the trailing one up. The bow's own piston then moves the engine room, and the cycle repeats.

**Glazed terracotta.** It sticks to nothing, so it normally cannot ride a machine that reverses. Here each piece is caught, fore and aft, between two blocks of its own segment.

**The docks.** Obsidian stops the ship. A copper bulb remembers whether it is in, and a comparator reads the bulb. Two seconds later an observer sends a two-tick pulse through obsidian into the ship's piston. Westbound, the bow piston gets a second pulse 8 ticks after the first.

### What is proven

All of it in `mc-tick`, not in the game itself.

- No block is left behind, over a round trip or two and a half laps of the shuttle.
- No stroke fails under way. A docking ship does try its next stroke and is refused by the obsidian, which is how it stops: two refusals at the far dock and four at home per trip.
- After a round trip every block of the build is back in its first state, and nothing is pending.
- Given only the ship, [`dock_solver`](../../crates/mc-lab/src/slimestone/docking.rs) picks the same pistons and the same 8-tick delay.
- Cast in slime alone, the ship is stuck. [`optimize_adhesion`](../../crates/mc-lab/src/slimestone/optimizer.rs) recolours it into six islands, and it makes the same trip.

There is no room for more cargo blocks: every segment is at the limit. Only honey carries the cart; on the slime lane it is left behind. A player standing on the honey deck has not been tested.

## The elevator

Three floors, a call button on each, and a 15-block slime and honey car.

![The elevator from the front, with its car at the bottom floor, and from behind, with the wiring of each floor](flagship_elevator.png)

| | |
|---|---|
| Car | 15 blocks: a honey half with the deck, and a slime half below it |
| Pistons | Two sticky pistons in the car, moving 8 and 7 of the 12 blocks allowed |
| Floors | Three, seven blocks apart |
| Speed | One block every 10 game ticks. From the call, one floor takes 6 seconds up and 5 down; two take 10 up and 9 down |
| Passenger | A minecart on the deck |
| Size | 17 × 24 blocks, 27 high |

### Ride it

Press the button on the floor where you want the car. The copper bulb beside the door is lit while the car is there.

There are no buttons in the car. A call sent from another floor moves it with whatever is on the deck.

Calls made within about half a second of each other are all served, the lowest floor first. A call made later than that, while the car is on its way, is ignored: press again when it has arrived.

### How it works

**The stride.** Going up, the lower half's piston shoves the upper half up a block. When that lands, its observer fires its own piston, which reaches down and pulls the lower half after it, and the cycle repeats. Going down is the same with the halves swapped, so the direction depends only on which half is kicked first.

**The stops.** Two plain pistons at each floor reach into the shaft, one for each half. An extended piston cannot be moved, so the car stops against it. They extend only at the floor that called, and only once a comparator sees the redstone block on that half beside it. Every other floor lets the car through.

**The calls.** A copper bulb at each floor holds its call. A line up the building and a line down it tell every floor whether anyone above or below is calling. Each floor picks the direction from them and sends a two-tick pulse through obsidian into its shaft. Only at the floor where the car stands is there a piston to kick. When the car arrives, it clears the call.

**Glazed terracotta.** The shaft's corners, back wall and sills are the only blocks that the slime and honey brush past. It sticks to neither.

### What is proven

Again in `mc-tick`, not in the game itself.

- From every floor to every other, the car arrives whole, the right bulb is lit, and nothing is pending. Back at the bottom, every block of the build is in its first state.
- A second call, from any floor, was tried at 31 moments of each of the six trips. The car always came to rest whole at one of the two floors, and answered the next call.
- Over a tour of all six trips no block is left behind. The only strokes that fail are the ones the stops refuse, one per trip.
- The minecart rides the same tour and ends where it began.

A player riding the deck has not been tested, and neither has a cart that is still rolling. Keep the shaft clear: anything solid in the car's way can break it up.

## Files

| File | |
|---|---|
| `flagship_*.schem` | The build, with its test in the `NucleationTest` tag |
| `flagship_*.slime` | The same blocks as [slime IR](../../crates/mc-lab/src/slimestone/ir.rs) text |
| `flagship_*.test.json` | The test, readable |
| `build.sh` | Rebuilds all of these from [`flagship_cruiser.rs`](../../crates/mc-lab/tests/flagship_cruiser.rs) and [`flagship_elevator.rs`](../../crates/mc-lab/tests/flagship_elevator.rs), and runs the tests |
| `film.sh` | Renders `flagship_cruiser.gif` and `flagship_elevator.png` from the schematics |

```bash
nucleation test research/slimestone-cruiser/*.schem
cargo test -p mc-lab --test flagship_cruiser --test flagship_elevator
```
