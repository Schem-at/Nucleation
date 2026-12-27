<?php
namespace Stencil;

final class Grid2D {
    /** @internal */
    public \FFI\CData $ptr;
    private bool $owned;
    private ?object $borrowedFrom;

    /** @internal */
    public function __construct(\FFI\CData $ptr, bool $owned, ?object $borrowedFrom = null) {
        $this->ptr = $ptr;
        $this->owned = $owned;
        $this->borrowedFrom = $borrowedFrom;
    }

    public static function create( $width,  $height,  $fill) {
        $result = Lib::ffi()->Grid2D_create($width, $height, $fill);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Grid2D($result->ok, true);
    }

    public static function fromSlice( $width,  $height, array $values) {
        $__n2 = count($values);
        $__view2 = Lib::ffi()->new('DiplomatF32View');
        if ($__n2 > 0) {
            $__arr2 = Lib::ffi()->new("float[" . $__n2 . "]");
            foreach ($values as $__i2 => $__v2) { $__arr2[$__i2] = $__v2; }
            $__view2->data = \FFI::addr($__arr2[0]);
        } else {
            $__view2->data = null;
        }
        $__view2->len = $__n2;
        $result = Lib::ffi()->Grid2D_from_slice($width, $height, $__view2);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Grid2D($result->ok, true);
    }

    public static function fromField( $field,  $min_x,  $min_z,  $width,  $height,  $y,  $step) {
        $result = Lib::ffi()->Grid2D_from_field($field->ptr, $min_x, $min_z, $width, $height, $y, $step);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Grid2D($result->ok, true);
    }

    public function width() {
        $ret = Lib::ffi()->Grid2D_width($this->ptr);
        return $ret;
    }

    public function height() {
        $ret = Lib::ffi()->Grid2D_height($this->ptr);
        return $ret;
    }

    public function len() {
        $ret = Lib::ffi()->Grid2D_len($this->ptr);
        return $ret;
    }

    public function get( $x,  $z) {
        $ret = Lib::ffi()->Grid2D_get($this->ptr, $x, $z);
        return $ret;
    }

    public function set( $x,  $z,  $value) {
        $ret = Lib::ffi()->Grid2D_set($this->ptr, $x, $z, $value);
        return $ret;
    }

    public function minVal() {
        $ret = Lib::ffi()->Grid2D_min_val($this->ptr);
        return $ret;
    }

    public function maxVal() {
        $ret = Lib::ffi()->Grid2D_max_val($this->ptr);
        return $ret;
    }

    public function copyDataInto(array &$out) {
        $__n0 = count($out);
        $__view0 = Lib::ffi()->new('DiplomatF32View');
        if ($__n0 > 0) {
            $__arr0 = Lib::ffi()->new("float[" . $__n0 . "]");
            foreach ($out as $__i0 => $__v0) { $__arr0[$__i0] = $__v0; }
            $__view0->data = \FFI::addr($__arr0[0]);
        } else {
            $__view0->data = null;
        }
        $__view0->len = $__n0;
        $ret = Lib::ffi()->Grid2D_copy_data_into($this->ptr, $__view0);
        foreach (array_keys($out) as $__i0) { $out[$__i0] = $__arr0[$__i0]; }
        return $ret;
    }

    public function copyRgbaInto(int $colormap, array &$out) {
        $__n1 = count($out);
        $__view1 = Lib::ffi()->new('DiplomatU8View');
        if ($__n1 > 0) {
            $__arr1 = Lib::ffi()->new("uint8_t[" . $__n1 . "]");
            foreach ($out as $__i1 => $__v1) { $__arr1[$__i1] = $__v1; }
            $__view1->data = \FFI::addr($__arr1[0]);
        } else {
            $__view1->data = null;
        }
        $__view1->len = $__n1;
        $ret = Lib::ffi()->Grid2D_copy_rgba_into($this->ptr, $colormap, $__view1);
        foreach (array_keys($out) as $__i1) { $out[$__i1] = $__arr1[$__i1]; }
        return $ret;
    }

    public function normalize() {
        $ret = Lib::ffi()->Grid2D_normalize($this->ptr);
        return new Grid2D($ret, true);
    }

    public function clamp( $lo,  $hi) {
        $ret = Lib::ffi()->Grid2D_clamp($this->ptr, $lo, $hi);
        return new Grid2D($ret, true);
    }

    public function scaleOffset( $mul,  $add) {
        $ret = Lib::ffi()->Grid2D_scale_offset($this->ptr, $mul, $add);
        return new Grid2D($ret, true);
    }

    public function terrace( $steps) {
        $ret = Lib::ffi()->Grid2D_terrace($this->ptr, $steps);
        return new Grid2D($ret, true);
    }

    public function addGrid( $other) {
        $result = Lib::ffi()->Grid2D_add_grid($this->ptr, $other->ptr);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Grid2D($result->ok, true);
    }

    public function subGrid( $other) {
        $result = Lib::ffi()->Grid2D_sub_grid($this->ptr, $other->ptr);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Grid2D($result->ok, true);
    }

