# Flagship builds

Two slimestone machines, each a schematic that carries its own test: a [cruiser](#the-cruiser) that crosses 48 blocks of open water and comes back, and an [elevator](#the-elevator) that stops where it is called.

**The cruiser is proven in the real game.** All 72 blocks made the round trip in vanilla Minecraft 26.2, and `mc-tick` matched it on every one of 1,100 ticks. [Details below](#proven-in-minecraft-262).

| Cruiser | Elevator |
|---|---|
| ![The cruiser leaves its dock, crosses to the far one, turns round and carries its minecart home](flagship_cruiser.gif) | ![The car rides from the bottom floor to the top, then to the middle, then home, with a minecart on its deck; the copper bulb on each floor lights when it arrives](flagship_elevator.gif) |
| Out, docks, turns round, home. Flown in vanilla 26.2 | Floor 0, 2, 1, 0, with a passenger. Run in `mc-tick` |

Paste either one **without block updates**; in WorldEdit, `//perf` controls them. A paste that updates blocks fires every observer at once.

## The cruiser

A 72-block reversible flying machine with a dock at each end. Let go of the lever and it flies 48 blocks, docks, turns round by itself, and comes home.

| | |
|---|---|
| Ship | 72 blocks: two lanes of three segments, twelve blocks each |
| Pistons | Six sticky pistons. Every stroke moves exactly 12 of the 12 blocks allowed |
| Speed | One block every 10 game ticks, 2 blocks a second |
| Range | 48 blocks between docks |
| Cargo | A minecart in the open bay, carried by the honey deck |
| Whole build | `flagship_cruiser.schem`, with its own test inside |

The GIF above is one round trip, about six times as fast as the game. [A still of the whole build](flagship_cruiser.png) shows both docks.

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

### Proven in Minecraft 26.2

The whole build was flown on a real vanilla 26.2 server, as the plot `flagship_cruiser_round_trip` of the [oracle world](../../worlds/mc-tick-oracle/README.md), and every tick was recorded.

- The ship goes 48 blocks out at one block every 10 ticks, docks, turns round by itself and comes home.
- All 72 blocks are in place at the far dock and again at home. The minecart rides there and back.
- `mc-tick`'s interpreter agrees with the game on every block, comparator and cart position, on all 1,100 ticks.

The plot is this schematic, block for block. An earlier version of the file held three pieces of redstone dust as dots, which the game turns into lines at the first signal; it made the same trip. [The oracle report](../../worlds/mc-tick-oracle/ORACLE_REPORT.md#the-flagship-cruiser-in-the-real-game) has the rest, including what `mc-tick`'s JIT still gets wrong at the far dock.

### Also checked in `mc-tick`

- No block is left behind, over a round trip or two and a half laps of the shuttle.
- No stroke fails under way. A docking ship does try its next stroke and is refused by the obsidian, which is how it stops: two refusals at the far dock and four at home per trip.
- After a round trip every block of the build is back in its first state, and nothing is pending.
- Given only the ship, [`dock_solver`](../../crates/mc-lab/src/slimestone/docking.rs) picks the same pistons and the same 8-tick delay.
- Cast in slime alone, the ship is stuck. [`optimize_adhesion`](../../crates/mc-lab/src/slimestone/optimizer.rs) recolours it into six islands, and it makes the same trip.

There is no room for more cargo blocks: every segment is at the limit. Only honey carries the cart; on the slime lane it is left behind. A player standing on the honey deck has not been tested.

## The elevator

Three floors, a call button on each, and a 15-block slime and honey car.

![The elevator from the front, with its car at the bottom floor, and from behind, with the wiring of each floor](flagship_elevator.png)

[The GIF](flagship_elevator.gif) is one ride from the bottom floor to the top, to the middle and home, about three and a half times as fast as the game.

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

In `mc-tick`. Unlike the cruiser, the elevator has not been run in the game itself yet.

- From every floor to every other, the car arrives whole, the right bulb is lit, and nothing is pending. Back at the bottom, every block of the build is in its first state.
- A second call, from any floor, was tried at 31 moments of each of the six trips. The car always came to rest whole at one of the two floors, and answered the next call.
- Over a tour of all six trips no block is left behind. The only strokes that fail are the ones the stops refuse, one per trip.
- The minecart rides the same tour and ends where it began.

A player riding the deck has not been tested, and neither has a cart that is still rolling. Keep the shaft clear: anything solid in the car's way can break it up.

## Audit your own

[`analyze_schematic`](../../crates/mc-lab/src/slimestone/analyze.rs) takes the blocks of any schematic and finds the machines in it: what sticks to what, what each piston has to move out of twelve, which pistons are overloaded, and which slime to turn to honey. Given only these two files, it answers:

| | Cruiser | Elevator |
|---|---|---|
| Machine | 72 of 1,130 blocks | 15 of 1,667 blocks |
| Islands | 3 slime, 3 honey | 1 slime, 1 honey |
| Piston loads | six at 12/12 | 8/12 and 7/12, and six stops at 0/12 |
| Mean load | 100% of the limit | 62.5% |
| Findings | none | none |

With all its honey turned to slime, the cruiser is reported as overloaded, along with a set of blocks to turn to honey that mends it. The audit weighs a machine and does not fly it, so it cannot tell whether the observers fire in the right order.

## Files

| File | |
|---|---|
| `flagship_*.schem` | The build, with its test in the `NucleationTest` tag |
| `flagship_*.slime` | The same blocks as [slime IR](../../crates/mc-lab/src/slimestone/ir.rs) text |
| `flagship_*.test.json` | The test, readable |
| `build.sh` | Rebuilds all of these from [`flagship_cruiser.rs`](../../crates/mc-lab/tests/flagship_cruiser.rs) and [`flagship_elevator.rs`](../../crates/mc-lab/tests/flagship_elevator.rs), and runs the tests |
| `film.sh` | Renders the two GIFs and `flagship_elevator.png` from the schematics |

```bash
nucleation test research/slimestone-cruiser/*.schem
cargo test -p mc-lab --test flagship_cruiser --test flagship_elevator --test flagship_audit
```
