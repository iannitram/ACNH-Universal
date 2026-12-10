/**
 * @file game_clock.h
 * @brief Emulated Switch system/network/user clock interface with non-destructive time-travel offset support.
 *
 * Backed by `crates/runtime/src/time.rs`; lets players offset ACNH's in-game date/time or speed in `config.ini` without altering their host OS clock.
 */
#pragma once

#include <cstdint>

namespace nx {

int64_t game_clock_real_unix_seconds();
int64_t game_clock_unix_seconds();

// Reads the offset from config.ini. Call after changing game.time_travel_*.
void game_clock_apply_config();
// A new custom date: the offset set and saved, in step with the faster clock's ticks (game.clock_speed).
void game_clock_set_offset(int64_t offset);
// The time a faster clock gained, into config.ini: when the game is closed or sent to the background.
void game_clock_save();

// time.rs: rewrites the system clocks in time:u's shared memory (once the game has mapped it).
void nx_time_refresh_shared_clocks();

}  // namespace nx
