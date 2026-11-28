#ifndef SchematicBytes_HPP
#define SchematicBytes_HPP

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


namespace diplomat {
namespace capi {
    extern "C" {

    uint32_t SchematicBytes_len(const diplomat::capi::SchematicBytes* self);

    uint32_t SchematicBytes_copy_into(const diplomat::capi::SchematicBytes* self, uint32_t offset, diplomat::capi::DiplomatU8ViewMut out);

    void SchematicBytes_clear(diplomat::capi::SchematicBytes* self);

    void SchematicBytes_destroy(SchematicBytes* self);

    } // extern "C"
} // namespace capi
} // namespace

inline uint32_t SchematicBytes::len() const {
    auto result = diplomat::capi::SchematicBytes_len(this->AsFFI());
    return result;
}

inline uint32_t SchematicBytes::copy_into(uint32_t offset, diplomat::span<uint8_t> out) const {
    auto result = diplomat::capi::SchematicBytes_copy_into(this->AsFFI(),
        offset,
        {out.data(), out.size()});
    return result;
}

inline void SchematicBytes::clear() {
    diplomat::capi::SchematicBytes_clear(this->AsFFI());
}

inline const diplomat::capi::SchematicBytes* SchematicBytes::AsFFI() const {
    return reinterpret_cast<const diplomat::capi::SchematicBytes*>(this);
}

inline diplomat::capi::SchematicBytes* SchematicBytes::AsFFI() {
    return reinterpret_cast<diplomat::capi::SchematicBytes*>(this);
}

inline const SchematicBytes* SchematicBytes::FromFFI(const diplomat::capi::SchematicBytes* ptr) {
    return reinterpret_cast<const SchematicBytes*>(ptr);
}

inline SchematicBytes* SchematicBytes::FromFFI(diplomat::capi::SchematicBytes* ptr) {
    return reinterpret_cast<SchematicBytes*>(ptr);
}

inline void SchematicBytes::operator delete(void* ptr) {
    diplomat::capi::SchematicBytes_destroy(reinterpret_cast<diplomat::capi::SchematicBytes*>(ptr));
}


#endif // SchematicBytes_HPP
