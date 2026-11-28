<?php
namespace Stencil;

final class ImageOrientation {
    const WallXy = 0;
    const WallZy = 1;
    const FloorXz = 2;

    public static function name(int $value): string {
        return match ($value) {
            self::WallXy => 'WallXy',
            self::WallZy => 'WallZy',
            self::FloorXz => 'FloorXz',
            default => "Unknown({$value})",
        };
    }
}
