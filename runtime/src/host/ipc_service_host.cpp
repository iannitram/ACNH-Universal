/**
 * @file ipc_service_host.cpp
 * @brief Horizon OS `sm:` service-manager HLE, `ServiceFactory` registry, and HIPC host dispatch.
 *
 * On Nintendo Switch (Horizon OS), user processes connect to the named port `"sm:"` (`svcConnectToNamedPort`)
 * and issue command 1 (`GetService`) with an 8-byte zero-padded service name (e.g. `"appletOE"`, `"acc:u0"`)
 * to obtain a session handle for each system module. Rust owns the kernel handle table and HIPC binary wire
 * framing (`crates/runtime/src/kernel/ipc.rs`), while C++ services register command lambdas via
 * `ServiceRegistrar` (`ipc.h`). This module bridges the two across opaque `uint64_t` `ServiceHolder` tokens.
 */
#include "host/ipc_service_host.h"

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <unordered_map>
#include <utility>

#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "host/ffi_helpers.h"
#include "ipc.h"

namespace nx {

namespace {

/** @brief Process-global map of Horizon service names (`"set:sys"`, `"acc:u0"`, ...) to factories. */
std::unordered_map<std::string, ServiceFactory>& factories() {
    static std::unordered_map<std::string, ServiceFactory> f;
    return f;
}

/**
 * @brief HLE implementation of Horizon's Service Manager (`sm:`) named port.
 *
 * Command 0 (`Initialize` / `RegisterClient`) is a no-op returning `ResultSuccess` (0).
 * Command 1 (`GetService`) reads the 8-byte ASCII service tag from the raw HIPC payload and
 * pushes a newly instantiated sub-service session onto the reply's move-handle table.
 */
struct SmService : Service {
    SmService() : Service("sm:") {
        cmds[0] = [](IpcCtx&) { return 0u; };
        cmds[1] = [](IpcCtx& c) {
            char name[9] = {};
            std::memcpy(name, c.in, std::min<size_t>(8, c.in_size));
            log("sm: GetService(%s)", name);
            c.push_object(make_service(name));
            return 0u;
        };
    }
};

/** @brief Heap box keeping a `std::shared_ptr<Service>` alive while held in Rust's session table. */
struct ServiceHolder {
    std::shared_ptr<Service> svc;
};

uint64_t box_service(std::shared_ptr<Service> svc) {
    if (!svc) return 0;
    return reinterpret_cast<uint64_t>(new ServiceHolder{std::move(svc)});
}

std::shared_ptr<Service> get_service(uint64_t token) {
    if (!token) return nullptr;
    return reinterpret_cast<ServiceHolder*>(token)->svc;
}

}  // namespace

namespace host {

uint64_t ipc_service_make(const char* name) {
    const std::string port = name ? name : "";
    auto svc = (port == "sm:") ? std::make_shared<SmService>() : make_service(port);
    return box_service(std::move(svc));
}

size_t ipc_service_name(uint64_t service, char* buf, size_t cap) {
    auto svc = get_service(service);
    return ffi::copy_str_len(svc ? std::string_view(svc->name) : std::string_view{}, buf, cap);
}

uint32_t ipc_service_dispatch(AcnhIpcDispatch* d) {
    auto svc = get_service(d->service);
    if (!svc) return 0xE401;  // Horizon InvalidHandle

    IpcCtx ctx;
    ctx.cpu = reinterpret_cast<CPU*>(d->cpu);
    ctx.cmd = d->cmd;
    ctx.type = d->msg_type;
    ctx.pid = d->pid;
    ctx.in = d->in_ptr;
    ctx.in_size = d->in_size;
    ctx.in_copy.assign(d->in_copy, d->in_copy + d->in_copy_len);
    ctx.in_move.assign(d->in_move, d->in_move + d->in_move_len);
    for (size_t i = 0; i < d->a_len; i++) ctx.a.push_back({d->a_bufs[i].addr, d->a_bufs[i].size});
    for (size_t i = 0; i < d->b_len; i++) ctx.b.push_back({d->b_bufs[i].addr, d->b_bufs[i].size});
    for (size_t i = 0; i < d->x_len; i++) ctx.x.push_back({d->x_bufs[i].addr, d->x_bufs[i].size});
    for (size_t i = 0; i < d->c_len; i++) ctx.c.push_back({d->c_bufs[i].addr, d->c_bufs[i].size});
    for (size_t i = 0; i < d->in_services_len; i++) ctx.in_services.push_back(get_service(d->in_services[i]));

    const uint32_t rc = svc->handle(ctx);

    const size_t out_n = std::min(ctx.out.size(), d->out_cap);
    if (ctx.out.size() > d->out_cap) {
        char msg[96];
        std::snprintf(msg, sizeof(msg), "ipc: service reply of %zu bytes truncated to %zu", ctx.out.size(), d->out_cap);
        ffi::host_log(msg);
    }
    if (out_n) std::memcpy(d->out_buf, ctx.out.data(), out_n);
    *d->out_len = out_n;

    const size_t copy_n = std::min(ctx.out_copy.size(), d->out_copy_cap);
    if (copy_n) std::memcpy(d->out_copy, ctx.out_copy.data(), copy_n * sizeof(uint32_t));
    *d->out_copy_len = copy_n;

    const size_t move_n = std::min(ctx.out_move.size(), d->out_move_cap);
    if (move_n) std::memcpy(d->out_move, ctx.out_move.data(), move_n * sizeof(uint32_t));
    *d->out_move_len = move_n;

    const size_t svc_n = std::min(ctx.out_objects.size(), d->out_services_cap);
    for (size_t i = 0; i < svc_n; i++) d->out_services[i] = box_service(std::move(ctx.out_objects[i]));
    *d->out_services_len = svc_n;

    return rc;
}

void ipc_service_drop(uint64_t service) { delete reinterpret_cast<ServiceHolder*>(service); }

}  // namespace host

/** @brief Register a factory for a named Horizon IPC service (invoked by `ServiceRegistrar` at static init). */
void register_service(const std::string& name, ServiceFactory f) { factories()[name] = std::move(f); }

/**
 * @brief Instantiate a Horizon IPC service by name, falling back to a benign stub `Service`.
 *
 * Returning an empty stub rather than failing allows non-essential Horizon telemetry/applet services
 * that ACNH probes at boot to succeed without bespoke HLE code.
 */
std::shared_ptr<Service> make_service(const std::string& name) {
    auto it = factories().find(name);
    if (it != factories().end()) return it->second();
    log("ipc: no implementation for service '%s', using a stub", name.c_str());
    return std::make_shared<Service>(name);
}

/**
 * @brief Dispatch one HIPC command ID on this service, rate-limiting unimplemented-command logs.
 *
 * Unhandled commands return `ResultSuccess` (0) with an empty payload and log the first 3 calls
 * plus every 10,000th call thereafter so 60 Hz polling commands cannot flood `nx.log`.
 */
uint32_t Service::handle(IpcCtx& ctx) {
    auto it = cmds.find(ctx.cmd);
    if (it != cmds.end()) return it->second(ctx);
    static std::mutex m;
    static std::map<std::pair<std::string, uint32_t>, uint64_t> calls;
    uint64_t n;
    {
        std::lock_guard lk(m);
        n = ++calls[{name, ctx.cmd}];
    }
    if (n <= 3 || n % 10000 == 0)
        log("ipc: %s cmd %u not implemented (stub ok)%s", name.c_str(), ctx.cmd,
            n == 3 ? "; further calls logged every 10000th" : n > 3 ? " (10000 more)" : "");
    return 0;
}

}  // namespace nx
