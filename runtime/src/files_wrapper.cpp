/**
 * @file files_wrapper.cpp
 * @brief Thin C-ABI shim forwarding `nn::fs` and `nn::aoc` HLE calls to `crates/runtime/src/files/`.
 *
 * Translates guest AArch64 register conventions (`x0`..`x4`) for Horizon's filesystem (`MountRom`,
 * `MountDeviceSaveData`, `OpenFile`, `ReadFile`, `WriteFile`, `ReadDirectory`, `Commit`, ...) and
 * add-on content (`CountAddOnContent`, `ListAddOnContent`) into `acnh_files_*` C-ABI calls.
 * Dynamic from-folder shared-library loading (`NX_GAME_DYNAMIC`) lives in
 * `runtime/src/host/game_loader_dynamic.cpp`.
 */
#include <algorithm>
#include <cstring>
#include <mutex>
#include <string>
#include <vector>

#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "config.h"
#include "host/ffi_helpers.h"
#include "host/game_loader_dynamic.h"
#include "host_guard.h"
#include "nookkit.h"
#include "platform.h"

namespace nx {

void discord_presence_file(const std::string& guest_path);
std::string glyph_override(const std::string& romfs_path);

namespace {

constexpr uint32_t kOk = 0;

size_t host_data_root(char* buf, size_t cap) { return ffi::copy_str_full_size(plat::data_root(), buf, cap); }
size_t host_game_root(char* buf, size_t cap) { return ffi::copy_str_full_size(plat::game_root(), buf, cap); }
int64_t host_current_thread_id() { return plat::current_thread_id(); }
uint64_t host_monotonic_ns() { return plat::monotonic_ns(); }
bool host_trace_enabled() { return g_trace; }
void host_discord_presence_file(const char* path) {
    if (path) discord_presence_file(path);
}
size_t host_glyph_override(const char* rel, char* buf, size_t cap) {
    if (!rel) return 0;
    const std::string g = glyph_override(rel);
    return g.empty() ? 0 : ffi::copy_str_full_size(g, buf, cap);
}
bool host_read_asset(const char* rel, void (*cb)(const uint8_t*, size_t, void*), void* ctx) {
#if defined(__ANDROID__)
    if (!rel || !cb) return false;
    std::string out;
    if (!plat::read_asset(rel, out)) return false;
    cb(reinterpret_cast<const uint8_t*>(out.data()), out.size(), ctx);
    return true;
#else
    (void)rel, (void)cb, (void)ctx;
    return false;
#endif
}

/**
 * @brief Guest `nn::fs::DirectoryEntry` writer state (`0x310` bytes per entry: `0x301` UTF-8 path,
 *        3-byte pad, `int8_t` entry type at `+0x304` [0 = dir, 1 = file], `int64_t` size at `+0x308`).
 */
struct DirWriteCtx {
    uint64_t base;
    int64_t index;
};

void dir_entry_cb(const char* name, size_t len, bool is_dir, int64_t size, void* ctx) {
    auto* w = static_cast<DirWriteCtx*>(ctx);
    const uint64_t out = w->base + uint64_t(w->index) * 0x310;
    std::memset(reinterpret_cast<void*>(out), 0, 0x310);
    if (name && len > 0) std::memcpy(reinterpret_cast<void*>(out), name, std::min<size_t>(len, 0x300));
    st<int8_t>(out + 0x304, is_dir ? 0 : 1);
    st<int64_t>(out + 0x308, size);
    w->index++;
}

// ---- nn::fs & nn::aoc HLE shims --------------------------------------------------------------------------------

void QueryMountRomCacheSize(CPU& c) { files_ensure_host(), st<uint64_t>(c.x[0], 0x1000), c.x[0] = kOk; }
void MountRom(CPU& c) { files_ensure_host(), c.x[0] = acnh_files_mount_rom(ffi::guest_cstr(c.x[0]).c_str()); }
void EnsureSaveData(CPU& c) {
    files_ensure_host();
    c.x[0] = acnh_files_ensure_save_data(ld<uint64_t>(c.x[0]), ld<uint64_t>(c.x[0] + 8));
}
void MountSaveData(CPU& c) {
    files_ensure_host();
    c.x[0] = acnh_files_mount_save_data(ffi::guest_cstr(c.x[0]).c_str(), ld<uint64_t>(c.x[1]), ld<uint64_t>(c.x[1] + 8));
}
void Unmount(CPU& c) { files_ensure_host(), c.x[0] = acnh_files_unmount(ffi::guest_cstr(c.x[0]).c_str()); }
void Commit(CPU& c) { files_ensure_host(), c.x[0] = acnh_files_commit(ffi::guest_cstr(c.x[0]).c_str()); }
void CommitMultiple(CPU& c) {
    files_ensure_host();
    std::string names;
    for (int k = 0; k < int(c.x[1]) && k < 8; k++)
        names += (k ? ", " : "") + ffi::guest_cstr(ld<uint64_t>(c.x[0] + 8ull * k));
    c.x[0] = acnh_files_commit(names.c_str());
}
void MountDeviceSaveData(CPU& c) {
    files_ensure_host(), c.x[0] = acnh_files_mount_device_save_data(ffi::guest_cstr(c.x[0]).c_str());
}
void GetDeviceSaveDataSize(CPU& c) {
    files_ensure_host();
    int64_t size = 0, journal = 0;
    const uint32_t rc = acnh_files_get_device_save_data_size(&size, &journal);
    if (c.x[0]) st<int64_t>(c.x[0], size);
    if (c.x[1]) st<int64_t>(c.x[1], journal);
    c.x[0] = rc;
}
void ExtendDeviceSaveData(CPU& c) {
    files_ensure_host(), c.x[0] = acnh_files_extend_device_save_data(int64_t(c.x[0]), int64_t(c.x[1]));
}
void GetSaveDataRestoreFlag(CPU& c) {
    if (c.x[0]) st<uint8_t>(c.x[0], 0);
    c.x[0] = kOk;
}
void SetPriorityOnCurrentThread(CPU&) {}
void EnableGlobalFileDataCache(CPU& c) { c.x[0] = kOk; }
void DisableGlobalFileDataCache(CPU& c) { c.x[0] = kOk; }

void CreateFile(CPU& c) {
    files_ensure_host(), c.x[0] = acnh_files_create_file(ffi::guest_cstr(c.x[0]).c_str(), int64_t(c.x[1]));
}
void DeleteFile(CPU& c) { files_ensure_host(), c.x[0] = acnh_files_delete_file(ffi::guest_cstr(c.x[0]).c_str()); }
void CreateDirectory(CPU& c) {
    files_ensure_host(), c.x[0] = acnh_files_create_directory(ffi::guest_cstr(c.x[0]).c_str());
}
void GetEntryType(CPU& c) {
    files_ensure_host();
    uint32_t et = 0;
    const uint32_t rc = acnh_files_get_entry_type(ffi::guest_cstr(c.x[1]).c_str(), &et);
    if (rc == kOk && c.x[0]) st<uint32_t>(c.x[0], et);
    c.x[0] = rc;
}
void OpenFile(CPU& c) {
    files_ensure_host();
    uint64_t h = 0;
    const uint32_t rc = acnh_files_open_file(ffi::guest_cstr(c.x[1]).c_str(), int32_t(c.x[2]), &h);
    if (rc == kOk && c.x[0]) st<uint64_t>(c.x[0], h);
    c.x[0] = rc;
}
void CloseFile(CPU& c) { files_ensure_host(), acnh_files_close_file(c.x[0]); }
void GetFileSize(CPU& c) {
    files_ensure_host();
    int64_t sz = 0;
    const uint32_t rc = acnh_files_get_file_size(c.x[1], &sz);
    if (rc == kOk && c.x[0]) st<int64_t>(c.x[0], sz);
    c.x[0] = rc;
}
void ReadFileOut(CPU& c) {
    files_ensure_host();
    uint64_t read_n = 0;
    const uint32_t rc =
        acnh_files_read_file(c.x[1], int64_t(c.x[2]), reinterpret_cast<uint8_t*>(c.x[3]), c.x[4], &read_n);
    if (rc == kOk && c.x[0]) st<uint64_t>(c.x[0], read_n);
    c.x[0] = rc;
}
void ReadFile(CPU& c) {
    files_ensure_host();
    c.x[0] = acnh_files_read_file(c.x[0], int64_t(c.x[1]), reinterpret_cast<uint8_t*>(c.x[2]), c.x[3], nullptr);
}
void WriteFile(CPU& c) {
    files_ensure_host();
    c.x[0] = acnh_files_write_file(c.x[0], int64_t(c.x[1]), reinterpret_cast<const uint8_t*>(c.x[2]), c.x[3]);
}
void FlushFile(CPU& c) { files_ensure_host(), c.x[0] = acnh_files_flush_file(c.x[0]); }

void OpenDirectory(CPU& c) {
    files_ensure_host();
    uint64_t h = 0;
    const uint32_t rc = acnh_files_open_directory(ffi::guest_cstr(c.x[1]).c_str(), int32_t(c.x[2]), &h);
    if (rc == kOk && c.x[0]) st<uint64_t>(c.x[0], h);
    c.x[0] = rc;
}
void ReadDirectory(CPU& c) {
    files_ensure_host();
    DirWriteCtx ctx{c.x[1], 0};
    int64_t n = 0;
    const uint32_t rc = acnh_files_read_directory(c.x[2], int64_t(c.x[3]), &n, dir_entry_cb, &ctx);
    if (rc == kOk && c.x[0]) st<int64_t>(c.x[0], n);
    c.x[0] = rc;
}
void GetDirectoryEntryCount(CPU& c) {
    files_ensure_host();
    int64_t n = 0;
    const uint32_t rc = acnh_files_get_directory_entry_count(c.x[1], &n);
    if (rc == kOk && c.x[0]) st<int64_t>(c.x[0], n);
    c.x[0] = rc;
}
void CloseDirectory(CPU& c) { files_ensure_host(), acnh_files_close_directory(c.x[0]); }

void OpenCacheStorageList(CPU& c) { st<uint64_t>(c.x[0], 1), c.x[0] = kOk; }
void ReadCacheStorageList(CPU& c) { st<int32_t>(c.x[0], 0), c.x[0] = kOk; }
void CloseCacheStorageList(CPU&) {}
void CreateCacheStorage(CPU& c) { c.x[0] = kOk; }
void DeleteCacheStorage(CPU& c) { c.x[0] = kOk; }
void MountCacheStorage(CPU& c) {
    files_ensure_host(), c.x[0] = acnh_files_mount_cache_storage(ffi::guest_cstr(c.x[0]).c_str(), int32_t(c.x[1]));
}

void CountAddOnContent(CPU& c) { files_ensure_host(), c.x[0] = acnh_files_count_aoc(); }
void ListAddOnContent(CPU& c) {
    files_ensure_host();
    c.x[0] = uint64_t(acnh_files_list_aoc(reinterpret_cast<int32_t*>(c.x[0]), int32_t(c.x[1]), int32_t(c.x[2])));
}
void QueryMountAddOnContentCacheSize(CPU& c) { st<uint64_t>(c.x[0], 0x1000), c.x[0] = kOk; }
void MountAddOnContent(CPU& c) {
    files_ensure_host(), c.x[0] = acnh_files_mount_aoc(ffi::guest_cstr(c.x[0]).c_str(), int32_t(c.x[1]));
}
void IsSaveDataExisting(CPU& c) { c.x[0] = 1; }
void SetFileSize(CPU& c) { files_ensure_host(), c.x[0] = acnh_files_set_file_size(c.x[0], int64_t(c.x[1])); }
void CleanDirectoryRecursively(CPU& c) {
    files_ensure_host(), c.x[0] = acnh_files_clean_directory_recursively(ffi::guest_cstr(c.x[0]).c_str());
}
void RenameDirectory(CPU& c) {
    files_ensure_host();
    c.x[0] = acnh_files_rename_directory(ffi::guest_cstr(c.x[0]).c_str(), ffi::guest_cstr(c.x[1]).c_str());
}
void DeleteDirectoryRecursively(CPU& c) {
    files_ensure_host(), c.x[0] = acnh_files_delete_directory_recursively(ffi::guest_cstr(c.x[0]).c_str());
}

}  // namespace

void files_ensure_host() {
    static std::once_flag once;
    std::call_once(once, [] {
        AcnhFilesHost host{};
        host.data_root = nx::guarded<host_data_root>;
        host.game_root = nx::guarded<host_game_root>;
        host.log = nx::guarded<ffi::host_log>;
        host.current_thread_id = nx::guarded<host_current_thread_id>;
        host.monotonic_ns = nx::guarded<host_monotonic_ns>;
        host.trace_enabled = nx::guarded<host_trace_enabled>;
        host.discord_presence_file = nx::guarded<host_discord_presence_file>;
        host.glyph_override = nx::guarded<host_glyph_override>;
        host.read_asset = nx::guarded<host_read_asset>;
        acnh_files_set_host(&host);
    });
}

NX_HLE("_ZN2nn2fs22QueryMountRomCacheSizeEPm", QueryMountRomCacheSize);
NX_HLE("_ZN2nn2fs19MountDeviceSaveDataEPKc", MountDeviceSaveData);
NX_HLE("_ZN2nn2fs21GetDeviceSaveDataSizeEPlS1_", GetDeviceSaveDataSize);
NX_HLE("_ZN2nn2fs20ExtendDeviceSaveDataEll", ExtendDeviceSaveData);
NX_HLE("_ZN2nn2fs22GetSaveDataRestoreFlagEPbPKc", GetSaveDataRestoreFlag);
NX_HLE("_ZN2nn2fs6CommitEPKPKci", CommitMultiple);
NX_HLE("_ZN2nn2fs6CommitEPKcRKNS0_12CommitOptionE", Commit);
NX_HLE("_ZN2nn2fs25CleanDirectoryRecursivelyEPKc", CleanDirectoryRecursively);
NX_HLE("_ZN2nn2fs15RenameDirectoryEPKcS2_", RenameDirectory);
NX_HLE("_ZN2nn2fs26SetPriorityOnCurrentThreadENS0_8PriorityE", SetPriorityOnCurrentThread);
NX_HLE("_ZN2nn2fs8MountRomEPKcPvm", MountRom);
NX_HLE("_ZN2nn2fs14EnsureSaveDataERKNS_7account3UidE", EnsureSaveData);
NX_HLE("_ZN2nn2fs13MountSaveDataEPKcRKNS_7account3UidE", MountSaveData);
NX_HLE("_ZN2nn2fs7UnmountEPKc", Unmount);
NX_HLE("_ZN2nn2fs10DeleteFileEPKc", DeleteFile);
NX_HLE("_ZN2nn2fs10CreateFileEPKcl", CreateFile);
NX_HLE("_ZN2nn2fs8OpenFileEPNS0_10FileHandleEPKci", OpenFile);
NX_HLE("_ZN2nn2fs11GetFileSizeEPlNS0_10FileHandleE", GetFileSize);
NX_HLE("_ZN2nn2fs15CreateDirectoryEPKc", CreateDirectory);
NX_HLE("_ZN2nn2fs12GetEntryTypeEPNS0_18DirectoryEntryTypeEPKc", GetEntryType);
NX_HLE("_ZN2nn2fs9CloseFileENS0_10FileHandleE", CloseFile);
NX_HLE("_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvm", ReadFileOut);
NX_HLE("_ZN2nn2fs8ReadFileENS0_10FileHandleElPvm", ReadFile);
NX_HLE("_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvmRKNS0_11WriteOptionE", WriteFile);
NX_HLE("_ZN2nn2fs9FlushFileENS0_10FileHandleE", FlushFile);
NX_HLE("_ZN2nn2fs25EnableGlobalFileDataCacheEPvm", EnableGlobalFileDataCache);
NX_HLE("_ZN2nn2fs26DisableGlobalFileDataCacheEv", DisableGlobalFileDataCache);
NX_HLE("_ZN2nn2fs6CommitEPKc", Commit);
NX_HLE("_ZN2nn2fs13OpenDirectoryEPNS0_15DirectoryHandleEPKci", OpenDirectory);
NX_HLE("_ZN2nn2fs13ReadDirectoryEPlPNS0_14DirectoryEntryENS0_15DirectoryHandleEl", ReadDirectory);
NX_HLE("_ZN2nn2fs14CloseDirectoryENS0_15DirectoryHandleE", CloseDirectory);
NX_HLE("_ZN2nn2fs22GetDirectoryEntryCountEPlNS0_15DirectoryHandleE", GetDirectoryEntryCount);
NX_HLE("_ZN2nn2fs20OpenCacheStorageListEPNS0_22CacheStorageListHandleE", OpenCacheStorageList);
NX_HLE("_ZN2nn2fs20ReadCacheStorageListEPiPNS0_16CacheStorageInfoENS0_22CacheStorageListHandleEi", ReadCacheStorageList);
NX_HLE("_ZN2nn2fs21CloseCacheStorageListENS0_22CacheStorageListHandleE", CloseCacheStorageList);
NX_HLE("_ZN2nn2fs18CreateCacheStorageEill", CreateCacheStorage);
NX_HLE("_ZN2nn2fs18DeleteCacheStorageEi", DeleteCacheStorage);
NX_HLE("_ZN2nn2fs17MountCacheStorageEPKci", MountCacheStorage);
NX_HLE("_ZN2nn2fs8MountRomEPKc", MountRom);
NX_HLE("_ZN2nn3aoc17CountAddOnContentEv", CountAddOnContent);
NX_HLE("_ZN2nn3aoc16ListAddOnContentEPiii", ListAddOnContent);
NX_HLE("_ZN2nn2fs31QueryMountAddOnContentCacheSizeEPmi", QueryMountAddOnContentCacheSize);
NX_HLE("_ZN2nn2fs17MountAddOnContentEPKciPvm", MountAddOnContent);
NX_HLE("_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvmRKNS0_10ReadOptionE", ReadFileOut);
NX_HLE("_ZN2nn2fs18IsSaveDataExistingERKNS_7account3UidE", IsSaveDataExisting);
NX_HLE("_ZN2nn2fs11SetFileSizeENS0_10FileHandleEl", SetFileSize);
NX_HLE("_ZN2nn2fs26DeleteDirectoryRecursivelyEPKc", DeleteDirectoryRecursively);

// ---- Pure 1-line C++ -> Rust filesystem forwarders -------------------------------------------------------------

void log_recent_files() { files_ensure_host(), acnh_files_log_recent(); }
void add_virtual_file(const std::string& path, std::string data) {
    files_ensure_host();
    acnh_files_add_virtual_file(path.c_str(), reinterpret_cast<const uint8_t*>(data.data()), data.size());
}
std::string read_game_file(const std::string& relative_to_romfs) {
    files_ensure_host();
    std::string out;
    acnh_files_read_game_file(relative_to_romfs.c_str(), ffi::assign_bytes_cb, &out);
    return out;
}
void mods_fetch() { files_ensure_host(), acnh_files_mods_fetch(); }
std::vector<std::string> romfs_mod_roots() {
    std::vector<std::string> out;
    acnh_files_romfs_mod_roots(ffi::push_string_cb, &out);
    return out;
}

}  // namespace nx
