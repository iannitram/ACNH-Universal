/**
 * @file services_host.cpp
 * @brief `AcnhServicesHost` callback wiring and stateful Horizon IPC service-object graphs (`set*`,
 *        `pctl*`, `lm`, `apm`, `aoc:u`, `hid`, `appletOE`, `nfp:user`, `nfc:user`).
 *
 * Separates the stateful host infrastructure (integer-indexed `EventState` and `IStorage` registries,
 * the 65-slot `AcnhServicesHost` C-ABI callback table, and the `sm:` `ServiceRegistrar` object hierarchies)
 * from the flat `NX_HLE` SDK symbol intercept table in `runtime/src/services_wrapper.cpp`.
 */
#include "host/services_host.h"

#include <algorithm>
#include <cstdint>
#include <cstring>
#include <deque>
#include <memory>
#include <mutex>
#include <string>
#include <unordered_map>
#include <vector>

#include <nx/env_flag.h>
#include <nx/game.h>
#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "config.h"
#include "game_clock.h"
#include "hle_ldn.h"
#include "host/ffi_helpers.h"
#include "host/services_movie_host.h"
#include "host_guard.h"
#include "ipc.h"
#include "kernel.h"
#include "language.h"
#include "nfp_host.h"
#include "platform.h"
#include "save_storage.h"
#include "users.h"

