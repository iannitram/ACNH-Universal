/**
 * @file services_host.h
 * @brief `AcnhServicesHost` callback table, host `EventState`/`IStorage` registries, and core Horizon
 *        IPC service registrars (`set*`, `pctl*`, `lm`, `apm`, `aoc:u`, `hid`, `appletOE`, `nfp:user`, `nfc:user`).
 */
#pragma once

#include <cstdint>
#include <memory>

#include "kernel.h"

namespace nx::services_detail {

/** @brief Lazily register `AcnhServicesHost` with `crates/runtime` (`acnh_services_set_host`) once. */
void services_ensure_host();

/** @brief Allocate a host `EventState` with initial `signaled` value and return its integer registry ID. */
uint32_t services_create_event(bool signaled);

/** @brief Look up a previously registered host `EventState` by its integer registry ID. */
std::shared_ptr<EventState> services_find_event(uint32_t id);

/** @brief Bind `st` as a guest `nn::os::SystemEventType` at `guest_ev` via `nn::os::AttachSystemEvent`. */
void services_attach_os_system_event(CPU& c, uint64_t guest_ev, std::shared_ptr<EventState> st);

/** @brief Convenience wrapper looking up `ev_id` (or creating an empty `EventState`) and attaching it at `guest_ev`. */
void services_attach_system_event_by_id(CPU& c, uint64_t guest_ev, uint32_t ev_id);

}  // namespace nx::services_detail
