/**
 * @file kernel_wrapper.cpp
 * @brief Thin C-ABI shim forwarding Horizon kernel, SVC, handle-table, and timing calls to `crates/runtime`.
 *
 * Enforces compile-time layout equivalence between C++ `nx::CPU` (`runtime/include/nx/cpu.h`) and
 * Rust `AcnhCpu` (`<acnh_runtime.h>`), manages thread-safe boxing of `std::shared_ptr<KObject>`
 * payloads attached to Rust kernel handles, registers `AcnhKernelHost` callbacks once on first use,
 * and delegates stateful `sm:` / HIPC service dispatch to `runtime/src/host/ipc_service_host.cpp`.
 */
#include <atomic>
#include <cstddef>
#include <cstring>
#include <memory>
#include <mutex>
#include <string>
#include <utility>

#include <nx/env_flag.h>
#include <nx/game.h>
#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "host/ffi_helpers.h"
#include "host/ipc_service_host.h"
#include "host_guard.h"
#include "kernel.h"
#include "kernel_state.h"
#include "platform.h"

namespace nx {

// Compile-time ABI verification: recompiled AArch64 code mutates `nx::CPU` directly, while SVC and
// HLE entry points reinterpret-cast the same pointer to `AcnhCpu*` when crossing into Rust.
static_assert(sizeof(AcnhCpu) == sizeof(CPU), "AcnhCpu must match nx::CPU");
static_assert(alignof(AcnhCpu) >= alignof(CPU), "AcnhCpu must be at least as aligned as nx::CPU");
static_assert(alignof(CPU) == 16, "nx::CPU must be 16-byte aligned");

#define ACNH_CPU_FIELD_OFFSET(f) \
    static_assert(offsetof(AcnhCpu, f) == offsetof(CPU, f), "AcnhCpu::" #f " must match nx::CPU::" #f)
ACNH_CPU_FIELD_OFFSET(x);
ACNH_CPU_FIELD_OFFSET(v);
ACNH_CPU_FIELD_OFFSET(nf);
ACNH_CPU_FIELD_OFFSET(zf);
ACNH_CPU_FIELD_OFFSET(cf);
ACNH_CPU_FIELD_OFFSET(vf);
ACNH_CPU_FIELD_OFFSET(fpcr);
ACNH_CPU_FIELD_OFFSET(fpsr);
ACNH_CPU_FIELD_OFFSET(tpidr);
ACNH_CPU_FIELD_OFFSET(tpidrro);
ACNH_CPU_FIELD_OFFSET(excl_addr);
ACNH_CPU_FIELD_OFFSET(excl_val);
ACNH_CPU_FIELD_OFFSET(excl_val_hi);
#undef ACNH_CPU_FIELD_OFFSET

void cpu_profile_register(const char* name);  // cpu_profile.cpp

namespace kstate {
std::recursive_mutex g_k;
thread_local KThread* t_self = nullptr;
}  // namespace kstate

namespace {

// Guards `std::shared_ptr<KObject>` heap boxes stored inside Rust's handle table so `handle_get`
// copying a `shared_ptr` can never race `host_object_release` triggered by `svcCloseHandle`.
std::mutex g_obj_lock;

std::shared_ptr<KObject>* box_object(std::shared_ptr<KObject> o) {
    return new std::shared_ptr<KObject>(std::move(o));
}

std::shared_ptr<KObject> unbox_object(void* p) {
    return p ? *reinterpret_cast<std::shared_ptr<KObject>*>(p) : nullptr;
}

void host_object_release(void* p) {
    if (!p) return;
    std::lock_guard lk(g_obj_lock);
    delete reinterpret_cast<std::shared_ptr<KObject>*>(p);
}

// ---- AcnhKernelHost C callbacks --------------------------------------------------------------------------------

uint64_t host_monotonic_ns() { return plat::monotonic_ns(); }
void host_sleep_ns(int64_t ns) { plat::sleep_ns(ns); }
void host_yield_thread() { plat::yield(); }
int64_t host_current_thread_id() { return plat::current_thread_id(); }
void host_set_thread_name(const char* name) { plat::set_thread_name(name); }
void host_start_thread(void (*entry)(void*), void* arg, size_t stack_size) { plat::start_thread(entry, arg, stack_size); }
void host_exit_thread() { plat::exit_thread(); }
void host_exit_process(int32_t code) { plat::exit_process(code); }
bool host_window_minimized() { return plat::window_minimized(); }
size_t host_data_root(char* buf, size_t cap) { return ffi::copy_str_len(plat::data_root(), buf, cap); }
bool host_profile_samples(const int64_t* tids, const uint64_t* const* lrs, size_t count, int32_t seconds,
                          const char* out_path) {
    return plat::profile(tids, lrs, count, seconds, out_path ? out_path : "");
}
void host_fatal(const char* msg) { fatal("%s", msg ? msg : "fatal"); }
size_t host_describe(uint64_t addr, char* buf, size_t cap) { return ffi::copy_str_len(describe(addr), buf, cap); }
uint64_t host_kernel_alloc(uint64_t size, uint64_t align) { return kernel_alloc(size, align); }
bool host_commit(uint64_t addr, uint64_t size) { return commit(addr, size); }
void host_decommit(uint64_t addr, uint64_t size) { decommit(addr, size); }
void host_vm_set(uint64_t addr, uint64_t size, uint32_t state, uint32_t perm) { vm_set(addr, size, state, perm); }
void host_vm_query(uint64_t addr, uint64_t* out_addr, uint64_t* out_size, uint32_t* out_state, uint32_t* out_perm) {
    const VmInfo v = vm_query(addr);
    if (out_addr) *out_addr = v.addr;
    if (out_size) *out_size = v.size;
    if (out_state) *out_state = v.state;
    if (out_perm) *out_perm = v.perm;
}

/**
 * @brief Root C++ trampoline for spawned guest threads (`thread_main_trampoline` in Rust).
 *
 * Catches uncaught `LongJmp` (guest `longjmp` without a matching `setjmp` frame) and `std::exception`
 * before they could unwind across Rust FFI frames, while allowing glibc forced-unwind (`pthread_exit`
 * from `svcExitThread`) to propagate normally.
 */
void host_call_guest(AcnhCpu* cpu, uint64_t target) {
    try {
        call(*reinterpret_cast<CPU*>(cpu), target);
    } catch (const LongJmp& j) {
        fatal("longjmp to buffer %llx with no setjmp frame", (unsigned long long)j.buf);
    } catch (const std::exception& e) {
        fatal("host exception: %s", e.what());
    }
}

void host_cpu_profile_register(const char* name) { cpu_profile_register(name); }
void host_init_tls_block(uint64_t block) { init_tls_block(block); }
uint64_t host_get_info(uint32_t info_type, uint32_t handle, uint64_t sub, uint32_t* out_rc) {
    uint32_t rc = 0;
    const uint64_t res = get_info(info_type, handle, sub, rc);
    if (out_rc) *out_rc = rc;
    return res;
}
uint32_t host_set_thread_core_mask(uint32_t handle, int32_t ideal, uint64_t mask, int32_t* out_core) {
    const uint32_t rc = set_thread_core_mask(handle, ideal, mask);
    if (auto t = std::dynamic_pointer_cast<KThread>(handle_get(handle)))
        if (out_core) *out_core = t->core;
    return rc;
}
uint32_t host_map_transfer_memory(uint32_t handle, uint64_t addr, uint64_t size) {
    return map_transfer_memory(handle, addr, size);
}
uint32_t host_unmap_transfer_memory(uint32_t handle, uint64_t addr, uint64_t size) {
    return unmap_transfer_memory(handle, addr, size);
}
bool host_is_hades() { return std::strcmp(game::kInfo.id, "hades") == 0; }
bool host_get_trace() { return g_trace; }
uint64_t host_get_frame() { return g_frame.load(); }
uint64_t host_get_guest_base() {
#if defined(NX_COMPACT_LAYOUT)
    return NX_BASE;
#else
    return 0;
#endif
}
void host_get_region_bounds(AcnhRegionBounds* out) {
    if (!out) return;
    out->module_base = kModuleBase;
    out->heap_base = kHeapBase;
    out->heap_max = kHeapMax;
    out->alias_base = kAliasBase;
    out->alias_size = kAliasSize;
    out->stack_base = kStackBase;
    out->stack_size = kStackSize;
#if defined(NX_COMPACT_LAYOUT)
    out->guest_shift = 0;
    out->compact_layout = true;
#else
    out->guest_shift = kGuestShift;
    out->compact_layout = false;
#endif
}

int32_t host_obj_signaled(uint32_t handle) {
    auto o = handle_get(handle);
    return o ? (o->signaled() ? 1 : 0) : -1;
}
void host_obj_consume(uint32_t handle) {
    if (auto o = handle_get(handle)) o->consume();
}
uint32_t host_event_signal(uint32_t handle) {
    auto e = std::dynamic_pointer_cast<KEvent>(handle_get(handle));
    if (!e) return 0xE401;
    e->state->signaled.store(true);
    return 0;
}
uint32_t host_event_clear(uint32_t handle, bool reset_signal) {
    auto e = std::dynamic_pointer_cast<KEvent>(handle_get(handle));
    if (!e) return 0xE401;
    const uint32_t rc = (reset_signal && !e->state->signaled.load()) ? 0xFA01 : 0;
    e->state->signaled.store(false);
    return rc;
}
void host_on_thread_created(uint32_t handle, uint64_t id, uint64_t entry, uint64_t tls, int32_t prio, int32_t core) {
    auto t = std::make_shared<KThread>();
    t->self = t, t->handle = handle, t->id = id, t->entry = entry, t->tls = tls, t->prio = prio, t->core = core;
    acnh_kernel_set_host_object(handle, box_object(t));
    if (id == 0x50 && !kstate::t_self) {
        t->started = true;
        kstate::t_self = t.get();
    }
}
void host_on_thread_exited(uint32_t handle) {
    if (auto t = std::dynamic_pointer_cast<KThread>(handle_get(handle))) t->exited = true;
}
void host_on_event_created(uint32_t w_handle, uint32_t r_handle) {
    auto st = std::make_shared<EventState>();
    auto w = std::make_shared<KEvent>(), r = std::make_shared<KEvent>();
    w->state = r->state = st;
    acnh_kernel_set_host_object(w_handle, box_object(w));
    acnh_kernel_set_host_object(r_handle, box_object(r));
}
void host_on_transfer_memory_created(uint32_t handle, uint64_t addr, uint64_t size) {
    auto tm = std::make_shared<KTransferMemory>();
    tm->addr = addr, tm->size = size;
    acnh_kernel_set_host_object(handle, box_object(tm));
}
uint32_t host_shared_mem_create(const char* name, uint64_t size, uint64_t host_addr) {
    auto s = std::make_shared<KSharedMemory>();
    s->name = name ? name : "", s->size = size, s->host = host_addr;
    return handle_add(std::move(s));
}
uint32_t host_shared_mem_map(uint32_t handle, uint64_t addr, uint64_t size) {
    auto s = std::dynamic_pointer_cast<KSharedMemory>(handle_get(handle));
    return s ? map_shared_memory(*s, addr, size) : 0xE401;
}

void ensure_host() {
    static std::once_flag once;
    std::call_once(once, [] {
        AcnhKernelHost h{};
        h.monotonic_ns = nx::guarded<host_monotonic_ns>;
        h.sleep_ns = nx::guarded<host_sleep_ns>;
        h.yield_thread = nx::guarded<host_yield_thread>;
        h.current_thread_id = nx::guarded<host_current_thread_id>;
        h.set_thread_name = nx::guarded<host_set_thread_name>;
        h.start_thread = nx::guarded<host_start_thread>;
        h.exit_thread = host_exit_thread;
        h.exit_process = host_exit_process;
        h.window_minimized = nx::guarded<host_window_minimized>;
        h.data_root = nx::guarded<host_data_root>;
        h.profile_samples = nx::guarded<host_profile_samples>;
        h.log = nx::guarded<ffi::host_log>;
        h.fatal = host_fatal;
        h.describe = nx::guarded<host_describe>;
        h.kernel_alloc = nx::guarded<host_kernel_alloc>;
        h.commit = nx::guarded<host_commit>;
        h.decommit = nx::guarded<host_decommit>;
        h.vm_set = nx::guarded<host_vm_set>;
        h.vm_query = nx::guarded<host_vm_query>;
        h.call_guest = host_call_guest;
        h.cpu_profile_register = nx::guarded<host_cpu_profile_register>;
        h.init_tls_block = nx::guarded<host_init_tls_block>;
        h.get_info = nx::guarded<host_get_info>;
        h.set_thread_core_mask = nx::guarded<host_set_thread_core_mask>;
        h.map_transfer_memory = nx::guarded<host_map_transfer_memory>;
        h.unmap_transfer_memory = nx::guarded<host_unmap_transfer_memory>;
        h.is_hades = nx::guarded<host_is_hades>;
        h.get_trace = nx::guarded<host_get_trace>;
        h.get_frame = nx::guarded<host_get_frame>;
        h.get_guest_base = nx::guarded<host_get_guest_base>;
        h.get_region_bounds = nx::guarded<host_get_region_bounds>;
        h.obj_signaled = nx::guarded<host_obj_signaled>;
        h.obj_consume = nx::guarded<host_obj_consume>;
        h.event_signal = nx::guarded<host_event_signal>;
        h.event_clear = nx::guarded<host_event_clear>;
        h.on_thread_created = nx::guarded<host_on_thread_created>;
        h.on_thread_exited = nx::guarded<host_on_thread_exited>;
        h.on_event_created = nx::guarded<host_on_event_created>;
        h.on_transfer_memory_created = nx::guarded<host_on_transfer_memory_created>;
        h.host_object_release = nx::guarded<host_object_release>;
        h.service_make = nx::guarded<host::ipc_service_make>;
        h.service_name = nx::guarded<host::ipc_service_name>;
        h.service_dispatch = nx::guarded<host::ipc_service_dispatch>;
        h.service_drop = nx::guarded<host::ipc_service_drop>;
        h.shared_mem_create = nx::guarded<host_shared_mem_create>;
        h.shared_mem_map = nx::guarded<host_shared_mem_map>;
        acnh_kernel_set_host(&h);
    });
}

void hle_get_system_tick(CPU& c) { ensure_host(), acnh_kernel_hle_get_system_tick(reinterpret_cast<AcnhCpu*>(&c)); }

}  // namespace

NX_HLE("_ZN2nn2os13GetSystemTickEv", hle_get_system_tick);

// ---- Pure 1-line C++ -> Rust kernel forwarders -----------------------------------------------------------------

void kernel_counters(uint64_t& tick_calls, uint64_t& yield_calls, uint64_t& yield_naps, uint64_t& sleep_calls) {
    ensure_host(), acnh_kernel_counters(&tick_calls, &yield_calls, &yield_naps, &sleep_calls);
}
uint32_t handle_add(std::shared_ptr<KObject> o) {
    ensure_host();
    return acnh_kernel_add_host_object(box_object(std::move(o)));
}
std::shared_ptr<KObject> handle_get(uint32_t h) {
    std::lock_guard lk(g_obj_lock);
    if (h == kstate::kPseudoCurrentThread && kstate::t_self) return kstate::t_self->self.lock();
    return unbox_object(acnh_kernel_host_object(h));
}
void handle_close(uint32_t h) { ensure_host(), acnh_kernel_handle_close(h); }
void notify_all() { ensure_host(), acnh_kernel_notify_all(); }
KThread* self_thread() { return kstate::t_self; }
void backtrace(CPU& c) { ensure_host(), acnh_kernel_backtrace(reinterpret_cast<const AcnhCpu*>(&c)); }
uint64_t heap_size() { return ensure_host(), acnh_kernel_heap_size(); }
CPU& current_cpu() { return ensure_host(), *reinterpret_cast<CPU*>(acnh_kernel_current_cpu()); }
uint64_t system_tick() { return ensure_host(), acnh_kernel_system_tick(); }
uint32_t create_main_thread(uint64_t stack_size) { return ensure_host(), acnh_kernel_create_main_thread(stack_size); }
void kernel_init() { ensure_host(), acnh_kernel_init(); }
NX_GAME_API void svc(CPU& c, uint32_t imm, uint64_t pc) {
    ensure_host(), acnh_kernel_svc(reinterpret_cast<AcnhCpu*>(&c), imm, pc);
}
void svc_profile_mark(int role) { ensure_host(), acnh_kernel_svc_profile_mark(role); }
void svc_profile_report(uint64_t frames, int role) { ensure_host(), acnh_kernel_svc_profile_report(frames, role); }
bool frame_profile_on() {
    static const bool on = nx::env_flag("NX_FRAME_PROFILE");
    return on;
}
void svc_frame_take(uint64_t& total, uint64_t& top_ns, uint32_t& top_imm, uint64_t& top_pc) {
    ensure_host(), acnh_kernel_svc_frame_take(&total, &top_ns, &top_imm, &top_pc);
}
uint32_t ipc_connect(const char* port, uint64_t* out_handle) {
    return ensure_host(), acnh_kernel_ipc_connect(port, out_handle);
}
uint32_t ipc_request(CPU& c, uint32_t handle, uint64_t buf, uint64_t size) {
    return ensure_host(), acnh_kernel_ipc_request(reinterpret_cast<AcnhCpu*>(&c), handle, buf, size);
}
std::shared_ptr<KSharedMemory> make_shared_memory(const std::string& name, uint64_t size) {
    ensure_host();
    return std::dynamic_pointer_cast<KSharedMemory>(handle_get(acnh_kernel_make_shared_memory(name.c_str(), size)));
}
uint32_t map_shared_memory(KSharedMemory& s, uint64_t addr, uint64_t size) {
    ensure_host();
    const uint32_t rc = acnh_kernel_map_shared_memory(addr, size, s.host, s.size);
    s.host = addr;
    return rc;
}

}  // namespace nx
