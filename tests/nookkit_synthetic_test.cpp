// NookKit JSON patches (runtime/src/nookkit.cpp) on synthetic files: a tiny MSBT, BCSV, BYML, SARC and
// ResourceSizeTable made here, byte by byte, with no game bytes (SPEC.md M14). Run by ctest (NX_TESTS), unlike
// tests/nookkit_test.cpp, which needs the game's RomFS. Checks:
//   - an MSBT (in a zstd SARC) rebuilds to its own bytes;
//   - a message patch replaces one message and adds one (the archive equal byte for byte to one built here);
//   - a BCSV patch replaces and adds rows; a pack patch replaces a BYML; the ResourceSizeTable is raised;
//   - malformed JSON, unknown fields and bad values are refused with an error, and add nothing;
//   - nookkit_install() end to end: two mods' NookKit folders, the first listed winning, served as virtual files.
#include <zstd.h>

#include <algorithm>
#include <cstdarg>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <map>
#include <string>
#include <utility>
#include <vector>

#include "nookkit.h"

// ---- the glue nookkit.cpp calls (the player's files/mod.rs and log), here on maps -------------------------------

static std::map<std::string, std::string> g_game;     // the "RomFS": path -> bytes
static std::map<std::string, std::string> g_virtual;  // what nookkit_install serves
static std::vector<std::string> g_mod_roots;

namespace nx {
void log(const char* fmt, ...) {
    va_list a;
    va_start(a, fmt);
    std::vprintf(fmt, a);
    va_end(a);
    std::printf("\n");
}
std::string read_game_file(const std::string& rel) {
    auto it = g_game.find(rel);
    return it == g_game.end() ? std::string() : it->second;
}
void add_virtual_file(const std::string& path, std::string data) { g_virtual[path] = std::move(data); }
std::vector<std::string> romfs_mod_roots() { return g_mod_roots; }
}  // namespace nx

using namespace nx;

static int failures = 0;
#define CHECK(c)                                                                         \
    do {                                                                                 \
        if (!(c)) std::printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #c), failures++; \
    } while (0)

// ---- bytes -------------------------------------------------------------------------------------------------------

static void p16(std::string& b, uint16_t v) { b += char(v & 0xFF), b += char(v >> 8); }
static void p32(std::string& b, uint32_t v) {
    for (int k = 0; k < 4; k++) b += char(v >> (8 * k));
}
static std::string bytes(std::initializer_list<int> v) {
    std::string s;
    for (int c : v) s += char(c);
    return s;
}
static uint32_t crc32(const std::string& s) {
    uint32_t c = 0xFFFFFFFF;
    for (char ch : s) {
        c ^= uint8_t(ch);
        for (int k = 0; k < 8; k++) c = c >> 1 ^ (0xEDB88320 & (0 - (c & 1)));
    }
    return ~c;
}
static std::string zs(const std::string& in) {
    std::string out(ZSTD_compressBound(in.size()), '\0');
    size_t n = ZSTD_compress(out.data(), out.size(), in.data(), in.size(), 3);
    out.resize(ZSTD_isError(n) ? 0 : n);
    return out;
}
static std::string unzs(const std::string& in) {
    unsigned long long size = ZSTD_getFrameContentSize(in.data(), in.size());
    if (size == ZSTD_CONTENTSIZE_ERROR || size == ZSTD_CONTENTSIZE_UNKNOWN) return {};
    std::string out(size_t(size), '\0');
    size_t n = ZSTD_decompress(out.data(), out.size(), in.data(), in.size());
    return ZSTD_isError(n) || n != out.size() ? std::string() : out;
}

// ---- MSBT: LBL1, ATR1, TSY1 (kept as it is), TXT2; UTF-16 little endian ------------------------------------------

struct Msg {
    std::string label;
    std::u16string text;  // without its NUL
    std::string atr;      // 4 bytes
};

static uint32_t label_hash(const std::string& label, size_t buckets) {
    uint32_t h = 0;
    for (char c : label) h = h * 0x492 + uint8_t(c);
    return uint32_t(h % buckets);
}

static std::string section(const char* magic, const std::string& data) {
    std::string s(magic, 4);
    p32(s, uint32_t(data.size()));
    s.append(8, '\0');
    s += data;
    while (s.size() % 16) s += char(0xAB);
    return s;
}

