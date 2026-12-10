//! Horizon Inter-Process Communication: HIPC wire framing, CMIF domains & control commands, and
//! TIPC dispatch (issues #356, #726, #750, #852).
//!
//! # How Horizon IPC Works
//!
//! When a guest thread calls `svcSendSyncRequest(handle)` (`SVC 0x21`) or
//! `svcSendSyncRequestWithUserBuffer(buf, size, handle)` (`SVC 0x22`), the message buffer (up to
//! `0x100` bytes, normally at `TPIDRRO_EL0 + 0x00`) carries three nested layers:
//!
//! 1. **HIPC (Horizon IPC) Outer Frame ([`parse_hipc_words`])**:
//!    - **Words 0–1**: 16-bit `msg_type`, 4-bit descriptor counts (`nx`, `na`, `nb`, `nw`),
//!      10-bit `ndata` word count, 4-bit `C`-descriptor mode (`cflags`), and bit 31 `special`
//!      header flag.
//!    - **Special Header (optional)**: Carries the sender PID plus `Copy` and `Move` kernel
//!      handles (events, shared memory, or sub-sessions).
//!    - **Buffer Descriptors**: Pack 39-bit guest virtual addresses and sizes for out-of-line
//!      buffers (`X` = inline pointer, `A` = send buffer, `B` = receive buffer, `W` = exchange,
//!      `C` = trailing receive list).
//! 2. **CMIF (Command Meta Interface Format, `msg_type` 4..=7)**:
//!    - Aligns the raw data section to a 16-byte boundary inside the message buffer.
//!    - Optionally prepends a 16-byte **Domain Header** when the session has been promoted to a
//!      *Domain* via `ConvertCurrentObjectToDomain` (`Control` cmd 0). Domains multiplex many
//!      sub-objects (for instance, dozens of open `IFile` handles inside `fsp-srv`) onto a single
//!      kernel session handle using 32-bit virtual object IDs.
//!    - Follows with `SFCI` (`"SFCI"`, input) or `SFCO` (`"SFCO"`, output), the 32-bit command ID
//!      (or `Result` code on reply), and inline command arguments.
//! 3. **TIPC (Tiny IPC, `msg_type >= 16`)**:
//!    - Lightweight protocol used by newer Horizon services (`msg_type - 16 == cmd_id`), omitting
//!      the 16-byte alignment padding and `SFCI`/`SFCO` headers so small commands have zero wire
//!      overhead.
//!
//! # Per-Session-Tree Concurrency & Reference-Counted `ServiceBox`
//!
//! Historically, a single global `IPC_LOCK` serialized *every* HIPC call in the process—meaning a
//! multi-millisecond `fsp-srv` read on a worker thread stalled the main render thread's `vi:m` or
//! `hid` calls (issue #726, issue #852).
//!
//! Each session tree now owns:
//! - A shared `Arc<ReentrantMutex>` (`KSession::lock`) shared only with sessions cloned from it via
//!   `CloneCurrentObject` (`Control` cmd 2 / 4). Independent services (`audout:u`, `hid`,
//!   `fsp-srv`, `vi:m`, `time:*`, `nvdrv`) run concurrently across CPU cores.
//! - Reference-counted `ServiceBox` wrappers around C++ `ServiceHolder*` tokens, ensuring a C++
//!   service object is freed via `host().service_drop` *only* when the last session clone, domain
//!   object entry, and in-flight dispatch reference drops.
//! - A leaf [`RwLock`] session map (`SESSIONS`) that is never held across `KSession::lock` or C++
//!   callbacks, preventing lock-ordering cycles.

use super::*;
#[allow(unused_imports)]
use crate::sync::{LockExt, RwLockExt};

// ---- Session & Domain State --------------------------------------------------------------------

/// RAII owner of an opaque C++ `ServiceHolder*` token (`u64`) allocated by `host().service_make`
/// or returned in `AcnhIpcDispatch::out_services`.
///
/// Wrapping every distinct C++ `ServiceHolder*` in `Arc<ServiceBox>` prevents both premature frees
/// when one `CloneCurrentObject` handle closes before its sibling and memory leaks when a guest
/// closes a CMIF domain sub-object (`domain_cmd == 2`).
pub(crate) struct ServiceBox(pub(crate) u64);

impl Drop for ServiceBox {
    fn drop(&mut self) {
        if self.0 != 0 {
            if let Some(h) = HOST.get() {
                (h.service_drop)(self.0);
            }
        }
    }
}

