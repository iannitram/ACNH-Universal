/**
 * @file game_loader_dynamic.h
 * @brief Internal bridge ensuring `AcnhFilesHost` is registered before dynamic game-library loading.
 */
#pragma once

namespace nx {

/** @brief Idempotently register `AcnhFilesHost` callbacks with `crates/runtime` (`files/ffi_core.rs`). */
void files_ensure_host();

}  // namespace nx