static std::string msbt(const std::vector<Msg>& msgs, size_t nbuckets, const std::string& tsy) {
    std::vector<std::vector<std::pair<std::string, uint32_t>>> buckets(nbuckets);
    for (size_t i = 0; i < msgs.size(); i++) buckets[label_hash(msgs[i].label, nbuckets)].emplace_back(msgs[i].label, uint32_t(i));
    std::string lbl;
    p32(lbl, uint32_t(nbuckets));
    size_t at = 4 + nbuckets * 8;
    for (auto& b : buckets) {
        p32(lbl, uint32_t(b.size()));
        p32(lbl, uint32_t(at));
        for (auto& l : b) at += 1 + l.first.size() + 4;
    }
    for (auto& b : buckets)
        for (auto& [label, idx] : b) lbl += char(label.size()), lbl += label, p32(lbl, idx);
    std::string atr;
    p32(atr, uint32_t(msgs.size()));
    p32(atr, 4);
    for (auto& m : msgs) atr += m.atr;
    std::string txt;
    p32(txt, uint32_t(msgs.size()));
    at = 4 + msgs.size() * 4;
    for (auto& m : msgs) p32(txt, uint32_t(at)), at += (m.text.size() + 1) * 2;
    for (auto& m : msgs) {
        for (char16_t c : m.text) p16(txt, uint16_t(c));
        p16(txt, 0);
    }
    std::string body = section("LBL1", lbl) + section("ATR1", atr) + section("TSY1", tsy) + section("TXT2", txt);
    std::string out = "MsgStdBn" + bytes({0xFF, 0xFE, 0, 0, 1, 3});
    p16(out, 4);  // sections
    p16(out, 0);
    p32(out, uint32_t(0x20 + body.size()));
    out.append(0x20 - out.size(), '\0');
    return out + body;
}

// ---- SARC (little endian): every file's data aligned to `align`, and the data too ----------------------------------

static std::string sarc(const std::vector<std::pair<std::string, std::string>>& files, size_t align) {
    std::string names;
    std::vector<uint32_t> name_at;
    for (auto& [name, data] : files) {
        name_at.push_back(uint32_t(names.size() / 4));
        names += name;
        names += '\0';
        while (names.size() % 4) names += '\0';
    }
    size_t data_off = 0x14 + 0xC + 16 * files.size() + 8 + names.size();
    data_off = (data_off + align - 1) / align * align;
    std::string data;
    std::vector<std::pair<uint32_t, uint32_t>> spans;
    for (auto& [name, d] : files) {
        while (data.size() % align) data += '\0';
        spans.emplace_back(uint32_t(data.size()), uint32_t(data.size() + d.size()));
        data += d;
    }
    std::string out = "SARC";
    p16(out, 0x14);
    out += bytes({0xFF, 0xFE});
    p32(out, uint32_t(data_off + data.size()));
    p32(out, uint32_t(data_off));
    p16(out, 0x0100);
    p16(out, 0);
    out += "SFAT";
    p16(out, 0xC);
    p16(out, uint16_t(files.size()));
    p32(out, 0x65);
    for (size_t i = 0; i < files.size(); i++) {
        uint32_t h = 0;
        for (char c : files[i].first) h = h * 0x65 + uint8_t(c);
        p32(out, h);
        p32(out, 0x01000000 | name_at[i]);
        p32(out, spans[i].first);
        p32(out, spans[i].second);
    }
    out += "SFNT";
    p16(out, 8);
    p16(out, 0);
    out += names;
    out.append(data_off - out.size(), '\0');
    return out + data;
}

// ---- BCSV: rows of UniqueID u16 (4 bytes), Label string8 (8), a hash (4), a float (4), a signed number (4) ----------

constexpr uint32_t kHashCol = 0xA54F92FD, kFloatCol = 0x5EF86F1F, kSignedCol = 0xE2EFE82D;

struct Row {
    uint32_t id;
    std::string label;
    uint32_t hash, fbits, sval;
};