/// Virtual object table for a CMIF domain session (`ConvertCurrentObjectToDomain`), shared across
/// all session handles cloned via `CloneCurrentObject`.
pub(crate) struct DomainState {
    pub(crate) objects: BTreeMap<u32, Arc<ServiceBox>>,
    pub(crate) next_object: u32,
}

impl DomainState {
    pub(crate) fn new() -> Self {
        Self {
            objects: BTreeMap::new(),
            next_object: 1,
        }
    }

    /// Allocates the next virtual object ID inside this domain and binds `svc` to it.
    pub(crate) fn insert(&mut self, svc: Arc<ServiceBox>) -> u32 {
        let id = self.next_object;
        self.next_object = self.next_object.wrapping_add(1);
        self.objects.insert(id, svc);
        id
    }
}

/// Kernel client session handle (`KClientSession`) bound to an HLE service or CMIF domain.
pub(crate) struct KSession {
    pub(crate) service: Arc<ServiceBox>,
    pub(crate) domain: Arc<AtomicBool>,
    pub(crate) dom: Arc<Mutex<DomainState>>,
    pub(crate) lock: Arc<ReentrantMutex>,
}

pub(crate) static SESSIONS: OnceLock<RwLock<HashMap<u32, KSession>>> = OnceLock::new();

pub(crate) fn sessions() -> &'static RwLock<HashMap<u32, KSession>> {
    SESSIONS.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Closes an IPC session handle `h`.
///
/// Removes `h` from `SESSIONS` under a brief leaf write lock first, then acquires the session
/// tree's `ReentrantMutex` before dropping `KSession` so any in-flight dispatch on `h` finishes
/// cleanly before the last `Arc<ServiceBox>` releases its C++ `ServiceHolder*`.
pub(crate) fn ipc_close_session(h: u32) {
    let removed = sessions().write_or_recover().remove(&h);
    if let Some(sess) = removed {
        let session_lock = Arc::clone(&sess.lock);
        let _guard = session_lock.lock();
        drop(sess);
    }
}

pub(crate) fn new_session_handle(service: u64) -> u32 {
    new_session_handle_box(Arc::new(ServiceBox(service)))
}

fn new_session_handle_box(service: Arc<ServiceBox>) -> u32 {
    let h = alloc_handle();
    sessions().write_or_recover().insert(
        h,
        KSession {
            service,
            domain: Arc::new(AtomicBool::new(false)),
            dom: Arc::new(Mutex::new(DomainState::new())),
            lock: Arc::new(ReentrantMutex::new()),
        },
    );
    h
}

