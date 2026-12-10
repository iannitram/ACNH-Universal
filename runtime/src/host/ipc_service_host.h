/**
 * @file ipc_service_host.h
 * @brief Host-side Horizon OS `sm:` service registry and HIPC command dispatcher callbacks.
 *
 * Bridges the Rust HIPC wire parser (`crates/runtime/src/kernel/ipc.rs`) to C++ `nx::Service`
 * object graphs (`ipc.h`). Separating the stateful `sm:` service table and HIPC descriptor
 * marshalling from `kernel_wrapper.cpp` keeps `kernel_wrapper.cpp` focused on pure C-ABI shims.
 */
#pragma once

#include <cstddef>
#include <cstdint>

struct AcnhIpcDispatch;

namespace nx::host {

/** @brief Construct and heap-box a named Horizon service (`"sm:"` or a registered `ServiceFactory`). */
uint64_t ipc_service_make(const char* name);

/** @brief Copy the diagnostic name of a boxed `Service` token into `buf` (returns bytes written). */
size_t ipc_service_name(uint64_t service, char* buf, size_t cap);

/**
 * @brief Unpack a parsed HIPC request (`AcnhIpcDispatch`), invoke `Service::handle`, and pack the reply.
 *
 * Marshals A/B/X/C buffer descriptors, copy/move kernel handles, and domain/sub-session `Service`
 * objects back into the Rust HIPC reply frame, clamping payloads to the 0x100-byte TLS command buffer.
 */
uint32_t ipc_service_dispatch(AcnhIpcDispatch* d);

/** @brief Release a heap-boxed `ServiceHolder` token when Rust closes the session handle. */
void ipc_service_drop(uint64_t service);

}  // namespace nx::host
