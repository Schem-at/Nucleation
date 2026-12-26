# Minecart passenger measurements

[PassengerProbe.java](src/PassengerProbe.java) uses the server's registry and
`GameTestServer` in a fresh, playerless world. It mounts one adult of each kind
on an ordinary minecart and calls `positionRider`. The probe checks the seated
body against the registry, checks for horizontal displacement, and queries
`canCollideWith` on both the carrier and another minecart. An armor stand
provides the control for `canBeCollidedWith`.

## Reproduce

Use a JDK capable of running the target release, the original server bundle
and its matching official server mappings. From the repository root, set
`BUNDLE` and `MAPPINGS` to absolute paths, then run the following commands.
All extracted game files and generated worlds stay in the scratch directory.
The server runs headlessly and starts no client.

```sh
work=$(mktemp -d)
javac -d "$work/classes" minecraft/gametest/src/TraceCapture12111.java \
  minecraft/gametest/src/PassengerProbe.java
(
  cd "$work" || exit 1
  printf 'soundCategory_master:0.0\n' > options.txt
  unzip -q "$BUNDLE" 'META-INF/libraries/*' 'META-INF/versions/*'
  cp_jars=$(find META-INF -name '*.jar' | paste -sd ':' -)
  java -Djava.awt.headless=true -cp "classes:$cp_jars" \
    org.nucleation.oracle.PassengerProbe "$MAPPINGS"
)
```

## Measured rows

The legacy column agreed on 1.19.4 and 1.20.1. The current column agreed on
1.20.2, 1.20.4, 24w33a, 1.21.3, 1.21.5 and 1.21.6 wherever that type
was available. Creaking was present from the 1.21.3 probe onward. Width and
height are Java floats. The vertical offsets are doubles in blocks.
All horizontal offsets were zero.

| Adult | Width | Height | Legacy Y offset | Current Y offset |
|---|---:|---:|---:|---:|
| `pig` | 0.9 | 0.9 | 0.14 | 0.1875 |
| `chicken` | 0.4 | 0.7 | 0.14 | 0.1875 |
| `zombified_piglin` | 0.6 | 1.95 | -0.45 | -0.512499988079071 |
| `pillager` | 0.6 | 1.95 | -0.45 | -0.4125000238418579 |
| `skeleton` | 0.6 | 1.99 | -0.6 | -0.512499988079071 |
| `wither_skeleton` | 0.7 | 2.4 | -0.6 | -0.6875 |
| `shulker` | 1.0 | 1.0 | 0.1875 | 0.1875 |
| `blaze` | 0.6 | 1.8 | 0.0 | 0.1875 |
| `villager` | 0.6 | 1.95 | 0.0 | 0.0 |
| `witch` | 0.6 | 1.95 | -0.45 | 0.1875 |
| `allay` | 0.35 | 0.6 | 0.4 | 0.22749999910593033 |
| `strider` | 0.9 | 1.7 | 0.14 | 0.1875 |
| `goat` | 0.9 | 1.3 | 0.14 | 0.1875 |
| `enderman` | 0.6 | 2.9 | 0.0 | 0.1875 |
| `cow` | 0.9 | 1.4 | 0.14 | 0.1875 |
| `llama` | 0.9 | 1.87 | 0.14 | 0.1875 |
| `wolf` | 0.6 | 0.85 | 0.14 | 0.1875 |
| `parrot` | 0.5 | 0.9 | 0.14 | 0.1875 |
| `glow_squid` | 0.8 | 0.8 | 0.0 | 0.1875 |
| `armor_stand` | 0.5 | 1.975 | 0.10000000149011612 | 0.1875 |
| `creaking` | 0.9 | 2.7 | — | 0.1875 |

Every carrier returned false for its own passenger. The unrelated cart
returned true for all riders except the armor stand. Only the closed shulker
blocked the armor stand. The armor stand row is a control and does not
register another passenger type.

The measurement describes a rider just seated by the game. A later piston
sweep can move its hitbox independently of the vehicle. The next vehicle tick
reseats the rider. The synthetic regression
`a_piston_shoves_the_rider_and_vehicle_independently_until_reseating` tests
both directions of that independence, including checkpoint restoration.