pub(crate) fn service_name_str(service: u64) -> String {
    let Some(h) = HOST.get() else {
        return String::new();
    };
    let mut buf = [0u8; 64];
    let len = (h.service_name)(service, buf.as_mut_ptr().cast::<c_char>(), buf.len());
    let n = len.min(buf.len().saturating_sub(1));
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

// ---- HIPC Wire Header Parsing ------------------------------------------------------------------

/// Unpacked HIPC header fields and out-of-line buffer descriptors read from a `0x100`-byte guest
/// message buffer.
pub struct ParsedHipcHeader {
    pub msg_type: u32,
    pub ndata: u32,
    pub pid: u64,
    pub in_copy: Vec<u32>,
    pub in_move: Vec<u32>,
    pub x: Vec<AcnhIpcBuffer>,
    pub a: Vec<AcnhIpcBuffer>,
    pub b: Vec<AcnhIpcBuffer>,
    pub c: Vec<AcnhIpcBuffer>,
    pub data_start: usize,
}

/// Decodes a 64-word (`0x100`-byte) HIPC request header, reconstructing 64-bit host pointers from
/// 39-bit split descriptor fields via `fix_addr` (see [`desc_addr_with`]).
pub fn parse_hipc_words<F>(w: &[u32], fix_addr: F) -> ParsedHipcHeader
where
    F: Fn(u64) -> u64,
{
    let msg_type = w[0] & 0xFFFF;
    let nx = ((w[0] >> 16) & 0xF) as usize;
    let na = ((w[0] >> 20) & 0xF) as usize;
    let nb = ((w[0] >> 24) & 0xF) as usize;
    let nw = ((w[0] >> 28) & 0xF) as usize;
    let ndata = w[1] & 0x3FF;
    let cflags = (w[1] >> 10) & 0xF;
    let special = (w[1] >> 31) != 0;

    let mut p = 2usize;
    let mut pid = 0u64;
    let mut in_copy = Vec::new();
    let mut in_move = Vec::new();
    if special {
        let sh = w[p];
        p += 1;
        let has_pid = (sh & 1) != 0;
        let ncopy = ((sh >> 1) & 0xF) as usize;
        let nmove = ((sh >> 5) & 0xF) as usize;
        if has_pid {
            pid = (w[p] as u64) | ((w[p + 1] as u64) << 32);
            p += 2;
        }
        for _ in 0..ncopy {
            in_copy.push(w[p]);
            p += 1;
        }
        for _ in 0..nmove {
            in_move.push(w[p]);
            p += 1;
        }
    }

    let mut x = Vec::with_capacity(nx);
    for _ in 0..nx {
        let d0 = w[p];
        let d1 = w[p + 1];
        p += 2;
        let addr =
            (d1 as u64) | ((((d0 >> 12) & 0xF) as u64) << 32) | ((((d0 >> 6) & 0x7) as u64) << 36);
        x.push(AcnhIpcBuffer {
            addr: fix_addr(addr),
            size: (d0 >> 16) as u64,
        });
    }

    let mut read_abw = |n: usize| -> Vec<AcnhIpcBuffer> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let size_lo = w[p];
            let addr_lo = w[p + 1];
            let d2 = w[p + 2];
            p += 3;
            let addr = (addr_lo as u64)
                | ((((d2 >> 28) & 0xF) as u64) << 32)
                | ((((d2 >> 2) & 0x7) as u64) << 36);
            let size = (size_lo as u64) | ((((d2 >> 24) & 0xF) as u64) << 32);
            out.push(AcnhIpcBuffer {
                addr: fix_addr(addr),
                size,
            });
        }
        out
    };

    let a = read_abw(na);
    let b = read_abw(nb);
    let _w = read_abw(nw);
    let data_start = p;

    let mut c = Vec::new();
    if cflags >= 2 {
        let mut q = data_start + ndata as usize;
        let nc = if cflags == 2 { 1 } else { cflags - 2 };
        for _ in 0..nc {
            if q + 1 < w.len() {
                let addr = (w[q] as u64) | (((w[q + 1] & 0xFFFF) as u64) << 32);
                c.push(AcnhIpcBuffer {
                    addr,
                    size: (w[q + 1] >> 16) as u64,
                });
            }
            q += 2;
        }
    }

    ParsedHipcHeader {
        msg_type,
        ndata,
        pid,
        in_copy,
        in_move,
        x,
        a,
        b,
        c,
        data_start,
    }
}

/// Connects to a named Horizon service port (e.g. `"sm:"`), creating a new HLE service instance
/// and returning its client session handle.
pub(crate) fn ipc_connect_ptr(port: *const c_char, out_handle: Option<&mut u64>) -> u32 {
    let port_str = if port.is_null() {
        String::new()
    } else {
        // SAFETY: the buffer is NUL-terminated: it is a fixed-size array we zero-initialised and the host callback filled, or a C string the caller passed.
        unsafe { CStr::from_ptr(port) }
            .to_string_lossy()
            .into_owned()
    };
    host_log(&format!("ConnectToNamedPort({port_str})"));
    let c_port = CString::new(port_str).unwrap_or_default();
    let svc = (host().service_make)(c_port.as_ptr());
    let h = new_session_handle(svc);
    if let Some(out) = out_handle {
        *out = h as u64;
    }
    RC_OK
}

// ---- Reply Sizing & Scratch Buffers ------------------------------------------------------------

/// Maximum byte size of the HIPC inline message area (`0x100` bytes = 64 `u32` words).
const IPC_MSG_AREA: u64 = 0x100;

/// Smallest message area that can hold a two-word HIPC header plus a reply result word (`0x10` bytes).
const IPC_MIN_MSG_AREA: u64 = 0x10;

/// End offset, in bytes from the message start, of a TIPC reply: header, optional special
/// header and handles (`special_words`), the result word, then the payload rounded to words.
pub(crate) fn tipc_reply_end(special_words: usize, out_len: usize) -> u64 {
    ((2 + special_words + 1) * 4 + ((out_len + 3) & !3)) as u64
}

/// End offset, in bytes from the message start, of a CMIF reply written at `buf`: header,
/// special header and handles (`special_words`), the 16-byte aligned raw data (a domain
/// header first when `domain_hdr`), the SFCO header, the payload rounded to words and the
/// returned domain object ids.
pub(crate) fn cmif_reply_end(
    buf: u64,
    special_words: usize,
    domain_hdr: bool,
    out_len: usize,
    n_obj_ids: usize,
) -> u64 {
    let rawo = (buf + ((2 + special_words) * 4) as u64 + 15) & !15u64;
    let o = rawo + if domain_hdr { 16 } else { 0 };
    o + 16 + ((out_len + 3) & !3) as u64 + 4 * n_obj_ids as u64 - buf
}

