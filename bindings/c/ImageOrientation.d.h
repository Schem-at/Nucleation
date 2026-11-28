#ifndef ImageOrientation_D_H
#define ImageOrientation_D_H

#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include "diplomat_runtime.h"





typedef enum ImageOrientation {
  ImageOrientation_WallXy = 0,
  ImageOrientation_WallZy = 1,
  ImageOrientation_FloorXz = 2,
} ImageOrientation;

typedef struct ImageOrientation_option {union { ImageOrientation ok; }; bool is_ok; } ImageOrientation_option;



#endif // ImageOrientation_D_H
