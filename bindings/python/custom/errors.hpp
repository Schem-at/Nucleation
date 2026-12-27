#pragma once

#include "NucleationError.hpp"

#include <cstring>
#include <string>

// Result casters are noexcept: use the C API and propagate allocation errors.
// The enum's Python type owns the exception reference (no process-global PyObject
// pointers, which could outlive an interpreter).
namespace nucleation::python_compat {

// What a code means to someone who has never read the engine.
inline const char* error_meaning(const char* code) noexcept {
    static constexpr const char* meanings[][2] = {
        {"NullArgument", "a required argument was missing"},
        {"InvalidArgument", "an argument has a value this call cannot use"},
        {"Parse", "the input is malformed or not in the expected format"},
        {"Serialize", "could not be written in the requested format"},
        {"Io", "could not read or write the file; check the path and permissions"},
        {"Lock", "an internal lock is unusable after an earlier crash"},
        {"Store", "the storage backend refused the operation"},
        {"Mesh", "could not build the mesh"},
        {"Render", "could not render"},
        {"Simulation", "the simulation could not run"},
        {"AlreadyConsumed", "this object was already used up by an earlier call; create a new one"},
        {"NotFound", "nothing exists at that position or under that name"},
        {"Generation", "could not generate the world"},
    };
    for (const auto& meaning : meanings) {
        if (std::strcmp(meaning[0], code) == 0) return meaning[1];
    }
    return nullptr;
}

// The engine keeps the last failure's explanation per thread, and most calls
// neither set nor clear it, so it may belong to an earlier failure. Only report
// text not reported before: a missing explanation beats a wrong one.
inline std::string fresh_error_detail() {
    static thread_local std::string reported;
    std::string detail =
        nucleation::NucleationError(nucleation::NucleationError::InvalidArgument).detail();
    if (detail == reported) return {};
    reported = detail;
    return detail;
}

inline void set_result_error(PyObject* code) noexcept {
    PyObject* type = PyObject_GetAttrString((PyObject*) Py_TYPE(code), "__exception_type__");
    if (!type) {
        if (PyErr_ExceptionMatches(PyExc_AttributeError)) {
            PyErr_Clear();
            PyErr_SetObject(PyExc_Exception, code);
        }
        return;
    }
    PyObject* name = PyObject_Str(code);  // "NucleationErrorCode.NotFound"
    PyObject* detail = nullptr;
    PyObject* message = nullptr;
    PyObject* error = nullptr;
    if (name) {
        std::string text;
        try {
            text = fresh_error_detail();
        } catch (...) {
            text.clear();  // out of memory: the code alone will do
        }
        // The engine quotes user input, which need not be valid UTF-8.
        detail = PyUnicode_DecodeUTF8(text.data(), (Py_ssize_t) text.size(), "replace");
        PyObject* utf8 = PyUnicode_AsUTF8String(name);
        const char* spelled = utf8 ? PyBytes_AsString(utf8) : nullptr;
        const char* dot = spelled ? std::strrchr(spelled, '.') : nullptr;
        const char* meaning = spelled ? error_meaning(dot ? dot + 1 : spelled) : nullptr;
        if (detail && spelled) {
            if (!text.empty()) {
                message = PyUnicode_FromFormat("%U: %U", name, detail);
            } else if (meaning) {
                message = PyUnicode_FromFormat("%U: %s", name, meaning);
            } else {
                Py_INCREF(name);
                message = name;
            }
        }
        Py_XDECREF(utf8);
    }
    if (message) error = PyObject_CallFunctionObjArgs(type, message, nullptr);
    if (error && PyObject_SetAttrString(error, "code", code) == 0
              && PyObject_SetAttrString(error, "detail", detail) == 0) {
        PyErr_SetObject(type, error);
    }
    Py_XDECREF(error);
    Py_XDECREF(message);
    Py_XDECREF(detail);
    Py_XDECREF(name);
    Py_DECREF(type);
}

inline void register_error_type(nb::module_ mod, nb::handle code_type) {
    nb::object exception = nb::steal<nb::object>(
        PyErr_NewException("nucleation.NucleationError", PyExc_Exception, nullptr));
    if (!exception.is_valid()) throw nb::python_error();
    exception.attr("__doc__") =
        "The engine refused a call. `code` is a NucleationErrorCode to branch on; "
        "`detail` is the engine's own explanation, or \"\" when it gave none.";
    // For instances raised from Python.
    exception.attr("detail") = "";
    code_type.attr("__exception_type__") = exception;
    mod.attr("NucleationError") = exception;
    // Retain the old spelling of constants for existing callers.
    for (const char* name : {"NullArgument", "InvalidArgument", "Parse", "Serialize",
                            "Io", "Lock", "Store", "Mesh", "Render", "Simulation",
                            "AlreadyConsumed", "NotFound", "Generation"}) {
        exception.attr(name) = code_type.attr(name);
    }
}
} // namespace nucleation::python_compat
