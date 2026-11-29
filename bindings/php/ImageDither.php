<?php
namespace Stencil;

final class ImageDither {
    const Off = 0;
    const Bayer4 = 1;
    const FloydSteinberg = 2;

    public static function name(int $value): string {
        return match ($value) {
            self::Off => 'Off',
            self::Bayer4 => 'Bayer4',
            self::FloydSteinberg => 'FloydSteinberg',
            default => "Unknown({$value})",
        };
    }
}
