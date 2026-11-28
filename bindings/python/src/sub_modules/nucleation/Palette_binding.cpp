#include "diplomat_nanobind_common.hpp"


#include "ImageDither.hpp"
#include "ImageOrientation.hpp"
#include "Palette.hpp"

namespace nucleation {
void add_Palette_binding(nb::module_ mod) {
    PyType_Slot nucleation_Palette_slots[] = {
        {Py_tp_free, (void *)nucleation::Palette::operator delete },
        {Py_tp_dealloc, (void *)diplomat_tp_dealloc},
        {0, nullptr}};

    nb::class_<nucleation::Palette> opaque(mod, "Palette", nb::type_slots(nucleation_Palette_slots));
    opaque
        .def_static("all", std::move(maybe_op_unwrap(&nucleation::Palette::all)))
        .def("block_ids_json", &nucleation::Palette::block_ids_json)
        .def("closest_block", &nucleation::Palette::closest_block, "r"_a, "g"_a, "b"_a)
        .def("closest_block_dithered", &nucleation::Palette::closest_block_dithered, "r"_a, "g"_a, "b"_a, "x"_a, "y"_a, "z"_a)
        .def_static("concrete", std::move(maybe_op_unwrap(&nucleation::Palette::concrete)))
        .def_static("decorative", std::move(maybe_op_unwrap(&nucleation::Palette::decorative)))
        .def("dithered", std::move(maybe_op_unwrap(&nucleation::Palette::dithered)))
        .def("for_material", std::move(maybe_op_unwrap(&nucleation::Palette::for_material)), "translucent"_a)
        .def_static("from_block_ids", std::move(maybe_op_unwrap(&nucleation::Palette::from_block_ids)), "ids_json"_a)
        .def("gradient_ids_between_blocks_json", &nucleation::Palette::gradient_ids_between_blocks_json, "start_block"_a, "end_block"_a, "steps"_a)
        .def("gradient_ids_json", &nucleation::Palette::gradient_ids_json, "r1"_a, "g1"_a, "b1"_a, "r2"_a, "g2"_a, "b2"_a, "steps"_a)
        .def_static("grayscale", std::move(maybe_op_unwrap(&nucleation::Palette::grayscale)))
        .def("len", &nucleation::Palette::len)
        .def_static("materials", std::move(maybe_op_unwrap(&nucleation::Palette::materials)))
        .def("quantize_rgba_to_schematic", std::move(maybe_op_unwrap(&nucleation::Palette::quantize_rgba_to_schematic)), "rgba"_a, "width"_a, "height"_a, "orientation"_a, "dither"_a, "alpha_threshold"_a)
        .def("ramp_ids_json", &nucleation::Palette::ramp_ids_json, "r1"_a, "g1"_a, "b1"_a, "r2"_a, "g2"_a, "b2"_a, "steps"_a)
        .def_static("solid", std::move(maybe_op_unwrap(&nucleation::Palette::solid)))
        .def("sorted_by_lightness", std::move(maybe_op_unwrap(&nucleation::Palette::sorted_by_lightness)))
        .def_static("structural", std::move(maybe_op_unwrap(&nucleation::Palette::structural)))
        .def_static("terracotta", std::move(maybe_op_unwrap(&nucleation::Palette::terracotta)))
        .def_static("wood", std::move(maybe_op_unwrap(&nucleation::Palette::wood)))
        .def_static("wool", std::move(maybe_op_unwrap(&nucleation::Palette::wool)));
}

}