/// Effective HIPC message capacity: the guest-supplied size capped at [`IPC_MSG_AREA`].
pub(crate) fn ipc_msg_capacity(size: u64) -> u64 {
    size.min(IPC_MSG_AREA)
}

/// Stack-allocated output scratch buffers populated by C++ `host().service_dispatch` before the
/// reply is serialized back into guest TLS memory.
struct IpcReplyScratch {
    out_buf: [u8; 0x100],
    out_len: usize,
    out_copy: [u32; 16],
    out_copy_len: usize,
    out_move: [u32; 16],
    out_move_len: usize,
    out_services: [u64; 16],
    out_services_len: usize,
}

impl IpcReplyScratch {
    fn new() -> Self {
        Self {
            out_buf: [0u8; 0x100],
            out_len: 0,
            out_copy: [0u32; 16],
            out_copy_len: 0,
            out_move: [0u32; 16],
            out_move_len: 0,
            out_services: [0u64; 16],
            out_services_len: 0,
        }
    }

    /// Invokes C++ `host().service_dispatch` against `service_token` and records dispatch timing.
    #[allow(clippy::too_many_arguments)]
    fn call_host_dispatch(
        &mut self,
        c: &mut AcnhCpu,
        hdr: &ParsedHipcHeader,
        service_token: u64,
        cmd: u32,
        in_ptr: *const u8,
        in_size: usize,
        in_services: &[u64],
        trace: &mut Option<ipc_trace::Request>,
    ) -> u32 {
        let mut dispatch = AcnhIpcDispatch {
            cpu: c,
            service: service_token,
            cmd,
            msg_type: hdr.msg_type,
            pid: hdr.pid,
            in_ptr,
            in_size,
            in_copy: hdr.in_copy.as_ptr(),
            in_copy_len: hdr.in_copy.len(),
            in_move: hdr.in_move.as_ptr(),
            in_move_len: hdr.in_move.len(),
            a_bufs: hdr.a.as_ptr(),
            a_len: hdr.a.len(),
            b_bufs: hdr.b.as_ptr(),
            b_len: hdr.b.len(),
            x_bufs: hdr.x.as_ptr(),
            x_len: hdr.x.len(),
            c_bufs: hdr.c.as_ptr(),
            c_len: hdr.c.len(),
            in_services: if in_services.is_empty() {
                std::ptr::null()
            } else {
                in_services.as_ptr()
            },
            in_services_len: in_services.len(),
            out_buf: self.out_buf.as_mut_ptr(),
            out_cap: self.out_buf.len(),
            out_len: &mut self.out_len,
            out_copy: self.out_copy.as_mut_ptr(),
            out_copy_cap: self.out_copy.len(),
            out_copy_len: &mut self.out_copy_len,
            out_move: self.out_move.as_mut_ptr(),
            out_move_cap: self.out_move.len(),
            out_move_len: &mut self.out_move_len,
            out_services: self.out_services.as_mut_ptr(),
            out_services_cap: self.out_services.len(),
            out_services_len: &mut self.out_services_len,
        };
        if let Some(t) = trace.as_mut() {
            t.note_dispatch_start();
        }
        let rc = (host().service_dispatch)(&mut dispatch);
        if let Some(t) = trace.as_mut() {
            t.note_dispatch_end();
        }
        rc
    }

    fn special_word_count(&self) -> usize {
        if self.out_copy_len > 0 || self.out_move_len > 0 {
            1 + self.out_copy_len + self.out_move_len
        } else {
            0
        }
    }

    /// Writes the optional HIPC special header + Copy/Move handle words starting at word 2,
    /// returning `(has_special, next_word_index)`.
    fn write_special_handles(&self, buf: u64) -> (bool, usize) {
        let has_special = self.out_copy_len > 0 || self.out_move_len > 0;
        let mut q = 2usize;
        if has_special {
            write_msg_word(
                buf,
                q,
                ((self.out_copy_len as u32) << 1) | ((self.out_move_len as u32) << 5),
            );
            q += 1;
            for &h in &self.out_copy[..self.out_copy_len] {
                write_msg_word(buf, q, h);
                q += 1;
            }
            for &h in &self.out_move[..self.out_move_len] {
                write_msg_word(buf, q, h);
                q += 1;
            }
        }
        (has_special, q)
    }
}

