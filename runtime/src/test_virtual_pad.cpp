/**
 * @file test_virtual_pad.cpp
 * @brief Implementation of the scripted virtual SDL3 gamepad timeline parser and driver (`test_virtual_pad.h`).
 *
 * Supports standalone parser testing under `NX_TEST_VIRTUAL_PAD_STANDALONE` (`tests/test_virtual_pad_test.cpp`).
 */
#include "test_virtual_pad.h"

#include <iterator>

namespace {

// The SDL3 gamepad button values, written as numbers so the parser needs no SDL (SDL_GAMEPAD_BUTTON_* is 0..14).
constexpr int kButtonSouth = 0;         // SDL_GAMEPAD_BUTTON_SOUTH
constexpr int kButtonEast = 1;          // SDL_GAMEPAD_BUTTON_EAST
constexpr int kButtonWest = 2;          // SDL_GAMEPAD_BUTTON_WEST
constexpr int kButtonNorth = 3;         // SDL_GAMEPAD_BUTTON_NORTH
constexpr int kButtonBack = 4;          // SDL_GAMEPAD_BUTTON_BACK
constexpr int kButtonGuide = 5;         // SDL_GAMEPAD_BUTTON_GUIDE
constexpr int kButtonStart = 6;         // SDL_GAMEPAD_BUTTON_START
constexpr int kButtonLeftStick = 7;     // SDL_GAMEPAD_BUTTON_LEFT_STICK
constexpr int kButtonRightStick = 8;    // SDL_GAMEPAD_BUTTON_RIGHT_STICK
constexpr int kButtonLeftShoulder = 9;  // SDL_GAMEPAD_BUTTON_LEFT_SHOULDER
constexpr int kButtonRightShoulder = 10;  // SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER
constexpr int kButtonDpadUp = 11;         // SDL_GAMEPAD_BUTTON_DPAD_UP
constexpr int kButtonDpadDown = 12;       // SDL_GAMEPAD_BUTTON_DPAD_DOWN
constexpr int kButtonDpadLeft = 13;       // SDL_GAMEPAD_BUTTON_DPAD_LEFT
constexpr int kButtonDpadRight = 14;      // SDL_GAMEPAD_BUTTON_DPAD_RIGHT

// The SDL3 gamepad axis values (SDL_GAMEPAD_AXIS_* is 0..5).
constexpr int kAxisLeftX = 0;         // SDL_GAMEPAD_AXIS_LEFTX
constexpr int kAxisLeftY = 1;         // SDL_GAMEPAD_AXIS_LEFTY
constexpr int kAxisRightX = 2;        // SDL_GAMEPAD_AXIS_RIGHTX
constexpr int kAxisRightY = 3;        // SDL_GAMEPAD_AXIS_RIGHTY
constexpr int kAxisLeftTrigger = 4;   // SDL_GAMEPAD_AXIS_LEFT_TRIGGER
constexpr int kAxisRightTrigger = 5;  // SDL_GAMEPAD_AXIS_RIGHT_TRIGGER

struct NamedInt {
    const char* name;
    int value;
};

constexpr NamedInt kButtons[] = {
    {"a", kButtonSouth},           {"b", kButtonEast},          {"x", kButtonWest},
    {"y", kButtonNorth},           {"back", kButtonBack},       {"guide", kButtonGuide},
    {"start", kButtonStart},       {"leftstick", kButtonLeftStick},
    {"rightstick", kButtonRightStick}, {"leftshoulder", kButtonLeftShoulder},
    {"rightshoulder", kButtonRightShoulder}, {"dpup", kButtonDpadUp},
    {"dpdown", kButtonDpadDown},   {"dpleft", kButtonDpadLeft}, {"dpright", kButtonDpadRight},
};

constexpr NamedInt kAxes[] = {
    {"leftx", kAxisLeftX},       {"lefty", kAxisLeftY},           {"rightx", kAxisRightX},
    {"righty", kAxisRightY},     {"lefttrigger", kAxisLeftTrigger}, {"righttrigger", kAxisRightTrigger},
};

bool is_space(char c) {
    return c == ' ' || c == '\t' || c == '\r' || c == '\v' || c == '\f';
}

bool parse_u32(std::string_view s, uint32_t& out) {
    if (s.empty()) return false;
    uint64_t v = 0;
    for (char c : s) {
        if (c < '0' || c > '9') return false;
        v = v * 10 + uint64_t(c - '0');
        if (v > 0xffffffffull) return false;
    }
    out = uint32_t(v);
    return true;
}

bool parse_i32(std::string_view s, int& out) {
    bool neg = false;
    size_t i = 0;
    if (!s.empty() && (s[0] == '-' || s[0] == '+')) {
        neg = s[0] == '-';
        i = 1;
    }
    if (i >= s.size()) return false;
    int64_t v = 0;
    for (; i < s.size(); ++i) {
        const char c = s[i];
        if (c < '0' || c > '9') return false;
        v = v * 10 + (c - '0');
        if (v > 1000000000LL) return false;
    }
    out = int(neg ? -v : v);
    return true;
}

bool lookup(const NamedInt* table, size_t count, std::string_view name, int& out) {
    for (size_t i = 0; i < count; ++i) {
        if (name == table[i].name) {
            out = table[i].value;
            return true;
        }
    }
    return false;
}

std::vector<std::string_view> split(std::string_view line) {
    std::vector<std::string_view> tokens;
    size_t i = 0;
    while (i < line.size()) {
        while (i < line.size() && is_space(line[i])) ++i;
        const size_t start = i;
        while (i < line.size() && !is_space(line[i])) ++i;
        if (i > start) tokens.push_back(line.substr(start, i - start));
    }
    return tokens;
}

}  // namespace

