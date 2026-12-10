/**
 * @file loader_wrapper.cpp
 * @brief Thin C++ FFI forwarding layer for module loading, indirect-call dispatch (`nx::call`), `svc`, `mrs`/`msr`, `NX_HLE`/`NX_HOOK`, and `acnh_loader_boot`.
 *
 * Also compiles into standalone `NX_GAME_ABI_ONLY` mode for dynamic game shared libraries (`libacnh_game.{so,dylib}` / `acnh_game.dll`) to export `nx_game_abi` and `nx_game_longjmp`.
 */
#if defined(NX_GAME_ABI_ONLY)

#include <nx/cpu.h>
#ifdef _WIN32
#include <nx/runtime.h>
#include <cstddef>
#include <cstring>
#define NX_GAME_EXPORT __declspec(dllexport)
#else
#define NX_GAME_EXPORT __attribute__((visibility("default")))
#endif

extern "C" NX_GAME_EXPORT const char* nx_game_abi() { return NX_GAME_ABI; }

extern "C" NX_GAME_EXPORT [[noreturn]] void nx_game_longjmp(uint64_t buf, uint64_t val) {
    throw nx::LongJmp{buf, val};
}

#ifdef _WIN32
namespace {
struct Api {
    void (*call)(nx::CPU&, uint64_t);
    void (*svc)(nx::CPU&, uint32_t, uint64_t);
    uint64_t (*mrs)(nx::CPU&, uint32_t);
    void (*msr)(nx::CPU&, uint32_t, uint64_t);
    void (*unimpl)(nx::CPU&, uint64_t, const char*);
    void (*hook)(nx::CPU&, uint64_t);
    void (*trace_sp)(nx::CPU&, uint64_t);
} g_api;
}  // namespace

extern "C" NX_GAME_EXPORT void nx_game_bind(const void* api, size_t size) {
    std::memcpy(&g_api, api, size < sizeof g_api ? size : sizeof g_api);
}

namespace nx {
void call(CPU& c, uint64_t target) { g_api.call(c, target); }
void svc(CPU& c, uint32_t imm, uint64_t pc) { g_api.svc(c, imm, pc); }
uint64_t mrs(CPU& c, uint32_t sysreg) { return g_api.mrs(c, sysreg); }
void msr(CPU& c, uint32_t sysreg, uint64_t value) { g_api.msr(c, sysreg, value); }
[[noreturn]] void unimpl(CPU& c, uint64_t pc, const char* what) {
    g_api.unimpl(c, pc, what);
    __builtin_unreachable();
}
void trace_sp(CPU& c, uint64_t pc) { g_api.trace_sp(c, pc); }
}  // namespace nx
void nx_hook(nx::CPU& c, uint64_t pc) { g_api.hook(c, pc); }

namespace {
const char* g_variant_module = nullptr;
const uint32_t* g_variant_words = nullptr;
size_t g_variant_count = 0;
}  // namespace
extern "C" NX_GAME_EXPORT bool nx_variant_on = false;
extern "C" NX_GAME_EXPORT uint64_t nx_variant_lo = 0, nx_variant_hi = ~0ull;
nx::VariantRegistrar::VariantRegistrar(const char* module, const uint32_t* words, size_t count) {
    g_variant_module = module, g_variant_words = words, g_variant_count = count;
}
extern "C" NX_GAME_EXPORT size_t nx_game_variant(const char** module, const uint32_t** words) {
    *module = g_variant_module, *words = g_variant_words;
    return g_variant_module ? g_variant_count : 0;
}
extern "C" NX_GAME_EXPORT void nx_game_set_variant(bool on, uint64_t lo, uint64_t hi) {
    nx_variant_on = on, nx_variant_lo = lo, nx_variant_hi = hi;
}
#endif

#else  // !NX_GAME_ABI_ONLY

#include <atomic>
#include <cstdarg>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <string>

#include <nx/game.h>
#include <nx/runtime.h>

#include <acnh_runtime.h>

#include "host_guard.h"
#include "kernel.h"
#include "platform.h"
#include "saves.h"

#ifdef NX_GAME_DYNAMIC
namespace nx::plat {
const nx::ModuleInfo* game_module(const char* name);
[[noreturn]] void game_longjmp(uint64_t buf, uint64_t val);
}  // namespace nx::plat
#else
extern const nx::ModuleInfo nx_module_main;
extern const nx::ModuleInfo nx_module_sdk;
#ifdef NX_HAS_SUBSDK0
extern const nx::ModuleInfo nx_module_subsdk0;
#endif
#endif

extern "C" NX_GAME_API bool nx_variant_on = false;
extern "C" NX_GAME_API uint64_t nx_variant_lo = 0, nx_variant_hi = ~0ull;