#[inline]
fn write_msg_word(buf: u64, word_idx: usize, val: u32) {
    // SAFETY: `word_idx` lies inside the message area the guest passed, which stays mapped for the life of the process.
    unsafe { st_u32(buf + 4 * word_idx as u64, val) };
}

// ---- TIPC & CMIF Sub-Dispatchers ---------------------------------------------------------------

/// Dispatches a TIPC request (`hdr.msg_type >= 16`) and serializes its compact reply into `buf`.
fn dispatch_tipc_request(
    c: &mut AcnhCpu,
    hdr: &ParsedHipcHeader,
    sess_service: u64,
    buf: u64,
    cap: u64,
    scratch: &mut IpcReplyScratch,
    trace: &mut Option<ipc_trace::Request>,
) -> u32 {
    let cmd = hdr.msg_type - 16;
    if let Some(t) = trace.as_mut() {
        t.set_cmd(cmd);
    }
    let in_ptr = (buf + (hdr.data_start * 4) as u64) as *const u8;
    let in_size = (hdr.ndata as usize) * 4;
    if HOST.get().is_some_and(|h| (h.get_trace)()) {
        host_log(&format!(
            "ipc: tipc {} cmd {cmd}",
            service_name_str(sess_service)
        ));
    }

    let rc = scratch.call_host_dispatch(c, hdr, sess_service, cmd, in_ptr, in_size, &[], trace);

    for &o in &scratch.out_services[..scratch.out_services_len] {
        let svc_box = Arc::new(ServiceBox(o));
        if scratch.out_move_len < scratch.out_move.len() {
            scratch.out_move[scratch.out_move_len] = new_session_handle_box(svc_box);
            scratch.out_move_len += 1;
        }
    }

    let end = tipc_reply_end(scratch.special_word_count(), scratch.out_len);
    // SAFETY: `buf..buf + cap` is mapped guest IPC memory owned by the calling guest thread.
    unsafe { std::ptr::write_bytes(buf as *mut u8, 0, cap as usize) };
    if end > cap {
        host_log(&format!(
            "ipc: {} tipc cmd {cmd} reply of {:#x} bytes needs {end:#x} bytes but the message area is {cap:#x}",
            service_name_str(sess_service),
            scratch.out_len
        ));
        return RC_MESSAGE_TOO_LARGE;
    }

    let (has_special, q) = scratch.write_special_handles(buf);
    write_msg_word(buf, q, rc);
    // SAFETY: `end <= cap` was checked above, so `4 * (q + 1) + out_len <= cap` lies inside `buf`.
    unsafe {
        std::ptr::copy_nonoverlapping(
            scratch.out_buf.as_ptr(),
            (buf + 4 * (q as u64 + 1)) as *mut u8,
            scratch.out_len,
        );
    }
    write_msg_word(buf, 0, hdr.msg_type);
    write_msg_word(
        buf,
        1,
        (1 + scratch.out_len.div_ceil(4) as u32) | if has_special { 0x8000_0000 } else { 0 },
    );
    RC_OK
}

/// Outcome of parsing the optional 16-byte CMIF domain input header before `SFCI`.
enum DomainResolution {
    /// Target service object, updated raw pointer (past the 16-byte domain header), and input
    /// domain object IDs appended after the CMIF payload.
    Target {
        target: Arc<ServiceBox>,
        raw: u64,
        in_objects: Vec<u32>,
    },
    /// `domain_cmd == 2` (`CloseVirtualHandle`) or lookup refusal already completed with `rc`.
    Completed(u32),
}

