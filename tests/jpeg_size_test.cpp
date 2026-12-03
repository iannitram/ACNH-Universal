// jpeg_size.h: the bytes of a JPEG picture, and how many of them Decode writes into its buffer.
#include "jpeg_size.h"

#include <cstdio>

static int g_failed = 0;
#define CHECK(c) ((c) ? void() : void((std::printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #c), g_failed++)))

int main() {
    using nx::decoded_size;
    using nx::picture_bytes;

    // 100 x 50 with rows rounded up to 8 pixels: 104 pixels * 4 bytes * 50 rows.
    CHECK(picture_bytes(100, 50, 8) == 104u * 4u * 50u);
    CHECK(picture_bytes(100, 50, 8) == 20800u);
    // An alignment of 0 or 1 rounds to nothing.
    CHECK(picture_bytes(100, 50, 0) == 100u * 4u * 50u);
    CHECK(picture_bytes(100, 50, 1) == 100u * 4u * 50u);
    CHECK(picture_bytes(100, 50, 0) == 20000u);

    // A buffer smaller than the picture wins.
    CHECK(decoded_size(1000, 100, 50, 8) == 1000u);
    // The analysed size is smaller than the buffer: the picture wins.
    CHECK(decoded_size(100000, 100, 50, 8) == 20800u);
    // Equal: either.
    CHECK(decoded_size(20800, 100, 50, 8) == 20800u);

    std::printf(g_failed ? "%d checks failed\n" : "jpeg_size: ok\n", g_failed);
    return g_failed != 0;
}
