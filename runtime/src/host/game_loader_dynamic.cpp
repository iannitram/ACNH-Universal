/**
 * @file game_loader_dynamic.cpp
 * @brief Desktop dynamic game-library loader (`NX_GAME_DYNAMIC`: `libacnh_game.{so,dylib}` / `acnh_game.dll`).
 *
 * When `NX_GAME_FROM_FOLDER=ON`, the shipped player executable contains zero recompiled game code
 * (SPEC M14) and loads the user-prepared shared library from `<game_root>/game/<platform>/` at startup:
 *   1. Queries `acnh_files_library_level_problem` (`level_rule.rs`) before `dlopen` / `LoadLibraryExW`
 *      so an `x86-64-v3` (AVX2) library prepared on a newer hub is rejected with a clear message
 *      instead of crashing with `SIGILL` during static initialization on an `x86-64-v2` CPU.
 *   2. Verifies `nx_game_abi()` matches this player's `NX_GAME_ABI` (SHA-1 prefix of `nx/{cpu,module,runtime}.h`).
 *   3. On Windows PE/COFF (where a DLL cannot leave unresolved imports against the host `.exe` the way
 *      ELF `--export-dynamic` and Mach-O `-undefined dynamic_lookup` do), passes the 7 core runtime
 *      callbacks (`nx::call`, `nx::svc`, `nx::mrs`, `nx::msr`, `nx::unimpl`, `nx_hook`, `nx::trace_sp`)
 *      into the DLL's `nx_game_bind` table and registers any SpeedFix `--variant` patch words.
 */
#include "host/game_loader_dynamic.h"

#if defined(NX_GAME_DYNAMIC) && !defined(__ANDROID__)
#include <SDL3/SDL.h>

#include <cstdlib>
#include <cstring>
#include <string>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#else
#include <dlfcn.h>
#include <unistd.h>
#endif

#include <nx/game.h>
#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "host/ffi_helpers.h"
#include "platform.h"

#ifdef _WIN32
void nx_hook(nx::CPU& c, uint64_t pc);  // loader_wrapper.cpp
#endif

namespace nx::plat {

namespace {
#ifdef _WIN32
HMODULE g_game_lib = nullptr;
void* sym(const char* name) { return reinterpret_cast<void*>(GetProcAddress(g_game_lib, name)); }
#else
void* g_game_lib = nullptr;
void* sym(const char* name) { return dlsym(g_game_lib, name); }
#endif
using LongJmpFn = void (*)(uint64_t, uint64_t);
LongJmpFn g_game_longjmp = nullptr;
}  // namespace

/**
 * @brief Load and ABI-validate the prepared game shared library from `folder`.
 * @return Empty string on success, or a machine/human diagnostic reason on failure.
 */
std::string load_game(const std::string& folder) {
    nx::files_ensure_host();
    std::string lib;
    acnh_files_game_library_path(folder.c_str(), nx::game::kInfo.id, nx::ffi::assign_string_cb, &lib);

    std::string cpu;
    acnh_files_library_level_problem(lib.c_str(), nx::ffi::assign_string_cb, &cpu);
    if (!cpu.empty()) return cpu;

#ifdef _WIN32
    const int n = MultiByteToWideChar(CP_UTF8, 0, lib.c_str(), -1, nullptr, 0);
    std::wstring w(size_t(n), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, lib.c_str(), -1, w.data(), n);
    if (GetFileAttributesW(w.c_str()) == INVALID_FILE_ATTRIBUTES) return "missing " + lib;
    g_game_lib = LoadLibraryExW(w.c_str(), nullptr, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    if (!g_game_lib) return "LoadLibrary failed (" + std::to_string(GetLastError()) + "): " + lib;
#else
    if (access(lib.c_str(), R_OK) != 0) return "missing " + lib;
    g_game_lib = dlopen(lib.c_str(), RTLD_NOW | RTLD_LOCAL);
    if (!g_game_lib) return std::string("dlopen: ") + dlerror();
#endif

    auto abi = reinterpret_cast<const char* (*)()>(sym("nx_game_abi"));
    auto jmp = reinterpret_cast<LongJmpFn>(sym("nx_game_longjmp"));
    if (!abi || !jmp || !sym("nx_module_main") || !sym("nx_module_sdk")) return "not a game library: " + lib;
    if (std::strcmp(abi(), NX_GAME_ABI) != 0)
        return "abi " + std::string(abi()) + " (this ACNH Universal: " + NX_GAME_ABI + ")";

#ifdef _WIN32
    struct Api {
        void (*call)(nx::CPU&, uint64_t);
        void (*svc)(nx::CPU&, uint32_t, uint64_t);
        uint64_t (*mrs)(nx::CPU&, uint32_t);
        void (*msr)(nx::CPU&, uint32_t, uint64_t);
        void (*unimpl)(nx::CPU&, uint64_t, const char*);
        void (*hook)(nx::CPU&, uint64_t);
        void (*trace_sp)(nx::CPU&, uint64_t);
    } api = {&nx::call, &nx::svc, &nx::mrs, &nx::msr, &nx::unimpl, &nx_hook, &nx::trace_sp};
    auto bind = reinterpret_cast<void (*)(const void*, size_t)>(sym("nx_game_bind"));
    if (!bind) return "not a game library (no nx_game_bind): " + lib;
    bind(&api, sizeof api);
    if (auto variant = reinterpret_cast<size_t (*)(const char**, const uint32_t**)>(sym("nx_game_variant"))) {
        const char* module = nullptr;
        const uint32_t* words = nullptr;
        if (size_t wn = variant(&module, &words); wn && module && words) nx::VariantRegistrar(module, words, wn);
    }
#endif
    g_game_longjmp = jmp;
    return "";
}

/** @brief Toggle the SpeedFix `--variant` flag and 128-bit variant mask inside the loaded Windows DLL. */
void game_set_variant(bool on, uint64_t lo, uint64_t hi) {
#ifdef _WIN32
    if (auto set = reinterpret_cast<void (*)(bool, uint64_t, uint64_t)>(g_game_lib ? sym("nx_game_set_variant") : nullptr))
        set(on, lo, hi);
#else
    (void)on, (void)lo, (void)hi;
#endif
}

/** @brief Look up `nx_module_<name>` (`main`, `sdk`, `subsdk0`) inside the loaded game library. */
const nx::ModuleInfo* game_module(const char* name) {
    const std::string s = std::string("nx_module_") + name;
    return g_game_lib ? static_cast<const nx::ModuleInfo*>(sym(s.c_str())) : nullptr;
}

/**
 * @brief Throw `nx::LongJmp` from inside the game library's own C++ RTTI domain.
 *
 * On Windows/macOS/Linux with hidden visibility, throwing `nx::LongJmp` inside the shared library
 * ensures its `type_info` matches the `catch (const nx::LongJmp&)` clauses compiled into the
 * recompiled `setjmp` caller functions in that same shared library.
 */
[[noreturn]] void game_longjmp(uint64_t buf, uint64_t val) {
    g_game_longjmp(buf, val);
    std::abort();
}

/** @brief Load the game from `plat::game_root()` or show an SDL error dialog explaining the failure. */
bool load_game_or_explain() {
    const std::string why = load_game(game_root());
    if (why.empty()) return true;
    std::string msg;
    acnh_files_format_load_error(why.c_str(), nx::ffi::assign_string_cb, &msg);
    nx::log("platform: %s", why.c_str());
    SDL_ShowSimpleMessageBox(SDL_MESSAGEBOX_ERROR, nx::game::kInfo.title, msg.c_str(), nullptr);
    return false;
}

}  // namespace nx::plat
#endif