/// Resolves the target service object inside a CMIF domain session (`msg_type` 4 or 6), handling
/// `CloseVirtualHandle` (`domain_cmd == 2`) directly when requested.
fn resolve_cmif_domain_target(
    sess_service: &Arc<ServiceBox>,
    is_domain: bool,
    sess_dom: &Arc<Mutex<DomainState>>,
    msg_type: u32,
    raw: u64,
    buf: u64,
    cap: u64,
) -> DomainResolution {
    if !is_domain || (msg_type != 4 && msg_type != 6) {
        return DomainResolution::Target {
            target: Arc::clone(sess_service),
            raw,
            in_objects: Vec::new(),
        };
    }

    // SAFETY: `raw` lies inside the mapped guest HIPC buffer; unaligned loads are valid across guest memory.
    let (domain_cmd, nobj, dsize, domain_obj) = unsafe {
        (
            ld_u8(raw),
            ld_u8(raw + 1) as u32,
            ld_u16(raw + 2) as u64,
            ld_u32(raw + 4),
        )
    };
    let mut in_objects = Vec::with_capacity(nobj as usize);
    for i in 0..nobj {
        // SAFETY: input domain object IDs immediately trail the `16 + dsize` CMIF payload inside guest memory.
        in_objects.push(unsafe { ld_u32(raw + 16 + dsize + 4 * (i as u64)) });
    }
    let next_raw = raw + 16;

    if domain_cmd == 2 {
        // CloseVirtualHandle: dropping the `Arc<ServiceBox>` frees the C++ sub-object if unshared.
        let removed = sess_dom.lock_or_recover().objects.remove(&domain_obj);
        drop(removed);
        // SAFETY: `buf..buf + cap` is mapped guest IPC memory owned by the calling guest thread.
        unsafe { std::ptr::write_bytes(buf as *mut u8, 0, cap as usize) };
        write_msg_word(buf, 1, 8);
        return DomainResolution::Completed(RC_OK);
    }

    let found = sess_dom.lock_or_recover().objects.get(&domain_obj).cloned();
    let Some(target) = found else {
        host_log(&format!(
            "ipc: {} domain object {domain_obj} not found",
            service_name_str(sess_service.0)
        ));
        return DomainResolution::Completed(RC_IPC_DOMAIN_NOT_FOUND);
    };

    DomainResolution::Target {
        target,
        raw: next_raw,
        in_objects,
    }
}

/// Handles CMIF session control commands (`hdr.msg_type == 5 || hdr.msg_type == 7`):
/// - `0`: `ConvertCurrentObjectToDomain`
/// - `1`: `CopyFromCurrentDomain`
/// - `2 | 4`: `CloneCurrentObject` / `CloneCurrentObjectEx`
/// - `3`: `QueryPointerBufferSize`
fn handle_cmif_control(
    cmd: u32,
    sess_service: &Arc<ServiceBox>,
    sess_domain: &Arc<AtomicBool>,
    sess_dom: &Arc<Mutex<DomainState>>,
    sess_lock: &Arc<ReentrantMutex>,
    scratch: &mut IpcReplyScratch,
) -> u32 {
    match cmd {
        0 => {
            sess_domain.store(true, Ordering::Release);
            let id = sess_dom.lock_or_recover().insert(Arc::clone(sess_service));
            scratch.out_buf[..4].copy_from_slice(&id.to_le_bytes());
            scratch.out_len = 4;
            RC_OK
        }
        1 => RC_OK,
        2 | 4 => {
            let clone_h = alloc_handle();
            let is_dom = sess_domain.load(Ordering::Acquire);
            sessions().write_or_recover().insert(
                clone_h,
                KSession {
                    service: Arc::clone(sess_service),
                    domain: Arc::new(AtomicBool::new(is_dom)),
                    dom: Arc::clone(sess_dom),
                    lock: Arc::clone(sess_lock),
                },
            );
            scratch.out_move[scratch.out_move_len] = clone_h;
            scratch.out_move_len += 1;
            RC_OK
        }
        3 => {
            scratch.out_buf[..2].copy_from_slice(&0x8000u16.to_le_bytes());
            scratch.out_len = 2;
            RC_OK
        }
        _ => {
            host_log(&format!("ipc: control cmd {cmd}"));
            RC_OK
        }
    }
}

/// Dispatches a normal CMIF service command (`msg_type` 4 or 6) while keeping all referenced
/// input `ServiceBox` handles alive on the stack across the C++ FFI call.
#[allow(clippy::too_many_arguments)]
fn dispatch_cmif_service(
    c: &mut AcnhCpu,
    hdr: &ParsedHipcHeader,
    target: &Arc<ServiceBox>,
    cmd: u32,
    in_ptr: *const u8,
    in_size: usize,
    is_domain: bool,
    sess_dom: &Arc<Mutex<DomainState>>,
    in_objects: &[u32],
    scratch: &mut IpcReplyScratch,
    trace: &mut Option<ipc_trace::Request>,
) -> u32 {
    if HOST.get().is_some_and(|h| (h.get_trace)()) {
        host_log(&format!("ipc: {} cmd {cmd}", service_name_str(target.0)));
    }
    let mut kept_services: Vec<Arc<ServiceBox>> = Vec::new();
    let mut in_service_tokens: Vec<u64> = Vec::new();
    if is_domain {
        let dom = sess_dom.lock_or_recover();
        for &id in in_objects {
            if let Some(svc) = dom.objects.get(&id).cloned() {
                in_service_tokens.push(svc.0);
                kept_services.push(svc);
            } else {
                in_service_tokens.push(0);
            }
        }
    } else if !hdr.in_move.is_empty() {
        let map = sessions().read_or_recover();
        for &h in &hdr.in_move {
            if let Some(s) = map.get(&h) {
                let svc = Arc::clone(&s.service);
                in_service_tokens.push(svc.0);
                kept_services.push(svc);
            } else {
                in_service_tokens.push(0);
            }
        }
    }

    let rc = scratch.call_host_dispatch(
        c,
        hdr,
        target.0,
        cmd,
        in_ptr,
        in_size,
        &in_service_tokens,
        trace,
    );
    drop(kept_services);
    rc
}

