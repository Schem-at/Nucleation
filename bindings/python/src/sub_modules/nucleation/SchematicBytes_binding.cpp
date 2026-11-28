#include "diplomat_nanobind_common.hpp"


#include "SchematicBytes.hpp"

namespace nucleation {
void add_SchematicBytes_binding(nb::module_ mod) {
    PyType_Slot nucleation_SchematicBytes_slots[] = {
        {Py_tp_free, (void *)nucleation::SchematicBytes::operator delete },
        {Py_tp_dealloc, (void *)diplomat_tp_dealloc},
        {0, nullptr}};

    nb::class_<nucleation::SchematicBytes> opaque(mod, "SchematicBytes", nb::type_slots(nucleation_SchematicBytes_slots));
    opaque
        .def("clear", &nucleation::SchematicBytes::clear)
        .def("copy_into", &nucleation::SchematicBytes::copy_into, "offset"_a, "out"_a)
        .def("len", &nucleation::SchematicBytes::len);
}

}
