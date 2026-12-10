/**
 * @file save_unlink.h
 * @brief ACNH save-file Nintendo Account unlinker (`"Fix Save Linked Account"` in Online settings).
 *
 * Clears stale linked-account bindings inside encrypted `<name>Header.dat` / `<name>.dat` save pairs so imported saves load without account-mismatch errors.
 */
#pragma once

#include <string>

namespace nx::save_unlink {

// Unlink the save in `device_save` (main.dat, mainHeader.dat, Villager0..7). Refuses anything it does not recognise
// (not version 3.0.x, a hash that does not match) and changes nothing then. `message` says what happened.
bool unlink(const std::string& device_save, std::string& message);

// Relaunch the game with the fix requested; does not return when it worked (false when the relaunch failed).
bool request_restart();
// At boot: when NX_UNLINK_SAVE=1, unlink the device save (logged; last_result() for the settings screen).
void run_if_requested();
std::string last_result();

}  // namespace nx::save_unlink