/// Serializes a CMIF reply (`SFCO` + optional domain object IDs + HIPC special header) into `buf`.
#[allow(clippy::too_many_arguments)]
fn write_cmif_reply(
    hdr: &ParsedHipcHeader,
    target: u64,
    cmd: u32,
    rc: u32,
    is_domain: bool,
    sess_dom: &Arc<Mutex<DomainState>>,
    buf: u64,
    cap: u64,
    scratch: &mut IpcReplyScratch,
) -> u32 {
    let mut out_obj_ids = Vec::new();
    for &o in &scratch.out_services[..scratch.out_services_len] {
        let svc_box = Arc::new(ServiceBox(o));
        if is_domain {
            let id = sess_dom.lock_or_recover().insert(svc_box);
            out_obj_ids.push(id);
        } else if scratch.out_move_len < scratch.out_move.len() {
            scratch.out_move[scratch.out_move_len] = new_session_handle_box(svc_box);
            scratch.out_move_len += 1;
        }
    }

    let has_domain_hdr = is_domain && (hdr.msg_type == 4 || hdr.msg_type == 6);
    let end = cmif_reply_end(
        buf,
        scratch.special_word_count(),
        has_domain_hdr,
        scratch.out_len,
        out_obj_ids.len(),
    );
    // SAFETY: `buf..buf + cap` is mapped guest IPC memory owned by the calling guest thread.
    unsafe { std::ptr::write_bytes(buf as *mut u8, 0, cap as usize) };
    if end > cap {
        host_log(&format!(
            "ipc: {} cmif cmd {cmd} reply of {:#x} bytes needs {end:#x} bytes but the message area is {cap:#x}",
            service_name_str(target),
            scratch.out_len
        ));
        return RC_MESSAGE_TOO_LARGE;
    }

    let (has_special, dstart) = scratch.write_special_handles(buf);
    let rawo = (buf + (dstart * 4) as u64 + 15) & !15u64;
    let mut o = rawo;
    if has_domain_hdr {
        // SAFETY: `o` lies within `buf..buf + cap` verified by `cmif_reply_end <= cap` above.
        unsafe { st_u32(o, out_obj_ids.len() as u32) };
        o += 16;
    }
    // SAFETY: `o + 16 + out_len` lies within `buf..buf + cap` verified by `cmif_reply_end <= cap`.
    unsafe {
        st_u32(o, SFCO);
        st_u32(o + 4, 0);
        st_u32(o + 8, rc);
        st_u32(o + 12, 0);
        std::ptr::copy_nonoverlapping(
            scratch.out_buf.as_ptr(),
            (o + 16) as *mut u8,
            scratch.out_len,
        );
    }
    let mut tail = o + 16 + ((scratch.out_len + 3) & !3) as u64;
    for id in out_obj_ids {
        // SAFETY: `tail + 4` lies within `buf..buf + cap` verified by `cmif_reply_end <= cap`.
        unsafe { st_u32(tail, id) };
        tail += 4;
    }
    let words = ((tail - (buf + (dstart * 4) as u64)) / 4) as u32 + 4;
    write_msg_word(buf, 0, 0);
    write_msg_word(buf, 1, words | if has_special { 0x8000_0000 } else { 0 });
    RC_OK
}

// ---- Top-Level IPC Entrypoint ------------------------------------------------------------------

