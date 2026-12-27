<?php
// What tools/patch-php-bindings.py is for: argument buffers are freed, and
// output arrays are filled. Run by tools/check-quickstarts.sh.

declare(strict_types=1);

require __DIR__ . '/../../bindings/php/custom/nucleation.php';

use Stencil\Grid2D;
use Stencil\Schematic;

function expect(bool $holds, string $what): void
{
    if (!$holds) {
        fwrite(STDERR, "FAILED: $what\n");
        exit(1);
    }
}

Nucleation\load();

$build = Schematic::create('memory');
$name = str_repeat('n', 100_000);
$build->setName($name);
$before = memory_get_usage();
for ($i = 0; $i < 200; $i++) {
    $build->setName($name);
}
$grown = memory_get_usage() - $before;
expect($grown < 1_000_000, "200 calls with a 100 KB string kept $grown bytes");

$build->setBlock(0, 0, 0, 'minecraft:stone');
$encoded = $build->toLitematicBytes();
$out = array_fill(0, $encoded->len(), 0);
expect($encoded->copyInto(0, $out) === count($out), 'copyInto reports every byte');
$string = Nucleation\bytes($encoded);
expect(pack('C*', ...$out) === $string, 'copyInto fills the array it was given');
expect(str_starts_with($string, "\x1f\x8b"), 'a litematic is gzip data');
$none = [];
expect($encoded->copyInto(0, $none) === 0 && $none === [], 'an empty array stays empty');

$indices = array_fill(0, 1, 99);
$region = json_decode($build->regionNamesJson())[0];
expect($build->regionBlockIndices($region, 0, $indices) === 1, 'one cell was read');
expect($indices[0] !== 99, 'regionBlockIndices fills the array it was given');

echo "ok\n";
