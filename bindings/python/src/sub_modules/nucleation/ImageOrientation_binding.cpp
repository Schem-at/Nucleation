#include "diplomat_nanobind_common.hpp"


#include "ImageOrientation.hpp"

namespace nucleation {
void add_ImageOrientation_binding(nb::module_ mod) {
    nb::class_<nucleation::ImageOrientation> e_class(mod, "ImageOrientation");

        nb::enum_<nucleation::ImageOrientation::Value> enumerator(e_class, "ImageOrientation");
        enumerator
            .value("WallXy", nucleation::ImageOrientation::WallXy)
            .value("WallZy", nucleation::ImageOrientation::WallZy)
            .value("FloorXz", nucleation::ImageOrientation::FloorXz)
            .export_values();

        e_class
            .def(nb::init_implicit<nucleation::ImageOrientation::Value>())
            .def(nb::self == nucleation::ImageOrientation::Value())
            .def("__repr__", [](const nucleation::ImageOrientation& self){
                return nb::str(nb::cast(nucleation::ImageOrientation::Value(self)));
            });
}

}