bool parse_pad_script(std::string_view text, std::vector<PadStep>& out, std::string& error) {
    out.clear();
    error.clear();
    uint32_t prev_ms = 0;
    bool have_prev = false;
    size_t line_no = 0;
    size_t pos = 0;

    while (pos <= text.size()) {
        size_t end = text.find('\n', pos);
        if (end == std::string_view::npos) end = text.size();
        std::string_view line = text.substr(pos, end - pos);
        ++line_no;

        const size_t hash = line.find('#');
        if (hash != std::string_view::npos) line = line.substr(0, hash);
        const std::vector<std::string_view> tokens = split(line);

        if (!tokens.empty()) {
            auto fail = [&](const std::string& what) {
                error = "line " + std::to_string(line_no) + ": " + what;
                return false;
            };

            uint32_t ms = 0;
            const bool relative = tokens[0].size() > 1 && tokens[0][0] == '+';
            if (!parse_u32(relative ? tokens[0].substr(1) : tokens[0], ms)) {
                return fail("bad time '" + std::string(tokens[0]) + "'");
            }
            if (!relative) {
                if (have_prev && ms < prev_ms) {
                    return fail("time " + std::to_string(ms) + " is before " + std::to_string(prev_ms));
                }
                have_prev = true;
                prev_ms = ms;
            }

            if (tokens.size() < 2) return fail("missing step");
            const std::string_view verb = tokens[1];

            PadStep step{};
            step.at_ms = ms;
            step.relative = relative;
            step.button = 0;
            step.axis = 0;
            step.value = 0;

            if (verb == "attach" || verb == "detach") {
                if (tokens.size() != 2) return fail("unexpected argument '" + std::string(tokens[2]) + "'");
                step.kind = verb == "attach" ? PadStep::Kind::Attach : PadStep::Kind::Detach;
            } else if (verb == "down" || verb == "up") {
                if (tokens.size() < 3) return fail("missing button");
                if (tokens.size() > 3) return fail("unexpected argument '" + std::string(tokens[3]) + "'");
                int button = 0;
                if (!lookup(kButtons, std::size(kButtons), tokens[2], button)) {
                    return fail("unknown button '" + std::string(tokens[2]) + "'");
                }
                step.kind = verb == "down" ? PadStep::Kind::Down : PadStep::Kind::Up;
                step.button = button;
            } else if (verb == "axis") {
                if (tokens.size() < 3) return fail("missing axis");
                if (tokens.size() < 4) return fail("missing value");
                if (tokens.size() > 4) return fail("unexpected argument '" + std::string(tokens[4]) + "'");
                int axis = 0;
                if (!lookup(kAxes, std::size(kAxes), tokens[2], axis)) {
                    return fail("unknown axis '" + std::string(tokens[2]) + "'");
                }
                int value = 0;
                if (!parse_i32(tokens[3], value)) return fail("bad value '" + std::string(tokens[3]) + "'");
                if (value < -32768 || value > 32767) {
                    return fail("value " + std::to_string(value) + " out of range -32768..32767");
                }
                step.kind = PadStep::Kind::Axis;
                step.axis = axis;
                step.value = value;
            } else {
                return fail("unknown step '" + std::string(verb) + "'");
            }

            out.push_back(step);
        }

        if (end == text.size()) break;
        pos = end + 1;
    }

    return true;
}

