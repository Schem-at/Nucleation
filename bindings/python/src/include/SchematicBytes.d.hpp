#ifndef NUCLEATION_SchematicBytes_D_HPP
#define NUCLEATION_SchematicBytes_D_HPP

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
    struct SchematicBytes;
} // namespace capi
} // namespace

namespace nucleation {
/**
 * Owned binary byte buffer returned by zero-Base64 schematic export methods
 * (e.g. {@link Schematic::to_schematic_bytes}, {@link Schematic::to_litematic_bytes}).
 * Query {@link Self::len} and copy straight into a caller-allocated `Uint8Array`
 * via {@link Self::copy_into}, then release with {@link Self::clear} if desired.
 */
class SchematicBytes {
public:

  /**
   * Byte length of the encoded payload.
   */
  inline uint32_t len() const;

  /**
   * Copy up to `out.len()` bytes starting at `offset` into `out`.
   * Returns the number of bytes written.
   */
  inline uint32_t copy_into(uint32_t offset, nucleation::diplomat::span<uint8_t> out) const;

  /**
   * Release the backing byte buffer immediately instead of waiting for GC.
   */
  inline void clear();

    inline const nucleation::capi::SchematicBytes* AsFFI() const;
    inline nucleation::capi::SchematicBytes* AsFFI();
    inline static const nucleation::SchematicBytes* FromFFI(const nucleation::capi::SchematicBytes* ptr);
    inline static nucleation::SchematicBytes* FromFFI(nucleation::capi::SchematicBytes* ptr);
    inline static void operator delete(void* ptr);
private:
    SchematicBytes() = delete;
    SchematicBytes(const nucleation::SchematicBytes&) = delete;
    SchematicBytes(nucleation::SchematicBytes&&) noexcept = delete;
    SchematicBytes operator=(const nucleation::SchematicBytes&) = delete;
    SchematicBytes operator=(nucleation::SchematicBytes&&) noexcept = delete;
    static void operator delete[](void*, size_t) = delete;
};

} // namespace
#endif // NUCLEATION_SchematicBytes_D_HPP
