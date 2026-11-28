<?php
namespace Stencil;

final class GridColormap {
    const Grayscale = 0;
    const Terrain = 1;
    const Viridis = 2;
    const Heatmap = 3;

    public static function name(int $value): string {
        return match ($value) {
            self::Grayscale => 'Grayscale',
            self::Terrain => 'Terrain',
            self::Viridis => 'Viridis',
            self::Heatmap => 'Heatmap',
            default => "Unknown({$value})",
        };
    }
}
