// Build a lamp circuit, save it, read it back and switch it on.
//
//   cargo build --release --lib --features bridge-full
//   c++ -std=c++17 -I bindings/cpp bindings/cpp/examples/quickstart.cpp \
//       -L target/release -lnucleation -Wl,-rpath,target/release -o quickstart
//   ./quickstart
//
// or, with the PHP and Kotlin ones: tools/check-quickstarts.sh
#include <filesystem>
#include <iostream>

#include "Dimensions.hpp"
#include "Schematic.hpp"
#include "TickSettleMode.hpp"
#include "TickSimulation.hpp"
#include "custom/nucleation.hpp"

using nucleation::unwrap;

int main() {
    // Build: a lever, a wire and a lamp on a stone floor.
    auto build = Schematic::create("lamp");
    for (int x = 0; x < 3; ++x) unwrap(build->set_block(x, 0, 0, "minecraft:stone"));
    unwrap(build->set_block_from_string(0, 1, 0, "minecraft:lever[face=floor,facing=east,powered=false]"));
    unwrap(build->set_block_from_string(1, 1, 0, "minecraft:redstone_wire[east=side,west=side,north=none,south=none,power=0]"));
    unwrap(build->set_block_from_string(2, 1, 0, "minecraft:redstone_lamp[lit=false]"));

    // Save and reopen. The extension picks the format.
    const auto path = (std::filesystem::temp_directory_path() / "nucleation-quickstart-cpp.litematic").string();
    unwrap(build->save(path));
    auto opened = unwrap(Schematic::open(path));
    std::filesystem::remove(path);
    const Dimensions size = opened->dimensions();
    std::cout << "size: " << size.x << "x" << size.y << "x" << size.z
              << ", blocks: " << opened->block_count() << "\n";

    // Or keep it in memory, to send somewhere.
    const auto bytes = nucleation::bytes(*unwrap(opened->to_litematic_bytes()));
    auto received = unwrap(Schematic::from_data({bytes.data(), bytes.size()}));
    std::cout << "from bytes: " << received->block_count() << " blocks\n";

    // Simulate: pull the lever and give the signal a few ticks.
    auto sim = unwrap(TickSimulation::from_schematic(*opened, TickSettleMode::Placement, 0, 0, 0, ""));
    std::cout << "before: " << sim->get_block(2, 1, 0) << "\n";
    sim->use_block(0, 1, 0);
    unwrap(sim->run_checked(4));
    std::cout << "after: " << sim->get_block(2, 1, 0) << "\n";

    // Errors say what went wrong.
    try {
        unwrap(TickSimulation::from_snbt("{size:", TickSettleMode::Placement, 0, 0, 0, ""));
    } catch (const nucleation::Error& error) {
        std::cout << "error: " << error.what() << "\n";
    }
}
