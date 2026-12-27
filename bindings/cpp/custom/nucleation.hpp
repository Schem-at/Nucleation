// Hand-written helper for the generated C++ headers next door.
//
// Every fallible call returns `diplomat::result<T, NucleationError>`, and the
// error is a bare code. `nucleation::unwrap` gives you the value or throws a
// `nucleation::Error` that also carries the engine's own explanation:
//
//     auto build = nucleation::unwrap(Schematic::open("door.litematic"));
//
// Code that does not use exceptions can keep testing `result.is_ok()`.
#pragma once

#include <cstdint>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#include "../NucleationError.hpp"
#include "../SchematicBytes.hpp"

namespace nucleation {

/// The name of an error code, such as "NotFound".
inline const char* error_name(NucleationError code) {
    switch (static_cast<NucleationError::Value>(code)) {
        case NucleationError::NullArgument: return "NullArgument";
        case NucleationError::InvalidArgument: return "InvalidArgument";
        case NucleationError::Parse: return "Parse";
        case NucleationError::Serialize: return "Serialize";
        case NucleationError::Io: return "Io";
        case NucleationError::Lock: return "Lock";
        case NucleationError::Store: return "Store";
        case NucleationError::Mesh: return "Mesh";
        case NucleationError::Render: return "Render";
        case NucleationError::Simulation: return "Simulation";
        case NucleationError::AlreadyConsumed: return "AlreadyConsumed";
        case NucleationError::NotFound: return "NotFound";
        case NucleationError::Generation: return "Generation";
    }
    return "Unknown";
}

/// A failed call. `what()` is "Parse: <detail>", or just "Parse" when the
/// engine gave no explanation.
class Error : public std::runtime_error {
public:
    Error(NucleationError code, std::string detail)
        : std::runtime_error(detail.empty() ? std::string(error_name(code))
                                            : error_name(code) + (": " + detail)),
          code_(code),
          detail_(std::move(detail)) {}

    NucleationError code() const noexcept { return code_; }
    const std::string& detail() const noexcept { return detail_; }

private:
    NucleationError code_;
    std::string detail_;
};

/// The explanation of the failure that just happened on this thread. Most
/// calls neither set nor clear it, so text already reported once belongs to an
/// earlier failure: no explanation beats a wrong one.
inline std::string fresh_detail(NucleationError code) {
    static thread_local std::string reported;
    std::string detail = code.detail();
    if (detail == reported) return {};
    reported = detail;
    return detail;
}

/// The value of a successful result; throws `Error` for a failed one.
template <typename T>
T unwrap(diplomat::result<T, NucleationError>&& result) {
    if (result.is_ok()) return std::move(result).ok().value();
    const NucleationError code = std::move(result).err().value();
    throw Error(code, fresh_detail(code));
}

/// The encoded file, ready to write or send. To pass a buffer the other way,
/// `Schematic::from_data({data, size})` works in C++17 and later.
inline std::vector<uint8_t> bytes(const SchematicBytes& encoded) {
    std::vector<uint8_t> out(encoded.len());
    encoded.copy_into(0, {out.data(), out.size()});
    return out;
}

}  // namespace nucleation
