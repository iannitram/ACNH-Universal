/**
 * @file saves_wrapper.cpp
 * @brief Thin C-ABI shim forwarding `nx::saves::*` and `nx::user_*` calls to `crates/runtime/src/saves/`.
 *
 * Supplies the host callbacks (`data_root`, `log`, POSIX local-time conversion, and optional zlib raw
 * `inflate` for JKSV `.zip` save imports) to `acnh_saves_set_host`, and forwards save-directory,
 * backup, import/export, and resident profile queries in 1-line wrappers. Stateful `acc:u0`/`acc:u1`
 * and `IStorage` HIPC services live in `runtime/src/host/hle_account.cpp`.
 */
#include <ctime>
#include <mutex>
#include <string>
#include <vector>

#if defined(NX_HAVE_ZLIB)
#include <zlib.h>
#endif

#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "host/ffi_helpers.h"
#include "host/hle_account.h"
#include "host_guard.h"
#include "platform.h"
#include "saves.h"
#include "users.h"

namespace nx {

namespace {

size_t host_data_root(char* buf, size_t cap) { return ffi::copy_str_full_size(plat::data_root(), buf, cap); }

bool host_local_from_posix(int64_t posix, AcnhSavesLocalTime* out) {
    if (!out) return false;
    const time_t tt = time_t(posix);
    std::tm tm{};
#if defined(_WIN32)
    localtime_s(&tm, &tt);
#else
    localtime_r(&tt, &tm);
#endif
    out->year = tm.tm_year + 1900;
    out->month = tm.tm_mon + 1;
    out->day = tm.tm_mday;
    out->hour = tm.tm_hour;
    out->minute = tm.tm_min;
    out->second = tm.tm_sec;
    return true;
}

bool host_zip_inflate(const uint8_t* in_ptr, size_t in_len, uint8_t* out_ptr, size_t out_len, char* err_buf,
                      size_t err_cap) {
#if defined(NX_HAVE_ZLIB)
    z_stream z{};
    if (inflateInit2(&z, -MAX_WBITS) != Z_OK) {
        ffi::copy_str_full_size("zlib failed", err_buf, err_cap);
        return false;
    }
    z.next_in = const_cast<Bytef*>(reinterpret_cast<const Bytef*>(in_ptr));
    z.avail_in = uInt(in_len);
    z.next_out = reinterpret_cast<Bytef*>(out_ptr);
    z.avail_out = uInt(out_len);
    const int r = inflate(&z, Z_FINISH);
    const bool ok = r == Z_STREAM_END && z.total_out == out_len;
    inflateEnd(&z);
    if (!ok) ffi::copy_str_full_size("damaged zip file (inflate)", err_buf, err_cap);
    return ok;
#else
    (void)in_ptr, (void)in_len, (void)out_ptr, (void)out_len;
    ffi::copy_str_full_size("zip not supported in this build", err_buf, err_cap);
    return false;
#endif
}

void push_found_cb(const char* label, size_t label_len, const char* path, size_t path_len, void* ctx) {
    if (!ctx) return;
    auto* out = static_cast<std::vector<saves::Found>*>(ctx);
    out->push_back({std::string(label ? label : "", label_len), std::string(path ? path : "", path_len)});
}

UserInfo to_cpp_user(const AcnhUserInfo& u) { return {u.lo, u.hi, std::string(u.nickname)}; }

void push_user_cb(const AcnhUserInfo* u, void* ctx) {
    if (u && ctx) static_cast<std::vector<UserInfo>*>(ctx)->push_back(to_cpp_user(*u));
}

}  // namespace

void saves_ensure_host() {
    static std::once_flag once;
    std::call_once(once, [] {
        AcnhSavesHost host{};
        host.data_root = nx::guarded<host_data_root>;
        host.log = nx::guarded<ffi::host_log>;
        host.local_from_posix = nx::guarded<host_local_from_posix>;
        host.zip_inflate = nx::guarded<host_zip_inflate>;
        acnh_saves_set_host(&host);
    });
}

// ---- saves.h C++ -> Rust forwarders ----------------------------------------------------------------------------

namespace saves {

std::string save_dir() {
    saves_ensure_host();
    std::string out;
    acnh_saves_save_dir(ffi::assign_string_cb, &out);
    return out;
}
bool has_save() { return saves_ensure_host(), acnh_saves_has_save(); }
bool recover(std::string* error) {
    return saves_ensure_host(), acnh_saves_recover(error ? ffi::assign_string_cb : nullptr, error);
}
std::string last_modified() {
    saves_ensure_host();
    std::string out;
    acnh_saves_last_modified(ffi::assign_string_cb, &out);
    return out;
}
std::vector<Found> detect_emulator_saves() {
    saves_ensure_host();
    std::vector<Found> out;
    acnh_saves_detect_emulator_saves(push_found_cb, &out);
    return out;
}
bool looks_like_acnh_save(const std::string& dir, std::string* why) {
    return saves_ensure_host(),
           acnh_saves_looks_like_acnh_save(dir.c_str(), why ? ffi::assign_string_cb : nullptr, why);
}
bool import_save(const std::string& from, std::string* error, bool* changed) {
    return saves_ensure_host(),
           acnh_saves_import_save(from.c_str(), error ? ffi::assign_string_cb : nullptr, error, changed);
}
bool export_save(const std::string& to, std::string* written, std::string* error) {
    return saves_ensure_host(),
           acnh_saves_export_save(to.c_str(), written ? ffi::assign_string_cb : nullptr, written,
                                  error ? ffi::assign_string_cb : nullptr, error);
}
std::string backup_now(std::string* error, bool automatic) {
    saves_ensure_host();
    std::string out;
    acnh_saves_backup_now(automatic, ffi::assign_string_cb, &out, error ? ffi::assign_string_cb : nullptr, error);
    return out;
}
std::string backups_folder() {
    saves_ensure_host();
    std::string out;
    acnh_saves_backups_folder(ffi::assign_string_cb, &out);
    return out;
}
std::vector<std::string> list_backups() {
    saves_ensure_host();
    std::vector<std::string> out;
    acnh_saves_list_backups(ffi::push_string_cb, &out);
    return out;
}
bool restore_backup(const std::string& name, std::string* error, bool* changed) {
    return saves_ensure_host(),
           acnh_saves_restore_backup(name.c_str(), error ? ffi::assign_string_cb : nullptr, error, changed);
}

}  // namespace saves

// ---- users.h C++ -> Rust forwarders ----------------------------------------------------------------------------

std::vector<UserInfo> users_all() {
    saves_ensure_host();
    std::vector<UserInfo> out;
    acnh_users_all(push_user_cb, &out);
    return out;
}
bool user_find(uint64_t lo, uint64_t hi, UserInfo* out) {
    saves_ensure_host();
    AcnhUserInfo u{};
    if (!acnh_user_find(lo, hi, out ? &u : nullptr)) return false;
    if (out) *out = to_cpp_user(u);
    return true;
}
UserInfo user_create() {
    saves_ensure_host();
    AcnhUserInfo u{};
    return acnh_user_create(&u) ? to_cpp_user(u) : UserInfo{};
}
UserInfo user_boot() {
    saves_ensure_host();
    AcnhUserInfo u{};
    acnh_user_boot(&u);
    return to_cpp_user(u);
}
void user_opened(uint64_t lo, uint64_t hi) { saves_ensure_host(), acnh_user_opened(lo, hi); }
UserInfo user_last_opened() {
    saves_ensure_host();
    AcnhUserInfo u{};
    acnh_user_last_opened(&u);
    return to_cpp_user(u);
}
std::string user_save_dir(uint64_t lo, uint64_t hi) {
    saves_ensure_host();
    std::string out;
    acnh_user_save_dir(lo, hi, ffi::assign_string_cb, &out);
    return out;
}

}  // namespace nx
