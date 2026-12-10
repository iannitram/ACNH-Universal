/**
 * @file services_wrapper.cpp
 * @brief Thin C++ FFI forwarding layer and `NX_HLE` SDK intercept table for `crates/runtime/src/services/`.
 *
 * Bridges recompiled `nn::*` SDK calls (`bcat`, `ngc`, `ro`, `web`, `image::Jpeg*`, `album`, `pl`,
 * `vi`/`nv`, `nifm`/`socket`/`nsd`/`err`, `friends`, `nfp`/`nfc`/`hid::system`, and `ldn`) plus
 * internal runtime process/display/LDN helpers to `acnh_svc_*`, `acnh_hle_*`, `acnh_vi_*`,
 * `acnh_net_*`, `acnh_nfp_*`, and `acnh_ldn_*`.
 *
 * Stateful host components live in `runtime/src/host/`:
 *   - `services_host.{h,cpp}`: `AcnhServicesHost` callback table, `EventState`/`IStorage` registries,
 *     and `sm:` `ServiceRegistrar` trees (`set*`, `pctl*`, `lm`, `apm`, `aoc:u`, `hid`, `appletOE`, `nfp`/`nfc`).
 *   - `services_movie_host.{h,cpp}`: `libvpx`/`libvorbis` codec backend and guest `movie::Decoder` vtable.
 */
#include <cstdint>
#include <cstring>
#include <ctime>
#include <initializer_list>
#include <memory>
#include <string>

#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "hle_ldn.h"
#include "host/services_host.h"
#include "jpeg_size.h"
#include "kernel.h"
#include "nfp_host.h"
#include "platform.h"