namespace nx {

namespace nvn {
void wait_submits_so_far(int mode);
void worker_finish();
bool cpu_read_after_write_backs(const uint8_t* addr, uint64_t size);
void album_capture(uint64_t texture, const std::string& stem);
void screenshot_save_rgba(const uint8_t* rgba, uint32_t width, uint32_t height, const std::string& stem);
}  // namespace nvn
namespace ui {
void ui_open_online();
}  // namespace ui
uint64_t texture_at_memory(uint64_t addr);
void textures_written(uint64_t addr, uint64_t size);

namespace services_detail {

namespace {

// ---- Host Event & Storage Registries ------------------------------------------------------------

std::mutex g_ev_lock;
std::unordered_map<uint32_t, std::shared_ptr<EventState>> g_events;
uint32_t g_next_ev_id = 1;

uint32_t register_event(std::shared_ptr<EventState> st) {
    std::lock_guard lk(g_ev_lock);
    const uint32_t id = g_next_ev_id++;
    g_events[id] = std::move(st);
    return id;
}

uint32_t event_handle_from_state(std::shared_ptr<EventState> st) {
    auto e = std::make_shared<KEvent>();
    e->state = std::move(st);
    return handle_add(e);
}

uint32_t event_handle_from_id(uint32_t id) {
    auto st = services_find_event(id);
    if (!st) st = std::make_shared<EventState>();
    return event_handle_from_state(std::move(st));
}

std::mutex g_stor_lock;
std::unordered_map<uint32_t, std::shared_ptr<Service>> g_storages;
uint32_t g_next_stor_id = 1;

uint32_t register_storage(std::shared_ptr<Service> s) {
    std::lock_guard lk(g_stor_lock);
    const uint32_t id = g_next_stor_id++;
    g_storages[id] = std::move(s);
    return id;
}

std::shared_ptr<Service> take_storage(uint32_t id) {
    std::lock_guard lk(g_stor_lock);
    auto it = g_storages.find(id);
    if (it == g_storages.end()) return nullptr;
    auto s = std::move(it->second);
    g_storages.erase(it);
    return s;
}

// ---- `AcnhServicesHost` Callback Adapters -------------------------------------------------------

bool host_is_handheld() { return config_is_handheld(); }
bool host_config_bool(const char* k, bool def) { return config_get_bool(k ? k : "", def); }
uint64_t host_desired_lang() { return desired_language(); }
uint64_t host_lang_for_enum(uint32_t e) { return pack_language_code(language_code_for_enum(e)); }

uint64_t host_monotonic_ns() { return plat::monotonic_ns(); }
void host_sleep_ns(int64_t ns) { plat::sleep_ns(ns); }
uint64_t host_wait_vblank() { return plat::wait_vblank(); }
uint64_t host_display_generation() { return plat::display_generation(); }
int host_display_refresh_hz() { return plat::display_refresh_hz(); }
void* host_create_window() { return plat::create_window(); }
void host_release_window(void* w) { plat::release_window(w); }
size_t host_game_root(char* out, size_t cap) { return ffi::copy_str_len(plat::game_root(), out, cap); }
size_t host_data_root(char* out, size_t cap) { return ffi::copy_str_len(plat::data_root(), out, cap); }
void host_rumble(float l, float h, uint32_t ms) { plat::rumble(l, h, ms); }
void host_wifi_multicast(bool on) {
#if defined(__ANDROID__)
    plat::wifi_multicast(on);
#else
    (void)on;
#endif
}

uint64_t host_kernel_alloc(uint64_t sz) { return kernel_alloc(sz); }
void host_mem_commit(uint64_t a, uint64_t s) { commit(a, s); }
void host_mem_decommit(uint64_t a, uint64_t s) { decommit(a, s); }
void host_vm_set(uint64_t a, uint64_t s, uint32_t t, uint32_t p) { vm_set(a, s, t, p); }
uint64_t host_heap_size() { return heap_size(); }
void host_get_mem_layout(uint64_t* out, size_t len) {
    if (!out || len < 8) return;
    out[0] = kAliasBase;
    out[1] = kAliasSize;
    out[2] = kHeapBase;
    out[3] = kHeapMax;
    out[4] = kAddressSpaceBase;
    out[5] = kAddressSpaceSize;
    out[6] = kStackBase;
    out[7] = kStackSize;
}
void host_get_game_info(uint64_t* sys_res, uint64_t* prog_id) {
    if (sys_res) *sys_res = game::kInfo.system_resource_size;
    if (prog_id) *prog_id = game::kInfo.program_id;
}

bool host_set_thread_core(uint32_t handle, int32_t core) {
    auto t = std::dynamic_pointer_cast<KThread>(handle_get(handle));
    if (!t) return false;
    t->core = core;
    return true;
}
bool host_get_transfer_mem(uint32_t handle, uint64_t* addr, uint64_t* size) {
    auto tm = std::dynamic_pointer_cast<KTransferMemory>(handle_get(handle));
    if (!tm) return false;
    if (addr) *addr = tm->addr;
    if (size) *size = tm->size;
    return true;
}

void host_event_signal(uint32_t id, bool signaled) {
    if (auto st = services_find_event(id)) st->signaled.store(signaled);
}
void host_notify_all() { notify_all(); }
void host_attach_system_event(void* cpu, uint64_t guest_ev, uint32_t ev_id) {
    if (cpu) services_attach_system_event_by_id(*static_cast<CPU*>(cpu), guest_ev, ev_id);
}

uint32_t host_user_create_storage(uint32_t ui, uint8_t* uid_out, size_t cap) {
    UserInfo u;
    if (ui == 1 || ui == 5) {
        u = user_create();
        log("am: playerSelect UserCreator -> %s", u.valid() ? u.nickname.c_str() : "no room (8 users)");
    } else if (ui == 0) {
        u = user_last_opened();
        log("am: playerSelect UserSelector -> %s", u.nickname.c_str());
    }
    if (u.valid() && uid_out && cap >= 16) {
        std::memcpy(uid_out, &u.lo, 8);
        std::memcpy(uid_out + 8, &u.hi, 8);
        user_opened(u.lo, u.hi);
        return 1;
    }
    return 0;
}
uint32_t host_preselected_user_storage() { return register_storage(preselected_user_storage()); }

void host_nvn_wait_finish() { nvn::wait_submits_so_far(0); }
void host_nvn_worker_finish() { nvn::worker_finish(); }
bool host_nvn_rawb(const uint8_t* p, uint64_t sz) { return nvn::cpu_read_after_write_backs(p, sz); }
void host_nvn_album_capture(uint64_t tex, const char* stem) { nvn::album_capture(tex, stem ? stem : ""); }
void host_nvn_screenshot_rgba(const uint8_t* rgba, uint32_t w, uint32_t h, const char* stem) {
    nvn::screenshot_save_rgba(rgba, w, h, stem ? stem : "");
}
uint64_t host_nvn_tex_at_mem(uint64_t addr) { return texture_at_memory(addr); }
void host_nvn_tex_written(uint64_t addr, size_t sz) { textures_written(addr, sz); }

size_t host_save_island_name(char* out, size_t cap) {
    return ffi::copy_str_len(save_storage::island_display_name(save_storage::device_dir(plat::data_root())), out, cap);
}

bool host_nfp_has_tag() { return nfp_host::has_tag(); }
uint32_t host_nfp_state() { return uint32_t(nfp_host::device_state()); }
void host_nfp_init() { nfp_host::on_initialize(); }
void host_nfp_fini() { nfp_host::on_finalize(); }
void host_nfp_start() { nfp_host::on_start_detection(); }
void host_nfp_stop() { nfp_host::on_stop_detection(); }
void host_nfp_mount() { nfp_host::on_mount(); }
void host_nfp_unmount() { nfp_host::on_unmount(); }
bool host_nfp_has_app() { return nfp_host::tag_has_application_area(); }
bool host_nfp_open_app(uint32_t id) { return nfp_host::on_open_application_area(id); }
bool host_nfp_read_app(void* out, uint32_t sz) { return nfp_host::read_application_area(out, sz); }
void host_nfp_write_app(const void* data, uint32_t sz) { nfp_host::write_application_area(data, sz); }
void host_nfp_fill_info(uint32_t kind, void* out) {
    switch (kind) {
        case 0: nfp_host::fill_tag_info(out); break;
        case 1: nfp_host::fill_model_info(out); break;
        case 2: nfp_host::fill_register_info(out); break;
        case 3: nfp_host::fill_register_info_private(out); break;
        case 4: nfp_host::fill_nfp_data(out); break;
        case 5: nfp_host::fill_common_info(out); break;
        case 6: nfp_host::fill_admin_info(out); break;
        default: break;
    }
}
size_t host_nfp_tag_path(char* out, size_t cap) { return ffi::copy_str_len(nfp_host::tag_path(), out, cap); }
void host_nfp_bind_ev(void* cpu, uint64_t ev, int32_t slot) {
    if (cpu) nfp_host::bind_system_event(*static_cast<CPU*>(cpu), ev, slot);
}
void host_nfp_sig_avail() { nfp_host::signal_availability(); }
void host_nfp_ensure(void* cpu) {
    if (cpu) nfp_host::ensure_nfc_services_ready(*static_cast<CPU*>(cpu));
}

bool host_ldn_wanted() {
    if (nx::env_flag("NX_LDN")) return true;
#if defined(NX_LAUNCHER_UI)
    return false;
#else
    return config_get("online.enabled", "0") == "1";
#endif
}
void host_time_refresh() { nx_time_refresh_shared_clocks(); }
void host_ui_open_online() { ui::ui_open_online(); }

void host_ldn_start() { link_host_start(); }
void host_ldn_stop() { link_stop(); }
int32_t host_ldn_scan(uint8_t* out, int32_t max, const uint8_t* filter) {
    return link_scan(reinterpret_cast<ldn::NetworkInfo*>(out), max, filter);
}
int32_t host_ldn_join(const uint8_t* bssid, const uint8_t* me, uint8_t* out_info) {
    ldn::NodeInfo node{};
    if (me) std::memcpy(&node, me, sizeof node);
    return link_join(bssid, &node, reinterpret_cast<ldn::NetworkInfo*>(out_info));
}
uint32_t host_ldn_local_addr() { return local_address(); }
size_t host_ldn_island_name(const uint8_t* info, char* out, size_t cap) {
    return ffi::copy_str_len(ldn_island_name(*reinterpret_cast<const ldn::NetworkInfo*>(info)), out, cap);
}
void host_vsock_reset() { vsock_reset(); }

}  // namespace

uint32_t services_create_event(bool signaled) {
    auto st = std::make_shared<EventState>();
    st->signaled.store(signaled);
    return register_event(std::move(st));
}

std::shared_ptr<EventState> services_find_event(uint32_t id) {
    std::lock_guard lk(g_ev_lock);
    auto it = g_events.find(id);
    return it == g_events.end() ? nullptr : it->second;
}

void services_attach_os_system_event(CPU& c, uint64_t guest_ev, std::shared_ptr<EventState> st) {
    auto r = std::make_shared<KEvent>(), w = std::make_shared<KEvent>();
    r->state = w->state = std::move(st);
    const uint32_t hr = handle_add(r), hw = handle_add(w);
    static const uint64_t attach =
        find_symbol("_ZN2nn2os17AttachSystemEventEPNS0_15SystemEventTypeEjbjbNS0_14EventClearModeE");
    uint64_t saved[8];
    for (int k = 0; k < 8; k++) saved[k] = c.x[k];
    c.x[0] = guest_ev, c.x[1] = hr, c.x[2] = 1, c.x[3] = hw, c.x[4] = 1, c.x[5] = 1;
    if (attach) call(c, attach);
    for (int k = 0; k < 8; k++) c.x[k] = saved[k];
}

void services_attach_system_event_by_id(CPU& c, uint64_t guest_ev, uint32_t ev_id) {
    auto st = services_find_event(ev_id);
    if (!st) st = std::make_shared<EventState>();
    services_attach_os_system_event(c, guest_ev, std::move(st));
}

void services_ensure_host() {
    static std::once_flag once;
    std::call_once(once, [] {
        AcnhServicesHost h{};
        h.log = nx::guarded<ffi::host_log>;
        h.config_is_handheld = nx::guarded<host_is_handheld>;
        h.config_get_bool = nx::guarded<host_config_bool>;
        h.desired_language = nx::guarded<host_desired_lang>;
        h.language_code_for_enum = nx::guarded<host_lang_for_enum>;
        h.monotonic_ns = nx::guarded<host_monotonic_ns>;
        h.sleep_ns = nx::guarded<host_sleep_ns>;
        h.wait_vblank = nx::guarded<host_wait_vblank>;
        h.display_generation = nx::guarded<host_display_generation>;
        h.display_refresh_hz = nx::guarded<host_display_refresh_hz>;
        h.create_window = nx::guarded<host_create_window>;
        h.release_window = nx::guarded<host_release_window>;
        h.game_root = nx::guarded<host_game_root>;
        h.data_root = nx::guarded<host_data_root>;
        h.rumble = nx::guarded<host_rumble>;
        h.wifi_multicast = nx::guarded<host_wifi_multicast>;
        h.kernel_alloc = nx::guarded<host_kernel_alloc>;
        h.mem_commit = nx::guarded<host_mem_commit>;
        h.mem_decommit = nx::guarded<host_mem_decommit>;
        h.vm_set = nx::guarded<host_vm_set>;
        h.heap_size = nx::guarded<host_heap_size>;
        h.get_mem_layout = nx::guarded<host_get_mem_layout>;
        h.get_game_info = nx::guarded<host_get_game_info>;
        h.set_thread_core = nx::guarded<host_set_thread_core>;
        h.get_transfer_memory = nx::guarded<host_get_transfer_mem>;
        h.event_create = nx::guarded<services_create_event>;
        h.event_signal = nx::guarded<host_event_signal>;
        h.notify_all = nx::guarded<host_notify_all>;
        h.attach_system_event = nx::guarded<host_attach_system_event>;
        h.user_create_storage = nx::guarded<host_user_create_storage>;
        h.preselected_user_storage = nx::guarded<host_preselected_user_storage>;
        h.nvn_wait_finish = nx::guarded<host_nvn_wait_finish>;
        h.nvn_worker_finish = nx::guarded<host_nvn_worker_finish>;
        h.nvn_cpu_read_after_write_backs = nx::guarded<host_nvn_rawb>;
        h.nvn_album_capture = nx::guarded<host_nvn_album_capture>;
        h.nvn_screenshot_save_rgba = nx::guarded<host_nvn_screenshot_rgba>;
        h.nvn_texture_at_memory = nx::guarded<host_nvn_tex_at_mem>;
        h.nvn_textures_written = nx::guarded<host_nvn_tex_written>;
        h.save_island_display_name = nx::guarded<host_save_island_name>;
        h.nfp_has_tag = nx::guarded<host_nfp_has_tag>;
        h.nfp_device_state = nx::guarded<host_nfp_state>;
        h.nfp_on_initialize = nx::guarded<host_nfp_init>;
        h.nfp_on_finalize = nx::guarded<host_nfp_fini>;
        h.nfp_on_start_detection = nx::guarded<host_nfp_start>;
        h.nfp_on_stop_detection = nx::guarded<host_nfp_stop>;
        h.nfp_on_mount = nx::guarded<host_nfp_mount>;
        h.nfp_on_unmount = nx::guarded<host_nfp_unmount>;
        h.nfp_tag_has_app_area = nx::guarded<host_nfp_has_app>;
        h.nfp_on_open_app_area = nx::guarded<host_nfp_open_app>;
        h.nfp_read_app_area = nx::guarded<host_nfp_read_app>;
        h.nfp_write_app_area = nx::guarded<host_nfp_write_app>;
        h.nfp_fill_info = nx::guarded<host_nfp_fill_info>;
        h.nfp_tag_path = nx::guarded<host_nfp_tag_path>;
        // Calls recompiled guest code (`C-unwind` in Rust), so `LongJmp` must propagate unwrapped.
        h.nfp_bind_system_event = host_nfp_bind_ev;
        h.nfp_signal_availability = nx::guarded<host_nfp_sig_avail>;
        h.nfp_ensure_ready = host_nfp_ensure;
        h.ldn_wanted = nx::guarded<host_ldn_wanted>;
        h.time_refresh_clocks = nx::guarded<host_time_refresh>;
        h.ui_open_online = nx::guarded<host_ui_open_online>;
        h.ldn_link_host_start = nx::guarded<host_ldn_start>;
        h.ldn_link_stop = nx::guarded<host_ldn_stop>;
        h.ldn_link_scan = nx::guarded<host_ldn_scan>;
        h.ldn_link_join = nx::guarded<host_ldn_join>;
        h.ldn_local_address = nx::guarded<host_ldn_local_addr>;
        h.ldn_island_name = nx::guarded<host_ldn_island_name>;
        h.vsock_reset = nx::guarded<host_vsock_reset>;
        h.movie_codec_open = nx::guarded<host_movie_open>;
        h.movie_codec_close = nx::guarded<host_movie_close>;
        h.movie_codec_decode_video = nx::guarded<host_movie_decode_video>;
        h.movie_codec_decode_audio = nx::guarded<host_movie_decode_audio>;
        acnh_services_set_host(&h);
    });
}

// ---- Horizon `sm:` IPC Service Registrars (`set`, `pctl`, `lm`, `apm`, `aoc:u`, `hid`, `appletOE`, `nfp`/`nfc`) ----

namespace {

std::shared_ptr<Service> make_svc(const char* name, std::function<void(Service&)> setup = {}) {
    services_ensure_host();
    auto s = std::make_shared<Service>(name);
    if (setup) setup(*s);
    return s;
}

std::shared_ptr<Service> make_set_service(const char* name) {
    return make_svc(name, [](Service& s) {
        s.cmds[0] = [](IpcCtx& c) { c.push<uint64_t>(acnh_svc_set_desired_language()); return 0u; };
        s.cmds[1] = [](IpcCtx& c) {
            const Buffer out = c.out_buf(0);
            c.push<int32_t>(acnh_svc_set_push_available_languages(out.addr, out.size));
            return 0u;
        };
        s.cmds[2] = [](IpcCtx& c) {
            c.push<uint64_t>(acnh_svc_set_language_code_for_enum(c.arg<uint32_t>(0)));
            return 0u;
        };
        s.cmds[3] = [](IpcCtx& c) { c.push<int32_t>(acnh_svc_set_language_count()); return 0u; };
        s.cmds[4] = [](IpcCtx& c) { c.push<int32_t>(acnh_svc_set_region_code()); return 0u; };
        s.cmds[5] = s.cmds[1];
        s.cmds[6] = s.cmds[3];
    });
}

ServiceRegistrar r_set("set", [] { return make_set_service("set"); });
ServiceRegistrar r_set_sys("set:sys", [] { return make_set_service("set:sys"); });
ServiceRegistrar r_set_u("set:u", [] { return make_set_service("set:u"); });

std::shared_ptr<Service> parental_control() {
    return make_svc("IParentalControlService", [](Service& s) {
        s.cmds[1403] = [](IpcCtx& c) { c.push<uint8_t>(0); return 0u; };
        s.cmds[1001] = [](IpcCtx&) { return 0u; };
        // IsFreeCommunicationAvailable (4.0.0+, #726): ACNH polls cmd 1018 every frame; handling it directly
        // avoids the generic unimplemented-command stub lock and allocation on the hot frame path.
        s.cmds[1018] = [](IpcCtx&) { return 0u; };
    });
}

void mount_pctl(Service& s) {
    s.cmds[0] = [](IpcCtx& c) { c.push_object(parental_control()); return 0u; };
    s.cmds[1] = [](IpcCtx& c) { c.push_object(parental_control()); return 0u; };
}

ServiceRegistrar r_pctl("pctl", [] { return make_svc("pctl", mount_pctl); });
ServiceRegistrar r_pctl_s("pctl:s", [] { return make_svc("pctl:s", mount_pctl); });
ServiceRegistrar r_pctl_a("pctl:a", [] { return make_svc("pctl:a", mount_pctl); });
ServiceRegistrar r_pctl_r("pctl:r", [] { return make_svc("pctl:r", mount_pctl); });

ServiceRegistrar r_lm("lm", [] {
    return make_svc("lm", [](Service& s) {
        s.cmds[0] = [](IpcCtx& c) { c.push_object(make_svc("ILogger")); return 0u; };
    });
});

ServiceRegistrar r_apm("apm", [] {
    return make_svc("apm", [](Service& s) {
        s.cmds[0] = [](IpcCtx& c) { c.push_object(make_svc("ISession")); return 0u; };
        s.cmds[1] = [](IpcCtx& c) { c.push<uint32_t>(acnh_svc_apm_performance_mode()); return 0u; };
    });
});

ServiceRegistrar r_aoc("aoc:u", [] {
    return make_svc("aoc:u", [](Service& s) {
        s.cmds[2] = [](IpcCtx& c) { c.push<uint32_t>(0); return 0u; };
        s.cmds[3] = [](IpcCtx& c) { c.push<uint32_t>(0); return 0u; };
        s.cmds[7] = [](IpcCtx& c) { c.push<uint32_t>(0); return 0u; };
        s.cmds[8] = [](IpcCtx& c) {
            c.out_copy.push_back(event_handle_from_state(std::make_shared<EventState>()));
            return 0u;
        };
    });
});

ServiceRegistrar r_hid("hid", [] {
    return make_svc("hid", [](Service& s) {
        s.cmds[206] = [](IpcCtx& c) {
            const Buffer h = c.in_buf(0), v = c.in_buf(1);
            return acnh_svc_hid_send_vibration(h.addr, h.size, v.addr, v.size);
        };
    });
});

/** @brief `ILibraryAppletAccessor` stub handling `playerSelect` (`applet_id == 0x10`) for resident switching. */
std::shared_ptr<Service> am_library_applet(uint32_t applet_id, uint32_t /*mode*/) {
    struct State {
        uint32_t id;
        std::shared_ptr<EventState> done = std::make_shared<EventState>();
        std::shared_ptr<EventState> out_ready = std::make_shared<EventState>();
        std::shared_ptr<EventState> inter_ready = std::make_shared<EventState>();
        std::vector<std::vector<uint8_t>> in;
        std::deque<std::shared_ptr<Service>> out;
        bool started = false;
    };
    auto st = std::make_shared<State>();
    st->id = applet_id;
    return make_svc("ILibraryAppletAccessor", [st](Service& s) {
        s.cmds[0] = [st](IpcCtx& c) { c.out_copy.push_back(event_handle_from_state(st->done)); return 0u; };
        s.cmds[1] = [st](IpcCtx& c) { c.push<uint8_t>(st->started); return 0u; };
        s.cmds[10] = [st](IpcCtx&) {
            st->started = true;
            std::vector<uint8_t> out;
            if (st->id == 0x10 && !st->in.empty()) {
                out.resize(0x18);
                const size_t n =
                    acnh_svc_am_player_select(st->in.back().data(), st->in.back().size(), out.data(), out.size());
                out.resize(n);
            }
            st->out.push_back(make_storage(std::move(out)));
            st->out_ready->signaled.store(true);
            st->done->signaled.store(true);
            return 0u;
        };
        s.cmds[20] = [](IpcCtx&) { return 0u; };
        s.cmds[25] = [](IpcCtx&) { return 0u; };
        s.cmds[30] = [](IpcCtx&) { return 0u; };
        s.cmds[50] = [](IpcCtx&) { return 0u; };
        s.cmds[100] = [st](IpcCtx& c) {
            if (!c.in_services.empty())
                if (auto b = storage_blob(c.in_services[0])) st->in.push_back(*b);
            return 0u;
        };
        s.cmds[101] = [st](IpcCtx& c) {
            if (st->out.empty()) return 0x2A80u;
            c.push_object(st->out.front());
            st->out.pop_front();
            if (st->out.empty()) st->out_ready->signaled.store(false);
            return 0u;
        };
        s.cmds[102] = [](IpcCtx&) { return 0u; };
        s.cmds[103] = [](IpcCtx&) { return 0u; };
        s.cmds[104] = [](IpcCtx&) { return 0x2A80u; };
        s.cmds[105] = [st](IpcCtx& c) { c.out_copy.push_back(event_handle_from_state(st->out_ready)); return 0u; };
        s.cmds[106] = [st](IpcCtx& c) { c.out_copy.push_back(event_handle_from_state(st->inter_ready)); return 0u; };
        s.cmds[110] = [](IpcCtx& c) { c.push<uint8_t>(0); return 0u; };
        s.cmds[150] = [](IpcCtx&) { return 0u; };
    });
}

ServiceRegistrar reg_applet_oe("appletOE", [] {
    return make_svc("appletOE", [](Service& s) {
        s.cmds[0] = [](IpcCtx& c) {
            c.push_object(make_svc("IApplicationProxy", [](Service& p) {
                p.cmds[0] = [](IpcCtx& c) {
                    c.push_object(make_svc("ICommonStateGetter", [](Service& g) {
                        g.cmds[0] = [](IpcCtx& c) {
                            c.out_copy.push_back(event_handle_from_id(acnh_svc_am_get_message_event()));
                            return 0u;
                        };
                        g.cmds[1] = [](IpcCtx& c) {
                            uint32_t msg = 0;
                            const uint32_t rc = acnh_svc_am_receive_message(&msg);
                            if (rc == 0) c.push<uint32_t>(msg);
                            return rc;
                        };
                        g.cmds[5] = [](IpcCtx& c) { c.push<uint8_t>(acnh_svc_am_get_operation_mode()); return 0u; };
                        g.cmds[6] = [](IpcCtx& c) { c.push<uint32_t>(acnh_svc_apm_performance_mode()); return 0u; };
                        g.cmds[9] = [](IpcCtx& c) { c.push<uint8_t>(1); return 0u; };
                        g.cmds[60] = [](IpcCtx& c) {
                            uint32_t w = 0, h = 0;
                            acnh_svc_am_get_default_display_resolution(&w, &h);
                            c.push<uint32_t>(w);
                            c.push<uint32_t>(h);
                            return 0u;
                        };
                        g.cmds[61] = [](IpcCtx& c) {
                            c.out_copy.push_back(event_handle_from_state(std::make_shared<EventState>()));
                            return 0u;
                        };
                        g.cmds[66] = [](IpcCtx&) { return 0u; };
                    }));
                    return 0u;
                };
                p.cmds[1] = [](IpcCtx& c) {
                    c.push_object(make_svc("ISelfController", [](Service& sc) {
                        sc.cmds[0] = [](IpcCtx&) { return 0u; };
                        sc.cmds[9] = [](IpcCtx& c) {
                            auto e = std::make_shared<EventState>();
                            e->signaled.store(true);
                            c.out_copy.push_back(event_handle_from_state(std::move(e)));
                            return 0u;
                        };
                        sc.cmds[40] = [](IpcCtx& c) { c.push<uint64_t>(1); return 0u; };
                        sc.cmds[62] = [](IpcCtx&) { return 0u; };
                        for (uint32_t cmd : {19u, 50u, 71u, 110u})
                            sc.cmds[cmd] = [](IpcCtx& c) {
                                c.out_copy.push_back(event_handle_from_state(std::make_shared<EventState>()));
                                return 0u;
                            };
                    }));
                    return 0u;
                };
                p.cmds[2] = [](IpcCtx& c) {
                    c.push_object(make_svc("IWindowController", [](Service& w) {
                        w.cmds[1] = [](IpcCtx& c) { c.push<uint64_t>(0x51); return 0u; };
                    }));
                    return 0u;
                };
                p.cmds[3] = [](IpcCtx& c) { c.push_object(make_svc("IAudioController")); return 0u; };
                p.cmds[4] = [](IpcCtx& c) { c.push_object(make_svc("IDisplayController")); return 0u; };
                p.cmds[10] = [](IpcCtx& c) { c.push_object(make_svc("IProcessWindingController")); return 0u; };
                p.cmds[11] = [](IpcCtx& c) {
                    c.push_object(make_svc("ILibraryAppletCreator", [](Service& lac) {
                        lac.cmds[0] = [](IpcCtx& c) {
                            c.push_object(am_library_applet(c.arg<uint32_t>(0), c.arg<uint32_t>(4)));
                            return 0u;
                        };
                        lac.cmds[1] = [](IpcCtx&) { return 0u; };
                        lac.cmds[2] = [](IpcCtx& c) { c.push<uint8_t>(0); return 0u; };
                        lac.cmds[10] = [](IpcCtx& c) {
                            const int64_t n = c.arg<int64_t>(0);
                            c.push_object(
                                make_storage(std::vector<uint8_t>(n > 0 && n < (1 << 24) ? size_t(n) : 0, 0)));
                            return 0u;
                        };
                        lac.cmds[11] = [](IpcCtx& c) {
                            c.push_object(make_storage(std::vector<uint8_t>()));
                            return 0u;
                        };
                    }));
                    return 0u;
                };
                p.cmds[20] = [](IpcCtx& c) {
                    c.push_object(make_svc("IApplicationFunctions", [](Service& af) {
                        af.cmds[1] = [](IpcCtx& c) {
                            const uint32_t id = acnh_svc_am_pop_launch_parameter(c.arg<uint32_t>(0));
                            auto s = take_storage(id);
                            if (!s) return 0x2A80u;
                            c.push_object(std::move(s));
                            return 0u;
                        };
                        af.cmds[20] = [](IpcCtx& c) { c.push<uint64_t>(0); return 0u; };
                        af.cmds[21] = [](IpcCtx& c) { c.push<uint64_t>(acnh_svc_set_desired_language()); return 0u; };
                        af.cmds[40] = [](IpcCtx& c) { c.push<uint8_t>(0); return 0u; };
                        af.cmds[50] = [](IpcCtx& c) { c.push<uint64_t>(0x1234); c.push<uint64_t>(0x5678); return 0u; };
                        af.cmds[130] = [](IpcCtx& c) {
                            c.out_copy.push_back(event_handle_from_state(std::make_shared<EventState>()));
                            return 0u;
                        };
                        af.cmds[210] = [](IpcCtx& c) {
                            static std::shared_ptr<EventState> ev = std::make_shared<EventState>();
                            c.out_copy.push_back(event_handle_from_state(ev));
                            return 0u;
                        };
                    }));
                    return 0u;
                };
                p.cmds[1000] = [](IpcCtx& c) { c.push_object(make_svc("IDebugFunctions")); return 0u; };
            }));
            return 0u;
        };
    });
});

uint32_t nfp_ipc_push_event(IpcCtx& c, int slot) {
    auto state = std::make_shared<EventState>();
    auto ev = std::make_shared<KEvent>();
    ev->state = state;
    nfp_host::set_event_slot(slot, state);
    c.out_copy.push_back(handle_add(ev));
    if (slot == 0) nfp_host::sync_activate_event_after_attach();
    if (slot == 2) nfp_host::signal_availability();
    return 0u;
}

ServiceRegistrar r_nfp_user("nfp:user", [] {
    return make_svc("nfp:user", [](Service& mgr) {
        mgr.cmds[0] = [](IpcCtx& c) {
            acnh_nfp_initialize(true);
            c.push_object(make_svc("nfp:IUser", [](Service& s) {
                s.cmds[0] = [](IpcCtx&) { return acnh_nfp_initialize(true); };
                s.cmds[1] = [](IpcCtx&) { return acnh_nfp_finalize(true); };
                s.cmds[2] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    const Buffer out = c.out_buf(0);
                    if (!out.addr || out.size < 8) return 115u | (10u << 9);
                    std::memset(reinterpret_cast<void*>(out.addr), 0, out.size);
                    st<uint64_t>(out.addr, nfp_host::kVirtualDeviceHandle);
                    c.push<uint32_t>(1);
                    return 0u;
                };
                s.cmds[3] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    nfp_host::on_start_detection();
                    return 0u;
                };
                s.cmds[4] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    nfp_host::on_stop_detection();
                    return 0u;
                };
                s.cmds[5] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    return acnh_nfp_mount(c.arg<uint32_t>(8), c.arg<uint32_t>(12), true);
                };
                s.cmds[6] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    return acnh_nfp_unmount();
                };
                s.cmds[7] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    return acnh_nfp_open_app_area(c.arg<uint32_t>(8));
                };
                s.cmds[8] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    const Buffer out = c.out_buf(0);
                    const uint32_t sz = uint32_t(std::min<uint64_t>(out.size, nfp_host::kApplicationAreaSize));
                    const uint32_t rc = acnh_nfp_get_app_area(out.addr, 0, sz);
                    if (rc == 0) c.push<uint32_t>(sz);
                    return rc;
                };
                s.cmds[9] = [](IpcCtx&) { return 0u; };
                s.cmds[10] = [](IpcCtx&) { return 0u; };
                s.cmds[11] = [](IpcCtx&) { return 0u; };
                s.cmds[12] = [](IpcCtx&) { return 115u | (128u << 9); };
                s.cmds[13] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    return acnh_nfp_fill_info_checked(0, c.out_buf(0).addr, true);
                };
                s.cmds[14] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    return acnh_nfp_fill_info_checked(2, c.out_buf(0).addr, false);
                };
                s.cmds[15] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    return acnh_nfp_fill_info_checked(5, c.out_buf(0).addr, false);
                };
                s.cmds[16] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    return acnh_nfp_fill_info_checked(1, c.out_buf(0).addr, false);
                };
                s.cmds[17] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    return acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0)) ? nfp_ipc_push_event(c, 0) : (115u | (64u << 9));
                };
                s.cmds[18] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    return acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0)) ? nfp_ipc_push_event(c, 1) : (115u | (64u << 9));
                };
                s.cmds[19] = [](IpcCtx& c) { c.push<uint32_t>(acnh_nfp_get_state(true)); return 0u; };
                s.cmds[20] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) {
                        c.push<uint32_t>(5);
                        return 115u | (64u << 9);
                    }
                    c.push<uint32_t>(acnh_nfp_get_device_state(true));
                    return 0u;
                };
                s.cmds[21] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    c.push<uint32_t>(nfp_host::kVirtualNpadId);
                    return 0u;
                };
                s.cmds[22] = [](IpcCtx& c) { c.push<uint32_t>(nfp_host::kApplicationAreaSize); return 0u; };
                s.cmds[23] = [](IpcCtx& c) { return nfp_ipc_push_event(c, 2); };
            }));
            return 0u;
        };
    });
});

