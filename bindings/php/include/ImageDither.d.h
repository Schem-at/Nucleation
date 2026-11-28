#ifndef ImageDither_D_H
#define ImageDither_D_H

#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include "diplomat_runtime.h"





typedef enum ImageDither {
  ImageDither_None = 0,
  ImageDither_Bayer4 = 1,
  ImageDither_FloydSteinberg = 2,
} ImageDither;

typedef struct ImageDither_option {union { ImageDither ok; }; bool is_ok; } ImageDither_option;



#endif // ImageDither_D_H
