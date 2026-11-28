#ifndef NUCLEATION_SchematicBytes_HPP
#define NUCLEATION_SchematicBytes_HPP

#include "SchematicBytes.d.hpp"

#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <memory>
#include <functional>
#include <optional>
#include <cstdlib>
#include "diplomat_runtime.hpp"


namespace nucleation {
namespace capi {
    extern "C" {

    uint32_t SchematicBytes_len(const nucleation::capi::SchematicBytes* self);

    uint32_t SchematicBytes_copy_into(const nucleation::capi::SchematicBytes* self, uint32_t offset, nucleation::diplomat::capi::DiplomatU8ViewMut out);

    void SchematicBytes_clear(nucleation::capi::SchematicBytes* self);

    void SchematicBytes_destroy(SchematicBytes* self);

    } // extern "C"
} // namespace capi
} // namespace

inline uint32_t nucleation::SchematicBytes::len() const {
    auto result = nucleation::capi::SchematicBytes_len(this->AsFFI());
    return result;
}

inline uint32_t nucleation::SchematicBytes::copy_into(uint32_t offset, nucleation::diplomat::span<uint8_t> out) const {
    auto result = nucleation::capi::SchematicBytes_copy_into(this->AsFFI(),
        offset,
        {out.data(), out.size()});
    return result;
}

inline void nucleation::SchematicBytes::clear() {
    nucleation::capi::SchematicBytes_clear(this->AsFFI());
}

inline const nucleation::capi::SchematicBytes* nucleation::SchematicBytes::AsFFI() const {
    return reinterpret_cast<const nucleation::capi::SchematicBytes*>(this);
}

inline nucleation::capi::SchematicBytes* nucleation::SchematicBytes::AsFFI() {
    return reinterpret_cast<nucleation::capi::SchematicBytes*>(this);
}

inline const nucleation::SchematicBytes* nucleation::SchematicBytes::FromFFI(const nucleation::capi::SchematicBytes* ptr) {
    return reinterpret_cast<const nucleation::SchematicBytes*>(ptr);
}

inline nucleation::SchematicBytes* nucleation::SchematicBytes::FromFFI(nucleation::capi::SchematicBytes* ptr) {
    return reinterpret_cast<nucleation::SchematicBytes*>(ptr);
}

inline void nucleation::SchematicBytes::operator delete(void* ptr) {
    nucleation::capi::SchematicBytes_destroy(reinterpret_cast<nucleation::capi::SchematicBytes*>(ptr));
}


#endif // NUCLEATION_SchematicBytes_HPP
