/**
 * @file save_log.h
 * @brief Minimal `nx::log` forward declaration used by standalone save-storage static libraries (`nx_save_storage`).
 *
 * Allows `save_storage.cpp` and `save_profiles.cpp` to link into unit tests without pulling in `<nx/runtime.h>`.
 */
#pragma once

namespace nx {
void log(const char* fmt, ...);
}
