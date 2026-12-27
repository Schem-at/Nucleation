<?php
// Build a lamp circuit, save it, read it back and switch it on.
//
//   cargo build --release --lib --features bridge-full
//   php bindings/php/examples/quickstart.php
//
// or, with the C++ and Kotlin ones: tools/check-quickstarts.sh

declare(strict_types=1);

require __DIR__ . '/../custom/nucleation.php';

use Stencil\DiplomatError;
use Stencil\Schematic;
use Stencil\TickSettleMode;
use Stencil\TickSimulation;

Nucleation\load();

// Build: a lever, a wire and a lamp on a stone floor.
$build = Schematic::create('lamp');
foreach (range(0, 2) as $x) {
    $build->setBlock($x, 0, 0, 'minecraft:stone');
}
$build->setBlockFromString(0, 1, 0, 'minecraft:lever[face=floor,facing=east,powered=false]');
$build->setBlockFromString(1, 1, 0, 'minecraft:redstone_wire[east=side,west=side,north=none,south=none,power=0]');
$build->setBlockFromString(2, 1, 0, 'minecraft:redstone_lamp[lit=false]');

// Save and reopen. The extension picks the format.
$path = sys_get_temp_dir() . '/nucleation-quickstart-php.litematic';
$build->save($path);
$opened = Schematic::open($path);
unlink($path);
$size = $opened->dimensions();
echo "size: {$size->x}x{$size->y}x{$size->z}, blocks: {$opened->blockCount()}\n";

// Or keep it in memory, to send somewhere.
$bytes = Nucleation\bytes($opened->toLitematicBytes());
$received = Schematic::fromData(array_values(unpack('C*', $bytes)));
echo "from bytes: {$received->blockCount()} blocks\n";

// Simulate: pull the lever and give the signal a few ticks.
$sim = TickSimulation::fromSchematic($opened, TickSettleMode::Placement, 0, 0, 0, '');
echo "before: {$sim->getBlock(2, 1, 0)}\n";
$sim->useBlock(0, 1, 0);
$sim->runChecked(4);
echo "after: {$sim->getBlock(2, 1, 0)}\n";

// Errors say what went wrong.
try {
    TickSimulation::fromSnbt('{size:', TickSettleMode::Placement, 0, 0, 0, '');
} catch (DiplomatError $error) {
    echo 'error: ', Nucleation\explain($error), "\n";
}
