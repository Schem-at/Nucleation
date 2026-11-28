#include "diplomat_nanobind_common.hpp"


#include "Field.hpp"
#include "Grid2D.hpp"
#include "GridColormap.hpp"

namespace nucleation {
void add_Grid2D_binding(nb::module_ mod) {
    PyType_Slot nucleation_Grid2D_slots[] = {
        {Py_tp_free, (void *)nucleation::Grid2D::operator delete },
        {Py_tp_dealloc, (void *)diplomat_tp_dealloc},
        {0, nullptr}};

    nb::class_<nucleation::Grid2D> opaque(mod, "Grid2D", nb::type_slots(nucleation_Grid2D_slots));
    opaque
        .def("add_grid", std::move(maybe_op_unwrap(&nucleation::Grid2D::add_grid)), "other"_a)
        .def("blur", std::move(maybe_op_unwrap(&nucleation::Grid2D::blur)), "radius"_a)
        .def("clamp", std::move(maybe_op_unwrap(&nucleation::Grid2D::clamp)), "lo"_a, "hi"_a)
        .def("copy_data_into", &nucleation::Grid2D::copy_data_into, "out"_a)
        .def("copy_rgba_into", &nucleation::Grid2D::copy_rgba_into, "colormap"_a, "out"_a)
        .def_static("create", std::move(maybe_op_unwrap(&nucleation::Grid2D::create)), "width"_a, "height"_a, "fill"_a)
        .def("erode", std::move(maybe_op_unwrap(&nucleation::Grid2D::erode)), "iterations"_a, "talus"_a, "rate"_a)
        .def_static("from_field", std::move(maybe_op_unwrap(&nucleation::Grid2D::from_field)), "field"_a, "min_x"_a, "min_z"_a, "width"_a, "height"_a, "y"_a, "step"_a)
        .def_static("from_slice", std::move(maybe_op_unwrap(&nucleation::Grid2D::from_slice)), "width"_a, "height"_a, "values"_a)
        .def("get", &nucleation::Grid2D::get, "x"_a, "z"_a)
        .def("height", &nucleation::Grid2D::height)
        .def("len", &nucleation::Grid2D::len)
        .def("lerp_grid", std::move(maybe_op_unwrap(&nucleation::Grid2D::lerp_grid)), "other"_a, "t"_a)
        .def("max_grid", std::move(maybe_op_unwrap(&nucleation::Grid2D::max_grid)), "other"_a)
        .def("max_val", &nucleation::Grid2D::max_val)
        .def("min_grid", std::move(maybe_op_unwrap(&nucleation::Grid2D::min_grid)), "other"_a)
        .def("min_val", &nucleation::Grid2D::min_val)
        .def("mul_grid", std::move(maybe_op_unwrap(&nucleation::Grid2D::mul_grid)), "other"_a)
        .def("normalize", std::move(maybe_op_unwrap(&nucleation::Grid2D::normalize)))
        .def("scale_offset", std::move(maybe_op_unwrap(&nucleation::Grid2D::scale_offset)), "mul"_a, "add"_a)
        .def("set", &nucleation::Grid2D::set, "x"_a, "z"_a, "value"_a)
        .def("sub_grid", std::move(maybe_op_unwrap(&nucleation::Grid2D::sub_grid)), "other"_a)
        .def("terrace", std::move(maybe_op_unwrap(&nucleation::Grid2D::terrace)), "steps"_a)
        .def("to_schematic_biomes", std::move(maybe_op_unwrap(&nucleation::Grid2D::to_schematic_biomes)), "moisture"_a, "amplitude"_a, "base_y"_a, "water_y"_a, "water_block"_a, "biomes_json"_a)
        .def("to_schematic_heightmap", std::move(maybe_op_unwrap(&nucleation::Grid2D::to_schematic_heightmap)), "amplitude"_a, "base_y"_a, "water_y"_a, "surface_block"_a, "subsurface_block"_a, "deep_block"_a, "water_block"_a)
        .def("width", &nucleation::Grid2D::width);
}

}