namespace nx {

namespace nvn {
uint64_t guest_call(CPU& c, uint64_t fn, std::initializer_list<uint64_t> args);
}  // namespace nvn
void textures_written(uint64_t addr, uint64_t size);

namespace {

using services_detail::services_attach_os_system_event;
using services_detail::services_attach_system_event_by_id;
using services_detail::services_create_event;
using services_detail::services_ensure_host;

// ---- Shared HLE Result Stubs --------------------------------------------------------------------

void hle_ok(CPU& c) { c.x[0] = 0; }
void hle_no(CPU& c) { c.x[0] = 0; }
void hle_one(CPU& c) { c.x[0] = 1; }

// ---- nn::bcat (Background Content Asymmetric synchronized delivery: offline empty cache) --------

void hle_bcat_not_found(CPU& c) { c.x[0] = 122 | (30u << 9); }
void hle_bcat_no_net(CPU& c) { c.x[0] = 122 | (2u << 9); }
void hle_bcat_dir_read(CPU& c) { c.x[0] = acnh_hle_bcat_directory_read(c.x[1]); }
void hle_bcat_file_read(CPU& c) { c.x[0] = acnh_hle_bcat_file_read(c.x[1]); }
void hle_bcat_get_digest(CPU& c) { acnh_hle_bcat_get_digest(c.x[8]); }

NX_HLE("_ZN2nn4bcat10InitializeEv", hle_ok);
NX_HLE("_ZN2nn4bcat25MountDeliveryCacheStorageEv", hle_ok);
NX_HLE("_ZN2nn4bcat27UnmountDeliveryCacheStorageEv", hle_ok);
NX_HLE("_ZN2nn4bcat24RequestSyncDeliveryCacheEPNS0_21DeliveryCacheProgressE", hle_bcat_no_net);
NX_HLE("_ZN2nn4bcat22DeliveryCacheDirectory4OpenERKNS0_13DirectoryNameE", hle_bcat_not_found);
NX_HLE("_ZN2nn4bcat22DeliveryCacheDirectory4ReadEPiPNS0_27DeliveryCacheDirectoryEntryEi", hle_bcat_dir_read);
NX_HLE("_ZN2nn4bcat17DeliveryCacheFile4OpenERKNS0_13DirectoryNameERKNS0_8FileNameE", hle_bcat_not_found);
NX_HLE("_ZN2nn4bcat17DeliveryCacheFile4ReadEPmlPvm", hle_bcat_file_read);
NX_HLE("_ZN2nn4bcat17DeliveryCacheFile9GetDigestEv", hle_bcat_get_digest);

// ---- nn::ngc (ProfanityFilter: pass-through clean result without system wordlists) --------------

void hle_ngc_check(CPU& c) { c.x[0] = acnh_hle_ngc_check_words(c.x[1], c.x[4]); }
void hle_ngc_mask(CPU& c) { c.x[0] = acnh_hle_ngc_mask_words(c.x[1]); }

NX_HLE("_ZN2nn3ngc15ProfanityFilter10InitializeEPvmb", hle_ok);
NX_HLE("_ZN2nn3ngc15ProfanityFilter11SetMaskModeENS1_8MaskModeE", hle_ok);
NX_HLE("_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKDsm", hle_ngc_check);
NX_HLE("_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPDsj", hle_ngc_mask);

// ---- nn::ro (Dynamic NRO module loader stubs; static recompilation links modules ahead of time) -

void hle_ro_buf_size(CPU& c) { c.x[0] = acnh_hle_ro_get_buffer_size(c.x[0]); }
void hle_ro_load(CPU& c) { c.x[0] = acnh_hle_ro_load_module(); }

NX_HLE("_ZN2nn2ro10InitializeEv", hle_ok);
NX_HLE("_ZN2nn2ro8FinalizeEv", hle_ok);
NX_HLE("_ZN2nn2ro18RegisterModuleInfoEPNS0_16RegistrationInfoEPKv", hle_ok);
NX_HLE("_ZN2nn2ro20UnregisterModuleInfoEPNS0_16RegistrationInfoE", hle_ok);
NX_HLE("_ZN2nn2ro13GetBufferSizeEPmPKv", hle_ro_buf_size);
NX_HLE("_ZN2nn2ro10LoadModuleEPNS0_6ModuleEPKvPvmib", hle_ro_load);
NX_HLE("_ZN2nn2ro12UnloadModuleEPNS0_6ModuleE", hle_ok);

// ---- nn::web (Offline share applet dismissal) ---------------------------------------------------

void hle_web_share(CPU& c) { c.x[0] = acnh_hle_web_show_share_page(c.x[0]); }
NX_HLE("_ZN2nn3web13ShowSharePageEPNS0_20SharePageReturnValueERKNS0_16ShowSharePageArgE", hle_web_share);

// ---- nn::image::JpegEncoder / JpegDecoder (GPU write-back sync & CPU-decoded texture upload) ----

/**
 * @brief Ensure GPU render-target write-backs complete before the guest CPU reads pixel data for JPEG encoding,
 *        then delegate to the game's own recompiled `JpegEncoder::SetPixelData`.
 */
void hle_jpeg_set_pixel_data(CPU& c) {
    services_ensure_host();
    static const uint64_t real =
        find_symbol("_ZN2nn5image11JpegEncoder12SetPixelDataEPKvNS0_11PixelFormatERKNS0_9DimensionEi");
    acnh_hle_jpeg_set_pixel_data(c.x[1], c.x[3], int32_t(c.x[4]));
    call(c, real);
}
NX_HLE("_ZN2nn5image11JpegEncoder12SetPixelDataEPKvNS0_11PixelFormatERKNS0_9DimensionEi", hle_jpeg_set_pixel_data);

/**
 * @brief Run the guest's `JpegDecoder::Decode` and mark the destination memory dirty (`textures_written`).
 *
 * Happy Home Paradise clears a GPU texture target first and then decodes a saved JPEG straight into
 * that texture's backing guest memory on the CPU; without `textures_written`, the Vulkan texture
 * cache would keep presenting the blank GPU-cleared image instead of re-uploading the decoded photo.
 */
void hle_jpeg_decode(CPU& c) {
    static const uint64_t real = find_symbol("_ZN2nn5image11JpegDecoder6DecodeEPvmi");
    static const uint64_t dimension = find_symbol("_ZNK2nn5image11JpegDecoder20GetAnalyzedDimensionEv");
    const uint64_t pixels = c.x[1], buffer = c.x[2];
    const int32_t align = int32_t(c.x[3]);
    uint64_t size = buffer;
    if (dimension) {
        const uint64_t d = nvn::guest_call(c, dimension, {c.x[0]});
        const int32_t w = int32_t(uint32_t(d)), h = int32_t(uint32_t(d >> 32));
        if (w > 0 && h > 0 && w <= 8192 && h <= 8192) size = decoded_size(buffer, w, h, align);
    }
    call(c, real);
    static int logged = 0;
    if (logged++ < 8)
        log("jpeg: Decode %llu bytes (buffer %llu) at %llx: result %#x", (unsigned long long)size,
            (unsigned long long)buffer, (unsigned long long)pixels, uint32_t(c.x[0]));
    if (pixels && size && uint32_t(c.x[0]) == 0) textures_written(pixels, size);
}
NX_HLE("_ZN2nn5image11JpegDecoder6DecodeEPvmi", hle_jpeg_decode);

// ---- nn::album (In-game camera screenshot export to host filesystem) ----------------------------

void hle_album_save(CPU& c) {
    services_ensure_host();
    const std::time_t t = std::time(nullptr);
    char stamp[32];
    std::strftime(stamp, sizeof stamp, "%Y-%m-%d_%H-%M-%S", std::localtime(&t));
    c.x[0] = acnh_hle_album_save_screenshot(c.x[0], c.x[1], uint32_t(c.x[2]), stamp);
}
NX_HLE("_ZN2nn5album14SaveScreenshotEPKvmNS0_9ImageSizeENS0_17AlbumReportOptionE", hle_album_save);

// ---- nn::pl (Shared system fonts mapped into guest memory by `fonts_vi.rs`) ---------------------

void hle_pl_addr(CPU& c) { services_ensure_host(); c.x[0] = acnh_hle_pl_get_shared_font_address(uint32_t(c.x[0])); }
void hle_pl_size(CPU& c) { services_ensure_host(); c.x[0] = acnh_hle_pl_get_shared_font_size(uint32_t(c.x[0])); }
void hle_pl_get(CPU& c) { services_ensure_host(); c.x[0] = acnh_hle_pl_get_shared_font(c.x[0], c.x[1], int32_t(c.x[2])); }

NX_HLE("_ZN2nn2pl13GetSharedFontEPiPNS0_14SharedFontDataEiNS_8settings12LanguageCodeE", hle_pl_get);
NX_HLE("_ZN2nn2pl21RequestSharedFontLoadENS0_14SharedFontTypeE", hle_ok);
NX_HLE("_ZN2nn2pl22GetSharedFontLoadStateENS0_14SharedFontTypeE", hle_one);
NX_HLE("_ZN2nn2pl20GetSharedFontAddressENS0_14SharedFontTypeE", hle_pl_addr);
NX_HLE("_ZN2nn2pl17GetSharedFontSizeENS0_14SharedFontTypeE", hle_pl_size);

// ---- nn::vi & nv::* (Display, native window handle, and VSync event pacing) ---------------------

void hle_vi_open_display(CPU& c) { st<uint64_t>(c.x[0], kKernelBase - 0x1000); c.x[0] = 0; }
void hle_vi_create_layer(CPU& c) {
    void* w = plat::create_window();
    log("vi: layer created -> native window %p", w);
    plat::release_window(w);
    st<uint64_t>(c.x[0], kKernelBase - 0x2000);
    c.x[0] = 0;
}
void hle_vi_native_window(CPU& c) { st<uint64_t>(c.x[0], uint64_t(plat::create_window())); c.x[0] = 0; }
void hle_vi_vsync_event(CPU& c) {
    services_ensure_host();
    services_attach_system_event_by_id(c, c.x[0], acnh_vi_get_vsync_event_and_start());
    c.x[0] = 0;
}
void hle_nv_noop(CPU&) {}

NX_HLE("_ZN2nn2vi10InitializeEv", hle_ok);
NX_HLE("_ZN2nn2vi18OpenDefaultDisplayEPPNS0_7DisplayE", hle_vi_open_display);
NX_HLE("_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayE", hle_vi_create_layer);
NX_HLE("_ZN2nn2vi15GetNativeWindowEPPvPNS0_5LayerE", hle_vi_native_window);
NX_HLE("_ZN2nn2vi20GetDisplayVsyncEventEPNS_2os15SystemEventTypeEPNS0_7DisplayE", hle_vi_vsync_event);
NX_HLE("_ZN2nv20SetGraphicsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_", hle_nv_noop);
NX_HLE("_ZN2nv28SetGraphicsDevtoolsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_", hle_nv_noop);
NX_HLE("_ZN2nv18InitializeGraphicsEPvm", hle_nv_noop);

// ---- nn::nifm, nn::socket, nn::nsd, & nn::err (Network config, byte-order, and error logging) ---

void hle_net_avail(CPU& c) { services_ensure_host(); c.x[0] = acnh_net_is_network_available(); }
void hle_net_accepted(CPU& c) { services_ensure_host(); c.x[0] = acnh_net_is_any_internet_request_accepted(); }
void hle_net_proxy(CPU& c) { services_ensure_host(); c.x[0] = acnh_net_get_current_proxy_setting(c.x[0]); }
void hle_net_err_res(CPU& c) { services_ensure_host(); c.x[0] = acnh_net_handle_request_error(); }
void hle_net_resolve(CPU& c) { services_ensure_host(); c.x[0] = acnh_net_resolve_ex(c.x[0], c.x[1]); }
void hle_net_primary_ip(CPU& c) { services_ensure_host(); c.x[0] = acnh_net_get_current_primary_ip(c.x[0]); }
void hle_net_ip_cfg(CPU& c) {
    services_ensure_host();
    c.x[0] = acnh_net_get_current_ip_config_info(c.x[0], c.x[1], c.x[2], c.x[3], c.x[4]);
}
void hle_net_client_id(CPU& c) { c.x[0] = 1; }
void hle_net_htonl(CPU& c) { c.x[0] = bswap(uint32_t(c.x[0])); }
void hle_net_htons(CPU& c) { c.x[0] = bswap(uint16_t(c.x[0])); }
void hle_net_getaddrinfo(CPU& c) { c.x[0] = 4; }
void hle_net_freeaddrinfo(CPU& c) { c.x[0] = 0; }
void hle_net_gethostbyname(CPU& c) { c.x[0] = 0; }

void hle_err_show(CPU& c) {
    const uint64_t code = c.x[0];
    if (code <= 0xffffffffull && (code & 0x1ff) == 115) {
        log("nn::err::%s(%#llx) nfp error, virtual amiibo %s (lr %s)", hle_current_name(), (unsigned long long)code,
            nfp_host::has_tag() ? "loaded" : "not loaded", describe(c.x[30]).c_str());
        return;
    }
    if (std::strstr(hle_current_name(), "ErrorResultVariant") && code > 0xffffffffull) {
        const uint32_t words[4] = {ld<uint32_t>(code), ld<uint32_t>(code + 4), ld<uint32_t>(code + 8),
                                   ld<uint32_t>(code + 12)};
        log("nn::err::%s variant %08x %08x %08x %08x (lr %s)", hle_current_name(), words[0], words[1], words[2],
            words[3], describe(c.x[30]).c_str());
        return;
    }
    log("nn::err::%s(%#llx)", hle_current_name(), (unsigned long long)code);
}

NX_HLE("_ZN2nn4nifm10InitializeEv", hle_ok);
NX_HLE("_ZN2nn4nifm20SubmitNetworkRequestEv", hle_ok);
NX_HLE("_ZN2nn4nifm27SubmitNetworkRequestAndWaitEv", hle_ok);
NX_HLE("_ZN2nn4nifm22IsNetworkRequestOnHoldEv", hle_no);
NX_HLE("_ZN2nn4nifm20CancelNetworkRequestEv", hle_ok);
NX_HLE("_ZN2nn4nifm18IsNetworkAvailableEv", hle_net_avail);
NX_HLE("_ZN2nn4nifm31HandleNetworkRequestErrorResultEv", hle_net_err_res);
NX_HLE("_ZN2nn4nifm22GetCurrentProxySettingEPNS0_12ProxySettingE", hle_net_proxy);
NX_HLE("_ZN2nn4nifm19SetLocalNetworkModeEb", hle_ok);
NX_HLE("_ZN2nn4nifm11GetClientIdEv", hle_net_client_id);
NX_HLE("_ZN2nn4nifm30IsAnyForegroundRequestAcceptedEv", hle_net_accepted);
NX_HLE("_ZN2nn4nifm28IsAnyInternetRequestAcceptedENS0_8ClientIdE", hle_net_accepted);
NX_HLE("_ZN2nn4nifm26GetCurrentPrimaryIpAddressEP7in_addr", hle_net_primary_ip);
NX_HLE("_ZN2nn4nifm26GetCurrentPrimaryIpAddressEPNS_6socket6InAddrE", hle_net_primary_ip);
NX_HLE("_ZN2nn4nifm22GetCurrentIpConfigInfoEP7in_addrS2_S2_S2_S2_", hle_net_ip_cfg);
NX_HLE("_ZN2nn4nifm22GetCurrentIpConfigInfoEPNS_6socket6InAddrES3_S3_S3_S3_", hle_net_ip_cfg);
NX_HLE("_ZN2nn6socket10InitializeERKNS0_6ConfigE", hle_ok);
NX_HLE("_ZN2nn6socket10InitializeEPvmmi", hle_ok);
NX_HLE("_ZN2nn6socket8FinalizeEv", hle_ok);
NX_HLE("_ZN2nn6socket11GetAddrInfoEPKcS2_PKNS0_8AddrInfoEPPS3_", hle_net_getaddrinfo);
NX_HLE("_ZN2nn6socket11GetAddrInfoEPKcS2_PK8addrinfoPPS3_", hle_net_getaddrinfo);
NX_HLE("_ZN2nn6socket12FreeAddrInfoEPNS0_8AddrInfoE", hle_net_freeaddrinfo);
NX_HLE("_ZN2nn6socket12FreeAddrInfoEP8addrinfo", hle_net_freeaddrinfo);
NX_HLE("nnsocketGetHostByName", hle_net_gethostbyname);
NX_HLE("nnsocketGetHostByNameWithOptions", hle_net_gethostbyname);
NX_HLE("nnsocketResolverSetOption", hle_ok);
NX_HLE("nnsocketResolverGetOption", hle_ok);
NX_HLE("_ZN2nn6socket9InetHtonlEj", hle_net_htonl);
NX_HLE("_ZN2nn6socket9InetHtonsEt", hle_net_htons);
NX_HLE("_ZN2nn3nsd9ResolveExEPNS0_4FqdnERKS1_", hle_net_resolve);
NX_HLE("_ZN2nn3err9ShowErrorENS_6ResultE", hle_err_show);
NX_HLE("_ZN2nn3err9ShowErrorENS0_9ErrorCodeE", hle_err_show);
NX_HLE("_ZN2nn3err9ShowErrorERKNS0_18ErrorResultVariantE", hle_err_show);
NX_HLE("_ZN2nn3err9ShowErrorENS_6ResultERKNS0_15ResultBacktraceE", hle_err_show);
NX_HLE("_ZN2nn3err9ShowErrorENS_6ResultERKNS0_12ErrorContextE", hle_err_show);
NX_HLE("_ZN2nn3err9ShowErrorENS0_9ErrorCodeERKNS0_12ErrorContextE", hle_err_show);
NX_HLE("_ZN2nn3err9ShowErrorENS_6ResultERKNS0_16CallerIdentifierE", hle_err_show);
NX_HLE("_ZN2nn3err9ShowErrorENS_6ResultERKNS0_15ResultBacktraceERKNS0_16CallerIdentifierE", hle_err_show);
NX_HLE("_ZN2nn3err9ShowErrorENS_6ResultERKNS0_12ErrorContextERKNS0_16CallerIdentifierE", hle_err_show);
NX_HLE("_ZN2nn3err9ShowErrorENS0_9ErrorCodeERKNS0_16CallerIdentifierE", hle_err_show);
NX_HLE("_ZN2nn3err9ShowErrorENS0_9ErrorCodeERKNS0_12ErrorContextERKNS0_16CallerIdentifierE", hle_err_show);
NX_HLE("_ZN2nn3err20ShowApplicationErrorERKNS0_19ApplicationErrorArgE", hle_err_show);
NX_HLE("_ZN2nn3err15ShowSystemErrorERKNS0_14SystemErrorArgE", hle_err_show);

// ---- nn::friends (Friend list & Local/Online Play presence) -------------------------------------

void hle_friends_empty(CPU& c) { if (c.x[0]) st<int32_t>(c.x[0], 0); c.x[0] = 0; }
void hle_friends_reg_key(CPU& c) { if (c.x[0]) std::memset(reinterpret_cast<void*>(c.x[0]), 0, 0x40); c.x[0] = 0; }
void hle_friends_async_ev(CPU& c) {
    auto e = std::make_shared<EventState>();
    e->signaled.store(true);
    services_attach_os_system_event(c, c.x[1], std::move(e));
    c.x[0] = 0;
}
void hle_friends_get_list(CPU& c) {
    services_ensure_host();
    c.x[0] = acnh_hle_friends_get_list(c.x[0], c.x[1], c.x[2], int32_t(c.x[3]), int32_t(c.x[4]), c.x[5]);
}
void hle_friends_update(CPU& c) {
    services_ensure_host();
    c.x[0] = acnh_hle_friends_update_info(c.x[0], c.x[1], c.x[2], int32_t(c.x[3]));
}
void hle_friends_ensure(CPU& c) { services_ensure_host(); c.x[0] = acnh_hle_friends_ensure_available(); }
void hle_friends_online_ok(CPU& c) { services_ensure_host(); c.x[0] = acnh_hle_friends_online_ok(); }
void hle_friends_open(CPU& c) { services_ensure_host(); c.x[0] = acnh_hle_friends_declare_playing(true); }
void hle_friends_close(CPU& c) { services_ensure_host(); c.x[0] = acnh_hle_friends_declare_playing(false); }

NX_HLE("_ZN2nn7friends10InitializeEv", hle_ok);
NX_HLE("_ZN2nn7friends13GetFriendListEPiPNS0_6FriendERKNS_7account3UidEiiRKNS0_12FriendFilterE", hle_friends_get_list);
NX_HLE("_ZN2nn7friends18GetBlockedUserListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEii", hle_friends_empty);
NX_HLE("_ZN2nn7friends29GetPlayHistoryRegistrationKeyEPNS0_26PlayHistoryRegistrationKeyERKNS_7account3UidEb",
       hle_friends_reg_key);
NX_HLE("_ZN2nn7friends14AddPlayHistoryERKNS_7account3UidERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameESA_",
       hle_ok);
NX_HLE("_ZN2nn7friends28DeclareOpenOnlinePlaySessionERKNS_7account3UidE", hle_friends_open);
NX_HLE("_ZN2nn7friends29DeclareCloseOnlinePlaySessionERKNS_7account3UidE", hle_friends_close);
NX_HLE("_ZN2nn7friends16UpdateFriendInfoEPNS0_6FriendERKNS_7account3UidEPKNS3_23NetworkServiceAccountIdEi",
       hle_friends_update);
NX_HLE("_ZN2nn7friends25EnsureFriendListAvailableEPNS0_12AsyncContextERKNS_7account3UidE", hle_friends_ensure);
NX_HLE("_ZN2nn7friends12AsyncContext14GetSystemEventEPNS_2os11SystemEventE", hle_friends_async_ev);
NX_HLE("_ZN2nn7friends18ShowUserDetailInfoERKNS_7account3UidERKNS1_23NetworkServiceAccountIdERKNS0_15InAppScreenNameESA_",
       hle_friends_online_ok);
NX_HLE("_ZN2nn7friends25StartSendingFriendRequestERKNS_7account3UidERKNS1_23NetworkServiceAccountIdERKNS0_15InAppScreenNameESA_",
       hle_friends_online_ok);

// ---- nn::nfp, nn::nfc, & nn::hid::system NFC (Virtual Amiibo reader & application area) ---------

void hle_nfp_init(CPU& c) { services_ensure_host(); nfp_host::ensure_nfc_services_ready(c); c.x[0] = acnh_nfp_initialize(false); }
void hle_nfp_fini(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_finalize(false); }
void hle_nfp_init_sys(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_initialize(false); }
void hle_nfp_state(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_get_state(false); }
void hle_nfp_list(CPU& c) {
    services_ensure_host();
    nfp_host::ensure_nfc_services_ready(c);
    c.x[0] = acnh_nfp_list_devices(c.x[0], c.x[1], int32_t(c.x[2]));
}
void hle_nfp_dev_state(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_get_device_state(false); }
void hle_nfp_dev_state_out(CPU& c) {
    services_ensure_host();
    if (c.x[0]) st<uint32_t>(c.x[0], acnh_nfp_get_device_state(false));
    c.x[0] = 0;
}
void hle_nfp_attach_avail(CPU& c) { nfp_host::bind_system_event(c, c.x[0], 2); nfp_host::signal_availability(); c.x[0] = 0; }
void hle_nfp_attach_act(CPU& c) { nfp_host::bind_system_event(c, c.x[0], 0); nfp_host::sync_activate_event_after_attach(); c.x[0] = 0; }
void hle_nfp_attach_deact(CPU& c) { nfp_host::bind_system_event(c, c.x[0], 1); c.x[0] = 0; }
void hle_nfp_npad(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_get_npad_id(c.x[0], c.x[1]); }
void hle_nfp_start_det(CPU& c) { services_ensure_host(); acnh_nfp_initialize(false); nfp_host::on_start_detection(); c.x[0] = 0; }
void hle_nfp_stop_det(CPU& c) { nfp_host::on_stop_detection(); c.x[0] = 0; }
void hle_nfp_tag_info(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_fill_info_checked(0, c.x[0], true); }
void hle_nfp_mount_full(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_mount(uint32_t(c.x[1]), uint32_t(c.x[2]), true); }
void hle_nfp_mount_short(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_mount(uint32_t(c.x[1]), 0, false); }
void hle_nfp_unmount(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_unmount(); }
void hle_nfp_model(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_fill_info_checked(1, c.x[0], false); }
void hle_nfp_reg(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_fill_info_checked(2, c.x[0], false); }
void hle_nfp_reg_priv(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_fill_info_checked(3, c.x[0], false); }
void hle_nfp_all(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_fill_info_checked(4, c.x[0], false); }
void hle_nfp_set_all(CPU& c) {
    services_ensure_host();
    c.x[0] = (nfp_host::device_state() == nfp_host::DeviceState::TagMounted) ? 0u : (115u | (73u << 9));
}
void hle_nfp_common(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_fill_info_checked(5, c.x[0], false); }
void hle_nfp_admin(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_fill_info_checked(6, c.x[0], false); }
void hle_nfp_exists_app(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_exists_app_area(c.x[0]); }
void hle_nfp_open_app(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_open_app_area(uint32_t(c.x[1])); }
void hle_nfp_get_app(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_get_app_area(c.x[0], 0, uint32_t(c.x[1])); }
void hle_nfp_get_app_sz(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_get_app_area(c.x[0], c.x[1], uint32_t(c.x[3])); }
void hle_nfp_set_app(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_set_app_area(c.x[0], uint32_t(c.x[1])); }
void hle_nfp_set_app_sz(CPU& c) { services_ensure_host(); c.x[0] = acnh_nfp_set_app_area(c.x[1], uint32_t(c.x[2])); }
void hle_nfp_app_size(CPU& c) { if (c.x[0]) st<uint32_t>(c.x[0], nfp_host::kApplicationAreaSize); c.x[0] = 0; }
void hle_nfp_check_err(CPU& c) { c.x[0] = c.x[0] ? ld<uint32_t>(c.x[0]) : 0; }

NX_HLE("_ZN2nn3nfp10InitializeEv", hle_nfp_init);
NX_HLE("_ZN2nn3nfp8FinalizeEv", hle_nfp_fini);
NX_HLE("_ZN2nn3nfp16InitializeSystemEv", hle_nfp_init_sys);
NX_HLE("_ZN2nn3nfp14FinalizeSystemEv", hle_ok);
NX_HLE("_ZN2nn3nfp8GetStateEv", hle_nfp_state);
NX_HLE("_ZN2nn3nfp11ListDevicesEPNS0_12DeviceHandleEPii", hle_nfp_list);
NX_HLE("_ZN2nn3nfp14GetDeviceStateERKNS0_12DeviceHandleE", hle_nfp_dev_state);
NX_HLE("_ZN2nn3nfp14GetDeviceStateEPNS0_11DeviceStateERKNS0_12DeviceHandleE", hle_nfp_dev_state_out);
NX_HLE("_ZN2nn3nfp29AttachAvailabilityChangeEventEPNS_2os15SystemEventTypeE", hle_nfp_attach_avail);
NX_HLE("_ZN2nn3nfp19AttachActivateEventEPNS_2os15SystemEventTypeERKNS0_12DeviceHandleE", hle_nfp_attach_act);
NX_HLE("_ZN2nn3nfp21AttachDeactivateEventEPNS_2os15SystemEventTypeERKNS0_12DeviceHandleE", hle_nfp_attach_deact);
NX_HLE("_ZN2nn3nfp9GetNpadIdEPjRKNS0_12DeviceHandleE", hle_nfp_npad);
NX_HLE("_ZN2nn3nfp14StartDetectionERKNS0_12DeviceHandleE", hle_nfp_start_det);
NX_HLE("_ZN2nn3nfp13StopDetectionERKNS0_12DeviceHandleE", hle_nfp_stop_det);
NX_HLE("_ZN2nn3nfp10GetTagInfoEPNS0_7TagInfoERKNS0_12DeviceHandleE", hle_nfp_tag_info);
NX_HLE("_ZN2nn3nfp5MountERKNS0_12DeviceHandleENS0_9ModelTypeENS0_11MountTargetE", hle_nfp_mount_full);
NX_HLE("_ZN2nn3nfp5MountERKNS0_12DeviceHandleENS0_9ModelTypeE", hle_nfp_mount_short);
NX_HLE("_ZN2nn3nfp7UnmountERKNS0_12DeviceHandleE", hle_nfp_unmount);
NX_HLE("_ZN2nn3nfp12GetModelInfoEPNS0_9ModelInfoERKNS0_12DeviceHandleE", hle_nfp_model);
NX_HLE("_ZN2nn3nfp15GetRegisterInfoEPNS0_12RegisterInfoERKNS0_12DeviceHandleE", hle_nfp_reg);
NX_HLE("_ZN2nn3nfp15GetRegisterInfoEPNS0_19RegisterInfoPrivateERKNS0_12DeviceHandleE", hle_nfp_reg_priv);
NX_HLE("_ZN2nn3nfp6GetAllEPNS0_7NfpDataERKNS0_12DeviceHandleE", hle_nfp_all);
NX_HLE("_ZN2nn3nfp6SetAllERKNS0_12DeviceHandleERKNS0_7NfpDataE", hle_nfp_set_all);
NX_HLE("_ZN2nn3nfp13GetCommonInfoEPNS0_10CommonInfoERKNS0_12DeviceHandleE", hle_nfp_common);
NX_HLE("_ZN2nn3nfp12GetAdminInfoEPNS0_9AdminInfoERKNS0_12DeviceHandleE", hle_nfp_admin);
NX_HLE("_ZN2nn3nfp21ExistsApplicationAreaEPbRKNS0_12DeviceHandleE", hle_nfp_exists_app);
NX_HLE("_ZN2nn3nfp19OpenApplicationAreaERKNS0_12DeviceHandleEj", hle_nfp_open_app);
NX_HLE("_ZN2nn3nfp18GetApplicationAreaEPvjRKNS0_12DeviceHandleE", hle_nfp_get_app);
NX_HLE("_ZN2nn3nfp18GetApplicationAreaEPvPmRKNS0_12DeviceHandleEm", hle_nfp_get_app_sz);
NX_HLE("_ZN2nn3nfp18SetApplicationAreaEPKvjRKNS0_12DeviceHandleE", hle_nfp_set_app);
NX_HLE("_ZN2nn3nfp18SetApplicationAreaERKNS0_12DeviceHandleEPKvm", hle_nfp_set_app_sz);
NX_HLE("_ZN2nn3nfp5FlushERKNS0_12DeviceHandleE", hle_nfp_set_all);
NX_HLE("_ZN2nn3nfp7RestoreERKNS0_12DeviceHandleE", hle_nfp_set_all);
NX_HLE("_ZN2nn3nfp21GetApplicationAreaSizeEPjRKNS0_12DeviceHandleE", hle_nfp_app_size);
NX_HLE("_ZN2nn3nfc10InitializeEv", hle_nfp_init);
NX_HLE("_ZN2nn3nfc8FinalizeEv", hle_nfp_fini);
NX_HLE("_ZN2nn3nfc16InitializeSystemEv", hle_nfp_init_sys);
NX_HLE("_ZN2nn3nfc14FinalizeSystemEv", hle_ok);
NX_HLE("_ZN2nn3nfc8GetStateEv", hle_nfp_state);
NX_HLE("_ZN2nn3nfc11ListDevicesEPNS0_12DeviceHandleEPii", hle_nfp_list);
NX_HLE("_ZN2nn3nfc14GetDeviceStateERKNS0_12DeviceHandleE", hle_nfp_dev_state);
NX_HLE("_ZN2nn3nfc29AttachAvailabilityChangeEventEPNS_2os15SystemEventTypeE", hle_nfp_attach_avail);
NX_HLE("_ZN2nn3nfc19AttachActivateEventEPNS_2os15SystemEventTypeERKNS0_12DeviceHandleE", hle_nfp_attach_act);
NX_HLE("_ZN2nn3nfc21AttachDeactivateEventEPNS_2os15SystemEventTypeERKNS0_12DeviceHandleE", hle_nfp_attach_deact);
NX_HLE("_ZN2nn3nfc9GetNpadIdEPjRKNS0_12DeviceHandleE", hle_nfp_npad);
NX_HLE("_ZN2nn3nfc14StartDetectionERKNS0_12DeviceHandleENS0_11NfcProtocolE", hle_nfp_start_det);
NX_HLE("_ZN2nn3nfc14StartDetectionERKNS0_12DeviceHandleE", hle_nfp_start_det);
NX_HLE("_ZN2nn3nfc13StopDetectionERKNS0_12DeviceHandleE", hle_nfp_stop_det);
NX_HLE("_ZN2nn3nfc10GetTagInfoEPNS0_7TagInfoERKNS0_12DeviceHandleE", hle_nfp_tag_info);
NX_HLE("_ZN2nn3nfc12IsNfcEnabledEv", hle_one);
NX_HLE("_ZN2nn3nfp6detail10CheckErrorERKNS_6ResultE", hle_nfp_check_err);
NX_HLE("_ZN2nn3nfc6detail10CheckErrorERKNS_6ResultE", hle_nfp_check_err);

void hle_hid_nfc_abs(CPU& c) { c.x[0] = acnh_hid_nfc_get_abstracted_pad_id(c.x[0], uint32_t(c.x[1])); }
void hle_hid_nfc_npads(CPU& c) { nfp_host::ensure_nfc_services_ready(c); c.x[0] = acnh_hid_nfc_get_npads(c.x[0], int32_t(c.x[1])); }
void hle_hid_nfc_detail_npads(CPU& c) { c.x[0] = acnh_hid_nfc_detail_get_npads(c.x[0], c.x[1], int32_t(c.x[2])); }
void hle_hid_nfc_detail_act(CPU& c) { if (c.x[0]) st<uint32_t>(c.x[0], nfp_host::kVirtualNpadId); c.x[0] = 0; }
void hle_hid_nfc_detail_is_act(CPU& c) { if (c.x[0]) st<uint8_t>(c.x[0], 1); c.x[0] = 0; }
void hle_hid_nfc_info(CPU& c) {
    if (c.x[0]) {
        std::memset(reinterpret_cast<void*>(c.x[0]), 0, 0x40);
        if (nfp_host::has_tag()) st<uint8_t>(c.x[0], 1);
    }
    c.x[0] = 0;
}
void hle_hid_nfc_bind_act(CPU& c) { nfp_host::bind_system_event(c, c.x[1], 0); c.x[0] = 0; }
void hle_hid_nfc_bind_upd(CPU& c) { nfp_host::bind_system_event(c, c.x[1], 2); nfp_host::signal_availability(); c.x[0] = 0; }

NX_HLE("_ZN2nn8settings6system12IsNfcEnabledEv", hle_one);
NX_HLE("_ZN2nn8settings6system13SetNfcEnabledEb", hle_ok);
NX_HLE("_ZN2nn3hid6system32GetAbstractedPadIdForNpadWithNfcEPNS1_15AbstractedPadIdEj", hle_hid_nfc_abs);
NX_HLE("_ZN2nn3hid6system6detail32GetAbstractedPadIdForNpadWithNfcEPNS1_15AbstractedPadIdEj", hle_hid_nfc_abs);
NX_HLE("_ZN2nn3hid6system15GetNpadsWithNfcEPji", hle_hid_nfc_npads);
NX_HLE("_ZN2nn3hid6system6detail15GetNpadsWithNfcEPiPji", hle_hid_nfc_detail_npads);
NX_HLE("_ZN2nn3hid6system17StartNfcDiscoveryERKNS1_21NfcDiscoveryParameterENS1_15AbstractedPadIdE", hle_ok);
NX_HLE("_ZN2nn3hid6system6detail17StartNfcDiscoveryERKNS1_21NfcDiscoveryParameterENS1_15AbstractedPadIdE", hle_ok);
NX_HLE("_ZN2nn3hid6system16StopNfcDiscoveryENS1_15AbstractedPadIdE", hle_nfp_stop_det);
NX_HLE("_ZN2nn3hid6system6detail16StopNfcDiscoveryENS1_15AbstractedPadIdE", hle_nfp_stop_det);
NX_HLE("_ZN2nn3hid6system11ActivateNfcEj", hle_ok);
NX_HLE("_ZN2nn3hid6system11ActivateNfcEjNS_6applet20AppletResourceUserIdE", hle_ok);
NX_HLE("_ZN2nn3hid6system6detail11ActivateNfcERjNS_6applet20AppletResourceUserIdE", hle_hid_nfc_detail_act);
NX_HLE("_ZN2nn3hid6system13DeactivateNfcEj", hle_ok);
NX_HLE("_ZN2nn3hid6system13DeactivateNfcEjNS_6applet20AppletResourceUserIdE", hle_ok);
NX_HLE("_ZN2nn3hid6system6detail13DeactivateNfcERjNS_6applet20AppletResourceUserIdE", hle_hid_nfc_detail_act);
NX_HLE("_ZN2nn3hid6system14IsNfcActivatedEj", hle_one);
NX_HLE("_ZN2nn3hid6system6detail14IsNfcActivatedEPbRj", hle_hid_nfc_detail_is_act);
NX_HLE("_ZN2nn3hid6system19CheckNfcDevicePowerENS1_15AbstractedPadIdE", hle_ok);
NX_HLE("_ZN2nn3hid6system6detail19CheckNfcDevicePowerENS1_15AbstractedPadIdE", hle_ok);
NX_HLE("_ZN2nn3hid6system10GetNfcInfoEPNS1_7NfcInfoENS1_15AbstractedPadIdE", hle_hid_nfc_info);
NX_HLE("_ZN2nn3hid6system6detail10GetNfcInfoEPNS1_7NfcInfoENS1_15AbstractedPadIdE", hle_hid_nfc_info);
NX_HLE("_ZN2nn3hid6system11SetNfcEventEPNS_2os15SystemEventTypeES4_NS1_15AbstractedPadIdE", hle_hid_nfc_bind_upd);
NX_HLE("_ZN2nn3hid6system6detail11SetNfcEventEPNS_2os15SystemEventTypeES5_NS1_15AbstractedPadIdE", hle_hid_nfc_bind_upd);
NX_HLE("_ZN2nn3hid6system20BindNfcActivateEventEjPNS_2os15SystemEventTypeENS2_14EventClearModeE", hle_hid_nfc_bind_act);
NX_HLE("_ZN2nn3hid6system6detail20BindNfcActivateEventERjPNS_2os15SystemEventTypeENS4_14EventClearModeE",
       hle_hid_nfc_bind_act);
NX_HLE("_ZN2nn3hid6system24BindNfcDeviceUpdateEventEPNS_2os15SystemEventTypeENS2_14EventClearModeE",
       hle_hid_nfc_bind_upd);
NX_HLE("_ZN2nn3hid6system6detail24BindNfcDeviceUpdateEventEPNS_2os15SystemEventTypeENS3_14EventClearModeE",
       hle_hid_nfc_bind_upd);
NX_HLE("_ZN2nn3hid6system14SendNfcRawDataERKNS1_20NfcPassThruParameterENS1_15AbstractedPadIdE", hle_ok);
NX_HLE("_ZN2nn3hid6system6detail14SendNfcRawDataERKNS1_20NfcPassThruParameterENS1_15AbstractedPadIdE", hle_ok);
NX_HLE("_ZN2nn3hid6system19GetMcuVersionForNfcEPNS1_20McuVersionDataForNfcENS1_15AbstractedPadIdE", hle_ok);
NX_HLE("_ZN2nn3hid6system6detail19GetMcuVersionForNfcEPNS1_20McuVersionDataForNfcENS1_15AbstractedPadIdE", hle_ok);

// ---- nn::ldn (Local Play wireless ad-hoc discovery & virtual subnet) ----------------------------

void hle_ldn_disabled(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_disabled(); }
void hle_ldn_init(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_initialize(); }
void hle_ldn_fini(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_finalize(); }
void hle_ldn_state(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_get_state(); }
void hle_ldn_attach(CPU& c) {
    services_ensure_host();
    const uint32_t ev = services_create_event(false);
    acnh_ldn_set_state_event(ev);
    services_attach_system_event_by_id(c, c.x[0], ev);
}
void hle_ldn_open_ap(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_open_access_point(); }
void hle_ldn_close_ap(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_close_access_point(); }
void hle_ldn_open_st(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_open_station(); }
void hle_ldn_close_st(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_close_station(); }
void hle_ldn_create_net(CPU& c) {
    services_ensure_host();
    c.x[0] = acnh_ldn_create_network(reinterpret_cast<const uint8_t*>(c.x[0]), reinterpret_cast<const uint8_t*>(c.x[1]),
                                     nullptr, reinterpret_cast<const uint8_t*>(c.x[2]));
}
void hle_ldn_create_net_priv(CPU& c) {
    services_ensure_host();
    c.x[0] = acnh_ldn_create_network(reinterpret_cast<const uint8_t*>(c.x[0]), reinterpret_cast<const uint8_t*>(c.x[1]),
                                     reinterpret_cast<const uint8_t*>(c.x[2]), reinterpret_cast<const uint8_t*>(c.x[3]));
}
void hle_ldn_destroy_net(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_destroy_network(); }
void hle_ldn_set_adv(CPU& c) {
    services_ensure_host();
    c.x[0] = acnh_ldn_set_advertise_data(reinterpret_cast<const uint8_t*>(c.x[0]), c.x[1]);
}
void hle_ldn_set_policy(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_set_station_accept_policy(uint32_t(c.x[0])); }
void hle_ldn_scan(CPU& c) {
    const int found = c.x[0] && c.x[3]
                          ? link_scan(reinterpret_cast<ldn::NetworkInfo*>(c.x[0]), int(c.x[2]),
                                      reinterpret_cast<const uint8_t*>(c.x[3]))
                          : 0;
    if (c.x[1]) st<int32_t>(c.x[1], found);
    c.x[0] = 0;
}
void hle_ldn_connect(CPU& c) {
    services_ensure_host();
    c.x[0] = acnh_ldn_connect(reinterpret_cast<const uint8_t*>(c.x[0]), reinterpret_cast<const uint8_t*>(c.x[2]),
                              uint16_t(c.x[3]));
}
void hle_ldn_disconnect(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_disconnect(); }
void hle_ldn_net_info(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_get_network_info(reinterpret_cast<uint8_t*>(c.x[0])); }
void hle_ldn_net_cfg(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_get_network_config(reinterpret_cast<uint8_t*>(c.x[0])); }
void hle_ldn_sec_param(CPU& c) {
    services_ensure_host();
    c.x[0] = acnh_ldn_get_security_parameter(reinterpret_cast<uint8_t*>(c.x[0]));
}
void hle_ldn_ipv4(CPU& c) {
    const uint32_t ip = acnh_ldn_own_ip();
    acnh_ldn_note_given_ip(ip);
    if (c.x[0]) st<uint32_t>(c.x[0], ip);
    if (c.x[1]) st<uint32_t>(c.x[1], 0xFFFFFF00u);
    c.x[0] = 0;
}
void hle_ldn_bcast(CPU& c) {
    const uint32_t ip = uint32_t(c.x[0]), mask = uint32_t(c.x[1]);
    const uint32_t b = (ip & mask) | ~mask;
    acnh_ldn_note_given_broadcast(b);
    c.x[0] = b;
}
void hle_ldn_disc_reason(CPU& c) { services_ensure_host(); c.x[0] = acnh_ldn_get_disconnect_reason(); }

NX_HLE("_ZN2nn3ldn10InitializeEv", hle_ldn_init);
NX_HLE("_ZN2nn3ldn16InitializeSystemEv", hle_ldn_init);
NX_HLE("_ZN2nn3ldn16InitializeSystemEi", hle_ldn_init);
NX_HLE("_ZN2nn3ldn17InitializeMonitorEv", hle_ldn_disabled);
NX_HLE("_ZN2nn3ldn8FinalizeEv", hle_ldn_fini);
NX_HLE("_ZN2nn3ldn14FinalizeSystemEv", hle_ldn_fini);
NX_HLE("_ZN2nn3ldn15FinalizeMonitorEv", hle_ldn_fini);
NX_HLE("_ZN2nn3ldn8GetStateEv", hle_ldn_state);
NX_HLE("_ZN2nn3ldn22AttachStateChangeEventEPNS_2os15SystemEventTypeE", hle_ldn_attach);
NX_HLE("_ZN2nn3ldn15OpenAccessPointEv", hle_ldn_open_ap);
NX_HLE("_ZN2nn3ldn16CloseAccessPointEv", hle_ldn_close_ap);
NX_HLE("_ZN2nn3ldn11OpenStationEv", hle_ldn_open_st);
NX_HLE("_ZN2nn3ldn12CloseStationEv", hle_ldn_close_st);
NX_HLE("_ZN2nn3ldn13CreateNetworkERKNS0_13NetworkConfigERKNS0_14SecurityConfigERKNS0_10UserConfigE", hle_ldn_create_net);
NX_HLE("_ZN2nn3ldn20CreateNetworkPrivateERKNS0_13NetworkConfigERKNS0_14SecurityConfigERKNS0_17SecurityParameterERKNS0_"
       "10UserConfigEiPKNS0_12AddressEntryE",
       hle_ldn_create_net_priv);
NX_HLE("_ZN2nn3ldn14DestroyNetworkEv", hle_ldn_destroy_net);
NX_HLE("_ZN2nn3ldn16SetAdvertiseDataEPKvm", hle_ldn_set_adv);
NX_HLE("_ZN2nn3ldn22SetStationAcceptPolicyENS0_12AcceptPolicyE", hle_ldn_set_policy);
NX_HLE("_ZN2nn3ldn4ScanEPNS0_11NetworkInfoEPiiRKNS0_10ScanFilterEi", hle_ldn_scan);
NX_HLE("_ZN2nn3ldn11ScanPrivateEPNS0_11NetworkInfoEPiiRKNS0_10ScanFilterEi", hle_ldn_scan);
NX_HLE("_ZN2nn3ldn7ConnectERKNS0_11NetworkInfoERKNS0_14SecurityConfigERKNS0_10UserConfigEiNS0_13ConnectOptionE",
       hle_ldn_connect);
NX_HLE("_ZN2nn3ldn14ConnectPrivateERKNS0_13NetworkConfigERKNS0_14SecurityConfigERKNS0_17SecurityParameterERKNS0_"
       "10UserConfigEiNS0_13ConnectOptionE",
       hle_ldn_connect);
NX_HLE("_ZN2nn3ldn10DisconnectEv", hle_ldn_disconnect);
NX_HLE("_ZN2nn3ldn14GetNetworkInfoEPNS0_11NetworkInfoE", hle_ldn_net_info);
NX_HLE("_ZN2nn3ldn16GetNetworkConfigEPNS0_13NetworkConfigE", hle_ldn_net_cfg);
NX_HLE("_ZN2nn3ldn20GetSecurityParameterEPNS0_17SecurityParameterE", hle_ldn_sec_param);
NX_HLE("_ZN2nn3ldn14GetIpv4AddressEPNS0_11Ipv4AddressEPNS0_10SubnetMaskE", hle_ldn_ipv4);
NX_HLE("_ZN2nn3ldn20MakeBroadcastAddressENS0_11Ipv4AddressENS0_10SubnetMaskE", hle_ldn_bcast);
NX_HLE("_ZN2nn3ldn19GetDisconnectReasonEv", hle_ldn_disc_reason);
NX_HLE("_ZN2nn3ldn6RejectENS0_11Ipv4AddressE", hle_ok);

}  // namespace

// ---- Exported C++ Runtime Entry Points (`nx::*`) ------------------------------------------------

uint64_t get_info(uint32_t type, uint32_t handle, uint64_t sub, uint32_t& rc) {
    services_detail::services_ensure_host();
    return acnh_svc_get_info(type, handle, sub, &rc);
}
uint32_t set_thread_core_mask(uint32_t handle, int32_t ideal, uint64_t mask) {
    services_detail::services_ensure_host();
    return acnh_svc_set_thread_core_mask(handle, ideal, mask);
}
uint32_t map_transfer_memory(uint32_t handle, uint64_t addr, uint64_t size) {
    services_detail::services_ensure_host();
    return acnh_svc_map_transfer_memory(handle, addr, size);
}
uint32_t unmap_transfer_memory(uint32_t handle, uint64_t addr, uint64_t size) {
    services_detail::services_ensure_host();
    return acnh_svc_unmap_transfer_memory(handle, addr, size);
}
void set_tls_template(uint64_t start, uint64_t end) { acnh_svc_set_tls_template(start, end); }
void init_tls_block(uint64_t block) { acnh_svc_init_tls_block(block); }

uint64_t display_period_ns() { services_detail::services_ensure_host(); return acnh_vi_display_period_ns(); }
uint64_t tick_period_ns() { services_detail::services_ensure_host(); return acnh_vi_tick_period_ns(); }
void set_present_interval(int interval) { acnh_vi_set_present_interval(interval); }
void vblank_hold() { acnh_vi_vblank_hold(); }

std::string ldn_visited_island() {
    services_detail::services_ensure_host();
    char buf[128];
    const size_t n = acnh_ldn_visited_island(buf, sizeof buf);
    return n > 0 ? std::string(buf, n) : std::string();
}
bool ldn_enabled() { return acnh_ldn_enabled(); }
bool ldn_net_up() { return acnh_ldn_net_up(); }
uint32_t ldn_own_ip() { return acnh_ldn_own_ip(); }
bool ldn_is_broadcast(uint32_t ip) { return acnh_ldn_is_broadcast(ip); }
bool ldn_is_own(uint32_t ip) { return acnh_ldn_is_own(ip); }

uint32_t ldn_broadcast_ip() { return acnh_ldn_broadcast_ip(); }
bool ldn_info_valid(ldn::NetworkInfo& info) { return acnh_ldn_info_valid(reinterpret_cast<uint8_t*>(&info)); }
bool ldn_link_info(ldn::NetworkInfo* out) { return acnh_ldn_link_info(reinterpret_cast<uint8_t*>(out)); }
int ldn_link_add_node(const ldn::NodeInfo& station, uint32_t own_ip) {
    return acnh_ldn_link_add_node(reinterpret_cast<const uint8_t*>(&station), own_ip);
}
void ldn_link_remove_node(int n) { acnh_ldn_link_remove_node(n); }
int ldn_peer_ips(uint32_t* out) { return acnh_ldn_peer_ips(out); }
void ldn_link_set_info(const ldn::NetworkInfo& info) {
    acnh_ldn_link_set_info(reinterpret_cast<const uint8_t*>(&info));
}
void ldn_link_lost() { acnh_ldn_link_lost(); }

}  // namespace nx
