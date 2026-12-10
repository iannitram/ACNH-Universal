/**
 * @file save_profiles.h
 * @brief Multi-island offline save profile manager (`user/profiles/` + `user/device_save`, `tests/save_profiles_test.cpp`).
 *
 * Swaps entire ACNH device-save directories atomically while tracking the active profile in `user/profiles/active.txt`.
 */
#pragma once

#include <functional>
#include <string>
#include <vector>

namespace nx::save_profiles {

struct ProfileInfo {
    std::string id;
    std::string island_name;  // from landname.dat, empty when none yet
    std::string last_modified;
    bool has_save = false;
};

// Makes sure that it is known whose island is in play. `own`: the profile made for it, when it wasn't known ("" else).
// While a game runs, true when there is nothing to settle.
bool ensure_migrated(const std::string& data_root, std::string* error = nullptr, std::string* own = nullptr);

// A switch was cut short and isn't settled (ensure_migrated failed), or the island in play is missing: not to be played.
bool switch_pending(const std::string& data_root);

std::vector<ProfileInfo> list_profiles(const std::string& data_root);
std::string read_active_id(const std::string& data_root);  // "" when it isn't known

// These change nothing, and say so, when the island in play had to be given a profile of its own first.

// Creates user/profiles/<id>/ with no device_save yet. Returns the new id.
std::string create_empty_profile(const std::string& data_root, std::string* error = nullptr);

using BackupHook = std::function<bool(std::string* error)>;
// A profile whose save isn't whole (the game was left before its first one, or files are missing) can't be played. It
// fails with `partial` set, and only with `start_empty` (the player agreed) does the profile start with no save; what
// was there goes to user/replaced/.
bool activate_profile(const std::string& data_root, const std::string& id, std::string* error = nullptr,
                      BackupHook backup = {}, bool start_empty = false, bool* partial = nullptr);

bool delete_profile(const std::string& data_root, const std::string& id, std::string* error = nullptr);
// Replaces the profile's device save from a folder (or JKSV/Checkpoint layout under it).
bool import_into_profile(const std::string& data_root, const std::string& id, const std::string& from,
                         std::string* error = nullptr);

}  // namespace nx::save_profiles
