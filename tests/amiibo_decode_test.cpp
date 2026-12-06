// The keyless Amiibo reader (runtime/src/amiibo_decode.cpp) on a synthetic dump: no real tag's bytes.
// NTAG215 stores UID0-2, BCC0 (a check byte), UID3-6, so the 7-byte tag id is dump bytes 0-2 and 4-7 (#749).
#include "amiibo_decode.h"

#include <cstdio>
#include <cstring>
#include <vector>

namespace {

int g_failed = 0;
#define CHECK(x) ((x) ? (void)0 : (void)(g_failed++, std::printf("line %d: failed: %s\n", __LINE__, #x)))

std::vector<uint8_t> synthetic_dump() {
    std::vector<uint8_t> b(nx::amiibo::kTagSize);
    const uint8_t head[8] = {0x04, 0x11, 0x22, 0xEE /* BCC0 */, 0x33, 0x44, 0x55, 0x66};
    std::memcpy(b.data(), head, sizeof head);
    b[0x08] = 0xBB;  // BCC1
    b[0x10] = 0xA5;  // magic
    b[0x54] = 0x01, b[0x55] = 0x02;  // character id 0x0102
    return b;
}

}  // namespace

int main() {
    const auto dump = synthetic_dump();
    nx::amiibo::DecodedTag tag{};
    std::string why;
    CHECK(nx::amiibo::decode_tag_dump(dump.data(), dump.size(), tag, &why));
    CHECK(why.empty());
    CHECK(tag.uid_length == 7);
    const uint8_t want[7] = {0x04, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66};
    CHECK(std::memcmp(tag.uid, want, sizeof want) == 0);
    for (int i = 7; i < 10; i++) CHECK(tag.uid[i] == 0);
    CHECK(tag.model.character_id == 0x0102);
    // The plain layout keeps the stored bytes, BCC0 included.
    CHECK(tag.plain.uid[3] == 0xEE);

    // Not an Amiibo: the UID's first byte is not NXP's 0x04.
    auto bad = dump;
    bad[0] = 0x05;
    CHECK(!nx::amiibo::decode_tag_dump(bad.data(), bad.size(), tag, &why));

    if (g_failed) return std::printf("%d check(s) failed\n", g_failed), 1;
    std::printf("amiibo_decode: ok\n");
    return 0;
}
