// The PC keyboard's keys on the pad (the Rust rule in crates/runtime/src/platform/sdl/input.rs).
//
// The iPad host still compiles this interface; the rule itself lives in Rust, tested by cargo.
#pragma once
#include <cstdint>

extern "C" {
void* acnh_platform_pad_keys_new(void);
void acnh_platform_pad_keys_free(void* keys);
void acnh_platform_pad_keys_update(void* keys, const bool* held, uint64_t now_ms, uint64_t frame, bool known,
                                   bool typing);
bool acnh_platform_pad_keys_held(const void* keys, int key);
bool acnh_platform_pad_keys_button(const void* keys, int key);
}

namespace nx::plat {

// A key that types may be the first letter of the game's text entry, which must not press a button of the pad too.
// Unless the game reports its text entry (keyboard_state_known), the only sign of it is that the game turns a key
// into a character; one it does not turn into one (a full text, say) looks like a key outside of it, and is a button
// there too when held for long enough. So such a key is a button only while it is held, after 120 ms and two frames presented since it was pressed (one whole frame in which
// the game could type it, also when a frame takes long), and not at all if the keys typed at any time since then:
// that they no longer do may only be because this key gave no character. A key let go before is no button.
//
// For a stick a key counts at once: in the text entry it only moves the cursor.
class PadKeys {
public:
    static constexpr int kKeys = 512;  // SDL_SCANCODE_COUNT

    struct Game {
        uint64_t frame = 0;   // the frames it presented
        bool known = false;   // keyboard_state_known()
        bool typing = false;  // keyboard_typing()
    };

    PadKeys() : impl_(acnh_platform_pad_keys_new()) {}
    ~PadKeys() { acnh_platform_pad_keys_free(impl_); }
    PadKeys(const PadKeys&) = delete;
    PadKeys& operator=(const PadKeys&) = delete;

    // Each sample. held: SDL_GetKeyboardState, null while the window does not have the focus.
    void update(const bool* held, uint64_t now_ms, const Game& game) {
        acnh_platform_pad_keys_update(impl_, held, now_ms, game.frame, game.known, game.typing);
    }

    bool held(int key) const { return key > 0 && key < kKeys && acnh_platform_pad_keys_held(impl_, key); }
    bool button(int key) const { return key > 0 && key < kKeys && acnh_platform_pad_keys_button(impl_, key); }

private:
    void* impl_;
};

}  // namespace nx::plat
