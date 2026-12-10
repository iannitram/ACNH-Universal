/**
 * @file hle_account.h
 * @brief Internal bridge ensuring `AcnhSavesHost` is registered before `acc:u0`/`acc:u1` IPC calls.
 */
#pragma once

namespace nx {

/** @brief Idempotently register `AcnhSavesHost` callbacks with `crates/runtime` (`saves/ffi.rs`). */
void saves_ensure_host();

}  // namespace nx
