#ifndef SchematicBytes_H
#define SchematicBytes_H

#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include "diplomat_runtime.h"


#include "SchematicBytes.d.h"






uint32_t SchematicBytes_len(const SchematicBytes* self);

uint32_t SchematicBytes_copy_into(const SchematicBytes* self, uint32_t offset, DiplomatU8ViewMut out);

void SchematicBytes_clear(SchematicBytes* self);

void SchematicBytes_destroy(SchematicBytes* self);





#endif // SchematicBytes_H