static std::string bcsv(const std::vector<Row>& rows) {
    std::string out;
    p32(out, uint32_t(rows.size()));
    p32(out, 24);  // row size
    p16(out, 5);   // fields
    out += bytes({0, 0});  // no ExtHeader
    const std::pair<uint32_t, uint32_t> fields[] = {
        {crc32("UniqueID u16"), 0}, {crc32("Label string8"), 4}, {kHashCol, 12}, {kFloatCol, 16}, {kSignedCol, 20}};
    for (auto& [hash, off] : fields) p32(out, hash), p32(out, off);
    for (auto& r : rows) {
        p32(out, r.id);
        std::string l = r.label;
        l.resize(8, '\0');
        out += l;
        p32(out, r.hash), p32(out, r.fbits), p32(out, r.sval);
    }
    while (out.size() % 4) out += '\0';
    return out;
}

static uint32_t float_bits(float f) {
    uint32_t v;
    std::memcpy(&v, &f, 4);
    return v;
}

// ---- ResourceSizeTable: RSTC, unique entries (CRC32, size, 0), collided ones (128-byte name, size, 0) --------------

static std::string rstb(const std::vector<std::pair<std::string, uint32_t>>& unique,
                        const std::vector<std::pair<std::string, uint32_t>>& collided) {
    std::string out = "RSTC";
    p32(out, uint32_t(unique.size()));
    p32(out, uint32_t(collided.size()));
    for (auto& [name, size] : unique) p32(out, crc32(name)), p32(out, size), p32(out, 0);
    for (auto& [name, size] : collided) {
        std::string n = name;
        n.resize(128, '\0');
        out += n;
        p32(out, size), p32(out, 0);
    }
    return out;
}

// Yaz0 with literals only (the form nookkit.cpp writes): a header, then 0xFF and up to 8 bytes, repeated.
static std::string yaz0(const std::string& in) {
    std::string out = "Yaz0";
    for (int k = 0; k < 4; k++) out += char(in.size() >> (24 - 8 * k));
    out.append(8, '\0');
    for (size_t p = 0; p < in.size(); p += 8) out += char(0xFF), out.append(in, p, std::min<size_t>(8, in.size() - p));
    return out;
}

// ---- the synthetic game files ------------------------------------------------------------------------------------

static const std::string kTsy = bytes({1, 0, 0, 0, 2, 0, 0, 0});

static std::vector<Msg> version_msgs() {
    return {{"0001", u"Ver. 1.0", bytes({1, 2, 3, 4})}, {"0002", u"Island", bytes({5, 6, 7, 8})},
            {"Title", u"Welcome", bytes({9, 9, 9, 9})}};
}
static std::vector<Msg> other_msgs() { return {{"Hello", u"Hi there", bytes({0, 0, 0, 1})}}; }

static std::string layout_msg(const std::vector<Msg>& version, const std::vector<Msg>& other) {
    return sarc({{"Other.msbt", msbt(other, 3, kTsy)}, {"Version.msbt", msbt(version, 7, kTsy)}}, 16);
}

static const std::vector<Row> kRows = {{1, "one", crc32("Normal"), float_bits(2.0f), 7},
                                       {2, "two", crc32("Normal"), float_bits(0.5f), uint32_t(-1)}};

// A BYML with a null root (16 bytes) and the same in big endian, version 3.
static const std::string kNullBymlLE = bytes({'Y', 'B', 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0});
static const std::string kNullBymlBE = bytes({'B', 'Y', 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0});

static std::string static_param(const std::string& a_byml, const std::string& b_byml) {
    return sarc({{"Data/Keep.bin", "KEEPKEEP"}, {"Param/A.byml", a_byml}, {"Param/B.byml", b_byml}, {"Z.bin", "zz"}}, 8);
}

// {"a": "hi", "b": [1, true]}, little endian, version 4: written out by hand.
static std::string expected_byml_le() {
    std::string b = "YB" + bytes({4, 0});
    p32(b, 16), p32(b, 36), p32(b, 52);  // key table, string table, root
    b += bytes({0xC2, 2, 0, 0});         // keys: "a", "b"
    p32(b, 16), p32(b, 18), p32(b, 20);
    b += std::string("a\0b\0", 4);
    b += bytes({0xC2, 1, 0, 0});  // strings: "hi"
    p32(b, 12), p32(b, 15);
    b += std::string("hi\0\0", 4);
    b += bytes({0xC1, 2, 0, 0});  // root: a dict of 2
    b += bytes({0, 0, 0, 0xA0}), p32(b, 0);   // "a": string 0
    b += bytes({1, 0, 0, 0xC0}), p32(b, 72);  // "b": the array at 72
    b += bytes({0xC0, 2, 0, 0, 0xD1, 0xD0, 0, 0});
    p32(b, 1), p32(b, 1);
    return b;
}