/// Executes one synchronous Horizon IPC transaction (`svcSendSyncRequest` or
/// `svcSendSyncRequestWithUserBuffer`) on `handle` using the guest buffer `[buf, buf + size)`.
pub(crate) fn ipc_request_inner(c: &mut AcnhCpu, handle: u32, buf: u64, size: u64) -> u32 {
    let mut trace = ipc_trace::request_start();
    let cap = ipc_msg_capacity(size);
    if cap < IPC_MIN_MSG_AREA {
        if let Some(t) = trace.as_mut() {
            t.note_locked();
        }
        host_log(&format!(
            "ipc: message area of {size:#x} bytes is too small"
        ));
        return RC_INVALID_SIZE;
    }

    let (sess_service, sess_domain, sess_dom, sess_lock) = {
        let map = sessions().read_or_recover();
        let Some(sess) = map.get(&handle) else {
            if let Some(t) = trace.as_mut() {
                t.note_locked();
            }
            host_log(&format!("ipc: request on invalid handle {handle:x}"));
            return RC_INVALID_HANDLE;
        };
        (
            Arc::clone(&sess.service),
            Arc::clone(&sess.domain),
            Arc::clone(&sess.dom),
            Arc::clone(&sess.lock),
        )
    };

    // Acquire only this session tree's reentrant lock so unrelated HLE services run in parallel.
    let _session_guard = sess_lock.lock();
    if let Some(t) = trace.as_mut() {
        t.note_locked();
        t.set_service(&service_name_str(sess_service.0));
    }

    // Copy the 0x100-byte request header words out of guest memory before running C++ handlers so
    // no Rust slice aliases guest TLS memory across FFI.
    // SAFETY: `buf` is guest memory of at least `cap` (>= IPC_MIN_MSG_AREA) bytes, mapped for the life of the process.
    let req: [u32; 0x40] = std::array::from_fn(|i| unsafe { ld_u32(buf + 4 * i as u64) });
    let hdr = parse_hipc_words(&req, desc_addr);

    // HIPC Close (legacy type 2 or TIPC CloseSession type 15): release the session handle cleanly.
    if hdr.msg_type == 2 || hdr.msg_type == 15 {
        drop(_session_guard);
        close_handle(handle);
        return RC_OK;
    }

    let mut scratch = IpcReplyScratch::new();
    if hdr.msg_type >= 16 {
        return dispatch_tipc_request(c, &hdr, sess_service.0, buf, cap, &mut scratch, &mut trace);
    }

    let initial_raw = (buf + (hdr.data_start * 4) as u64 + 15) & !15u64;
    let is_domain_before = sess_domain.load(Ordering::Acquire);
    if HOST.get().is_some_and(|h| (h.get_trace)()) {
        host_log(&format!(
            "ipc: request type {} on {} (handle {handle:x}, domain {}, raw word {:08x})",
            hdr.msg_type,
            service_name_str(sess_service.0),
            is_domain_before as u8,
            // SAFETY: `initial_raw` lies inside mapped guest memory.
            unsafe { ld_u32(initial_raw) }
        ));
    }

    let (target, raw, in_objects) = match resolve_cmif_domain_target(
        &sess_service,
        is_domain_before,
        &sess_dom,
        hdr.msg_type,
        initial_raw,
        buf,
        cap,
    ) {
        DomainResolution::Target {
            target,
            raw,
            in_objects,
        } => (target, raw, in_objects),
        DomainResolution::Completed(rc) => return rc,
    };

    // SAFETY: `raw` points to the 16-byte aligned CMIF `SFCI` header in mapped guest memory.
    let (magic, cmd) = unsafe { (ld_u32(raw), ld_u32(raw + 8)) };
    if let Some(t) = trace.as_mut() {
        t.set_service(&service_name_str(target.0));
        t.set_cmd(cmd);
    }
    if magic != SFCI {
        host_log(&format!(
            "ipc: {} bad magic {magic:08x} (data_start {}, ndata {})",
            service_name_str(target.0),
            hdr.data_start,
            hdr.ndata
        ));
    }

    let in_ptr = (raw + 16) as *const u8;
    let in_size = if hdr.ndata * 4 > 32 {
        (hdr.ndata * 4 - 32) as usize
    } else {
        0
    };

    let rc = if hdr.msg_type == 5 || hdr.msg_type == 7 {
        handle_cmif_control(
            cmd,
            &sess_service,
            &sess_domain,
            &sess_dom,
            &sess_lock,
            &mut scratch,
        )
    } else {
        dispatch_cmif_service(
            c,
            &hdr,
            &target,
            cmd,
            in_ptr,
            in_size,
            is_domain_before,
            &sess_dom,
            &in_objects,
            &mut scratch,
            &mut trace,
        )
    };

    let is_domain_after = sess_domain.load(Ordering::Acquire);
    write_cmif_reply(
        &hdr,
        target.0,
        cmd,
        rc,
        is_domain_after,
        &sess_dom,
        buf,
        cap,
        &mut scratch,
    )
}
