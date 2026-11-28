#ifndef GridColormap_D_H
#define GridColormap_D_H

#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include "diplomat_runtime.h"





typedef enum GridColormap {
  GridColormap_Grayscale = 0,
  GridColormap_Terrain = 1,
  GridColormap_Viridis = 2,
  GridColormap_Heatmap = 3,
} GridColormap;

typedef struct GridColormap_option {union { GridColormap ok; }; bool is_ok; } GridColormap_option;



#endif // GridColormap_D_H