// [2.5, null, 5000000000, -3, "s"], big endian, version 3: written out by hand (an Int64 past 32 bits).
static std::string expected_byml_be() {
    return bytes({'B', 'Y', 0, 3, 0, 0, 0, 0, 0, 0, 0, 16, 0, 0, 0, 32,  // no keys, strings at 16, root at 32
                  0xC2, 0, 0, 1, 0, 0, 0, 12, 0, 0, 0, 14, 's', 0, 0, 0,  // strings: "s"
                  0xC0, 0, 0, 5, 0xD2, 0xFF, 0xD4, 0xD1, 0xA0, 0, 0, 0,   // root: an array of 5, its types
                  0x40, 0x20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 64, 0xFF, 0xFF, 0xFF, 0xFD, 0, 0, 0, 0,
                  0, 0, 0, 1, 0x2A, 0x05, 0xF2, 0});  // the Int64 at 64
}

// ---- the checks --------------------------------------------------------------------------------------------------

static void test_msbt_roundtrip() {
    std::string raw = layout_msg(version_msgs(), other_msgs());
    CHECK(nookkit::roundtrip_failures(zs(raw)) == 0);
    auto names = nookkit::archive_files(zs(raw));
    CHECK((names == std::vector<std::string>{"Other.msbt", "Version.msbt"}));
    CHECK(nookkit::message_text(zs(raw), "Version", "0002") == std::u16string(u"Island") + char16_t(0));
    CHECK(nookkit::message_text(zs(raw), "Version", "Nope").empty());
    // A changed byte in TXT2's table makes it fail; not zstd is unreadable.
    std::string broken = raw;
    std::string ver = msbt(version_msgs(), 7, kTsy);
    size_t at = broken.find(ver);
    CHECK(at != std::string::npos);
    broken[at + 0xE] = char(9);  // 9 sections in a file with 4
    CHECK(nookkit::roundtrip_failures(zs(broken)) == 1);
    CHECK(nookkit::roundtrip_failures(raw) == -1);
}

static void test_message_patch() {
    nookkit::Patches p;
    std::string err;
    CHECK(p.add("version.json", R"([{ "file": "Version", "archive": "LayoutMsg", "messages": [
        { "label": "0001", "text": { "default": "Ver. 2.0", "EUde": "Vers. 2.0" } },
        { "label": "Brand_New", "text": { "default": "{{Color index=3}}Hi{{{{" }, "attributes": { "like": "Title" } } ] }])",
                &err));
    CHECK(err.empty());
    CHECK(p.count() == 2);
    CHECK(p.files["Version"].archive == "LayoutMsg");

    // Refused, with an error, and nothing added.
    const char* bad[] = {
        R"({"file": "Version", "messages": [)",                                          // malformed JSON
        R"({"file": "Version", "messages": []} x)",                                      // trailing characters
        R"({"file": "Version", "extra": 1, "messages": []})",                            // unknown field
        R"({"file": "Version", "messages": [{"label": "L", "text": {}, "colour": 1}]})",  // unknown message field
        R"({"file": "Version", "messages": [{"label": "L", "text": {"USen": "{{Nope}}"}}]})",  // unknown tag
        R"({"file": "Version", "messages": [{"label": "L", "text": {}, "attributes": {"hex": "zz"}}]})",
        R"({"messages": []})",                                                           // no file
        R"([{"file": "Version", "messages": [{"label": "Ok", "text": {"USen": "a"}}]}, {"file": 3, "messages": []}])",
    };
    for (const char* json : bad) {
        err.clear();
        bool ok = p.add("bad.json", json, &err);
        if (ok || err.empty()) std::printf("accepted: %s\n", json);
        CHECK(!ok && !err.empty());
    }
    err.clear();
    CHECK(!p.add("bad.json", R"({"file": "F", "extra": 1, "messages": []})", &err) && err.find("unknown field") != std::string::npos);
    CHECK(p.count() == 2);

    std::string raw = layout_msg(version_msgs(), other_msgs());
    std::map<std::string, const nookkit::FilePatch*> files{{"Version", &p.files["Version"]}};
    int n = 0;
    size_t before = 0, after = 0;
    std::string out = nookkit::patch_archive(zs(raw), "USen", files, &n, &before, &after);
    CHECK(!out.empty() && n == 2);
    CHECK(before == raw.size() && after > before);

    // Byte for byte: 0001 replaced, Brand_New added last with Title's attributes, Other.msbt untouched.
    std::vector<Msg> want = version_msgs();
    want[0].text = u"Ver. 2.0";
    want.push_back({"Brand_New", std::u16string{0x0E, 0, 3, 2, 3, u'H', u'i', u'{', u'{'}, bytes({9, 9, 9, 9})});
    std::string expect = layout_msg(want, other_msgs());
    std::string got = unzs(out);
    if (got != expect) std::printf("patched archive: %zu bytes, expected %zu\n", got.size(), expect.size());
    CHECK(got == expect);
    CHECK(after == expect.size());
    CHECK(nookkit::roundtrip_failures(out) == 0);

    // Another locale takes its own text; a file no patch names gives nothing.
    out = nookkit::patch_archive(zs(raw), "EUde", files, &n, &before, &after);
    CHECK(nookkit::message_text(out, "Version", "0001") == std::u16string(u"Vers. 2.0") + char16_t(0));
    std::map<std::string, const nookkit::FilePatch*> none{{"Missing", &p.files["Version"]}};
    CHECK(nookkit::patch_archive(zs(raw), "USen", none, &n, &before, &after).empty() && n == 0);
    CHECK(nookkit::patch_archive("not zstd", "USen", files, &n, &before, &after).empty());

    // A later patch of the same label wins.
    CHECK(p.add("later.json", R"({"file": "Version", "messages": [{"label": "0001", "text": {"default": "Ver. 3"}}]})", &err));
    out = nookkit::patch_archive(zs(raw), "USen", files, &n, &before, &after);
    CHECK(nookkit::message_text(out, "Version", "0001") == std::u16string(u"Ver. 3") + char16_t(0));
}

