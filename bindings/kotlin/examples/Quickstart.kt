// Build a lamp circuit, save it, read it back and switch it on.
//
//   cargo build --release --lib --features bridge-full
//   cd bindings/kotlin && gradle quickstart -PnucleationLibraryDir=../../target/release
//
// or, with the C++ and PHP ones: tools/check-quickstarts.sh
import at.schem.nucleation.NucleationException
import at.schem.nucleation.Schematic
import at.schem.nucleation.TickSettleMode
import at.schem.nucleation.TickSimulation
import at.schem.nucleation.orThrow
import at.schem.nucleation.toByteArray
import java.io.File

@OptIn(ExperimentalUnsignedTypes::class)
fun main() {
    // Build: a lever, a wire and a lamp on a stone floor.
    val build = Schematic.create("lamp")
    for (x in 0..2) build.setBlock(x, 0, 0, "minecraft:stone").orThrow()
    build.setBlockFromString(0, 1, 0, "minecraft:lever[face=floor,facing=east,powered=false]").orThrow()
    build.setBlockFromString(1, 1, 0, "minecraft:redstone_wire[east=side,west=side,north=none,south=none,power=0]").orThrow()
    build.setBlockFromString(2, 1, 0, "minecraft:redstone_lamp[lit=false]").orThrow()

    // Save and reopen. The extension picks the format.
    val file = File.createTempFile("nucleation-quickstart", ".litematic")
    build.save(file.path).orThrow()
    val opened = Schematic.open(file.path).orThrow()
    file.delete()
    val size = opened.dimensions()
    println("size: ${size.x}x${size.y}x${size.z}, blocks: ${opened.blockCount()}")

    // Or keep it in memory, to send somewhere.
    val bytes = opened.toLitematicBytes().orThrow().toByteArray()
    val received = Schematic.fromData(bytes.asUByteArray()).orThrow()
    println("from bytes: ${received.blockCount()} blocks")

    // Simulate: pull the lever and give the signal a few ticks.
    val sim = TickSimulation.fromSchematic(opened, TickSettleMode.Placement, 0, 0, 0, "").orThrow()
    println("before: ${sim.getBlock(2, 1, 0)}")
    sim.useBlock(0, 1, 0)
    sim.runChecked(4u).orThrow()
    println("after: ${sim.getBlock(2, 1, 0)}")

    // Errors say what went wrong.
    try {
        TickSimulation.fromSnbt("{size:", TickSettleMode.Placement, 0, 0, 0, "").orThrow()
    } catch (error: NucleationException) {
        println("error: ${error.message}")
    }
}
