// The Android controller_kind rule (runtime/src/controller_kind.h), held to the list the launcher and the Rust
// runtime share (tests/data/pad_kinds.tsv): one pad, one set of prompts everywhere. "" when no pad is connected.
//   clang++ -std=c++20 -Iruntime/src tests/controller_kind_test.cpp && ./a.out tests/data/pad_kinds.tsv
//   (or through CMake -DNX_TESTS=ON, ctest)
#include <cstdio>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

#include "controller_kind.h"

using nx::plat::android_controller_kind;
using nx::plat::is_pad_source;
using nx::plat::is_physical_pad;
using nx::plat::is_touch_only_source;

namespace {

int g_failed = 0;

void expect(const std::string& got, const std::string& want, const std::string& what) {
    if (got != want) {
        std::printf("FAIL %s: got \"%s\", expected \"%s\"\n", what.c_str(), got.c_str(), want.c_str());
        g_failed++;
    }
}

std::vector<std::string> split_tabs(const std::string& line) {
    std::vector<std::string> out;
    std::stringstream ss(line);
    std::string f;
    while (std::getline(ss, f, '\t')) out.push_back(f);
    return out;
}

}  // namespace

int main(int argc, char** argv) {
    if (argc < 2) {
        std::printf("usage: controller_kind_test pad_kinds.tsv\n");
        return 2;
    }
    std::ifstream in(argv[1]);
    std::string line;
    int rows = 0;
    while (std::getline(in, line)) {
        if (line.empty() || line[0] == '#') continue;
        auto f = split_tabs(line);
        if (f.size() != 4) {
            std::printf("FAIL bad row: %s\n", line.c_str());
            g_failed++;
            continue;
        }
        const int vendor = int(std::stoul(f[0], nullptr, 16)), product = int(std::stoul(f[1], nullptr, 16));
        expect(android_controller_kind(true, vendor, product, f[2]), f[3] == "deck" ? "generic" : f[3], line);
        rows++;
    }
    if (rows < 20) {
        std::printf("FAIL only %d rows read\n", rows);
        g_failed++;
    }

    // No connected pad -> "".
    expect(android_controller_kind(false, 0x045E, 0), "", "none xbox");
    expect(android_controller_kind(false, 0x054C, 0), "", "none ps");
    expect(android_controller_kind(false, 0x057E, 0), "", "none switch");
    expect(android_controller_kind(false, 0, 0), "", "none");

    // InputDevice source bits (#740). The types overlap through the class bits, so only a whole-mask compare may class
    // a source as a pad: a touchscreen, alone or with keys (0x1103), is never one.
    auto flag = [](bool v) { return std::string(v ? "pad" : "not pad"); };
    struct Src {
        int bits;
        bool pad, touch_only;
        const char* what;
    };
    const Src srcs[] = {
        {0x00001002, false, true, "touchscreen"},
        {0x00001103, false, true, "touchscreen with keys"},
        {0x00001003, false, true, "touchscreen with the button class bit"},
        {0x00000101, false, false, "keyboard"},
        {0x00000201, false, false, "dpad"},
        {0x00002002, false, false, "mouse"},
        {0x00004002, false, false, "stylus"},
        {0x00000001, false, false, "class bit alone"},
        {0x00000400, false, false, "gamepad bit without the class bit"},
        {0x00000000, false, false, "no source"},
        {0x00000401, true, false, "gamepad"},
        {0x01000010, true, false, "joystick"},
        {0x01000511, true, false, "joystick, gamepad, dpad and keyboard"},
        {0x00001401, true, false, "gamepad that also reports touch"},
    };
    for (const Src& s : srcs) {
        expect(flag(is_pad_source(s.bits)), flag(s.pad), s.what);
        expect(flag(is_physical_pad(s.bits, false)), flag(s.pad), std::string("physical ") + s.what);
        expect(flag(is_physical_pad(s.bits, true)), flag(false), std::string("virtual ") + s.what);
        expect(flag(is_touch_only_source(s.bits)), flag(s.touch_only), std::string("touch only ") + s.what);
    }

    std::printf("controller_kind_test: %s\n", g_failed ? "FAILED" : "all passed");
    return g_failed ? 1 : 0;
}