namespace nx {

static_assert(sizeof(AcnhCpu) == sizeof(CPU), "AcnhCpu must match nx::CPU");
static_assert(alignof(AcnhCpu) >= alignof(CPU), "AcnhCpu must be at least as aligned as nx::CPU");

bool g_trace = false;
std::atomic<uint64_t> g_frame{0};

void backtrace(CPU& c);
void discord_presence_start();
void cpu_profile_register(const char* name);
namespace save_unlink {
void run_if_requested();
}  // namespace save_unlink

namespace {

size_t copy_str(const std::string& s, char* out, size_t cap) {
    if (out && cap > 0) {
        size_t n = s.size() < cap - 1 ? s.size() : cap - 1;
        if (n > 0) std::memcpy(out, s.data(), n);
        out[n] = '\0';
    }
    return s.size();
}

size_t host_data_root(char* out, size_t cap) { return copy_str(plat::data_root(), out, cap); }
size_t host_game_root(char* out, size_t cap) { return copy_str(plat::game_root(), out, cap); }
size_t host_setting(const char* key, char* out, size_t cap) { return copy_str(plat::setting(key ? key : ""), out, cap); }
void host_log_line(const char* line) { plat::log_line(line ? line : ""); }
void host_show_fatal(const char* msg) { plat::show_fatal(msg ? msg : ""); }
void host_exit_process(int32_t code) { plat::exit_process(code); }
void host_backtrace(AcnhCpu* cpu) {
    if (cpu) backtrace(*reinterpret_cast<CPU*>(cpu));
}
bool host_commit(uint64_t addr, uint64_t size) { return commit(addr, size); }
void host_vm_set(uint64_t addr, uint64_t size, uint32_t state, uint32_t perm) { vm_set(addr, size, state, perm); }
void host_memory_init() { memory_init(); }
void host_kernel_init() { kernel_init(); }
void host_set_tls_template(uint64_t start, uint64_t end) { set_tls_template(start, end); }
uint32_t host_create_main_thread(uint64_t stack_size) { return create_main_thread(stack_size); }
AcnhCpu* host_current_cpu() { return reinterpret_cast<AcnhCpu*>(&current_cpu()); }
uint64_t host_system_tick() { return system_tick(); }

const AcnhModuleInfo* host_game_module(const char* name) {
    if (!name) return nullptr;
#ifdef NX_GAME_DYNAMIC
    return reinterpret_cast<const AcnhModuleInfo*>(plat::game_module(name));
#else
    if (std::strcmp(name, "main") == 0) return reinterpret_cast<const AcnhModuleInfo*>(&nx_module_main);
    if (std::strcmp(name, "sdk") == 0) return reinterpret_cast<const AcnhModuleInfo*>(&nx_module_sdk);
#ifdef NX_HAS_SUBSDK0
    if (std::strcmp(name, "subsdk0") == 0) return reinterpret_cast<const AcnhModuleInfo*>(&nx_module_subsdk0);
#endif
    return nullptr;
#endif
}

void host_game_longjmp(uint64_t buf, uint64_t val) {
#ifdef NX_GAME_DYNAMIC
    plat::game_longjmp(buf, val);
#else
    throw LongJmp{buf, uint32_t(val)};
#endif
}

void host_game_set_variant(bool on, uint64_t lo, uint64_t hi) {
#if defined(_WIN32) && defined(NX_GAME_DYNAMIC)
    plat::game_set_variant(on, lo, hi);
#else
    (void)on;
    (void)lo;
    (void)hi;
#endif
}

void host_after_init() {
    game::after_init();
    // Before the game makes an empty folder in its place, and starts a new island there.
    if (std::string why; !saves::recover(&why)) {
        // fatal(): logs a FATAL line too, which is all Android shows (its show_fatal does nothing), then exits 1.
        fatal("%s", ("The island in play isn't in its folder, so the game doesn't start.\n\n" + why).c_str());
    }
    save_unlink::run_if_requested();
    discord_presence_start();
    cpu_profile_register("main");
}

void host_sync_variant(bool on, uint64_t lo, uint64_t hi) {
    nx_variant_on = on;
    nx_variant_lo = lo;
    nx_variant_hi = hi;
}

void host_sync_trace(bool trace) { g_trace = trace; }

void ensure_host() {
    static std::once_flag once;
    std::call_once(once, [] {
        AcnhLoaderLayout lay{};
        lay.module_base = static_cast<uint64_t>(kModuleBase);
        lay.thunk_base = static_cast<uint64_t>(kThunkBase);
        lay.thunk_size = kThunkSize;
        acnh_loader_set_layout(&lay);

        AcnhLoaderHost h{};
        h.data_root = nx::guarded<host_data_root>;
        h.game_root = nx::guarded<host_game_root>;
        h.setting = nx::guarded<host_setting>;
        h.log_line = nx::guarded<host_log_line>;
        h.show_fatal = host_show_fatal;
        h.exit_process = host_exit_process;
        h.backtrace = nx::guarded<host_backtrace>;
        h.commit = nx::guarded<host_commit>;
        h.vm_set = nx::guarded<host_vm_set>;
        h.memory_init = nx::guarded<host_memory_init>;
        h.kernel_init = nx::guarded<host_kernel_init>;
        h.set_tls_template = nx::guarded<host_set_tls_template>;
        h.create_main_thread = nx::guarded<host_create_main_thread>;
        h.current_cpu = nx::guarded<host_current_cpu>;
        h.system_tick = nx::guarded<host_system_tick>;
        h.game_module = nx::guarded<host_game_module>;
        h.game_longjmp = host_game_longjmp;
        h.game_set_variant = nx::guarded<host_game_set_variant>;
        h.after_init = nx::guarded<host_after_init>;
        h.sync_variant = nx::guarded<host_sync_variant>;
        h.sync_trace = nx::guarded<host_sync_trace>;
        acnh_loader_set_host(&h);
    });
}

}  // namespace

std::string log_file_path() {
    ensure_host();
    char buf[4096];
    size_t n = acnh_loader_log_file_path(buf, sizeof(buf));
    return std::string(buf, n < sizeof(buf) ? n : sizeof(buf) - 1);
}

std::string prev_log_file_path() {
    ensure_host();
    char buf[4096];
    size_t n = acnh_loader_prev_log_path(buf, sizeof(buf));
    return std::string(buf, n < sizeof(buf) ? n : sizeof(buf) - 1);
}

void log_flush() {
    ensure_host();
    acnh_loader_log_flush();
}

void log(const char* fmt, ...) {
    ensure_host();
    char buf[2048];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    acnh_loader_log(buf);
}

[[noreturn]] void fatal(const char* fmt, ...) {
    ensure_host();
    char buf[2048];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    acnh_loader_fatal(buf);
}

HleRegistrar::HleRegistrar(const char* name, HleFn fn) {
    ensure_host();
    acnh_loader_register_hle(name, reinterpret_cast<void (*)(AcnhCpu*)>(fn));
}

HookRegistrar::HookRegistrar(uint64_t offset, HleFn fn) {
    ensure_host();
    acnh_loader_register_hook(offset, reinterpret_cast<void (*)(AcnhCpu*)>(fn));
}

NX_GAME_API VariantRegistrar::VariantRegistrar(const char* module, const uint32_t* words, size_t count) {
    ensure_host();
    acnh_loader_register_variant(module, words, count);
}

HleFn hle_lookup(const char* name) {
    ensure_host();
    return reinterpret_cast<HleFn>(acnh_loader_hle_lookup(name));
}

uint64_t hle_address(const char* name) {
    ensure_host();
    return acnh_loader_hle_address(name);
}

uint64_t hle_address_or(const char* name, HleFn fallback) {
    ensure_host();
    return acnh_loader_hle_address_or(name, reinterpret_cast<void (*)(AcnhCpu*)>(fallback));
}

const char* hle_current_name() {
    ensure_host();
    return acnh_loader_hle_current_name();
}

const LoadedModule* module_at(uint64_t addr) {
    ensure_host();
    thread_local LoadedModule tl{};
    AcnhLoadedModule m{};
    if (!acnh_loader_module_at(addr, &m)) return nullptr;
    tl.info = reinterpret_cast<const ModuleInfo*>(m.info);
    tl.base = m.base;
    tl.size = m.size;
    return &tl;
}

std::string describe(uint64_t addr) {
    ensure_host();
    char buf[512];
    size_t n = acnh_loader_describe(addr, buf, sizeof(buf));
    return std::string(buf, n < sizeof(buf) ? n : sizeof(buf) - 1);
}

uint64_t find_symbol(const char* name) {
    ensure_host();
    return acnh_loader_find_symbol(name);
}

void load_modules(const ModuleInfo* const* mods, size_t count, const std::string& data_dir) {
    ensure_host();
#ifdef NX_GAME_DYNAMIC
    constexpr bool kDynamic = true;
#else
    constexpr bool kDynamic = false;
#endif
    acnh_loader_load_modules(reinterpret_cast<const AcnhModuleInfo* const*>(mods), count, data_dir.c_str(), kDynamic);
}

NX_GAME_API void call(CPU& c, uint64_t t) {
    acnh_loader_call(reinterpret_cast<AcnhCpu*>(&c), t);
}

NX_GAME_API void trace_sp(CPU& c, uint64_t pc) {
    acnh_loader_trace_sp(reinterpret_cast<AcnhCpu*>(&c), pc);
}

[[noreturn]] NX_GAME_API void unimpl(CPU& c, uint64_t pc, const char* what) {
    acnh_loader_unimpl(reinterpret_cast<AcnhCpu*>(&c), pc, what);
}

NX_GAME_API uint64_t mrs(CPU& c, uint32_t sysreg) {
    return acnh_loader_mrs(reinterpret_cast<AcnhCpu*>(&c), sysreg);
}

NX_GAME_API void msr(CPU& c, uint32_t sysreg, uint64_t value) {
    acnh_loader_msr(reinterpret_cast<AcnhCpu*>(&c), sysreg, value);
}

void boot() {
    ensure_host();
#ifdef NX_GAME_DYNAMIC
    constexpr bool kDynamic = true;
#else
    constexpr bool kDynamic = false;
#endif
    acnh_loader_boot(kDynamic, kRuntimeAbi);
}

}  // namespace nx

NX_GAME_API void nx_hook(nx::CPU& c, uint64_t pc) {
    acnh_loader_hook(reinterpret_cast<AcnhCpu*>(&c), pc);
}

#endif  // !NX_GAME_ABI_ONLY