static void test_bcsv_patch() {
    nookkit::BcsvPatches b;
    std::string err;
    CHECK(b.add("rows.json", R"([{ "file": "T", "rows": [
  { "UniqueID u16": 1, "Label string8": "uno", "0xA54F92FD": { "mmh3": "WS" } },
  { "UniqueID u16": 60000, "Label string8": "new01", "0xA54F92FD": { "crc32": "Odd" }, "0xE2EFE82D": -5 },
  { "UniqueID u16": 60000, "Label string8": "new02", "0x5EF86F1F": 1.5 }
] }])",
                &err));
    CHECK(err.empty());
    const char* bad[] = {
        R"({"file": "T", "rows": [{"UniqueID u16": 1}])",           // malformed JSON
        R"({"file": "T", "rows": [], "extra": true})",              // unknown field
        R"({"file": "T", "rows": [{"0xA54F92FD": "q"}]})",          // not hex
        R"({"file": "T", "rows": [{"0xA54F92FD": 5000000000}]})",   // past 32 bits
        R"({"file": "T", "rows": [{"0xZZ4F92FD": 1}]})",            // not a column hash
        R"({"file": "T", "rows": [{"0xA54F92FD": {"md5": "x"}}]})",  // unknown hash
    };
    for (const char* json : bad) {
        err.clear();
        bool ok = b.add("bad.json", json, &err);
        if (ok || err.empty()) std::printf("accepted: %s\n", json);
        CHECK(!ok && !err.empty());
    }
    CHECK(b.files.size() == 1 && b.files["T"].size() == 1);

    int replaced = 0, added = 0;
    std::string table = b.apply("T", bcsv(kRows), &replaced, &added);
    CHECK(replaced == 2 && added == 1);
    // mmh3("WS"): MurmurHash3 x86_32, seed 0, computed outside nookkit.cpp.
    std::vector<Row> want = kRows;
    want[0].label = "uno";
    want[0].hash = 0x5D785775;
    want.push_back({60000, "new02", crc32("Odd"), float_bits(1.5f), uint32_t(-5)});
    std::string expect = bcsv(want);
    if (table != expect) std::printf("bcsv: %zu bytes, expected %zu\n", table.size(), expect.size());
    CHECK(table == expect);

    // A patch with a cell that does not fit the table is skipped whole; a table nobody patches gives nothing.
    nookkit::BcsvPatches skip;
    CHECK(skip.add("long.json", R"({"file": "T", "rows": [{"UniqueID u16": 2, "Label string8": "eightchr"}]})", &err));
    CHECK(skip.add("nocol.json", R"({"file": "T", "rows": [{"UniqueID u16": 2, "0x12345678": 1}]})", &err));
    CHECK(skip.apply("T", bcsv(kRows), &replaced, &added).empty() && replaced == 0 && added == 0);
    CHECK(b.apply("Other", bcsv(kRows), &replaced, &added).empty());
}

