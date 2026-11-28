#include "diplomat_nanobind_common.hpp"


#include "GridColormap.hpp"

namespace nucleation {
void add_GridColormap_binding(nb::module_ mod) {
    nb::class_<nucleation::GridColormap> e_class(mod, "GridColormap");

        nb::enum_<nucleation::GridColormap::Value> enumerator(e_class, "GridColormap");
        enumerator
            .value("Grayscale", nucleation::GridColormap::Grayscale)
            .value("Terrain", nucleation::GridColormap::Terrain)
            .value("Viridis", nucleation::GridColormap::Viridis)
            .value("Heatmap", nucleation::GridColormap::Heatmap)
            .export_values();

        e_class
            .def(nb::init_implicit<nucleation::GridColormap::Value>())
            .def(nb::self == nucleation::GridColormap::Value())
            .def("__repr__", [](const nucleation::GridColormap& self){
                return nb::str(nb::cast(nucleation::GridColormap::Value(self)));
            });
}

}
