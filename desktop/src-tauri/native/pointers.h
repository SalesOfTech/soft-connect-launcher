#pragma once
#include <stdint.h>
#include <stddef.h>

#define SOFT_CONNECT_POINTER_LIMIT 24

typedef struct {
    double x;
    double y;
    uint32_t color;
    uint16_t label[129];
} SoftConnectPointer;

int32_t soft_connect_pointers_render(uint32_t width, uint32_t height,
                                    const SoftConnectPointer *points, size_t count);
void soft_connect_pointers_clear(void);

// The capture can be downscaled and rounded by WebRTC. Do not guess a
// display from its dimensions when more than one output exists.
static int soft_connect_same_aspect(uint32_t width, uint32_t height, double w, double h) {
    double first = width * h, second = height * w;
    return first > 0 && second > 0 && first / second >= 0.99 && first / second <= 1.01;
}