static void test_pack_patch() {
    nookkit::PackPatches pk;
    std::string err;
    CHECK(pk.add("a.json", R"({ "file": "Param/A.byml", "archive": "StaticParam", "data": { "b": [1, true], "a": "hi" } })", &err));
    CHECK(pk.add("b.json", R"({ "file": "Param/B.byml", "archive": "StaticParam", "data": [ 2.5, null, 5000000000, -3, "s" ] })", &err));
    CHECK(pk.add("gone.json", R"({ "file": "Param/Gone.byml", "archive": "StaticParam", "data": {} })", &err));
    const char* bad[] = {
        R"({ "file": "a", "archive": "b", "data": {"k": 1, "k": 2} })",  // a key twice
        R"({ "file": "a", "archive": "b", "data": {}, "extra": 1 })",   // unknown field
        R"({ "file": "a", "data": {} })",                               // no archive
        R"({ "file": "a", "archive": "b", "data": [1, )",               // malformed JSON
        R"({ "file": "a", "archive": "b", "data": [99999999999999999999] })",  // past 64 bits
    };
    for (const char* json : bad) {
        err.clear();
        bool ok = pk.add("bad.json", json, &err);
        if (ok || err.empty()) std::printf("accepted: %s\n", json);
        CHECK(!ok && !err.empty());
    }
    CHECK(pk.archives.size() == 1 && pk.archives["StaticParam"].size() == 3);

    int count = 0;
    std::string pack = pk.apply("StaticParam", static_param(kNullBymlLE, kNullBymlBE), &count);
    CHECK(count == 2);  // Param/Gone.byml is not in the archive: logged, not added
    std::string a = nookkit::sarc_file(pack, "Param/A.byml");
    CHECK(a == expected_byml_le());
    std::string bb = nookkit::sarc_file(pack, "Param/B.byml");
    CHECK(bb == expected_byml_be());  // the original's byte order and version
    CHECK(nookkit::sarc_file(pack, "Data/Keep.bin") == "KEEPKEEP");
    CHECK(nookkit::sarc_file(pack, "Z.bin") == "zz");
    // The whole archive: as one built here with the new files.
    CHECK(pack == static_param(expected_byml_le(), expected_byml_be()));

    // write_byml: a scalar root is refused; the big-endian header.
    nookkit::BymlNode scalar;
    scalar.kind = nookkit::BymlNode::Int;
    CHECK(nookkit::write_byml(scalar, false, 4).empty());
    nookkit::BymlNode empty;
    empty.kind = nookkit::BymlNode::Dict;
    std::string be = nookkit::write_byml(empty, true, 2);
    CHECK(be == bytes({'B', 'Y', 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 16, 0xC1, 0, 0, 0}));
    // Not a SARC, or a file that is not BYML: nothing.
    CHECK(pk.apply("StaticParam", "junk", &count).empty() && count == 0);
    CHECK(pk.apply("StaticParam", static_param("notbyml!", "notbyml!"), &count).empty() && count == 0);
}

static void test_rstb() {
    std::string plain = rstb({{"Bcsv/T.bcsv", 1000}, {"Other", 50}}, {{"Pack/StaticParam.pack", 3000}});
    std::string raised = nookkit::raise_rstb(plain, {{"Bcsv/T.bcsv", 0x2000}, {"Pack/StaticParam.pack", 0x4000}, {"Absent", 1}});
    CHECK(raised == rstb({{"Bcsv/T.bcsv", 1000 + 0x2000}, {"Other", 50}}, {{"Pack/StaticParam.pack", 3000 + 0x4000}}));
    // Yaz0 in, Yaz0 out.
    std::string packed = nookkit::raise_rstb(yaz0(plain), {{"Other", 10}});
    CHECK(packed == yaz0(rstb({{"Bcsv/T.bcsv", 1000}, {"Other", 60}}, {{"Pack/StaticParam.pack", 3000}})));
    CHECK(nookkit::raise_rstb("RSTX", {{"Other", 1}}).empty());
    CHECK(nookkit::raise_rstb(yaz0("RSTC"), {{"Other", 1}}).empty());
}