size_t pad_complete_prefix(std::string_view text) {
    const size_t last = text.rfind('\n');
    return last == std::string_view::npos ? 0 : last + 1;
}

uint32_t pad_schedule(std::vector<PadStep>& batch, uint32_t now_ms, uint32_t floor_ms, bool& clamped) {
    for (PadStep& step : batch) {
        uint64_t at = step.relative ? uint64_t(now_ms) + step.at_ms : uint64_t(step.at_ms);
        if (at > 0xffffffffull) at = 0xffffffffull;
        if (at < floor_ms) {
            if (!step.relative) clamped = true;
            at = floor_ms;
        }
        step.at_ms = uint32_t(at);
        step.relative = false;
        floor_ms = step.at_ms;
    }
    return floor_ms;
}

#ifndef NX_TEST_VIRTUAL_PAD_STANDALONE  // the parser-only test target (tests/test_virtual_pad_test.cpp)
#if defined(__APPLE__)
#include <TargetConditionals.h>  // first: TARGET_OS_IPHONE is undefined until this is included
#endif
#if defined(__APPLE__) && !TARGET_OS_IPHONE
#include <SDL3/SDL.h>
#include <nx/runtime.h>

#include <cstdlib>
#include <fstream>
#include <sstream>

#include <sys/stat.h>

namespace {

std::vector<PadStep> g_steps;
size_t g_next = 0;
bool g_active = false;
Uint64 g_start_ticks = 0;
SDL_Joystick* g_joystick = nullptr;
SDL_JoystickID g_instance = 0;

// Follow mode (NX_TEST_VIRTUAL_PAD_FOLLOW=1).
bool g_follow = false;
std::string g_path;
std::string g_pending;      // bytes read but not yet ended by '\n'
uint64_t g_read_offset = 0;  // bytes of the file already read
uint32_t g_floor_ms = 0;     // time of the latest scheduled step
Uint64 g_next_check = 0;
bool g_clamp_logged = false;

void follow_check(Uint64 elapsed) {
    if (elapsed < g_next_check) return;
    g_next_check = elapsed + 100;

    struct stat st;
    if (stat(g_path.c_str(), &st) != 0) return;  // not there yet: wait, create nothing
    const uint64_t size = uint64_t(st.st_size);
    if (size < g_read_offset) {  // truncated or replaced: read from the top again
        g_read_offset = 0;
        g_pending.clear();
    }
    if (size == g_read_offset) return;

    std::ifstream in(g_path, std::ios::binary);
    if (!in) return;
    in.seekg(std::streamoff(g_read_offset));
    std::string chunk(size_t(size - g_read_offset), '\0');
    in.read(chunk.data(), std::streamsize(chunk.size()));
    chunk.resize(size_t(in.gcount()));
    g_read_offset += chunk.size();
    g_pending += chunk;

    const size_t complete = pad_complete_prefix(g_pending);
    if (complete == 0) return;
    const std::string text = g_pending.substr(0, complete);
    g_pending.erase(0, complete);

    std::vector<PadStep> batch;
    std::string error;
    if (!parse_pad_script(text, batch, error)) {
        nx::log("test pad: follow: %s (appended lines skipped)", error.c_str());
        return;
    }
    if (batch.empty()) return;
    bool clamped = false;
    g_floor_ms = pad_schedule(batch, uint32_t(elapsed), g_floor_ms, clamped);
    if (clamped && !g_clamp_logged) {
        g_clamp_logged = true;
        nx::log("test pad: follow: an absolute time was before already-scheduled steps, ran it right after them");
    }
    g_steps.insert(g_steps.end(), batch.begin(), batch.end());
    nx::log("test pad: follow: %zu new steps", batch.size());
}

const char* button_name(int button) {
    for (const NamedInt& b : kButtons) {
        if (b.value == button) return b.name;
    }
    return "?";
}

const char* axis_name(int axis) {
    for (const NamedInt& a : kAxes) {
        if (a.value == axis) return a.name;
    }
    return "?";
}

std::string step_text(const PadStep& step) {
    switch (step.kind) {
    case PadStep::Kind::Attach:
        return "attach";
    case PadStep::Kind::Detach:
        return "detach";
    case PadStep::Kind::Down:
        return std::string("down ") + button_name(step.button);
    case PadStep::Kind::Up:
        return std::string("up ") + button_name(step.button);
    case PadStep::Kind::Axis:
        return std::string("axis ") + axis_name(step.axis) + " " + std::to_string(step.value);
    }
    return "";
}

}  // namespace

