/**
 * @file hle_account.cpp
 * @brief Horizon OS `acc:u0` / `acc:u1` user-account HLE services and `am` `IStorage` IPC buffers.
 *
 * Implements the Horizon Account service hierarchy (`acc:u0`, `acc:u1`, `IProfile`,
 * `IManagerForApplication`, `IAsyncContext`) and memory-backed `IStorage` / `IStorageAccessor`
 * IPC objects shared with `appletOE` launch parameters and library applets (`playerSelect`).
 * Separating this stateful HIPC object graph from `saves_wrapper.cpp` keeps `saves_wrapper.cpp`
 * focused purely on 1-line `nx::saves::*` and `nx::user_*` C-ABI forwarders.
 */
#include "host/hle_account.h"

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <cstring>
#include <functional>
#include <memory>
#include <thread>
#include <utility>
#include <vector>

#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "ipc.h"
#include "kernel.h"
#include "users.h"

namespace nx {

namespace {

/** @brief In-memory `am` `IStorage` IPC object holding a byte vector readable/writable via `IStorageAccessor`. */
struct StorageService : Service {
    std::shared_ptr<std::vector<uint8_t>> blob;
    StorageService() : Service("IStorage") {}
};

void push_uid(IpcCtx& c, const UserInfo& u) {
    c.push<uint64_t>(u.lo);
    c.push<uint64_t>(u.hi);
}

void write_uid_list(IpcCtx& c) {
    const Buffer out = c.out_buf(0);
    if (out.addr && out.size >= 16) {
        std::memset(reinterpret_cast<void*>(out.addr), 0, out.size);
        size_t i = 0;
        for (const auto& u : users_all()) {
            if ((i + 1) * 16 > out.size) break;
            st<uint64_t>(out.addr + i * 16, u.lo);
            st<uint64_t>(out.addr + i * 16 + 8, u.hi);
            i++;
        }
    }
}

/** @brief Build an `nn::account::detail::IProfile` sub-session returning the resident's 128-bit UID and UTF-8 nickname. */
std::shared_ptr<Service> profile(UserInfo user) {
    auto s = std::make_shared<Service>("IProfile");
    auto base = [user](IpcCtx& c) {
        push_uid(c, user);
        c.push<uint64_t>(0);
        char name[0x20] = {};
        std::memcpy(name, user.nickname.c_str(), std::min<size_t>(user.nickname.size(), 0x1F));
        for (char ch : name) c.push<char>(ch);
    };
    s->cmds[0] = [base](IpcCtx& c) {
        const Buffer out = c.out_buf(0);
        if (out.addr) std::memset(reinterpret_cast<void*>(out.addr), 0, out.size);
        base(c);
        return 0u;
    };
    s->cmds[1] = [base](IpcCtx& c) { base(c); return 0u; };
    s->cmds[10] = [](IpcCtx& c) { c.push<uint32_t>(0); return 0u; };  // GetImageSize -> 0
    s->cmds[11] = [](IpcCtx& c) { c.push<uint32_t>(0); return 0u; };  // LoadImage -> 0
    return s;
}

/** @brief Build an `nn::account::IAsyncContext` sub-session running `work` asynchronously and signalling a `KEvent`. */
std::shared_ptr<Service> async_context(std::function<uint32_t()> work) {
    struct State {
        std::shared_ptr<EventState> event = std::make_shared<EventState>();
        std::atomic<bool> done{false};
        std::atomic<uint32_t> result{0};
    };
    auto st = std::make_shared<State>();
    std::thread([st, work = std::move(work)] {
        st->result = work();
        st->done = true;
        st->event->signaled.store(true);
        notify_all();
    }).detach();
    auto s = std::make_shared<Service>("IAsyncContext");
    s->cmds[0] = [st](IpcCtx& c) {
        auto r = std::make_shared<KEvent>();
        r->state = st->event;
        c.out_copy.push_back(handle_add(r));
        return 0u;
    };
    s->cmds[1] = [](IpcCtx&) { return 0u; };
    s->cmds[2] = [st](IpcCtx& c) { c.push<uint8_t>(st->done ? 1 : 0); return 0u; };
    s->cmds[3] = [st](IpcCtx&) { return st->done ? st->result.load() : 0u; };
    return s;
}

// Module 124 (Account), description 280: Nintendo Switch Online / NSA token unavailable offline.
constexpr uint32_t kNsaUnavailable = (280u << 9) | 124u;

/** @brief Offline `IManagerForApplication` returning the deterministic offline NSA placeholder ID (#720). */
std::shared_ptr<Service> manager_for_application() {
    auto s = std::make_shared<Service>("IManagerForApplication");
    s->cmds[0] = [](IpcCtx&) { return 0u; };
    s->cmds[1] = [](IpcCtx& c) {
        c.push<uint64_t>(0x1234ABCD5678EF90ull);  // offline placeholder NSA ID (#720)
        return 0u;
    };
    s->cmds[2] = [](IpcCtx& c) {
        c.push_object(async_context([] { return kNsaUnavailable; }));
        return 0u;
    };
    s->cmds[3] = [](IpcCtx&) { return kNsaUnavailable; };
    s->cmds[4] = s->cmds[3];
    return s;
}

/** @brief Populate `acc:u0` / `acc:u1` IPC commands backed by the Rust user registry (`saves/users.rs`). */
void populate_account_service(Service& s) {
    s.cmds[0] = [](IpcCtx& c) {
        saves_ensure_host();
        c.push<int32_t>(acnh_users_count());
        return 0u;
    };
    s.cmds[1] = [](IpcCtx& c) {
        saves_ensure_host();
        c.push<uint8_t>(acnh_user_find(c.arg<uint64_t>(0), c.arg<uint64_t>(8), nullptr) ? 1 : 0);
        return 0u;
    };
    s.cmds[2] = [](IpcCtx& c) { write_uid_list(c); return 0u; };
    s.cmds[3] = [](IpcCtx& c) { write_uid_list(c); return 0u; };
    s.cmds[4] = [](IpcCtx& c) { push_uid(c, user_last_opened()); return 0u; };
    s.cmds[5] = [](IpcCtx& c) {
        UserInfo u;
        if (!user_find(c.arg<uint64_t>(0), c.arg<uint64_t>(8), &u)) {
            log("account: GetProfile of an unknown user");
            return 0x4E2u;
        }
        c.push_object(profile(u));
        return 0u;
    };
    s.cmds[50] = [](IpcCtx& c) { c.push<uint8_t>(1); return 0u; };
    s.cmds[51] = [](IpcCtx& c) { push_uid(c, user_boot()); return 0u; };
    s.cmds[100] = [](IpcCtx&) { return 0u; };
    s.cmds[101] = [](IpcCtx& c) { c.push_object(manager_for_application()); return 0u; };
    s.cmds[140] = [](IpcCtx&) { return 0u; };
    s.cmds[141] = [](IpcCtx& c) { write_uid_list(c); return 0u; };
    s.cmds[150] = [](IpcCtx& c) { c.push<uint8_t>(0); return 0u; };
    s.cmds[160] = [](IpcCtx&) { return 0u; };
}

ServiceRegistrar r_acc_u0("acc:u0", [] {
    auto s = std::make_shared<Service>("acc:u0");
    populate_account_service(*s);
    return s;
});
ServiceRegistrar r_acc_u1("acc:u1", [] {
    auto s = std::make_shared<Service>("acc:u1");
    populate_account_service(*s);
    return s;
});

}  // namespace

std::shared_ptr<Service> make_storage(std::shared_ptr<std::vector<uint8_t>> blob) {
    auto s = std::make_shared<StorageService>();
    s->blob = blob;
    s->cmds[0] = [blob](IpcCtx& c) {
        auto a = std::make_shared<Service>("IStorageAccessor");
        a->cmds[0] = [blob](IpcCtx& c) {
            c.push<int64_t>(int64_t(blob->size()));
            return 0u;
        };
        a->cmds[10] = [blob](IpcCtx& c) {
            const int64_t off = c.arg<int64_t>(0);
            const Buffer in = c.in_buf(0);
            if (off < 0 || uint64_t(off) > blob->size()) return 0x3E880u;
            const size_t n = std::min<size_t>(in.size, blob->size() - size_t(off));
            std::memcpy(blob->data() + off, reinterpret_cast<void*>(in.addr), n);
            return 0u;
        };
        a->cmds[11] = [blob](IpcCtx& c) {
            const int64_t off = c.arg<int64_t>(0);
            const Buffer out = c.out_buf(0);
            if (off < 0 || uint64_t(off) > blob->size()) return 0x3E880u;
            const size_t n = std::min<size_t>(out.size, blob->size() - size_t(off));
            std::memcpy(reinterpret_cast<void*>(out.addr), blob->data() + off, n);
            return 0u;
        };
        c.push_object(a);
        return 0u;
    };
    return s;
}

std::shared_ptr<Service> make_storage(std::vector<uint8_t> data) {
    return make_storage(std::make_shared<std::vector<uint8_t>>(std::move(data)));
}

std::shared_ptr<std::vector<uint8_t>> storage_blob(const std::shared_ptr<Service>& s) {
    auto p = std::dynamic_pointer_cast<StorageService>(s);
    return p ? p->blob : nullptr;
}

std::shared_ptr<Service> preselected_user_storage() {
    saves_ensure_host();
    std::vector<uint8_t> d(0x88, 0);
    acnh_account_preselected_user_blob(d.data(), d.size());
    return make_storage(std::move(d));
}

}  // namespace nx
