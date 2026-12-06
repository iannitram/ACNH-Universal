//! The IPC refusals return Horizon's result codes (#750, #766): a reply that does not fit the
//! message area returns MessageTooLarge on both the TIPC and the CMIF path, and a message area
//! too small for a header returns InvalidSize. The test drives `acnh_kernel_ipc_request` with a
//! stub kernel host whose service always writes a full 0x100-byte reply. It is its own test
//! binary so the global kernel host it installs touches no other test.

use acnh_runtime::kernel::*;
use std::ffi::{c_char, c_void};

extern "C" fn zero_u64() -> u64 {
    0
}
extern "C" fn nothing() {}
extern "C-unwind" fn nothing_unwind() {}
extern "C" fn zero_i64() -> i64 {
    0
}
extern "C" fn no_bool() -> bool {
    false
}
extern "C" fn sleep_ns(_: i64) {}
extern "C" fn name_ptr(_: *const c_char) {}
extern "C-unwind" fn start_thread(_: extern "C-unwind" fn(*mut c_void), _: *mut c_void, _: usize) {}
extern "C" fn exit_process(_: i32) {}
extern "C" fn no_text(_: *mut c_char, _: usize) -> usize {
    0
}
extern "C" fn profile_samples(
    _: *const i64,
    _: *const *const u64,
    _: usize,
    _: i32,
    _: *const c_char,
) -> bool {
    false
}
extern "C" fn describe(_: u64, _: *mut c_char, _: usize) -> usize {
    0
}
extern "C" fn kernel_alloc(_: u64, _: u64) -> u64 {
    0
}
extern "C" fn commit(_: u64, _: u64) -> bool {
    true
}
extern "C" fn decommit(_: u64, _: u64) {}
extern "C" fn vm_set(_: u64, _: u64, _: u32, _: u32) {}
extern "C" fn vm_query(_: u64, _: *mut u64, _: *mut u64, _: *mut u32, _: *mut u32) {}
extern "C-unwind" fn call_guest(_: *mut AcnhCpu, _: u64) {}
extern "C" fn init_tls_block(_: u64) {}
extern "C" fn get_info(_: u32, _: u32, _: u64, _: *mut u32) -> u64 {
    0
}
extern "C" fn set_thread_core_mask(_: u32, _: i32, _: u64, _: *mut i32) -> u32 {
    0
}
extern "C" fn handle_range(_: u32, _: u64, _: u64) -> u32 {
    0
}
extern "C" fn region_bounds(_: *mut AcnhRegionBounds) {}
extern "C" fn obj_signaled(_: u32) -> i32 {
    0
}
extern "C" fn handle_only(_: u32) {}
extern "C" fn event_signal(_: u32) -> u32 {
    0
}
extern "C" fn event_clear(_: u32, _: bool) -> u32 {
    0
}
extern "C" fn on_thread_created(_: u32, _: u64, _: u64, _: u64, _: i32, _: i32) {}
extern "C" fn on_event_created(_: u32, _: u32) {}
extern "C" fn on_transfer_memory_created(_: u32, _: u64, _: u64) {}
unsafe extern "C" fn host_object_release(_: *mut c_void) {}
extern "C" fn service_make(_: *const c_char) -> u64 {
    1
}
extern "C" fn service_name(_: u64, _: *mut c_char, _: usize) -> usize {
    0
}
extern "C" fn service_drop(_: u64) {}
extern "C" fn shared_mem_create(_: *const c_char, _: u64, _: u64) -> u32 {
    0
}

/// Every command answers with a reply as large as the dispatcher's output buffer (0x100 bytes),
/// which with the headers can never fit a 0x100-byte message area.
extern "C" fn oversize_dispatch(d: *mut AcnhIpcDispatch) -> u32 {
    // SAFETY: the kernel passes a live dispatch record whose out_len points at its own counter.
    unsafe {
        let d = &mut *d;
        *d.out_len = d.out_cap;
    }
    0
}

fn install_host() {
    let host = AcnhKernelHost {
        monotonic_ns: zero_u64,
        sleep_ns,
        yield_thread: nothing,
        current_thread_id: zero_i64,
        set_thread_name: name_ptr,
        start_thread,
        exit_thread: nothing_unwind,
        exit_process,
        window_minimized: no_bool,
        data_root: no_text,
        profile_samples,
        log: name_ptr,
        fatal: name_ptr,
        describe,
        kernel_alloc,
        commit,
        decommit,
        vm_set,
        vm_query,
        call_guest,
        cpu_profile_register: name_ptr,
        init_tls_block,
        get_info,
        set_thread_core_mask,
        map_transfer_memory: handle_range,
        unmap_transfer_memory: handle_range,
        is_hades: no_bool,
        get_trace: no_bool,
        get_frame: zero_u64,
        get_guest_base: zero_u64,
        get_region_bounds: region_bounds,
        obj_signaled,
        obj_consume: handle_only,
        event_signal,
        event_clear,
        on_thread_created,
        on_thread_exited: handle_only,
        on_event_created,
        on_transfer_memory_created,
        host_object_release,
        service_make,
        service_name,
        service_dispatch: oversize_dispatch,
        service_drop,
        shared_mem_create,
        shared_mem_map: handle_range,
    };
    // SAFETY: `host` is a complete table of live function pointers; the call copies it.
    unsafe { acnh_kernel_set_host(&host) };
}

fn connect() -> u32 {
    let mut h = 0u64;
    // SAFETY: the port name is a NUL-terminated literal and `h` is a writable u64.
    let rc = unsafe { acnh_kernel_ipc_connect(c"test".as_ptr(), &mut h) };
    assert_eq!(rc, 0);
    h as u32
}

/// Sends one request whose first word is `msg_type` (no descriptors, no data) through a 0x100-byte
/// buffer, telling the kernel the message area is `size` bytes.
fn request(handle: u32, msg_type: u32, size: u64) -> u32 {
    let mut msg = Box::new([0u32; 0x40]);
    msg[0] = msg_type;
    let mut cpu = AcnhCpu::default();
    // SAFETY: `cpu` is a live CPU record and `msg` a writable 0x100-byte buffer, both held for the call.
    unsafe { acnh_kernel_ipc_request(&mut cpu, handle, msg.as_mut_ptr() as u64, size) }
}

#[test]
fn ipc_refusals_return_horizon_result_codes() {
    install_host();
    let h = connect();

    // TIPC (message type 16 and up): the reply needs more than the 0x100-byte message area.
    assert_eq!(request(h, 16, 0x100), RC_MESSAGE_TOO_LARGE);
    assert_eq!(RC_MESSAGE_TOO_LARGE, 0x20801);

    // CMIF Request (message type 4) on a plain session: the same refusal.
    assert_eq!(request(h, 4, 0x100), RC_MESSAGE_TOO_LARGE);

    // A message area too small for a HIPC header and a result word.
    assert_eq!(request(h, 16, 0x8), RC_INVALID_SIZE);
    assert_eq!(request(h, 4, 0), RC_INVALID_SIZE);
    assert_eq!(RC_INVALID_SIZE, 0xCA01);
}