    public function mulGrid( $other) {
        $result = Lib::ffi()->Grid2D_mul_grid($this->ptr, $other->ptr);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Grid2D($result->ok, true);
    }

    public function minGrid( $other) {
        $result = Lib::ffi()->Grid2D_min_grid($this->ptr, $other->ptr);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Grid2D($result->ok, true);
    }

    public function maxGrid( $other) {
        $result = Lib::ffi()->Grid2D_max_grid($this->ptr, $other->ptr);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Grid2D($result->ok, true);
    }

    public function lerpGrid( $other,  $t) {
        $result = Lib::ffi()->Grid2D_lerp_grid($this->ptr, $other->ptr, $t);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Grid2D($result->ok, true);
    }

    public function blur( $radius) {
        $ret = Lib::ffi()->Grid2D_blur($this->ptr, $radius);
        return new Grid2D($ret, true);
    }

    public function erode( $iterations,  $talus,  $rate) {
        $ret = Lib::ffi()->Grid2D_erode($this->ptr, $iterations, $talus, $rate);
        return new Grid2D($ret, true);
    }

    public function toSchematicHeightmap( $amplitude,  $base_y,  $water_y, string $surface_block, string $subsurface_block, string $deep_block, string $water_block) {
        $__n3 = strlen($surface_block);
        $__view3 = Lib::ffi()->new('DiplomatStringView');
        if ($__n3 > 0) {
            $__buf3 = Lib::ffi()->new("uint8_t[" . $__n3 . "]");
            \FFI::memcpy($__buf3, $surface_block, $__n3);
            $__view3->data = Lib::ffi()->cast('const char*', \FFI::addr($__buf3[0]));
        } else {
            $__view3->data = null;
        }
        $__view3->len = $__n3;
        $__n4 = strlen($subsurface_block);
        $__view4 = Lib::ffi()->new('DiplomatStringView');
        if ($__n4 > 0) {
            $__buf4 = Lib::ffi()->new("uint8_t[" . $__n4 . "]");
            \FFI::memcpy($__buf4, $subsurface_block, $__n4);
            $__view4->data = Lib::ffi()->cast('const char*', \FFI::addr($__buf4[0]));
        } else {
            $__view4->data = null;
        }
        $__view4->len = $__n4;
        $__n5 = strlen($deep_block);
        $__view5 = Lib::ffi()->new('DiplomatStringView');
        if ($__n5 > 0) {
            $__buf5 = Lib::ffi()->new("uint8_t[" . $__n5 . "]");
            \FFI::memcpy($__buf5, $deep_block, $__n5);
            $__view5->data = Lib::ffi()->cast('const char*', \FFI::addr($__buf5[0]));
        } else {
            $__view5->data = null;
        }
        $__view5->len = $__n5;
        $__n6 = strlen($water_block);
        $__view6 = Lib::ffi()->new('DiplomatStringView');
        if ($__n6 > 0) {
            $__buf6 = Lib::ffi()->new("uint8_t[" . $__n6 . "]");
            \FFI::memcpy($__buf6, $water_block, $__n6);
            $__view6->data = Lib::ffi()->cast('const char*', \FFI::addr($__buf6[0]));
        } else {
            $__view6->data = null;
        }
        $__view6->len = $__n6;
        $result = Lib::ffi()->Grid2D_to_schematic_heightmap($this->ptr, $amplitude, $base_y, $water_y, $__view3, $__view4, $__view5, $__view6);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Schematic($result->ok, true);
    }

    public function toSchematicBiomes( $moisture,  $amplitude,  $base_y,  $water_y, string $water_block, string $biomes_json) {
        $__n4 = strlen($water_block);
        $__view4 = Lib::ffi()->new('DiplomatStringView');
        if ($__n4 > 0) {
            $__buf4 = Lib::ffi()->new("uint8_t[" . $__n4 . "]");
            \FFI::memcpy($__buf4, $water_block, $__n4);
            $__view4->data = Lib::ffi()->cast('const char*', \FFI::addr($__buf4[0]));
        } else {
            $__view4->data = null;
        }
        $__view4->len = $__n4;
        $__n5 = strlen($biomes_json);
        $__view5 = Lib::ffi()->new('DiplomatStringView');
        if ($__n5 > 0) {
            $__buf5 = Lib::ffi()->new("uint8_t[" . $__n5 . "]");
            \FFI::memcpy($__buf5, $biomes_json, $__n5);
            $__view5->data = Lib::ffi()->cast('const char*', \FFI::addr($__buf5[0]));
        } else {
            $__view5->data = null;
        }
        $__view5->len = $__n5;
        $result = Lib::ffi()->Grid2D_to_schematic_biomes($this->ptr, $moisture->ptr, $amplitude, $base_y, $water_y, $__view4, $__view5);
        if (!$result->is_ok) {
            throw new DiplomatError('NucleationError', $result->err, NucleationError::name($result->err));
        }
        return new Schematic($result->ok, true);
    }

    public function __destruct() {
        if ($this->owned) {
            Lib::ffi()->Grid2D_destroy($this->ptr);
        }
    }
}
