/**
 * @file config.h
 * @brief C++ interface to player configuration (`<data_root>/config.ini`) backed by `crates/runtime/src/config.rs`.
 *
 * Provides typed getters/setters (`config_get`, `config_get_bool`, `config_set`), generation counters for live reload, and environment overrides.
 */
#pragma once

#include <cstdint>
#include <string>
#include <utility>
#include <vector>

namespace nx {

struct ConfigEntry {
    std::string key;    // "video.aspect"
    std::string value;  // "21:9"
};

void config_load();                    // reads <data root>/config.ini (once; later calls re-read)
void mods_fetch();  // files/ffi_extra.rs: copy bundled SpeedFix parameters after opt-in
void config_apply();                   // settings -> NX_* environment defaults (call once, early in startup)
bool config_save();                    // writes the file back
std::string config_get(const std::string& key, const std::string& fallback = "");
int config_get_int(const std::string& key, int fallback);
int64_t config_get_int64(const std::string& key, int64_t fallback);
float config_get_float(const std::string& key, float fallback);
bool config_get_bool(const std::string& key, bool fallback);
void config_set(const std::string& key, const std::string& value);
std::vector<ConfigEntry> config_all();
uint64_t config_generation();          // bumped by every config_set: readers cache by it
// The variable's value when it was set before the game (config.txt, a script, a test): it wins over the setting.
// nullptr when unset or set by config_apply from config.ini (then the setting itself is read, live).
const char* config_env_override(const char* name);
bool config_show_fps();                 // whether the on-screen FPS counter is shown (video.show_fps / NX_SHOW_FPS)
bool config_is_handheld();               // whether handheld mode (1280x720) is active (video.mode / NX_HANDHELD)
// The keys and values of a video.preset ("quality", "balanced", "low"); empty for "custom" or an unknown name.
std::vector<std::pair<std::string, std::string>> config_preset(const std::string& name);
// Whether changing this key takes effect only after a restart (the screen says so).
bool config_needs_restart(const std::string& key);

}  // namespace nx
