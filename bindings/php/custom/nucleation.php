<?php
/**
 * Hand-written helpers for the generated PHP classes next door. Requiring this
 * file loads those too:
 *
 *     require 'bindings/php/custom/nucleation.php';
 *     Nucleation\load();
 *     $build = Stencil\Schematic::open('door.litematic');
 *
 * Needs the FFI extension. The CLI allows it by default; for a web server set
 * `ffi.enable=1` in php.ini.
 */

declare(strict_types=1);

namespace Nucleation;

require_once __DIR__ . '/../index.php';

use Stencil\DiplomatError;
use Stencil\Lib;
use Stencil\SchematicBytes;
use Stencil\TickSimulation;

/**
 * Load the native library once; later calls do nothing. Looks at `$path`, then
 * NUCLEATION_LIBRARY_PATH, then next to a release download's `php/` folder,
 * then a local `cargo build --release`. Returns the path it used.
 */
function load(?string $path = null): string
{
    static $loaded = null;
    if ($loaded !== null) {
        return $loaded;
    }
    if (!\extension_loaded('ffi')) {
        throw new \RuntimeException('Nucleation needs the PHP FFI extension: enable `extension=ffi` in php.ini');
    }
    $file = match (PHP_OS_FAMILY) {
        'Windows' => 'nucleation.dll',
        'Darwin' => 'libnucleation.dylib',
        default => 'libnucleation.so',
    };
    $named = $path ?? (getenv('NUCLEATION_LIBRARY_PATH') ?: null);
    $places = $named !== null
        ? [$named]
        : [\dirname(__DIR__, 2) . "/$file", \dirname(__DIR__, 3) . "/target/release/$file"];
    foreach ($places as $place) {
        if (is_file($place)) {
            Lib::init($place);
            Lib::ffi();
            return $loaded = $place;
        }
    }
    throw new \RuntimeException(
        'Nucleation library not found at ' . implode(' or ', $places)
        . '; build it with `cargo build --release --lib --features bridge-full`'
        . ' or set NUCLEATION_LIBRARY_PATH'
    );
}

/**
 * What went wrong, in words: "Parse: <detail>", or just "Parse" when the
 * engine gave no explanation. Call it on the error you just caught.
 */
function explain(DiplomatError $error): string
{
    // Most calls neither set nor clear the engine's explanation, so text
    // already reported belongs to an earlier failure: none beats a wrong one.
    static $reported = '';
    $detail = TickSimulation::lastErrorDetail();
    if ($detail === '' || $detail === $reported) {
        return $error->errorName;
    }
    $reported = $detail;
    return "{$error->errorName}: $detail";
}

/** The encoded file as a string, ready for file_put_contents() or a response. */
function bytes(SchematicBytes $encoded): string
{
    $length = $encoded->len();
    if ($length === 0) {
        return '';
    }
    $ffi = Lib::ffi();
    $buffer = $ffi->new("uint8_t[$length]");
    $view = $ffi->new('DiplomatU8View');
    $view->data = \FFI::addr($buffer[0]);
    $view->len = $length;
    $ffi->SchematicBytes_copy_into($encoded->ptr, 0, $view);
    return \FFI::string($buffer, $length);
}
