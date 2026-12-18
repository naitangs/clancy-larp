//! NVIDIA PC Latency Stats (`PCLStatsTraceLoggingProvider`) for environments
//! where Streamline's `sl.pcl.dll` is not driving ETW directly (e.g., direct
//! NVAPI Reflex when frame generation is off).
//!
//! Matches NVIDIA's `pclstats.h` ETW provider GUID, event names/fields, and the
//! `PC_Latency_Stats_Ping` Win32 message handshake that NVIDIA Overlay,
//! FrameView, and PresentMon consume to measure end-to-end PC Latency.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// Registered Win32 window message id (`PC_Latency_Stats_Ping`, or Streamline's
/// `slPCLGetState().statsWindowMessage` when Streamline is active).
static PING_MSG: AtomicU32 = AtomicU32::new(0);

/// Returns the ping window message id (`0` before initialization).
pub(crate) fn ping_message() -> u32 {
    PING_MSG.load(Relaxed)
}

/// Overrides the ping window message id (used when Streamline's `sl.pcl.dll`
/// reports `statsWindowMessage` via `slPCLGetState`).
pub(crate) fn set_ping_message(message: u32) {
    if message != 0 {
        PING_MSG.store(message, Relaxed);
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::Once;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{Acquire, Relaxed, Release}};
    use std::time::Duration;

    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, RegisterWindowMessageW,
    };
    use windows::core::{GUID, w};

    use super::{PING_MSG, set_ping_message};

    /// `{0d216f06-82a6-4d49-bc4f-8f38ae56efab}` — `PCLStatsTraceLoggingProvider`.
    const PROVIDER_GUID: GUID = GUID::from_values(
        0x0d21_6f06,
        0x82a6,
        0x4d49,
        [0xbc, 0x4f, 0x8f, 0x38, 0xae, 0x56, 0xef, 0xab],
    );

    const EVENT_PROVIDER_SET_TRAITS: u32 = 2;
    const EVENT_CONTROL_CODE_DISABLE_PROVIDER: u32 = 0;
    const EVENT_CONTROL_CODE_ENABLE_PROVIDER: u32 = 1;
    const EVENT_CONTROL_CODE_CAPTURE_STATE: u32 = 2;

    const WINEVENT_CHANNEL_TRACELOGGING: u8 = 11;
    const WINEVENT_LEVEL_VERBOSE: u8 = 5;

    const EVENT_DATA_DESCRIPTOR_TYPE_NONE: u8 = 0;
    const EVENT_DATA_DESCRIPTOR_TYPE_EVENT_METADATA: u8 = 1;
    const EVENT_DATA_DESCRIPTOR_TYPE_PROVIDER_METADATA: u8 = 2;

    /// `TlgInUINT32` / `TlgInUINT64` from `<TraceLoggingProvider.h>`.
    const TLG_IN_UINT32: u8 = 8;
    const TLG_IN_UINT64: u8 = 10;

    /// Builds a TraceLogging provider metadata blob `[u16 size_le, name..., 0]`.
    const fn provider_metadata<const N: usize>(name: &[u8]) -> [u8; N] {
        assert!(N == name.len() + 3);
        let mut out = [0u8; N];
        let size = (N as u16).to_le_bytes();
        out[0] = size[0];
        out[1] = size[1];
        let mut i = 0;
        while i < name.len() {
            out[2 + i] = name[i];
            i += 1;
        }
        out[2 + name.len()] = 0;
        out
    }

    const PROVIDER_METADATA: [u8; 31] = provider_metadata(b"PCLStatsTraceLoggingProvider");

    /// Builds an un-tagged TraceLogging event metadata blob:
    /// `[u16 size_le, u8 tag(0), name..., 0, (field_name..., 0, in_type)...]`.
    const fn event_metadata_0<const N: usize>(name: &[u8]) -> [u8; N] {
        assert!(N == 2 + 1 + name.len() + 1);
        let mut out = [0u8; N];
        let size = (N as u16).to_le_bytes();
        out[0] = size[0];
        out[1] = size[1];
        out[2] = 0;
        let mut i = 0;
        while i < name.len() {
            out[3 + i] = name[i];
            i += 1;
        }
        out[3 + name.len()] = 0;
        out
    }

    const fn event_metadata_1<const N: usize>(name: &[u8], f0: &[u8], t0: u8) -> [u8; N] {
        assert!(N == 2 + 1 + name.len() + 1 + f0.len() + 2);
        let mut out = [0u8; N];
        let size = (N as u16).to_le_bytes();
        out[0] = size[0];
        out[1] = size[1];
        out[2] = 0;
        let mut pos = 3;
        let mut i = 0;
        while i < name.len() {
            out[pos] = name[i];
            pos += 1;
            i += 1;
        }
        out[pos] = 0;
        pos += 1;
        i = 0;
        while i < f0.len() {
            out[pos] = f0[i];
            pos += 1;
            i += 1;
        }
        out[pos] = 0;
        out[pos + 1] = t0;
        out
    }

    const fn event_metadata_2<const N: usize>(
        name: &[u8],
        f0: &[u8],
        t0: u8,
        f1: &[u8],
        t1: u8,
    ) -> [u8; N] {
        assert!(N == 2 + 1 + name.len() + 1 + f0.len() + 2 + f1.len() + 2);
        let mut out = [0u8; N];
        let size = (N as u16).to_le_bytes();
        out[0] = size[0];
        out[1] = size[1];
        out[2] = 0;
        let mut pos = 3;
        let mut i = 0;
        while i < name.len() {
            out[pos] = name[i];
            pos += 1;
            i += 1;
        }
        out[pos] = 0;
        pos += 1;
        i = 0;
        while i < f0.len() {
            out[pos] = f0[i];
            pos += 1;
            i += 1;
        }
        out[pos] = 0;
        out[pos + 1] = t0;
        pos += 2;
        i = 0;
        while i < f1.len() {
            out[pos] = f1[i];
            pos += 1;
            i += 1;
        }
        out[pos] = 0;
        out[pos + 1] = t1;
        out
    }

    const META_INIT: [u8; 16] = event_metadata_0(b"PCLStatsInit");
    const META_FLAGS: [u8; 24] = event_metadata_1(b"PCLStatsFlags", b"Flags", TLG_IN_UINT32);
    const META_INPUT: [u8; 24] = event_metadata_1(b"PCLStatsInput", b"MsgId", TLG_IN_UINT32);
    const META_EVENT: [u8; 34] =
        event_metadata_2(b"PCLStatsEvent", b"Marker", TLG_IN_UINT32, b"FrameID", TLG_IN_UINT64);
    #[cfg_attr(not(test), allow(dead_code))]
    const META_SHUTDOWN: [u8; 20] = event_metadata_0(b"PCLStatsShutdown");

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EventDescriptor {
        id: u16,
        version: u8,
        channel: u8,
        level: u8,
        opcode: u8,
        task: u16,
        keyword: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EventDataDescriptor {
        ptr: u64,
        size: u32,
        kind: u8,
        reserved1: u8,
        reserved2: u16,
    }

    const _: () = assert!(size_of::<EventDescriptor>() == 16);
    const _: () = assert!(size_of::<EventDataDescriptor>() == 16);

    const TLG_EVENT_DESCRIPTOR: EventDescriptor = EventDescriptor {
        id: 0,
        version: 0,
        channel: WINEVENT_CHANNEL_TRACELOGGING,
        level: WINEVENT_LEVEL_VERBOSE,
        opcode: 0,
        task: 0,
        keyword: 0,
    };

    type EnableCallback = unsafe extern "system" fn(
        source_id: *const GUID,
        is_enabled: u32,
        level: u8,
        match_any_keyword: u64,
        match_all_keyword: u64,
        filter_data: *mut c_void,
        callback_context: *mut c_void,
    );

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn EventRegister(
            provider_id: *const GUID,
            enable_callback: Option<EnableCallback>,
            callback_context: *mut c_void,
            reg_handle: *mut u64,
        ) -> u32;
        fn EventSetInformation(
            reg_handle: u64,
            information_class: u32,
            event_information: *const c_void,
            information_length: u32,
        ) -> u32;
        fn EventWriteTransfer(
            reg_handle: u64,
            event_descriptor: *const EventDescriptor,
            activity_id: *const GUID,
            related_activity_id: *const GUID,
            user_data_count: u32,
            user_data: *const EventDataDescriptor,
        ) -> u32;
        #[cfg_attr(not(test), allow(dead_code))]
        fn EventUnregister(reg_handle: u64) -> u32;
    }

    static REG_HANDLE: AtomicU64 = AtomicU64::new(0);
    static ENABLED: AtomicBool = AtomicBool::new(false);
    static INIT: Once = Once::new();

    unsafe extern "system" fn provider_callback(
        _source_id: *const GUID,
        is_enabled: u32,
        _level: u8,
        _match_any_keyword: u64,
        _match_all_keyword: u64,
        _filter_data: *mut c_void,
        _callback_context: *mut c_void,
    ) {
        match is_enabled {
            EVENT_CONTROL_CODE_ENABLE_PROVIDER => ENABLED.store(true, Release),
            EVENT_CONTROL_CODE_DISABLE_PROVIDER => ENABLED.store(false, Release),
            EVENT_CONTROL_CODE_CAPTURE_STATE => {
                let handle = REG_HANDLE.load(Acquire);
                if handle != 0 {
                    let flags: u32 = 0;
                    let _ = write_1(handle, &META_FLAGS, &flags);
                }
            }
            _ => {}
        }
    }

    fn meta_header(event_meta: &[u8]) -> [EventDataDescriptor; 2] {
        [
            EventDataDescriptor {
                ptr: PROVIDER_METADATA.as_ptr() as u64,
                size: PROVIDER_METADATA.len() as u32,
                kind: EVENT_DATA_DESCRIPTOR_TYPE_PROVIDER_METADATA,
                reserved1: 0,
                reserved2: 0,
            },
            EventDataDescriptor {
                ptr: event_meta.as_ptr() as u64,
                size: event_meta.len() as u32,
                kind: EVENT_DATA_DESCRIPTOR_TYPE_EVENT_METADATA,
                reserved1: 0,
                reserved2: 0,
            },
        ]
    }

    fn write_0(handle: u64, event_meta: &[u8]) -> u32 {
        let desc = meta_header(event_meta);
        // SAFETY: `desc` has valid provider and event TraceLogging metadata pointers.
        unsafe {
            EventWriteTransfer(
                handle,
                &TLG_EVENT_DESCRIPTOR,
                std::ptr::null(),
                std::ptr::null(),
                desc.len() as u32,
                desc.as_ptr(),
            )
        }
    }

    fn write_1<T>(handle: u64, event_meta: &[u8], arg0: &T) -> u32 {
        let [m0, m1] = meta_header(event_meta);
        let desc = [
            m0,
            m1,
            EventDataDescriptor {
                ptr: std::ptr::from_ref(arg0) as u64,
                size: size_of::<T>() as u32,
                kind: EVENT_DATA_DESCRIPTOR_TYPE_NONE,
                reserved1: 0,
                reserved2: 0,
            },
        ];
        // SAFETY: `desc` points to live stack/static storage for the call's duration.
        unsafe {
            EventWriteTransfer(
                handle,
                &TLG_EVENT_DESCRIPTOR,
                std::ptr::null(),
                std::ptr::null(),
                desc.len() as u32,
                desc.as_ptr(),
            )
        }
    }

    fn write_2<T0, T1>(handle: u64, event_meta: &[u8], arg0: &T0, arg1: &T1) -> u32 {
        let [m0, m1] = meta_header(event_meta);
        let desc = [
            m0,
            m1,
            EventDataDescriptor {
                ptr: std::ptr::from_ref(arg0) as u64,
                size: size_of::<T0>() as u32,
                kind: EVENT_DATA_DESCRIPTOR_TYPE_NONE,
                reserved1: 0,
                reserved2: 0,
            },
            EventDataDescriptor {
                ptr: std::ptr::from_ref(arg1) as u64,
                size: size_of::<T1>() as u32,
                kind: EVENT_DATA_DESCRIPTOR_TYPE_NONE,
                reserved1: 0,
                reserved2: 0,
            },
        ];
        // SAFETY: `desc` points to live stack/static storage for the call's duration.
        unsafe {
            EventWriteTransfer(
                handle,
                &TLG_EVENT_DESCRIPTOR,
                std::ptr::null(),
                std::ptr::null(),
                desc.len() as u32,
                desc.as_ptr(),
            )
        }
    }

    pub(crate) fn init() {
        INIT.call_once(|| {
            // SAFETY: constant UTF-16 string literal for the global registered ping message.
            let msg = unsafe { RegisterWindowMessageW(w!("PC_Latency_Stats_Ping")) };
            set_ping_message(msg);

            let mut handle = 0u64;
            // SAFETY: valid GUID and static callback pointer; out handle initialized to 0.
            let reg_err = unsafe {
                EventRegister(
                    &PROVIDER_GUID,
                    Some(provider_callback),
                    std::ptr::null_mut(),
                    &mut handle,
                )
            };
            if reg_err != 0 || handle == 0 {
                tracing::warn!(error = reg_err, "PCLStats: EventRegister failed");
                return;
            }
            // SAFETY: `handle` is live and `PROVIDER_METADATA` has its length in bytes[0..2].
            let traits_err = unsafe {
                EventSetInformation(
                    handle,
                    EVENT_PROVIDER_SET_TRAITS,
                    PROVIDER_METADATA.as_ptr().cast(),
                    PROVIDER_METADATA.len() as u32,
                )
            };
            if traits_err != 0 {
                tracing::warn!(error = traits_err, "PCLStats: EventSetInformation(traits) failed");
            }
            REG_HANDLE.store(handle, Release);
            let _ = write_0(handle, &META_INIT);

            let spawned = std::thread::Builder::new()
                .name("clancy-pcl-ping".into())
                .spawn(ping_loop);
            match spawned {
                Ok(_) => tracing::info!(ping_message = msg, "PCLStats: ETW provider and ping loop active"),
                Err(e) => tracing::warn!(error = %e, "PCLStats: failed to spawn ping thread"),
            }
        });
    }

    fn ping_loop() {
        let mut rng = std::process::id().wrapping_mul(0x9E37_79B9) | 1;
        let current_pid = std::process::id();
        loop {
            // xorshift32 for 100..300 ms randomized ping cadence per `pclstats.h`.
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            std::thread::sleep(Duration::from_millis(100 + u64::from(rng % 200)));

            if !ENABLED.load(Acquire) {
                continue;
            }
            let handle = REG_HANDLE.load(Acquire);
            let msg = PING_MSG.load(Relaxed);
            if handle == 0 || msg == 0 {
                continue;
            }
            // SAFETY: Win32 foreground window query for the active process window.
            let hwnd = unsafe { GetForegroundWindow() };
            if hwnd.is_invalid() {
                continue;
            }
            let mut pid = 0u32;
            // SAFETY: `hwnd` was returned by `GetForegroundWindow`; `pid` is a valid out pointer.
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid == current_pid {
                let _ = write_1(handle, &META_INPUT, &msg);
                // SAFETY: `hwnd` belongs to the current process; `msg` is the registered ping id.
                let _ = unsafe { PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    pub(crate) fn marker(kind: u32, frame: u64) {
        if !ENABLED.load(Relaxed) {
            return;
        }
        let handle = REG_HANDLE.load(Acquire);
        if handle != 0 {
            let _ = write_2(handle, &META_EVENT, &kind, &frame);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn trace_logging_metadata_blobs_have_exact_lengths() {
            assert_eq!(
                u16::from_le_bytes([PROVIDER_METADATA[0], PROVIDER_METADATA[1]]) as usize,
                PROVIDER_METADATA.len()
            );
            assert_eq!(*PROVIDER_METADATA.last().unwrap(), 0);

            assert_eq!(u16::from_le_bytes([META_INIT[0], META_INIT[1]]) as usize, META_INIT.len());
            assert_eq!(u16::from_le_bytes([META_FLAGS[0], META_FLAGS[1]]) as usize, META_FLAGS.len());
            assert_eq!(u16::from_le_bytes([META_INPUT[0], META_INPUT[1]]) as usize, META_INPUT.len());
            assert_eq!(u16::from_le_bytes([META_EVENT[0], META_EVENT[1]]) as usize, META_EVENT.len());
            assert_eq!(
                u16::from_le_bytes([META_SHUTDOWN[0], META_SHUTDOWN[1]]) as usize,
                META_SHUTDOWN.len()
            );

            assert_eq!(*META_FLAGS.last().unwrap(), TLG_IN_UINT32);
            assert_eq!(*META_INPUT.last().unwrap(), TLG_IN_UINT32);
            assert_eq!(*META_EVENT.last().unwrap(), TLG_IN_UINT64);
        }

        #[test]
        fn ping_window_message_and_etw_registration_roundtrip() {
            // SAFETY: constant UTF-16 literal.
            let msg = unsafe { RegisterWindowMessageW(w!("PC_Latency_Stats_Ping")) };
            assert!((0xC000..=0xFFFF).contains(&msg), "unexpected message id: {msg:#x}");

            // Register under an isolated test GUID so global `REG_HANDLE` stays untouched.
            let test_guid = GUID::from_values(
                0x0d21_6f07,
                0x82a6,
                0x4d49,
                [0xbc, 0x4f, 0x8f, 0x38, 0xae, 0x56, 0xef, 0xab],
            );
            let mut handle = 0u64;
            // SAFETY: valid test GUID and output pointer.
            let err = unsafe { EventRegister(&test_guid, None, std::ptr::null_mut(), &mut handle) };
            assert_eq!(err, 0, "EventRegister failed: {err}");
            assert_ne!(handle, 0);

            // SAFETY: `handle` is live and `PROVIDER_METADATA` starts with its u16 size.
            let err = unsafe {
                EventSetInformation(
                    handle,
                    EVENT_PROVIDER_SET_TRAITS,
                    PROVIDER_METADATA.as_ptr().cast(),
                    PROVIDER_METADATA.len() as u32,
                )
            };
            assert_eq!(err, 0, "EventSetInformation failed: {err}");

            assert_eq!(write_0(handle, &META_INIT), 0);
            assert_eq!(write_2(handle, &META_EVENT, &8u32, &42u64), 0);
            assert_eq!(write_0(handle, &META_SHUTDOWN), 0);

            // SAFETY: `handle` was returned by `EventRegister`.
            let err = unsafe { EventUnregister(handle) };
            assert_eq!(err, 0, "EventUnregister failed: {err}");
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub(crate) fn init() {}
    pub(crate) fn marker(_kind: u32, _frame: u64) {}
}

pub(crate) use imp::{init, marker};