void test_virtual_pad_start() {
    const char* path = std::getenv("NX_TEST_VIRTUAL_PAD");
    if (!path || !*path) return;

    const char* follow = std::getenv("NX_TEST_VIRTUAL_PAD_FOLLOW");
    if (follow && std::string(follow) == "1") {
        g_follow = true;
        g_path = path;
        g_steps.clear();
        g_next = 0;
        g_read_offset = 0;
        g_floor_ms = 0;
        g_next_check = 0;
        g_start_ticks = SDL_GetTicks();
        g_active = true;
        nx::log("test pad: follow: watching %s", path);
        return;
    }

    std::ifstream in(path, std::ios::binary);
    if (!in) {
        nx::log("test pad: cannot read %s", path);
        return;
    }
    std::ostringstream buffer;
    buffer << in.rdbuf();

    std::vector<PadStep> steps;
    std::string error;
    if (!parse_pad_script(buffer.str(), steps, error)) {
        nx::log("test pad: %s", error.c_str());
        return;
    }

    g_steps = std::move(steps);
    g_next = 0;
    g_start_ticks = SDL_GetTicks();
    g_active = true;
    nx::log("test pad: %zu steps from %s", g_steps.size(), path);
}

void test_virtual_pad_poll() {
    if (!g_active) return;

    const Uint64 elapsed = SDL_GetTicks() - g_start_ticks;
    if (g_follow) follow_check(elapsed);
    while (g_next < g_steps.size() && g_steps[g_next].at_ms <= elapsed) {
        const PadStep& step = g_steps[g_next];
        switch (step.kind) {
        case PadStep::Kind::Attach: {
            if (g_joystick || g_instance) {
                nx::log("test pad: %u attach skipped, already attached", unsigned(step.at_ms));
                break;
            }
            SDL_VirtualJoystickDesc desc;
            SDL_INIT_INTERFACE(&desc);
            desc.type = SDL_JOYSTICK_TYPE_GAMEPAD;
            desc.naxes = 6;
            desc.nbuttons = 15;
            desc.name = "NX test pad";
            const SDL_JoystickID id = SDL_AttachVirtualJoystick(&desc);
            if (id) {
                g_instance = id;
                g_joystick = SDL_OpenJoystick(id);
                nx::log("test pad: %u %s", unsigned(step.at_ms), step_text(step).c_str());
            } else {
                nx::log("test pad: %u attach failed: %s", unsigned(step.at_ms), SDL_GetError());
            }
            break;
        }
        case PadStep::Kind::Detach: {
            if (g_joystick) {
                SDL_CloseJoystick(g_joystick);
                g_joystick = nullptr;
            }
            if (g_instance) {
                SDL_DetachVirtualJoystick(g_instance);
                g_instance = 0;
            }
            nx::log("test pad: %u %s", unsigned(step.at_ms), step_text(step).c_str());
            break;
        }
        case PadStep::Kind::Down:
        case PadStep::Kind::Up: {
            if (!g_joystick) {
                nx::log("test pad: %s skipped, no pad", step_text(step).c_str());
                break;
            }
            SDL_SetJoystickVirtualButton(g_joystick, step.button, step.kind == PadStep::Kind::Down);
            nx::log("test pad: %u %s", unsigned(step.at_ms), step_text(step).c_str());
            break;
        }
        case PadStep::Kind::Axis: {
            if (!g_joystick) {
                nx::log("test pad: %s skipped, no pad", step_text(step).c_str());
                break;
            }
            SDL_SetJoystickVirtualAxis(g_joystick, step.axis, Sint16(step.value));
            nx::log("test pad: %u %s", unsigned(step.at_ms), step_text(step).c_str());
            break;
        }
        }
        ++g_next;
    }
}

#endif  // __APPLE__ && !TARGET_OS_IPHONE
#endif  // NX_TEST_VIRTUAL_PAD_STANDALONE
