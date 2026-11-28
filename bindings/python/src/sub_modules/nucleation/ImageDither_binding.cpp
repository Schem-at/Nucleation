#include "diplomat_nanobind_common.hpp"


#include "ImageDither.hpp"

namespace nucleation {
void add_ImageDither_binding(nb::module_ mod) {
    nb::class_<nucleation::ImageDither> e_class(mod, "ImageDither");

        nb::enum_<nucleation::ImageDither::Value> enumerator(e_class, "ImageDither");
        enumerator
            .value("None", nucleation::ImageDither::None)
            .value("Bayer4", nucleation::ImageDither::Bayer4)
            .value("FloydSteinberg", nucleation::ImageDither::FloydSteinberg)
            .export_values();

        e_class
            .def(nb::init_implicit<nucleation::ImageDither::Value>())
            .def(nb::self == nucleation::ImageDither::Value())
            .def("__repr__", [](const nucleation::ImageDither& self){
                return nb::str(nb::cast(nucleation::ImageDither::Value(self)));
            });
}

}