// nookkit_install: two mods, the first listed winning; a file name the higher mod also has is hidden in the lower.
static void write(const std::filesystem::path& p, const std::string& s) {
    std::filesystem::create_directories(p.parent_path());
    std::ofstream(p, std::ios::binary) << s;
}

static void test_install() {
    namespace fs = std::filesystem;
    fs::path root = fs::current_path() / "nookkit_synthetic_mods";
    std::error_code ec;
    fs::remove_all(root, ec);
    fs::path high = root / "high", low = root / "low";
    write(high / "NookKit/Bcsv/a.json", R"({"file": "T", "rows": [{"UniqueID u16": 1, "Label string8": "high"},
                                                                  {"UniqueID u16": 3, "Label string8": "three"}]})");
    write(low / "NookKit/Bcsv/a.json", R"({"file": "T", "rows": [{"UniqueID u16": 77, "Label string8": "hidden"}]})");
    write(low / "NookKit/Bcsv/b.json", R"({"file": "T", "rows": [{"UniqueID u16": 1, "Label string8": "low"},
                                                                 {"UniqueID u16": 2, "Label string8": "low2"}]})");
    write(high / "NookKit/Message/m.json", R"({"file": "Version", "archive": "LayoutMsg", "messages": [
                                                {"label": "Added", "text": {"default": "New"}}]})");
    write(high / "NookKit/Message/n.json", R"({"file": "Other", "messages": [{"label": "Hello", "text": {"USen": "Hey"}}]})");
    write(low / "NookKit/Pack/p.json", R"({"file": "Param/A.byml", "archive": "StaticParam", "data": {"b": [1, true], "a": "hi"}})");
    write(low / "NookKit/Pack/readme.txt", "not a patch");
    write(high / "NookKit/Pack/bad.json", "{ not json");

    const char* kRstb = "System/Resource/ResourceSizeTable.srsizetable";
    g_game = {{"Bcsv/T.bcsv", bcsv(kRows)},
              {"Message/LayoutMsg_USen.sarc.zs", zs(layout_msg(version_msgs(), other_msgs()))},
              {"Pack/StaticParam.pack", static_param(kNullBymlLE, kNullBymlBE)},
              {kRstb, rstb({{"Bcsv/T.bcsv", 100}, {"Message/LayoutMsg_USen.sarc", 200}}, {{"Pack/StaticParam.pack", 300}})}};
    g_mod_roots = {high.string(), low.string()};
    nookkit_install();

    CHECK(g_virtual.size() == 4);
    std::vector<Row> rows = kRows;
    rows[0].label = "high";
    rows[1].label = "low2";
    rows.push_back({3, "three", 0, 0, 0});
    // An added row's first four bytes are its own; UniqueID starts there, so they hold the id.
    CHECK(g_virtual["Bcsv/T.bcsv"] == bcsv(rows));

    std::vector<Msg> version = version_msgs(), other = other_msgs();
    version.push_back({"Added", u"New", bytes({0, 0, 0, 0})});
    other[0].text = u"Hey";
    CHECK(unzs(g_virtual["Message/LayoutMsg_USen.sarc.zs"]) == layout_msg(version, other));

    CHECK(g_virtual["Pack/StaticParam.pack"] == static_param(expected_byml_le(), kNullBymlBE));
    // Each file that grew: its entry raised by a whole 0x2000 block.
    CHECK(g_virtual[kRstb] == rstb({{"Bcsv/T.bcsv", 100 + 0x2000}, {"Message/LayoutMsg_USen.sarc", 200 + 0x2000}},
                                   {{"Pack/StaticParam.pack", 300 + 0x2000}}));
    fs::remove_all(root, ec);
}

int main() {
    test_msbt_roundtrip();
    test_message_patch();
    test_bcsv_patch();
    test_pack_patch();
    test_rstb();
    test_install();
    std::printf(failures ? "%d failures\n" : "ok\n", failures);
    return failures != 0;
}