ServiceRegistrar r_nfc_user("nfc:user", [] {
    return make_svc("nfc:user", [](Service& mgr) {
        mgr.cmds[0] = [](IpcCtx& c) {
            acnh_nfp_initialize(true);
            c.push_object(make_svc("nfc:IUser", [](Service& s) {
                s.cmds[400] = [](IpcCtx&) {
                    acnh_svc_nfc_ipc_set_init(true);
                    nfp_host::on_initialize();
                    return 0u;
                };
                s.cmds[401] = [](IpcCtx&) { acnh_svc_nfc_ipc_set_init(false); return 0u; };
                s.cmds[402] = [](IpcCtx& c) { c.push<uint32_t>(acnh_svc_nfc_ipc_is_init() ? 1u : 0u); return 0u; };
                s.cmds[403] = [](IpcCtx& c) { c.push<uint8_t>(1); return 0u; };
                s.cmds[404] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    const Buffer out = c.out_buf(0);
                    if (!out.addr || out.size < 8) return 115u | (10u << 9);
                    std::memset(reinterpret_cast<void*>(out.addr), 0, out.size);
                    st<uint64_t>(out.addr, nfp_host::kVirtualDeviceHandle);
                    c.push<uint32_t>(1);
                    return 0u;
                };
                s.cmds[405] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    c.push<uint32_t>(acnh_nfp_get_device_state(true));
                    return 0u;
                };
                s.cmds[406] = [](IpcCtx& c) {
                    if (!acnh_svc_nfc_ipc_is_init() || !acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0)))
                        return 115u | (64u << 9);
                    c.push<uint32_t>(nfp_host::kVirtualNpadId);
                    return 0u;
                };
                s.cmds[407] = [](IpcCtx& c) { return nfp_ipc_push_event(c, 2); };
                s.cmds[408] = [](IpcCtx& c) {
                    acnh_nfp_initialize(true);
                    if (!acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0))) return 115u | (64u << 9);
                    nfp_host::on_start_detection();
                    return 0u;
                };
                s.cmds[409] = [](IpcCtx&) {
                    if (!acnh_svc_nfc_ipc_is_init()) return 115u | (64u << 9);
                    nfp_host::on_stop_detection();
                    return 0u;
                };
                s.cmds[410] = [](IpcCtx& c) {
                    if (!acnh_svc_nfc_ipc_is_init() || !acnh_svc_nfp_ipc_handle_ok(c.arg<uint64_t>(0)))
                        return 115u | (64u << 9);
                    return acnh_nfp_fill_info_checked(0, c.out_buf(0).addr, true);
                };
                s.cmds[411] = [](IpcCtx& c) { return nfp_ipc_push_event(c, 0); };
                s.cmds[412] = [](IpcCtx& c) { return nfp_ipc_push_event(c, 1); };
            }));
            return 0u;
        };
    });
});

}  // namespace

}  // namespace services_detail
}  // namespace nx
