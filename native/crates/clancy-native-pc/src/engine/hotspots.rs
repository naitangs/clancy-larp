//! Three hot spots of the engine's own code, each with the same result in fewer cycles.
//!
//! - `CLANCY_TITLE_LOCK_ADD` (on): 44 places add to one counter with a loop that reads it, adds, and tries to store;
//!   each time another thread was there first it starts again. One locked addition does it. All or none are changed, and only if nothing in the whole
//!   program jumps into the middle of one.
//! - `CLANCY_TITLE_FAST_SCAN` (on): a table of 2,248 places, nearly all empty, is looked through 16 at a time.
//! - `CLANCY_TITLE_DIV4` (on): a division by what is always 4 is a shift.
use std::sync::atomic::{AtomicUsize, Ordering};

static BASE: AtomicUsize = AtomicUsize::new(0);

fn on(value: Option<&str>) -> bool {
    !matches!(value.map(|v| v.trim().to_ascii_lowercase()).as_deref(), Some("0" | "false" | "off" | "no"))
}

/// Call after every other hook is placed and before the program runs.
pub(super) fn install(base: usize, info: &clancy_native_pe::ImageInfo) {
    if super::places().is_err() {
        return;
    }
    BASE.store(base, Ordering::Release);
    let asked = |name: &str| std::env::var(name).ok();
    if on(asked("CLANCY_TITLE_LOCK_ADD").as_deref()) {
        install_cas_to_lock_add(base, info);
    }
    if on(asked("CLANCY_TITLE_DIV4").as_deref()) {
        install_div4_patch(base);
    }
    if on(asked("CLANCY_TITLE_FAST_SCAN").as_deref()) {
        install_fast_scan_4da9ec0(base);
    }
    if on(asked(rt_collector::SWITCH).as_deref()) {
        match rt_collector::install(base, info) {
            Ok(()) => tracing::info!("RT collector four-record prefetch installed"),
            Err(e) => tracing::warn!("RT collector prefetch skipped: {e}"),
        }
    }
}
/// Verify the scan and both helpers before the independent QueuePop detour.
pub(super) fn install_priority_scan(base: usize, info: &clancy_native_pe::ImageInfo) {
    if super::places().is_ok() && on(std::env::var("CLANCY_TITLE_PRIORITY_SCAN").ok().as_deref()) {
        priority_scan::install(base, info);
    }
}

mod priority_scan {
    use std::sync::atomic::{AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering};

    const SCAN_RVA: usize = 0x04d9_d9f0;
    const CODE_LEN: usize = 0xb1;
    const CODE_HASH: &str = "5fd5946abf7dbcfac8fa8852f32a30c7d95d1f8e935c24c7063a1118203da160";
    const ENTRY_LEN: usize = 16;
    const RING_SIZE: usize = 2048;
    const QUEUE_SIZE: usize = 8 + RING_SIZE * (size_of::<u32>() + size_of::<u64>());
    const VALUE_OFFSET: usize = 8 + RING_SIZE * size_of::<u32>();

    /// The signed top priority and the queue array come from the verified guest
    /// scheduler. Each queue owns two cursors, one sequence and one value per
    /// slot. The producer publishes the value before the sequence; the winner
    /// of the read-cursor CAS returns the value before releasing the slot.
    unsafe extern "win64" fn scan(scheduler: *mut u8) -> u64 {
        // SAFETY: the guest passes an aligned scheduler with queues through top.
        // The array stays live for the duration of the call. All concurrently
        // accessed queue words are naturally aligned and use matching x64 widths.
        unsafe {
            let top = AtomicI32::from_ptr(scheduler.add(0x18).cast()).load(Ordering::Relaxed);
            if top < 0 {
                return 0;
            }
            let queues = AtomicPtr::<u8>::from_ptr(scheduler.add(8).cast());
            for priority in (0..=top as usize).rev() {
                let offset = priority * QUEUE_SIZE;
                let queue = queues.load(Ordering::Relaxed).add(offset);
                let write = AtomicU32::from_ptr(queue.cast());
                let read = AtomicU32::from_ptr(queue.add(4).cast());
                if write.load(Ordering::Acquire) == read.load(Ordering::Relaxed) {
                    continue;
                }

                // The retail entry reloads the array pointer before dequeueing.
                let queue = queues.load(Ordering::Relaxed).add(offset);
                let read = AtomicU32::from_ptr(queue.add(4).cast());
                let mut cursor = read.load(Ordering::Relaxed);
                loop {
                    let index = cursor as usize & (RING_SIZE - 1);
                    let slot = AtomicU32::from_ptr(queue.add(8 + index * size_of::<u32>()).cast());
                    let sequence = slot.load(Ordering::Acquire);
                    let next = cursor.wrapping_add(1);
                    if sequence == next {
                        match read.compare_exchange(cursor, next, Ordering::SeqCst, Ordering::Relaxed) {
                            Ok(_) => {
                                let value = AtomicU64::from_ptr(
                                    queue.add(VALUE_OFFSET + index * size_of::<u64>()).cast(),
                                )
                                .load(Ordering::Relaxed);
                                slot.store(cursor.wrapping_add(RING_SIZE as u32), Ordering::Release);
                                if value != 0 {
                                    return value;
                                }
                                break;
                            }
                            Err(_) => {
                                #[cfg(test)]
                                CAS_RETRIES.fetch_add(1, Ordering::Relaxed);
                                // Other consumers can advance again during PAUSE.
                                // Refresh before touching another slot or retrying CAS.
                                std::hint::spin_loop();
                                cursor = read.load(Ordering::Relaxed);
                            }
                        }
                    } else if (sequence.wrapping_sub(next) as i32) < 0 {
                        break;
                    } else {
                        #[cfg(test)]
                        AHEAD_RETRIES.fetch_add(1, Ordering::Relaxed);
                        std::hint::spin_loop();
                        cursor = read.load(Ordering::Relaxed);
                    }
                }
            }
        }
        0
    }

    #[cfg(test)]
    static CAS_RETRIES: AtomicU64 = AtomicU64::new(0);
    #[cfg(test)]
    static AHEAD_RETRIES: AtomicU64 = AtomicU64::new(0);

    fn code_matches(code: &[u8]) -> bool {
        code.len() == CODE_LEN && blake3::hash(code).to_hex().as_str() == CODE_HASH
    }

    pub(super) fn install(base: usize, info: &clancy_native_pe::ImageInfo) {
        let end = SCAN_RVA + CODE_LEN;
        let mapped_code = end <= info.size_of_image as usize
            && info.sections.iter().any(|s| {
                let start = s.rva as usize;
                s.characteristics & 0x2000_0000 != 0
                    && start <= SCAN_RVA
                    && end - start <= (s.virtual_size.min(s.file_size) as usize)
            });
        if !mapped_code {
            tracing::warn!("priority scan skipped: missing executable image range");
            return;
        }
        // SAFETY: the caller verified the retail file hash and owns the mapped
        // image before any title threads start. The range is in executable code.
        let target = base + SCAN_RVA;
        // The whole 0xb1-byte scan and its helpers are compared by hash before
        // the 16-byte entry is replaced.
        let code = unsafe { std::slice::from_raw_parts(target as *const u8, CODE_LEN) };
        if !code_matches(code) {
            tracing::warn!("priority scan skipped: scan or helper bytes differ");
            return;
        }
        let original: [u8; ENTRY_LEN] = code[..ENTRY_LEN].try_into().unwrap();
        // SAFETY: the verified image is not running yet.
        match unsafe { replace(target, &original) } {
            Ok(()) => tracing::info!("native priority scan installed (CLANCY_TITLE_PRIORITY_SCAN=1)"),
            Err(err) => tracing::warn!("priority scan skipped: {err}"),
        }
    }

    /// Redirects a verified retail entry before it starts executing.
    unsafe fn replace(
        target: usize,
        original: &[u8; ENTRY_LEN],
    ) -> Result<(), clancy_native_loader::DetourError> {
        // jmp [rip+0], the native Win64 entry address, and two padding bytes.
        // The displaced range consists of complete instructions and is never run.
        let mut jump = [0x90; ENTRY_LEN];
        jump[..6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
        jump[6..14].copy_from_slice(&(scan as *const () as u64).to_le_bytes());
        unsafe { clancy_native_loader::patch(target, original, &jump) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE,
            VirtualAlloc, VirtualFree, VirtualProtect,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        use std::{ffi::c_void, ptr::null};

        type Scan = unsafe extern "win64" fn(*mut u8) -> u64;

        struct RetailCode(*mut c_void);

        impl RetailCode {
            fn new(code: &[u8]) -> Self {
                // SAFETY: private page; the scan and both of its relative call
                // targets are copied together and I-cache is synced before use.
                unsafe {
                    let page =
                        VirtualAlloc(null(), code.len(), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
                    assert!(!page.is_null());
                    let page = Self(page);
                    std::ptr::copy_nonoverlapping(code.as_ptr(), page.0.cast(), code.len());
                    let mut old = 0;
                    assert_ne!(
                        VirtualProtect(page.0, code.len(), PAGE_EXECUTE_READ, &mut old),
                        0
                    );
                    assert_ne!(
                        FlushInstructionCache(GetCurrentProcess(), page.0, code.len()),
                        0
                    );
                    page
                }
            }

            fn scan(&self) -> Scan {
                // SAFETY: this page starts with verified Win64 code for this ABI.
                unsafe { std::mem::transmute(self.0) }
            }
        }

        impl Drop for RetailCode {
            fn drop(&mut self) {
                // SAFETY: the private allocation has no outstanding callers.
                unsafe { VirtualFree(self.0, 0, MEM_RELEASE) };
            }
        }

        #[repr(C)]
        struct Scheduler {
            unused: u64,
            queues: *mut u64,
            unused2: u64,
            top: i32,
        }

        #[test]
        #[ignore = "requires CLANCY_TEST_PROGRAM or CLANCY_PRIORITY_SCAN_TEST_IMAGE pointing at the retail image"]
        fn priority_scan_matches_retail() {
            let path = std::env::var_os("CLANCY_PRIORITY_SCAN_TEST_IMAGE").or_else(|| std::env::var_os("CLANCY_TEST_PROGRAM")).expect("retail image path");
            let image = std::fs::read(path).expect("read retail image");
            assert_eq!(blake3::hash(&image).to_hex().as_str(), crate::title::BUILD);
            let info = clancy_native_pe::ImageInfo::parse(&image).unwrap();
            let section = info
                .sections
                .iter()
                .find(|s| {
                    s.rva as usize <= SCAN_RVA && SCAN_RVA + CODE_LEN <= (s.rva + s.file_size) as usize
                })
                .unwrap();
            let at = section.file_offset as usize + SCAN_RVA - section.rva as usize;
            let code = &image[at..at + CODE_LEN];
            assert!(code_matches(code));
            let mut bad = code.to_vec();
            let pop = crate::engine::spins::FIXES.mpmc_pop;
            assert_eq!(pop.rva - SCAN_RVA, 0x70);
            let offset = pop.rva - SCAN_RVA;
            assert_eq!(&code[offset..offset + pop.entry.len()], pop.entry);
            bad[offset] ^= 1;
            assert!(!code_matches(&bad));
            let retail = RetailCode::new(code);
            let patched = RetailCode::new(code);
            // The installer reads only this verified span of the mapped image.
            install((patched.0 as usize).checked_sub(SCAN_RVA).unwrap(), &info);
            // SAFETY: the page is still readable. The spin fix must see every original byte of QueuePop.
            let after = unsafe { std::slice::from_raw_parts(patched.0.cast::<u8>(), CODE_LEN) };
            assert_eq!(&after[..6], &[0xff, 0x25, 0, 0, 0, 0]);
            assert_eq!(&after[6..14], &(scan as *const () as u64).to_le_bytes());
            assert_eq!(&after[ENTRY_LEN..], &code[ENTRY_LEN..]);

            const QUEUES: usize = 16;
            let mut want = vec![0u64; QUEUES * QUEUE_SIZE / 8];
            let mut got = want.clone();
            let mut seed = 0x4d9d_9f00_3261_fd0u64;
            let mut random = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };
            const CASES: usize = 12_000;
            let mut consumed = 0;
            let mut empty = 0;
            for case in 0..CASES {
                want.fill(0);
                let top = (random() % (QUEUES as u64 + 4)) as i32 - 4;
                for (priority, queue) in want.chunks_exact_mut(QUEUE_SIZE / 8).enumerate() {
                    let cursor = match (case + priority) % 7 {
                        0 => u32::MAX,
                        1 => i32::MAX as u32,
                        2 => i32::MIN as u32,
                        3 => RING_SIZE as u32 - 1,
                        _ => random() as u32,
                    };
                    let mode = random() % 5;
                    let written = cursor.wrapping_add(match mode {
                        0 => 0,
                        2 => 2,
                        _ => 1,
                    });
                    queue[0] = u64::from(written) | (u64::from(cursor) << 32);
                    let sequence = if mode == 1 {
                        cursor.wrapping_sub(11)
                    } else {
                        cursor.wrapping_add(1)
                    };
                    publish_fixture(
                        queue,
                        cursor,
                        sequence,
                        if mode == 2 { 0 } else { random() },
                    );
                    if mode == 2 {
                        // A second ready entry must stay queued when the first
                        // is zero and the scan descends to the lower priority.
                        publish_fixture(queue, cursor.wrapping_add(1), written, random() | 1);
                    }
                }
                got.copy_from_slice(&want);
                let mut want_arg = Scheduler {
                    unused: 0,
                    queues: want.as_mut_ptr(),
                    unused2: 0,
                    top,
                };
                let mut got_arg = Scheduler {
                    queues: got.as_mut_ptr(),
                    ..want_arg
                };
                // SAFETY: both arguments point to independent, aligned scheduler
                // fixtures with valid cursor and slot storage at every priority.
                let (expected, actual) = unsafe {
                    (
                        retail.scan()((&raw mut want_arg).cast()),
                        patched.scan()((&raw mut got_arg).cast()),
                    )
                };
                assert_eq!(actual, expected, "return value at case {case}");
                assert!(want == got, "queue mutation at case {case}");
                consumed += usize::from(actual != 0);
                empty += usize::from(actual == 0);
            }
            assert!(consumed > 1000 && empty > 1000);
            let retail_state = concurrent_ring(retail.scan());
            let native_state = concurrent_ring(patched.scan());
            assert!(
                retail_state == native_state,
                "final ring state differs under contention"
            );
            let cas_retries = CAS_RETRIES.load(Ordering::Relaxed);
            let ahead_retries = AHEAD_RETRIES.load(Ordering::Relaxed);
            assert!(
                cas_retries > 0 && ahead_retries > 0,
                "queue retry paths were not exercised"
            );
            println!(
                "concurrent retail/native cases: 65536 queue entries per arm, CAS retries={cas_retries}, ahead retries={ahead_retries}, mismatches=0"
            );
            println!(
                "priority_scan retail parity cases={CASES} consumed={consumed} empty={empty} mismatches=0"
            );
        }

        fn publish_fixture(queue: &mut [u64], cursor: u32, sequence: u32, value: u64) {
            let i = cursor as usize & (RING_SIZE - 1);
            queue[1 + i / 2] |= u64::from(sequence) << ((i % 2) * 32);
            queue[VALUE_OFFSET / 8 + i] = value;
        }

        #[test]
        fn scan_descends_after_a_zero_and_preserves_unpublished_and_lower_slots() {
            let mut queues = vec![0u64; 4 * QUEUE_SIZE / 8];
            let mut scheduler = Scheduler { unused: 0, queues: queues.as_mut_ptr(), unused2: 0, top: -1 };
            let stride = QUEUE_SIZE / 8;
            for (i, q) in queues.chunks_exact_mut(stride).enumerate() {
                q[0] = 1;
                publish_fixture(q, 0, u32::from(i != 2), [11, 22, 33, 0][i]);
            }
            let high = &mut queues[3 * stride..];
            high[0] = 2;
            publish_fixture(high, 1, 2, 44);
            let mut expected = queues.clone();
            // SAFETY: the scheduler points to four complete, aligned queues throughout.
            unsafe {
                assert_eq!(scan((&raw mut scheduler).cast()), 0);
                assert!(queues == expected);
                scheduler.top = 3;
                assert_eq!(scan((&raw mut scheduler).cast()), 22);
                for i in [3, 1] {
                    expected[i * stride] += 1 << 32;
                    expected[i * stride + 1] += RING_SIZE as u64 - 1;
                }
                assert!(queues == expected);
                assert_eq!(scan((&raw mut scheduler).cast()), 44);
                assert_eq!(scan((&raw mut scheduler).cast()), 11);
                assert_eq!(scan((&raw mut scheduler).cast()), 0);
            }
        }

        #[test]
        fn native_scan_drains_wrapped_ring_once_per_item() {
            let ring = concurrent_ring(scan);
            let end = (u32::MAX - 617).wrapping_add(65_536);
            assert_eq!(ring[0], u64::from(end) | (u64::from(end) << 32));
        }

        fn concurrent_ring(scan: Scan) -> Vec<u64> {
            use std::sync::Barrier;
            use std::time::{Duration, Instant};

            const ITEMS: u64 = 65_536;
            const FIRST: u32 = u32::MAX - 617;
            let mut buffer = vec![0u64; QUEUE_SIZE / 8];
            buffer[0] = u64::from(FIRST) | (u64::from(FIRST) << 32);
            for n in 0..RING_SIZE {
                let cursor = FIRST.wrapping_add(n as u32);
                publish_fixture(&mut buffer, cursor, cursor, 0);
            }
            let base = buffer.as_mut_ptr() as usize;
            let left = AtomicU64::new(ITEMS);
            let consumed = (0..ITEMS).map(|_| AtomicU32::new(0)).collect::<Vec<_>>();
            let deadline = Instant::now() + Duration::from_secs(20);
            let start = Barrier::new(5);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    let (start, consumed, left) = (&start, &consumed, &left);
                    scope.spawn(move || {
                        let mut scheduler = Scheduler {
                            unused: 0,
                            queues: base as *mut u64,
                            unused2: 0,
                            top: 0,
                        };
                        start.wait();
                        while left.load(Ordering::Acquire) > 0 {
                            assert!(Instant::now() < deadline, "ring did not drain");
                            // SAFETY: the producer and consumers use the guest's
                            // atomic slot protocol and the allocation stays live.
                            let value = unsafe { scan((&raw mut scheduler).cast()) };
                            if value != 0 {
                                consumed[(value - 1) as usize].fetch_add(1, Ordering::Relaxed);
                                left.fetch_sub(1, Ordering::Release);
                            }
                        }
                    });
                }
                start.wait();
                let queue = base as *mut u8;
                // SAFETY: the producer owns the write counter and each slot's
                // value until it publishes the sequence. Consumers release the
                // slot before the producer uses it again.
                unsafe {
                    let write = AtomicU32::from_ptr(queue.cast());
                    for n in 0..ITEMS {
                        let cursor = FIRST.wrapping_add(n as u32);
                        let index = cursor as usize & (RING_SIZE - 1);
                        let seq = AtomicU32::from_ptr(queue.add(8 + index * size_of::<u32>()).cast());
                        while seq.load(Ordering::Acquire) != cursor {
                            assert!(Instant::now() < deadline, "ring did not free a slot");
                            std::hint::spin_loop();
                        }
                        write.store(cursor.wrapping_add(1), Ordering::Relaxed);
                        if n % 32 == 0 {
                            std::thread::yield_now();
                        }
                        AtomicU64::from_ptr(queue.add(VALUE_OFFSET + index * size_of::<u64>()).cast())
                            .store(n + 1, Ordering::Relaxed);
                        seq.store(cursor.wrapping_add(1), Ordering::Release);
                    }
                }
            });
            assert!(consumed.iter().all(|n| n.load(Ordering::Relaxed) == 1));
            buffer
        }
    }
}

mod rt_collector {
    pub(super) const SWITCH: &str = "CLANCY_TITLE_RT_PREFETCH";

    const SELECT_RVA: usize = 0x0326_26dd;
    const INDEX_RVA: usize = 0x0326_26fb;
    const SITE: usize = 0x0326_2703;
    const INDEX_LOAD: [u8; 8] = [
        0x4c, 0x8d, 0x34, 0x52, // lea r14, [rdx + rdx*2]
        0x4a, 0x8b, 0x0c, 0xf7, // mov rcx, [rdi + r14*8]
    ];
    const LOOKAHEAD: usize = 4;
    const RECORD_BYTES: usize = 24;

    // Fingerprint the count initialization, segment selection and loop back edge.
    // These are also protected by the retail title hash at install.
    const COUNTS: [u8; 16] = [
        0x8b, 0xae, 0xac, 0, 0, 0, // mov ebp, [rsi + 0xac]
        0x44, 0x8b, 0xbe, 0x9c, 0, 0, 0, // mov r15d, [rsi + 0x9c]
        0x41, 0x01, 0xef, // add r15d, ebp
    ];
    const SELECT: [u8; 30] = [
        0x31, 0xc0, 0x41, 0x39, 0xed, 0x89, 0xe9, 0x44, 0x89, 0xea, 0x0f, 0x92, 0xc0, 0x41, 0x0f, 0x42,
        0xca, 0xc1, 0xe0, 0x04, 0x29, 0xca, 0x48, 0x8b, 0xbc, 0x06, 0xa0, 0, 0, 0,
    ];
    const ADVANCE: [u8; 12] = [
        0x41, 0xff, 0xc5, // inc r13d
        0x45, 0x39, 0xfd, // cmp r13d, r15d
        0x0f, 0x85, 0xd6, 0xfd, 0xff, 0xff, // jne 0x32626dd
    ];
    const ORIGINAL: [u8; 11] = [
        0x48, 0x89, 0x8c, 0x24, 0xa0, 0, 0, 0, // mov [rsp + 0xa0], rcx
        0x48, 0x85, 0xc9, // test rcx, rcx
    ];

    // At SITE, RDI is the current segment's array, EDX its local index,
    // EBP the first segment's count and R15D the combined count. EAX is 0
    // for segment two or 16 for segment one.
    //
    // Keep the original record lookup at INDEX_RVA, including its fault site.
    // Replay the stack store first. CALL reserves eight bytes for its return,
    // so the original [RSP + 0xa0] destination is [RSP + 0xa8] in this stub.
    // Use the actual local index EDX for the bounds check. RCX is restored
    // from the just-written stack slot before the original TEST. The hint
    // dereferences no record or entity pointer.
    //
    // The copied stub has only internal, relative branches.
    core::arch::global_asm!(
        r"
        .text
        .globl clancy_rt_collector_prefetch_begin
        .globl clancy_rt_collector_prefetch_end
    clancy_rt_collector_prefetch_begin:
        mov [rsp + 0xa8], rcx
        mov ecx, r15d
        sub ecx, ebp
        test eax, eax
        cmovne ecx, ebp
        sub ecx, edx
        jbe 2f
        cmp ecx, {lookahead}
        jbe 2f
        prefetcht0 [rdi + r14*8 + {lookahead_bytes}]
    2:
        mov rcx, [rsp + 0xa8]
        test rcx, rcx
        ret
    clancy_rt_collector_prefetch_end:
        ",
        lookahead = const LOOKAHEAD,
        lookahead_bytes = const LOOKAHEAD * RECORD_BYTES,
    );

    unsafe extern "C" {
        static clancy_rt_collector_prefetch_begin: u8;
        static clancy_rt_collector_prefetch_end: u8;
    }

    fn stub() -> &'static [u8] {
        let begin = &raw const clancy_rt_collector_prefetch_begin;
        let end = &raw const clancy_rt_collector_prefetch_end;
        // SAFETY: both symbols delimit the single immutable assembly routine above.
        unsafe { std::slice::from_raw_parts(begin, end.addr() - begin.addr()) }
    }

    const GUARDS: [(usize, &[u8]); 5] = [
        (0x0326_25eb, &COUNTS),
        (SELECT_RVA, &SELECT),
        (INDEX_RVA, &INDEX_LOAD),
        (SITE, &ORIGINAL),
        (0x0326_28fb, &ADVANCE),
    ];

    fn verify(code: &[(u32, &[u8])], pdata: &[(u32, u32, u32)], chained: &[(u32, u32)]) -> Result<(), String> {
        for (rva, expected) in GUARDS {
            if !code.iter().any(|&(start, section)| {
                rva.checked_sub(start as usize).and_then(|i| section.get(i..i + expected.len())) == Some(expected)
            }) {
                return Err(format!("missing or changed executable loop bytes at {rva:#x}"));
            }
        }
        // RDI, EAX and R14 must have been set by this loop, even on the second segment.
        let mut spans = [(SELECT_RVA as u64, (SITE + ORIGINAL.len()) as u64, None)];
        super::verify_spans_no_interior_targets(code, pdata, chained, &mut spans)
    }

    pub(super) fn install(base: usize, info: &clancy_native_pe::ImageInfo) -> Result<(), String> {
        super::verify_image_patch_targets(base, info, verify)?;
        // SAFETY: checked executable loop and incoming branches, before the title runs.
        // call_stub verifies both displaced instructions again and fills the tail with NOPs.
        unsafe { clancy_native_loader::call_stub(base + SITE, &ORIGINAL, stub()) }.map_err(|e| e.to_string())
    }

    #[test]
    fn bounded_collector_signature_and_opt_out() {
        assert_eq!(SWITCH, "CLANCY_TITLE_RT_PREFETCH");
        assert!(super::on(None));
        assert!(!super::on(Some("0")));
        assert_eq!(SITE, 0x0326_2703);
        assert_eq!(ORIGINAL, [0x48, 0x89, 0x8c, 0x24, 0xa0, 0, 0, 0, 0x48, 0x85, 0xc9]);
        assert_eq!(INDEX_RVA + INDEX_LOAD.len(), SITE);
        let code = GUARDS.map(|(at, bytes)| (at as u32, bytes));
        verify(&code, &[], &[]).unwrap();
        for i in 0..code.len() {
            let mut changed = code;
            changed[i].1 = &changed[i].1[1..];
            assert!(verify(&changed, &[], &[]).is_err());
        }
        assert!(verify(&code, &[(SITE as u32, SITE as u32 + 11, 0)], &[]).is_err());
        assert!(stub().starts_with(&[0x48, 0x89, 0x8c, 0x24, 0xa8, 0, 0, 0]));
        assert!(stub().windows(6).any(|w| w == [0x42, 0x0f, 0x18, 0x4c, 0xf7, 96]));
        assert!(stub().ends_with(&[0x48, 0x8b, 0x8c, 0x24, 0xa8, 0, 0, 0, 0x48, 0x85, 0xc9, 0xc3]));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CasPatchKind {
    /// All four outputs (`eax`, `ecx`, `rN32`, `EFLAGS`) proven locally dead -> `lock add dword ptr [base], delta`.
    DirectAdd,
    /// Full observable-result & flags preservation:
    /// `mov eax, delta; lock xadd dword ptr [base], eax; mov ecx, eax; lea rN32, [rcx + delta]; cmp ecx, eax`.
    XaddFull,
    /// Site `0x325b229` only: leaves intervening `lea rdi, [rbx + 0x12a8]` untouched and omits
    /// trailing `cmp ecx, eax` (1 byte over span; `0x325b257` overwrites flags before any use).
    XaddNoCmp,
}

struct CasSite {
    lea_rva: usize,
    span_rva: usize,
    kind: CasPatchKind,
    #[cfg_attr(not(test), allow(dead_code))]
    delta: i32,
    expected: &'static [u8],
    patch: &'static [u8],
}

static CAS_SITES: [CasSite; 44] = [
    CasSite {
        lea_rva: 0x0056ABA,
        span_rva: 0x0056AB7,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xED],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x66, 0x90],
    },
    CasSite {
        lea_rva: 0x0056AE0,
        span_rva: 0x0056ADD,
        kind: CasPatchKind::XaddFull,
        delta: -67108864,
        expected: &[0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xED],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0xFC, 0xF0, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x39, 0xC1, 0x66, 0x90],
    },
    CasSite {
        lea_rva: 0x0093323,
        span_rva: 0x0093321,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x8B, 0x0E, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x16, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x0F, 0xC1, 0x06, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x90],
    },
    CasSite {
        lea_rva: 0x00943C7,
        span_rva: 0x00943C4,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x41, 0x8B, 0x0F, 0x44, 0x8D, 0x81, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x45, 0x0F, 0xB1, 0x07, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x07, 0x89, 0xC1, 0x44, 0x8D, 0x81, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x66, 0x90],
    },
    CasSite {
        lea_rva: 0x00943EB,
        span_rva: 0x00943E8,
        kind: CasPatchKind::XaddFull,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x0F, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x17, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xED],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0xFC, 0xF0, 0x41, 0x0F, 0xC1, 0x07, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x39, 0xC1, 0x66, 0x90],
    },
    CasSite {
        lea_rva: 0x00BFB42,
        span_rva: 0x00BFB40,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x8B, 0x0B, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x13, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x0F, 0xC1, 0x03, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x90],
    },
    CasSite {
        lea_rva: 0x00BFB66,
        span_rva: 0x00BFB64,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x8B, 0x0B, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x13, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xF0, 0x81, 0x03, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x1F, 0x40, 0x00],
    },
    CasSite {
        lea_rva: 0x00BFC3F,
        span_rva: 0x00BFC3D,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x8B, 0x0B, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x13, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x0F, 0xC1, 0x03, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x90],
    },
    CasSite {
        lea_rva: 0x00BFC63,
        span_rva: 0x00BFC61,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x8B, 0x0B, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x13, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xF0, 0x81, 0x03, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x1F, 0x40, 0x00],
    },
    CasSite {
        lea_rva: 0x00BFD16,
        span_rva: 0x00BFD14,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x8B, 0x0B, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x13, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x0F, 0xC1, 0x03, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x90],
    },
    CasSite {
        lea_rva: 0x00BFD3A,
        span_rva: 0x00BFD38,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x8B, 0x0B, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x13, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xF0, 0x81, 0x03, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x1F, 0x40, 0x00],
    },
    CasSite {
        lea_rva: 0x0139B5B,
        span_rva: 0x0139B59,
        kind: CasPatchKind::XaddFull,
        delta: -67108864,
        expected: &[0x8B, 0x0F, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x17, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0xFC, 0xF0, 0x0F, 0xC1, 0x07, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x39, 0xC1, 0x90],
    },
    CasSite {
        lea_rva: 0x013E3A1,
        span_rva: 0x013E39D,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x41, 0x8B, 0x0C, 0x24, 0x44, 0x8D, 0x81, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x45, 0x0F, 0xB1, 0x04, 0x24, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEB],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x04, 0x24, 0x89, 0xC1, 0x44, 0x8D, 0x81, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x0F, 0x1F, 0x00],
    },
    CasSite {
        lea_rva: 0x013E3C7,
        span_rva: 0x013E3C3,
        kind: CasPatchKind::XaddFull,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x0C, 0x24, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x14, 0x24, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0xFC, 0xF0, 0x41, 0x0F, 0xC1, 0x04, 0x24, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x39, 0xC1, 0x0F, 0x1F, 0x00],
    },
    CasSite {
        lea_rva: 0x01406B0,
        span_rva: 0x01406AE,
        kind: CasPatchKind::XaddFull,
        delta: -67108864,
        expected: &[0x8B, 0x0F, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x17, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0xFC, 0xF0, 0x0F, 0xC1, 0x07, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x39, 0xC1, 0x90],
    },
    CasSite {
        lea_rva: 0x02747E5,
        span_rva: 0x02747E2,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xED],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x66, 0x90],
    },
    CasSite {
        lea_rva: 0x027480B,
        span_rva: 0x0274808,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xED],
        patch: &[0xF0, 0x81, 0x45, 0x00, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x1F, 0x44, 0x00, 0x00],
    },
    CasSite {
        lea_rva: 0x248CB28,
        span_rva: 0x248CB24,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x41, 0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x0F, 0x1F, 0x00],
    },
    CasSite {
        lea_rva: 0x248CB50,
        span_rva: 0x248CB4C,
        kind: CasPatchKind::XaddFull,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0xFC, 0xF0, 0x41, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x39, 0xC1, 0x0F, 0x1F, 0x00],
    },
    CasSite {
        lea_rva: 0x248CC78,
        span_rva: 0x248CC74,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x41, 0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x0F, 0x1F, 0x00],
    },
    CasSite {
        lea_rva: 0x248CCA0,
        span_rva: 0x248CC9C,
        kind: CasPatchKind::XaddFull,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0xFC, 0xF0, 0x41, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x39, 0xC1, 0x0F, 0x1F, 0x00],
    },
    CasSite {
        lea_rva: 0x248CD77,
        span_rva: 0x248CD74,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x41, 0x8B, 0x0E, 0x44, 0x8D, 0x81, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x45, 0x0F, 0xB1, 0x06, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x06, 0x89, 0xC1, 0x44, 0x8D, 0x81, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x66, 0x90],
    },
    CasSite {
        lea_rva: 0x248CD9B,
        span_rva: 0x248CD98,
        kind: CasPatchKind::XaddFull,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x0E, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x16, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xED],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0xFC, 0xF0, 0x41, 0x0F, 0xC1, 0x06, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x39, 0xC1, 0x66, 0x90],
    },
    CasSite {
        lea_rva: 0x248CE95,
        span_rva: 0x248CE92,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xED],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x66, 0x90],
    },
    CasSite {
        lea_rva: 0x248CEBB,
        span_rva: 0x248CEB8,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xED],
        patch: &[0xF0, 0x81, 0x45, 0x00, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x1F, 0x44, 0x00, 0x00],
    },
    CasSite {
        lea_rva: 0x248D093,
        span_rva: 0x248D08F,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x41, 0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x0F, 0x1F, 0x00],
    },
    CasSite {
        lea_rva: 0x248D0BB,
        span_rva: 0x248D0B7,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xF0, 0x41, 0x81, 0x45, 0x00, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00],
    },
    CasSite {
        lea_rva: 0x248D23C,
        span_rva: 0x248D238,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x41, 0x8B, 0x0C, 0x24, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x14, 0x24, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x04, 0x24, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x0F, 0x1F, 0x00],
    },
    CasSite {
        lea_rva: 0x248D264,
        span_rva: 0x248D260,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x0C, 0x24, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x14, 0x24, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xF0, 0x41, 0x81, 0x04, 0x24, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00],
    },
    CasSite {
        lea_rva: 0x248D3E3,
        span_rva: 0x248D3DF,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x41, 0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x0F, 0x1F, 0x00],
    },
    CasSite {
        lea_rva: 0x248D40B,
        span_rva: 0x248D407,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x4D, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xF0, 0x41, 0x81, 0x45, 0x00, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00],
    },
    CasSite {
        lea_rva: 0x248D58C,
        span_rva: 0x248D588,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x41, 0x8B, 0x0C, 0x24, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x14, 0x24, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x04, 0x24, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x0F, 0x1F, 0x00],
    },
    CasSite {
        lea_rva: 0x248D5B4,
        span_rva: 0x248D5B0,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x0C, 0x24, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x14, 0x24, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xF0, 0x41, 0x81, 0x04, 0x24, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00],
    },
    CasSite {
        lea_rva: 0x2490E46,
        span_rva: 0x2490E44,
        kind: CasPatchKind::XaddFull,
        delta: -67108864,
        expected: &[0x8B, 0x0E, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x16, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0xFC, 0xF0, 0x0F, 0xC1, 0x06, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x39, 0xC1, 0x90],
    },
    CasSite {
        lea_rva: 0x2490E9F,
        span_rva: 0x2490E9D,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x8B, 0x0E, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x16, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x0F, 0xC1, 0x06, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x90],
    },
    CasSite {
        lea_rva: 0x24921C9,
        span_rva: 0x24921C7,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x8B, 0x0E, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x16, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x0F, 0xC1, 0x06, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x90],
    },
    CasSite {
        lea_rva: 0x24921DF,
        span_rva: 0x24921DD,
        kind: CasPatchKind::XaddFull,
        delta: -67108864,
        expected: &[0x8B, 0x0E, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x16, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0xFC, 0xF0, 0x0F, 0xC1, 0x06, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x39, 0xC1, 0x90],
    },
    CasSite {
        lea_rva: 0x325B229,
        span_rva: 0x325B229,
        kind: CasPatchKind::XaddNoCmp,
        delta: 67108864,
        expected: &[0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x0F, 0xB1, 0x16, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEE],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x0F, 0xC1, 0x06, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x90],
    },
    CasSite {
        lea_rva: 0x4E33EA0,
        span_rva: 0x4E33E94,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x41, 0x8B, 0x4D, 0x00, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x45, 0x00, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x90],
    },
    CasSite {
        lea_rva: 0x4E33ED0,
        span_rva: 0x4E33EC4,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x4D, 0x00, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xF0, 0x41, 0x81, 0x45, 0x00, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x1F, 0x44, 0x00, 0x00],
    },
    CasSite {
        lea_rva: 0x555E6B0,
        span_rva: 0x555E6A4,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x66, 0x66, 0x66, 0x2E, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x16, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xED],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x06, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x90],
    },
    CasSite {
        lea_rva: 0x555E6E0,
        span_rva: 0x555E6D3,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x0E, 0x66, 0x2E, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x16, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xED],
        patch: &[0xF0, 0x41, 0x81, 0x06, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00],
    },
    CasSite {
        lea_rva: 0x555E890,
        span_rva: 0x555E881,
        kind: CasPatchKind::XaddFull,
        delta: 67108864,
        expected: &[0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x2E, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x14, 0x24, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xB8, 0x00, 0x00, 0x00, 0x04, 0xF0, 0x41, 0x0F, 0xC1, 0x04, 0x24, 0x89, 0xC1, 0x8D, 0x91, 0x00, 0x00, 0x00, 0x04, 0x39, 0xC1, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x1F, 0x44, 0x00, 0x00],
    },
    CasSite {
        lea_rva: 0x555E8C0,
        span_rva: 0x555E8B4,
        kind: CasPatchKind::DirectAdd,
        delta: -67108864,
        expected: &[0x41, 0x8B, 0x0C, 0x24, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x8D, 0x91, 0x00, 0x00, 0x00, 0xFC, 0x89, 0xC8, 0xF0, 0x41, 0x0F, 0xB1, 0x14, 0x24, 0x39, 0xC1, 0x89, 0xC1, 0x75, 0xEC],
        patch: &[0xF0, 0x41, 0x81, 0x04, 0x24, 0x00, 0x00, 0x00, 0xFC, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x1F, 0x44, 0x00, 0x00],
    },
];

/// Checks whether any `.pdata` function boundary, chained unwind entry, or direct
/// branch/call target across `code_sections` lands strictly inside `(span_start, span_end)`
/// for any of the 44 CAS sites (excluding each site's own trailing `jne -> lea_rva` edge).
fn verify_cas_spans_no_interior_targets(
    code_sections: &[(u32, &[u8])],
    pdata_entries: &[(u32, u32, u32)],
    chained_entries: &[(u32, u32)],
    sites: &[CasSite],
) -> Result<(), String> {
    let mut spans: Vec<PatchSpan> = sites
        .iter()
        .map(|s| {
            let start = s.span_rva as u64;
            let end = (s.span_rva + s.expected.len()) as u64;
            let own_jne_ip = end.saturating_sub(2);
            (start, end, Some((own_jne_ip, s.lea_rva as u64)))
        })
        .collect();
    verify_spans_no_interior_targets(code_sections, pdata_entries, chained_entries, &mut spans)
}

/// `[start, end)` of a patched span, and the one `(branch ip, target)` edge
/// of its own allowed to land inside it.
type PatchSpan = (u64, u64, Option<(u64, u64)>);

fn verify_spans_no_interior_targets(
    code_sections: &[(u32, &[u8])],
    pdata_entries: &[(u32, u32, u32)],
    chained_entries: &[(u32, u32)],
    spans: &mut [PatchSpan],
) -> Result<(), String> {
    spans.sort_unstable_by_key(|s| s.0);

    let hits_interior = |target: u64, src_ip: Option<u64>| -> Option<(u64, u64)> {
        let idx = spans.partition_point(|s| s.1 <= target);
        if idx < spans.len() {
            let (s0, s1, own_edge) = spans[idx];
            if target > s0 && target < s1 {
                if src_ip.is_some_and(|source| own_edge == Some((source, target))) {
                    return None;
                }
                return Some((s0, s1));
            }
        }
        None
    };

    for &(b, e, _) in pdata_entries {
        if let Some((s0, s1)) = hits_interior(b as u64, None) {
            return Err(format!(".pdata begin {b:#x} lands inside patch span [{s0:#x}, {s1:#x})"));
        }
        if let Some((s0, s1)) = hits_interior(e as u64, None) {
            return Err(format!(".pdata end {e:#x} splits patch span [{s0:#x}, {s1:#x})"));
        }
    }
    for &(cb, ce) in chained_entries {
        if let Some((s0, s1)) = hits_interior(cb as u64, None) {
            return Err(format!("chained unwind begin {cb:#x} lands inside patch span [{s0:#x}, {s1:#x})"));
        }
        if let Some((s0, s1)) = hits_interior(ce as u64, None) {
            return Err(format!("chained unwind end {ce:#x} splits patch span [{s0:#x}, {s1:#x})"));
        }
    }

    for &(sec_rva, bytes) in code_sections {
        let sec_start = sec_rva as usize;
        let sec_end = sec_start + bytes.len();
        check_in_parts(pdata_entries, |functions| {
            for &(fb, fe, _) in functions {
                let fb_u = fb as usize;
                let fe_u = fe as usize;
                if fb_u < sec_start || fe_u > sec_end || fe_u <= fb_u {
                    continue;
                }
                // Linear sweep of the function, as `iced-x86` would: stop at the
                // first invalid or truncated instruction.
                let slice = &bytes[(fb_u - sec_start)..(fe_u - sec_start)];
                let mut pos = 0usize;
                while pos < slice.len() {
                    let ip = (fb_u + pos) as u64;
                    let Some(ins) = x86::decode(&slice[pos..], ip) else {
                        break;
                    };
                    if let Some(tgt) = ins.target
                        && let Some((s0, s1)) = hits_interior(tgt, Some(ip))
                    {
                        return Err(format!(
                            "branch at {ip:#x} targets {tgt:#x} inside patch span [{s0:#x}, {s1:#x})"
                        ));
                    }
                    pos += ins.len;
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Fewer entries than this for each thread are not worth starting one.
const CHECK_PART: usize = 8192;

/// `check` over all `entries`, on up to eight threads with a run of them
/// each: the sweep decodes all of the title's code (about 0.3 s on one
/// thread) and the title's start stands behind it. Every entry is checked,
/// and of several findings the one of the first run is returned, which is
/// the one a single pass over the entries would have met first.
fn check_in_parts<T: Sync>(
    entries: &[T],
    check: impl Fn(&[T]) -> Result<(), String> + Sync,
) -> Result<(), String> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8).min(entries.len() / CHECK_PART);
    if threads < 2 {
        return check(entries);
    }
    let check = &check;
    std::thread::scope(|scope| {
        let runs: Vec<_> = entries
            .chunks(entries.len().div_ceil(threads))
            .map(|run| {
                let thread = std::thread::Builder::new().name("clancy-patch-check".into());
                thread.spawn_scoped(scope, move || check(run)).map_err(|_| run)
            })
            .collect();
        runs.into_iter()
            .map(|run| match run {
                Ok(thread) => thread.join().unwrap_or_else(|_| Err("the check stopped with a panic".into())),
                // No thread for it: checked here.
                Err(run) => check(run),
            })
            .collect()
    })
}

fn verify_image_cas_targets(base: usize, info: &clancy_native_pe::ImageInfo) -> Result<(), String> {
    verify_image_patch_targets(base, info, |code, pdata, chained| {
        verify_cas_spans_no_interior_targets(code, pdata, chained, &CAS_SITES)
    })
}

fn verify_image_patch_targets(
    base: usize,
    info: &clancy_native_pe::ImageInfo,
    verify: impl FnOnce(&[(u32, &[u8])], &[(u32, u32, u32)], &[(u32, u32)]) -> Result<(), String>,
) -> Result<(), String> {
    const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
    const UNW_FLAG_CHAININFO: u8 = 0x04;

    let mapped_end = info.sections.iter().map(|s| s.rva as usize + s.virtual_size as usize).max().unwrap_or(0);
    let mut pdata_entries: Vec<(u32, u32, u32)> = Vec::new();
    let mut chained_entries: Vec<(u32, u32)> = Vec::new();
    if let Some(psec) = info.sections.iter().find(|s| s.name == ".pdata") {
        let len = psec.virtual_size as usize;
        // SAFETY: `.pdata` is part of the mapped image before title threads start.
        let bytes = unsafe { std::slice::from_raw_parts((base + psec.rva as usize) as *const u8, len) };
        for chunk in bytes.chunks_exact(12) {
            let b = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
            let e = u32::from_le_bytes(chunk[4..8].try_into().unwrap());
            let u = u32::from_le_bytes(chunk[8..12].try_into().unwrap());
            if b == 0 && e == 0 {
                break;
            }
            if e > b {
                pdata_entries.push((b, e, u));
                // Follow UNW_FLAG_CHAININFO if unwind info lies within the mapped image.
                if u != 0 && (u as usize) + 16 <= mapped_end {
                    // SAFETY: `u` lies inside mapped image bounds.
                    let hdr = unsafe { std::slice::from_raw_parts((base + u as usize) as *const u8, 4) };
                    let flags = hdr[0] >> 3;
                    if flags & UNW_FLAG_CHAININFO != 0 {
                        let code_count = hdr[2] as usize;
                        let aligned_codes = (code_count + 1) & !1;
                        let chain_off = (u as usize) + 4 + aligned_codes * 2;
                        if chain_off + 12 <= mapped_end {
                            // SAFETY: inside mapped image bounds, checked above.
                            let cbytes = unsafe {
                                std::slice::from_raw_parts((base + chain_off) as *const u8, 12)
                            };
                            let cb = u32::from_le_bytes(cbytes[0..4].try_into().unwrap());
                            let ce = u32::from_le_bytes(cbytes[4..8].try_into().unwrap());
                            if ce > cb {
                                chained_entries.push((cb, ce));
                            }
                        }
                    }
                }
            }
        }
    }

    let code_sections: Vec<(u32, &[u8])> = info
        .sections
        .iter()
        .filter(|s| s.characteristics & SCN_MEM_EXECUTE != 0)
        .map(|s| {
            // SAFETY: executable section mapped in the loaded title image before title threads start.
            let slice = unsafe {
                std::slice::from_raw_parts((base + s.rva as usize) as *const u8, s.virtual_size as usize)
            };
            (s.rva, slice)
        })
        .collect();

    verify(&code_sections, &pdata_entries, &chained_entries)
}

/// Phase 1 of the CAS patch: every span holds the exact retail bytes.
fn cas_sites_match(base: usize) -> Result<(), usize> {
    for site in &CAS_SITES {
        if site.expected.len() != site.patch.len() {
            return Err(site.lea_rva);
        }
        // SAFETY: mapped title code in the byte-verified Scarlett image before title threads start.
        let current = unsafe {
            std::slice::from_raw_parts((base + site.span_rva) as *const u8, site.expected.len())
        };
        if current != site.expected {
            return Err(site.lea_rva);
        }
    }
    Ok(())
}

fn install_cas_to_lock_add(base: usize, info: &clancy_native_pe::ImageInfo) {
    // Phase 0: Verify across the entire image's `.pdata` + unwind chains + executable sections
    // that zero direct branches or unwind entries land inside any of the 44 patched spans.
    if let Err(reason) = verify_image_cas_targets(base, info) {
        tracing::warn!(
            reason = %reason,
            "the engine: CAS interior-branch/unwind check failed; aborting all 44 patches"
        );
        return;
    }

    // Phase 1: Transactionally verify EVERY SINGLE ONE of the 44 spans matches
    // exact Scarlett bytes before mutating a single byte of title code.
    if let Err(lea_rva) = cas_sites_match(base) {
        tracing::warn!(
            lea_rva = format_args!("{lea_rva:#x}"),
            "the engine: CAS site byte mismatch; aborting all 44 patches transactionally"
        );
        return;
    }

    // Phase 2: Commit all 44 patches (rolling back on any VirtualProtect error).
    let mut applied: Vec<&CasSite> = Vec::with_capacity(CAS_SITES.len());
    let mut direct_add = 0usize;
    let mut xadd_full = 0usize;
    let mut xadd_nocmp = 0usize;
    for site in &CAS_SITES {
        // SAFETY: verified span bytes (whole instructions no branch enters)
        // inside `.text` before title threads run.
        match unsafe { clancy_native_loader::patch(base + site.span_rva, site.expected, site.patch) } {
            Ok(()) => {
                applied.push(site);
                match site.kind {
                    CasPatchKind::DirectAdd => direct_add += 1,
                    CasPatchKind::XaddFull => xadd_full += 1,
                    CasPatchKind::XaddNoCmp => xadd_nocmp += 1,
                }
            }
            Err(e) => {
                tracing::warn!(
                    lea_rva = format_args!("{:#x}", site.lea_rva),
                    "the engine: CAS patch failed ({e}); rolling back {} sites",
                    applied.len()
                );
                for prev in applied.into_iter().rev() {
                    // SAFETY: restoring verified bytes just written above.
                    let _ = unsafe { clancy_native_loader::patch(base + prev.span_rva, prev.patch, prev.expected) };
                }
                return;
            }
        }
    }

    tracing::info!(
        total = applied.len(),
        direct_add,
        xadd_full,
        xadd_nocmp,
        "the engine: 44-site [gfxContext+0x12198] CAS -> LOCK ADD/XADD active (CLANCY_TITLE_LOCK_ADD=1)"
    );
}

const SCAN_4DA9EC0_RVA: usize = 0x04da_9ec0;
const SCAN_4DA9EC0_PROLOGUE: [u8; 6] = [0x56, 0x57, 0x48, 0x83, 0xEC, 0x28];
/// Exact full 129-byte body of retail `0x4da9ec0..0x4da9f41`: proves setup call (`0x4e8aa10`),
/// exact `[0xdb40..0xe800)` + `[0xe800..0x12180)` loops calling `0x4da9f50(gctx, val)` BEFORE
/// zeroing each slot, void return, and no trailing work.
const SCAN_4DA9EC0_FULL_BODY: [u8; 129] = [
    0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xCE, 0xE8, 0x42, 0x0B, 0x0E, 0x00, 0xBF, 0x40,
    0xDB, 0x00, 0x00, 0x66, 0x66, 0x66, 0x66, 0x2E, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x48, 0x8B, 0x14, 0x3E, 0x48, 0x85, 0xD2, 0x75, 0x0F, 0x48, 0x83, 0xC7, 0x08, 0x48, 0x81, 0xFF,
    0x00, 0xE8, 0x00, 0x00, 0x75, 0xEA, 0xEB, 0x12, 0x48, 0x89, 0xF1, 0xE8, 0x50, 0x00, 0x00, 0x00,
    0x48, 0xC7, 0x04, 0x3E, 0x00, 0x00, 0x00, 0x00, 0xEB, 0xDF, 0xBF, 0x00, 0xE8, 0x00, 0x00, 0x90,
    0x48, 0x8B, 0x14, 0x3E, 0x48, 0x85, 0xD2, 0x75, 0x0F, 0x48, 0x83, 0xC7, 0x08, 0x48, 0x81, 0xFF,
    0x80, 0x21, 0x01, 0x00, 0x75, 0xEA, 0xEB, 0x12, 0x48, 0x89, 0xF1, 0xE8, 0x20, 0x00, 0x00, 0x00,
    0x48, 0xC7, 0x04, 0x3E, 0x00, 0x00, 0x00, 0x00, 0xEB, 0xDF, 0x48, 0x83, 0xC4, 0x28, 0x5F, 0x5E,
    0xC3,
];
const SCAN_4DA9EC0_SETUP_RVA: usize = 0x04e8_aa10;
const SCAN_4DA9EC0_CB_RVA: usize = 0x04da_9f50;
static ORIG_SCAN_4DA9EC0: AtomicUsize = AtomicUsize::new(0);

/// `0x4d9f3c0`: the pure divisor-table helper.
const DIV4_HELPER_4D9F3C0: [u8; 23] = [
    0x84, 0xC9, 0x7E, 0x10, 0xFE, 0xC9, 0x48, 0x8D, 0x15, 0xEB, 0xE1, 0x44, 0x01,
    0x0F, 0xB6, 0xC1, 0x8B, 0x04, 0x82, 0xC3, 0x31, 0xC0, 0xC3,
];
/// Exact contiguous window `[0x4d9f2da..0x4d9f2f8)` (30 bytes): `mov rax, r14; xor edx, edx;
/// shr ecx, 3; mov [rsp+0x20], r8; mov dword ptr [rsp+0x28], 0x1688; mov qword ptr [rsp+0x30], 0`.
const DIV4_PRE_DIV_WINDOW: [u8; 30] = [
    0x4C, 0x89, 0xF0, 0x31, 0xD2, 0xC1, 0xE9, 0x03,
    0x4C, 0x89, 0x44, 0x24, 0x20,
    0xC7, 0x44, 0x24, 0x28, 0x88, 0x16, 0x00, 0x00,
    0x48, 0xC7, 0x44, 0x24, 0x30, 0x00, 0x00, 0x00, 0x00,
];
/// Exact post-div window `[0x4d9f2fb..0x4d9f315)` (26 bytes): `movabs rcx, 0x100000000;
/// mov dword ptr [rsp+0x38], eax; mov rax, [rip+0x507e7b0]; mov [rsp+0x3c], rcx` - proves
/// upper 32 bits of `rax` and `rcx` are dead immediately after `div rcx`.
const DIV4_POST_DIV_WINDOW: [u8; 26] = [
    0x48, 0xB9, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x89, 0x44, 0x24, 0x38,
    0x48, 0x8B, 0x05, 0xB0, 0xE7, 0x07, 0x05,
    0x48, 0x89, 0x4C, 0x24, 0x3C,
];
/// `(rva, retail bytes, replacement)` of the four div-by-4 edits.
const DIV4_SITES: [(usize, &[u8], &[u8]); 4] = [
    (0x04d9_f2c9, &[0xE8, 0xF2, 0x00, 0x00, 0x00], &[0x0F, 0x1F, 0x44, 0x00, 0x00]), // call 0x4d9f3c0 -> nop5
    (0x04d9_f2ce, &[0x89, 0xC1], &[0x66, 0x90]),                                     // mov ecx, eax -> nop2
    (0x04d9_f2df, &[0xC1, 0xE9, 0x03], &[0x0F, 0x1F, 0x00]),                         // shr ecx, 3 -> nop3
    (0x04d9_f2f8, &[0x48, 0xF7, 0xF1], &[0xC1, 0xE8, 0x02]),                         // div rcx -> shr eax, 2
];

/// Verifies `0x4d9f28e: mov cl, 0x27`, the surrounding `mov rax, r14; xor edx, edx` + post-div
/// `movabs rcx, 0x100000000; mov [rsp+0x38], eax` (proving `rdx=0`, `ecx` dead, `eax`-only
/// consumer), the pure helper `0x4d9f3c0`, `table[0x26] == 32` (`32 >> 3 == 4`), and the
/// retail bytes of every edit.
fn div4_verified(base: usize) -> bool {
    // SAFETY: mapped retail title image before any title thread runs.
    unsafe {
        std::slice::from_raw_parts((base + 0x04d9_f28e) as *const u8, 2) == [0xB1, 0x27]
            && std::slice::from_raw_parts((base + 0x04d9_f2da) as *const u8, DIV4_PRE_DIV_WINDOW.len()) == DIV4_PRE_DIV_WINDOW
            && std::slice::from_raw_parts((base + 0x04d9_f2fb) as *const u8, DIV4_POST_DIV_WINDOW.len()) == DIV4_POST_DIV_WINDOW
            && std::slice::from_raw_parts((base + 0x04d9_f3c0) as *const u8, DIV4_HELPER_4D9F3C0.len()) == DIV4_HELPER_4D9F3C0
            && ((base + 0x061e_d5b8 + 0x26 * 4) as *const u32).read_unaligned() == 32
            && DIV4_SITES
                .iter()
                .all(|&(rva, old, _)| std::slice::from_raw_parts((base + rva) as *const u8, old.len()) == old)
    }
}

fn install_div4_patch(base: usize) {
    if !div4_verified(base) {
        tracing::warn!("the engine: div4 patch skipped (context/helper/table/byte verification mismatch)");
        return;
    }
    let mut applied = 0usize;
    for &(rva, old, new) in &DIV4_SITES {
        // SAFETY: verified whole instructions of the retail image; the title has not started.
        if let Err(e) = unsafe { clancy_native_loader::patch(base + rva, old, new) } {
            tracing::warn!(rva = format_args!("{rva:#x}"), "the engine: div4 patch failed: {e}; rolling back");
            for &(rva, old, new) in DIV4_SITES[..applied].iter().rev() {
                // SAFETY: restoring the verified bytes written above.
                let _ = unsafe { clancy_native_loader::patch(base + rva, new, old) };
            }
            return;
        }
        applied += 1;
    }
    tracing::info!("the engine: 0x4d9f200 div-by-4 patched to 1-cycle shr eax, 2 (CLANCY_TITLE_DIV4=1)");
}

#[target_feature(enable = "avx2")]
unsafe fn scan_sparse_qwords_avx2(gctx: *mut u8, cb: unsafe extern "system" fn(*mut u8, usize)) {
    use std::arch::x86_64::*;
    // Exact byte range `[0xdb40 .. 0x12180)` = 17,984 bytes = 2,248 qwords.
    // 17,984 = 140 * 128 + 64 (140 full 128B chunks + 2 final 32B chunks).
    let mut ptr = unsafe { gctx.add(0xdb40) as *mut usize };
    let end128 = unsafe { gctx.add(0xdb40 + 140 * 128) as *mut usize };
    while ptr < end128 {
        let v0 = unsafe { _mm256_loadu_si256(ptr as *const __m256i) };
        let v1 = unsafe { _mm256_loadu_si256(ptr.add(4) as *const __m256i) };
        let v2 = unsafe { _mm256_loadu_si256(ptr.add(8) as *const __m256i) };
        let v3 = unsafe { _mm256_loadu_si256(ptr.add(12) as *const __m256i) };
        let any = _mm256_or_si256(_mm256_or_si256(v0, v1), _mm256_or_si256(v2, v3));
        if _mm256_testz_si256(any, any) == 0 {
            for k in 0..16usize {
                let slot = unsafe { ptr.add(k) };
                let val = unsafe { slot.read_unaligned() };
                if val != 0 {
                    unsafe {
                        cb(gctx, val);
                        slot.write_unaligned(0);
                    }
                }
            }
        }
        ptr = unsafe { ptr.add(16) };
    }
    let v0 = unsafe { _mm256_loadu_si256(ptr as *const __m256i) };
    let v1 = unsafe { _mm256_loadu_si256(ptr.add(4) as *const __m256i) };
    let any = _mm256_or_si256(v0, v1);
    if _mm256_testz_si256(any, any) == 0 {
        for k in 0..8usize {
            let slot = unsafe { ptr.add(k) };
            let val = unsafe { slot.read_unaligned() };
            if val != 0 {
                unsafe {
                    cb(gctx, val);
                    slot.write_unaligned(0);
                }
            }
        }
    }
}

unsafe extern "system" fn hook_scan_4da9ec0(gctx: *mut u8) {
    let base = BASE.load(Ordering::Acquire);
    // SAFETY: verified retail function addresses with these signatures.
    let setup: unsafe extern "system" fn(*mut u8) = unsafe { std::mem::transmute(base + SCAN_4DA9EC0_SETUP_RVA) };
    let cb: unsafe extern "system" fn(*mut u8, usize) = unsafe { std::mem::transmute(base + SCAN_4DA9EC0_CB_RVA) };
    // SAFETY: the guest's context; AVX2 was checked at install.
    unsafe {
        setup(gctx);
        scan_sparse_qwords_avx2(gctx, cb);
    }
}

fn install_fast_scan_4da9ec0(base: usize) {
    if !std::arch::is_x86_feature_detected!("avx2") {
        tracing::warn!("the engine: 0x4da9ec0 AVX2 scan skipped (no AVX2)");
        return;
    }
    let target = base + SCAN_4DA9EC0_RVA;
    // SAFETY: mapped retail title image before any title thread runs.
    let body = unsafe { std::slice::from_raw_parts(target as *const u8, SCAN_4DA9EC0_FULL_BODY.len()) };
    if body != SCAN_4DA9EC0_FULL_BODY {
        tracing::warn!("the engine: 0x4da9ec0 AVX2 scan skipped (full 129-byte body mismatch)");
        return;
    }
    // SAFETY: verified prologue of whole instructions with no RIP-relative
    // operand or branch; the title has not started.
    match unsafe {
        clancy_native_loader::detour(
            target,
            &SCAN_4DA9EC0_PROLOGUE,
            &[],
            hook_scan_4da9ec0 as *const () as usize,
            &ORIG_SCAN_4DA9EC0,
        )
    } {
        Ok(()) => tracing::info!(
            target = format_args!("{SCAN_4DA9EC0_RVA:#x}"),
            "the engine: AVX2 128B vptest sparse scan installed (CLANCY_TITLE_FAST_SCAN=1)"
        ),
        Err(e) => tracing::warn!("the engine: 0x4da9ec0 AVX2 scan skipped: {e}"),
    }
}

// x86-decoder-begin
/// Minimal x86-64 (64-bit mode) instruction length decoder.
///
/// Without `iced-x86` in this crate, the interior-branch proof the
/// patches above rely on decodes with this instead: lengths, the lock and
/// REX prefixes, the opcode map and byte, where the ModRM byte and the
/// immediate lie, and the target of a direct near branch or call
/// (`jcc`/`jmp`/`call` rel8/rel32, `loop*`/`jrcxz`). Byte-for-byte parity
/// with `iced-x86` 1.22 on every `.pdata` function of the retail image was
/// checked offline (Wave 9I). `None` is an invalid or truncated instruction.
#[cfg_attr(not(test), allow(dead_code))]
mod x86 {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Insn {
        pub len: usize,
        pub lock: bool,
        /// The REX byte in effect (0 without one).
        pub rex: u8,
        /// 0: one-byte map, 1: `0F`, 2: `0F 38`, 3: `0F 3A` (also the VEX/EVEX map).
        pub map: u8,
        pub vex: bool,
        pub opcode: u8,
        /// Offset of the ModRM byte, if the instruction has one.
        pub modrm_at: Option<usize>,
        /// Offset and size of the immediate (or relative displacement).
        pub imm_at: usize,
        pub imm_len: usize,
        /// Target of a direct near branch or call.
        pub target: Option<u64>,
    }

    impl Insn {
        pub fn modrm(&self, code: &[u8]) -> Option<u8> {
            self.modrm_at.map(|at| code[at])
        }

        /// The memory operand as `(base, index, scale, disp)` register
        /// numbers (`0..16`, `None` for none; base 16 means RIP).
        pub fn memory(&self, code: &[u8]) -> Option<(Option<u8>, Option<u8>, u8, i64)> {
            let at = self.modrm_at?;
            let modrm = code[at];
            let (md, rm) = (modrm >> 6, modrm & 7);
            if md == 3 {
                return None;
            }
            let rex_b = (self.rex & 1) << 3;
            let rex_x = (self.rex & 2) << 2;
            let mut p = at + 1;
            let (mut base, mut index, mut scale) = (Some(rm | rex_b), None, 1u8);
            if rm == 4 {
                let sib = code[p];
                p += 1;
                scale = 1 << (sib >> 6);
                let idx = ((sib >> 3) & 7) | rex_x;
                index = (idx != 4).then_some(idx);
                base = if sib & 7 == 5 && md == 0 { None } else { Some((sib & 7) | rex_b) };
            } else if rm == 5 && md == 0 {
                base = Some(16);
            }
            let disp = match md {
                1 => i64::from(code[p] as i8),
                2 => i64::from(i32::from_le_bytes(code[p..p + 4].try_into().ok()?)),
                _ if base.is_none() || base == Some(16) => i64::from(i32::from_le_bytes(code[p..p + 4].try_into().ok()?)),
                _ => 0,
            };
            Some((base, index, scale, disp))
        }

        /// The immediate, sign-extended.
        pub fn imm(&self, code: &[u8]) -> i64 {
            let b = &code[self.imm_at..self.imm_at + self.imm_len];
            match self.imm_len {
                1 => i64::from(b[0] as i8),
                2 => i64::from(i16::from_le_bytes([b[0], b[1]])),
                4 => i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                8 => i64::from_le_bytes(b.try_into().unwrap_or([0; 8])),
                _ => 0,
            }
        }
    }

    /// Size of the ModRM operand bytes (ModRM, SIB, displacement) at `at`.
    fn modrm_len(code: &[u8], at: usize) -> Option<usize> {
        let modrm = *code.get(at)?;
        let (md, rm) = (modrm >> 6, modrm & 7);
        if md == 3 {
            return Some(1);
        }
        let mut n = 1;
        if rm == 4 {
            let sib = *code.get(at + 1)?;
            n += 1;
            if md == 0 && sib & 7 == 5 {
                n += 4;
            }
        } else if md == 0 && rm == 5 {
            n += 4;
        }
        n += match md {
            1 => 1,
            2 => 4,
            _ => 0,
        };
        Some(n)
    }

    /// One-byte map: (has ModRM, immediate kind). Immediate kinds:
    /// 0 none, 1 imm8, 2 imm16/32 (by operand size), 3 imm16, 4 rel8,
    /// 5 rel32, 6 moffs, 7 imm16+imm8, 8 imm16/32/64 (`mov r, imm`),
    /// 9 group-dependent (F6/F7: imm only for /0 and /1), 255 invalid.
    fn one_byte(op: u8) -> (bool, u8) {
        match op {
            0x00..=0x3f => match op & 7 {
                0..=3 => (true, 0),
                4 => (false, 1),
                5 => (false, 2),
                // 06/07/0E/16/17/1E/1F/27/2F/37/3F: invalid in 64-bit mode
                // (the prefixes and 0F never get here).
                _ => (false, 255),
            },
            0x50..=0x5f => (false, 0),
            0x60..=0x62 => (false, 255),
            0x63 => (true, 0),
            0x68 => (false, 2),
            0x69 => (true, 2),
            0x6a => (false, 1),
            0x6b => (true, 1),
            0x6c..=0x6f => (false, 0),
            0x70..=0x7f => (false, 4),
            0x80 | 0x83 => (true, 1),
            0x81 => (true, 2),
            0x82 => (false, 255),
            0x84..=0x8f => (true, 0),
            0x90..=0x99 | 0x9b..=0x9f => (false, 0),
            0x9a => (false, 255),
            0xa0..=0xa3 => (false, 6),
            0xa4..=0xa7 | 0xaa..=0xaf => (false, 0),
            0xa8 => (false, 1),
            0xa9 => (false, 2),
            0xb0..=0xb7 => (false, 1),
            0xb8..=0xbf => (false, 8),
            0xc0 | 0xc1 => (true, 1),
            0xc2 => (false, 3),
            0xc3 => (false, 0),
            0xc6 => (true, 1),
            0xc7 => (true, 2),
            0xc8 => (false, 7),
            0xc9 | 0xcb | 0xcc | 0xcf => (false, 0),
            0xca => (false, 3),
            0xcd => (false, 1),
            0xd0..=0xd3 => (true, 0),
            0xd7 => (false, 0),
            0xd8..=0xdf => (true, 0),
            0xe0..=0xe3 => (false, 4),
            0xe4..=0xe7 => (false, 1),
            0xe8 | 0xe9 => (false, 5),
            0xeb => (false, 4),
            0xec..=0xef => (false, 0),
            0xf1 | 0xf4 | 0xf5 | 0xf8..=0xfd => (false, 0),
            0xf6 | 0xf7 => (true, 9),
            0xfe | 0xff => (true, 0),
            _ => (false, 255),
        }
    }

    /// `0F` map: (has ModRM, immediate kind) as [`one_byte`].
    fn two_byte(op: u8) -> (bool, u8) {
        match op {
            0x00..=0x03 | 0x0d | 0x10..=0x1f | 0x20..=0x23 | 0x28..=0x2f => (true, 0),
            0x05..=0x09 | 0x0b | 0x0e | 0x30..=0x35 | 0x37 | 0x77 => (false, 0),
            0x0f => (true, 1),
            0x40..=0x6f | 0x74..=0x76 | 0x78..=0x79 | 0x7c..=0x7f => (true, 0),
            0x70..=0x73 => (true, 1),
            0x80..=0x8f => (false, 5),
            0x90..=0x9f => (true, 0),
            0xa0..=0xa2 | 0xa8..=0xaa => (false, 0),
            0xa3 | 0xa5 | 0xab | 0xad..=0xaf => (true, 0),
            0xa4 | 0xac | 0xba => (true, 1),
            0xb0..=0xb9 | 0xbb..=0xbf => (true, 0),
            0xc0 | 0xc1 | 0xc3 | 0xc7 => (true, 0),
            0xc2 | 0xc4..=0xc6 => (true, 1),
            0xc8..=0xcf => (false, 0),
            0xd0..=0xff => (true, 0),
            _ => (false, 255),
        }
    }

    fn is_legacy_prefix(b: u8) -> bool {
        matches!(b, 0xf0 | 0xf2 | 0xf3 | 0x2e | 0x36 | 0x3e | 0x26 | 0x64 | 0x65 | 0x66 | 0x67)
    }

    /// Decodes the instruction at the start of `code`, which lies at `ip`.
    pub fn decode(code: &[u8], ip: u64) -> Option<Insn> {
        let code = &code[..code.len().min(15)];
        let mut p = 0usize;
        let (mut lock, mut opsize, mut addr32, mut rep) = (false, false, false, 0u8);
        let mut rex = 0u8;
        loop {
            let b = *code.get(p)?;
            if is_legacy_prefix(b) {
                match b {
                    0xf0 => lock = true,
                    0x66 => opsize = true,
                    0x67 => addr32 = true,
                    0xf2 | 0xf3 => rep = b,
                    _ => {}
                }
                // A REX before a legacy prefix is ignored.
                rex = 0;
                p += 1;
            } else if b & 0xf0 == 0x40 {
                rex = b;
                p += 1;
            } else {
                break;
            }
        }
        let rex_w = rex & 8 != 0;
        let op0 = *code.get(p)?;
        p += 1;
        let mut insn = Insn {
            len: 0,
            lock,
            rex,
            map: 0,
            vex: false,
            opcode: op0,
            modrm_at: None,
            imm_at: 0,
            imm_len: 0,
            target: None,
        };

        // VEX (C4/C5), EVEX (62) and XOP (8F with map >= 8).
        let xop = op0 == 0x8f && code.get(p).is_some_and(|&b| b & 0x1f >= 8);
        if matches!(op0, 0xc4 | 0xc5 | 0x62) || xop {
            if lock || opsize || rep != 0 || rex != 0 {
                return None;
            }
            let map = match op0 {
                0xc5 => {
                    p += 1;
                    1u8
                }
                0x62 => {
                    let p0 = *code.get(p)?;
                    let p1 = *code.get(p + 1)?;
                    if p1 & 4 == 0 {
                        return None;
                    }
                    p += 3;
                    let map = p0 & 7;
                    // Maps 5/6 (AVX512-FP16) are not decoded: no console CPU has them.
                    if !matches!(map, 1..=3) || p0 & 8 != 0 {
                        return None;
                    }
                    map
                }
                0xc4 => {
                    let map = *code.get(p)? & 0x1f;
                    if !(1..=3).contains(&map) {
                        return None;
                    }
                    p += 2;
                    map
                }
                _ => {
                    let map = *code.get(p)? & 0x1f;
                    if !(8..=10).contains(&map) {
                        return None;
                    }
                    p += 2;
                    map
                }
            };
            let op = *code.get(p)?;
            p += 1;
            insn.vex = true;
            insn.map = map;
            insn.opcode = op;
            let has_modrm = !(map == 1 && op == 0x77);
            if has_modrm {
                insn.modrm_at = Some(p);
                p += modrm_len(code, p)?;
            }
            let imm = match map {
                1 if matches!(op, 0x70..=0x73 | 0xc2 | 0xc4..=0xc6) => 1,
                3 | 8 => 1,
                10 => 4,
                _ => 0,
            };
            insn.imm_at = p;
            insn.imm_len = imm;
            p += imm;
            if p > code.len() {
                return None;
            }
            insn.len = p;
            return Some(insn);
        }

        let (has_modrm, kind) = if op0 == 0x0f {
            let op1 = *code.get(p)?;
            p += 1;
            match op1 {
                0x38 => {
                    insn.map = 2;
                    insn.opcode = *code.get(p)?;
                    p += 1;
                    (true, 0)
                }
                0x3a => {
                    insn.map = 3;
                    insn.opcode = *code.get(p)?;
                    p += 1;
                    (true, 1)
                }
                _ => {
                    insn.map = 1;
                    insn.opcode = op1;
                    let (m, mut k) = two_byte(op1);
                    // SSE4a `extrq`/`insertq` with immediates.
                    if op1 == 0x78 && (opsize || rep == 0xf2) {
                        k = 10;
                    }
                    (m, k)
                }
            }
        } else {
            one_byte(op0)
        };
        if kind == 255 {
            return None;
        }
        if has_modrm {
            insn.modrm_at = Some(p);
            // `mov Sreg` names only six segment registers.
            if insn.map == 0 && matches!(op0, 0x8c | 0x8e) && (*code.get(p)? >> 3) & 7 > 5 {
                return None;
            }
            p += modrm_len(code, p)?;
        }
        let imm = match kind {
            0 => 0,
            1 | 4 => 1,
            2 => {
                if opsize && !rex_w { 2 } else { 4 }
            }
            3 => 2,
            5 => 4,
            6 => {
                if addr32 { 4 } else { 8 }
            }
            7 => 3,
            8 => {
                if rex_w {
                    8
                } else if opsize {
                    2
                } else {
                    4
                }
            }
            9 => {
                let reg = (code.get(insn.modrm_at?)? >> 3) & 7;
                match (reg, op0) {
                    (0 | 1, 0xf6) => 1,
                    (0 | 1, _) => {
                        if opsize && !rex_w { 2 } else { 4 }
                    }
                    _ => 0,
                }
            }
            10 => 2,
            _ => return None,
        };
        insn.imm_at = p;
        insn.imm_len = imm;
        p += imm;
        if p > code.len() {
            return None;
        }
        insn.len = p;
        if kind == 4 || kind == 5 {
            insn.target = Some(ip.wrapping_add(p as u64).wrapping_add(insn.imm(code) as u64));
        }
        Some(insn)
    }
}
// x86-decoder-end

/// The few kernel32 calls the tests need.
#[cfg(test)]
#[allow(non_snake_case, clippy::upper_case_acronyms)]
mod win32 {
    use std::ffi::c_void;

    pub const MEM_COMMIT: u32 = 0x1000;
    pub const MEM_RESERVE: u32 = 0x2000;
    pub const MEM_RELEASE: u32 = 0x8000;
    pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn VirtualAlloc(address: *const c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
        pub fn VirtualFree(address: *mut c_void, size: usize, kind: u32) -> i32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn on_unless_told_otherwise() {
        assert!([None, Some(""), Some("1"), Some("typo")].into_iter().all(on));
        assert!(![Some("0"), Some(" OFF "), Some("no"), Some("false")].into_iter().any(on));
    }

    fn decode_all(code: &[u8], ip: u64) -> Vec<(u64, x86::Insn)> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos < code.len() {
            let ins = x86::decode(&code[pos..], ip + pos as u64)
                .unwrap_or_else(|| panic!("invalid instruction at {:#x}: {:02x?}", ip + pos as u64, &code[pos..]));
            out.push((ip + pos as u64, ins));
            pos += ins.len;
        }
        out
    }

    /// `nop`, `xchg ax, ax` (`66 90`) or `nop r/m` (`0F 1F /0`).
    fn is_nop(ins: &x86::Insn) -> bool {
        (ins.map == 0 && ins.opcode == 0x90 && ins.rex & 1 == 0) || (ins.map == 1 && ins.opcode == 0x1f)
    }

    #[test]
    fn decoder_reads_the_templates_it_guards() {
        // `lock cmpxchg [r13+0x00], edx` with a REX.B prefix.
        let c = x86::decode(&[0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00], 0).unwrap();
        assert_eq!((c.len, c.lock, c.map, c.opcode), (6, true, 1, 0xB1));
        assert_eq!(c.memory(&[0xF0, 0x41, 0x0F, 0xB1, 0x55, 0x00]), Some((Some(13), None, 1, 0)));
        // `jne -0x13`, `call rel32`, `jbe rel32`, `jmp rel8`, `loop`.
        assert_eq!(x86::decode(&[0x75, 0xED], 0x100).unwrap().target, Some(0x100 + 2 - 0x13));
        assert_eq!(x86::decode(&[0xE8, 0x10, 0, 0, 0], 0x100).unwrap().target, Some(0x115));
        assert_eq!(x86::decode(&[0x0F, 0x86, 0xF0, 0xFF, 0xFF, 0xFF], 0x100).unwrap().target, Some(0xF6));
        assert_eq!(x86::decode(&[0xEB, 0x00], 0x10).unwrap().target, Some(0x12));
        assert_eq!(x86::decode(&[0xE2, 0xFE], 0x10).unwrap().target, Some(0x10));
        // Not branches: `jmp [rip+0]`, `ret`, `mov rax, imm64`.
        assert_eq!(x86::decode(&[0xFF, 0x25, 0, 0, 0, 0], 0).unwrap().target, None);
        assert_eq!(x86::decode(&[0xFF, 0x25, 0, 0, 0, 0], 0).unwrap().len, 6);
        assert_eq!(x86::decode(&[0x48, 0xB8, 1, 2, 3, 4, 5, 6, 7, 8], 0).unwrap().len, 10);
        // Lengths: SIB+disp8, rip-rel, 66-prefixed imm16, F6 /0 vs /2, VEX/EVEX.
        assert_eq!(x86::decode(&[0x48, 0x8B, 0x44, 0x24, 0x20], 0).unwrap().len, 5);
        assert_eq!(x86::decode(&[0x48, 0x8B, 0x05, 0, 0, 0, 0], 0).unwrap().len, 7);
        assert_eq!(x86::decode(&[0x66, 0x81, 0xC1, 0x34, 0x12], 0).unwrap().len, 5);
        assert_eq!(x86::decode(&[0xF6, 0xC1, 0x01], 0).unwrap().len, 3);
        assert_eq!(x86::decode(&[0xF6, 0xD1], 0).unwrap().len, 2);
        assert_eq!(x86::decode(&[0xC5, 0xF8, 0x77], 0).unwrap().len, 3);
        assert_eq!(x86::decode(&[0xC4, 0xE3, 0x7D, 0x18, 0xC1, 0x01], 0).unwrap().len, 6);
        assert_eq!(x86::decode(&[0x62, 0xF1, 0x7C, 0x48, 0x10, 0x44, 0x24, 0x01], 0).unwrap().len, 8);
        assert_eq!(x86::decode(&[0x0F, 0x18, 0x4C, 0xF7, 0x60], 0).unwrap().len, 5);
        // Invalid in 64-bit mode, `mov Sreg` past gs, and truncation.
        assert_eq!(x86::decode(&[0x06], 0), None);
        assert_eq!(x86::decode(&[0x8E, 0xB2], 0), None);
        assert_eq!(x86::decode(&[0xE8, 0x10, 0], 0), None);
        assert_eq!(x86::decode(&[0x66; 15], 0), None);
    }

    #[test]
    fn all_44_cas_sites_decode_cleanly_and_match_verified_templates() {
        assert_eq!(CAS_SITES.len(), 44);
        let (mut add_n, mut xadd_n, mut nocmp_n) = (0usize, 0usize, 0usize);
        for site in &CAS_SITES {
            let at = site.lea_rva;
            assert_eq!(site.expected.len(), site.patch.len(), "len mismatch at {at:#x}");
            assert!(site.delta == 0x0400_0000 || site.delta == -0x0400_0000);
            let span = site.span_rva as u64;
            // Decode expected span and verify it contains lock cmpxchg + jne.
            let exp = decode_all(site.expected, span);
            let exp_bytes = |ip: u64| &site.expected[(ip - span) as usize..];
            let &(cmpxchg_ip, cmpxchg) = exp
                .iter()
                .find(|(_, i)| i.map == 1 && i.opcode == 0xB1 && i.lock)
                .expect("expected lock cmpxchg");
            let &(lea_ip, lea) = exp
                .iter()
                .find(|(ip, i)| i.map == 0 && i.opcode == 0x8D && *ip == site.lea_rva as u64)
                .expect("expected lea at lea_rva");
            let &(_, jne) = exp.last().unwrap();
            assert_eq!((jne.map, jne.opcode), (0, 0x75), "jne at {at:#x}");
            assert_eq!(jne.target, Some(site.lea_rva as u64), "jne must jump back to lea_rva at {at:#x}");
            let cmpxchg_mem = cmpxchg.memory(exp_bytes(cmpxchg_ip)).unwrap();
            let lea_mem = lea.memory(exp_bytes(lea_ip)).unwrap();
            let lea_dst = ((lea.modrm(exp_bytes(lea_ip)).unwrap() >> 3) & 7) | ((lea.rex & 4) << 1);

            // Decode synthesized patch and verify exact template + trailing NOPs only!
            let pat = decode_all(site.patch, span);
            let pat_bytes = |ip: u64| &site.patch[(ip - span) as usize..];
            let reg = |(ip, i): (u64, x86::Insn)| ((i.modrm(pat_bytes(ip)).unwrap() >> 3) & 7) | ((i.rex & 4) << 1);
            let atomic = match site.kind {
                CasPatchKind::DirectAdd => {
                    add_n += 1;
                    let (ip, add) = pat[0];
                    assert_eq!((add.map, add.opcode, add.lock), (0, 0x81, true), "lock add at {at:#x}");
                    assert_eq!(reg(pat[0]), 0, "/0 = add at {at:#x}");
                    assert_eq!(add.imm_len, 4);
                    assert_eq!(add.imm(pat_bytes(ip)) as i32, site.delta);
                    assert!(pat[1..].iter().all(|(_, i)| is_nop(i)), "trailing nops at {at:#x}");
                    pat[0]
                }
                CasPatchKind::XaddFull | CasPatchKind::XaddNoCmp => {
                    let (ip0, mov) = pat[0];
                    assert_eq!((mov.map, mov.opcode, mov.rex), (0, 0xB8, 0), "mov eax, imm32 at {at:#x}");
                    assert_eq!(mov.imm(pat_bytes(ip0)) as i32, site.delta);
                    let (_, xadd) = pat[1];
                    assert_eq!((xadd.map, xadd.opcode, xadd.lock), (1, 0xC1, true), "lock xadd at {at:#x}");
                    assert_eq!(reg(pat[1]), 0, "xadd source eax at {at:#x}");
                    let (ip2, mov_ecx) = pat[2];
                    assert_eq!((mov_ecx.map, mov_ecx.opcode, mov_ecx.rex), (0, 0x89, 0));
                    assert_eq!(mov_ecx.modrm(pat_bytes(ip2)), Some(0xC1), "mov ecx, eax at {at:#x}");
                    let (ip3, pat_lea) = pat[3];
                    assert_eq!((pat_lea.map, pat_lea.opcode), (0, 0x8D));
                    assert_eq!(reg(pat[3]), lea_dst, "lea dst reg mismatch at {at:#x}");
                    assert_eq!(pat_lea.memory(pat_bytes(ip3)), Some(lea_mem), "lea operand mismatch at {at:#x}");
                    let nops_from = if site.kind == CasPatchKind::XaddFull {
                        xadd_n += 1;
                        let (ip4, cmp) = pat[4];
                        assert_eq!((cmp.map, cmp.opcode, cmp.rex), (0, 0x39, 0));
                        assert_eq!(cmp.modrm(pat_bytes(ip4)), Some(0xC1), "cmp ecx, eax at {at:#x}");
                        5
                    } else {
                        nocmp_n += 1;
                        assert_eq!(site.lea_rva, 0x0325_B229);
                        4
                    };
                    assert!(pat[nops_from..].iter().all(|(_, i)| is_nop(i)), "trailing nops at {at:#x}");
                    pat[1]
                }
            };
            // The patched atomic addresses exactly the cmpxchg's memory operand.
            let (ip, ins) = atomic;
            assert_eq!(ins.memory(pat_bytes(ip)), Some(cmpxchg_mem), "mem operand mismatch at {at:#x}");
        }
        assert_eq!((add_n, xadd_n, nocmp_n), (12, 31, 1));
    }

    #[test]
    fn a_check_in_parts_covers_every_entry_and_returns_the_first_finding() {
        let entries: Vec<usize> = (0..CHECK_PART * 5 + 3).collect();
        let last = entries.len() - 1;
        let finds = |bad: &[usize]| {
            let seen = std::sync::atomic::AtomicUsize::new(0);
            let result = check_in_parts(&entries, |run| {
                for entry in run {
                    seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if bad.contains(entry) {
                        return Err(format!("{entry}"));
                    }
                }
                Ok(())
            });
            (result, seen.into_inner())
        };
        assert_eq!(finds(&[]), (Ok(()), entries.len()));
        assert_eq!(finds(&[last]).0, Err(format!("{last}")));
        assert_eq!(finds(&[last, CHECK_PART * 2, 7]).0, Err("7".into()));
        assert_eq!(finds(&[last, CHECK_PART * 2]).0, Err(format!("{}", CHECK_PART * 2)));
        assert_eq!(check_in_parts(&[] as &[usize], |_| Ok(())), Ok(()));
    }

    #[test]
    fn cas_interior_branch_checker_rejects_external_jump_into_span() {
        let site = &CAS_SITES[0];
        let sec_rva = site.span_rva as u32;
        // Build a tiny synthetic section: [site.expected] followed by [jmp -> site.span_rva + 3]
        let mut sec = site.expected.to_vec();
        let jmp_ip = site.span_rva + sec.len();
        let target = site.span_rva + 3; // interior byte!
        let rel32 = (target as isize - (jmp_ip as isize + 5)) as i32;
        sec.push(0xE9);
        sec.extend_from_slice(&rel32.to_le_bytes());

        // Without the second function, only the site's own `jne -> lea_rva` targets inside -> OK!
        let clean_end = sec_rva + site.expected.len() as u32;
        assert!(
            verify_cas_spans_no_interior_targets(
                &[(sec_rva, &sec)],
                &[(sec_rva, clean_end, 0)],
                &[],
                std::slice::from_ref(site),
            )
            .is_ok()
        );

        // Including the external jump into span_rva + 3 -> MUST REJECT!
        let full_end = sec_rva + sec.len() as u32;
        assert!(
            verify_cas_spans_no_interior_targets(
                &[(sec_rva, &sec)],
                &[(sec_rva, clean_end, 0), (clean_end, full_end, 0)],
                &[],
                std::slice::from_ref(site),
            )
            .is_err()
        );

        // A function boundary or chained unwind entry inside the span -> MUST REJECT.
        let inside = sec_rva + 4;
        assert!(
            verify_cas_spans_no_interior_targets(&[(sec_rva, &sec)], &[(inside, clean_end, 0)], &[], std::slice::from_ref(site))
                .is_err()
        );
        assert!(
            verify_cas_spans_no_interior_targets(
                &[(sec_rva, &sec)],
                &[(sec_rva, clean_end, 0)],
                &[(inside, clean_end)],
                std::slice::from_ref(site)
            )
            .is_err()
        );
    }

    #[test]
    fn all_44_cas_sites_execute_with_identical_memory_registers_and_flags() {
        use win32::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree};

        #[repr(C)]
        #[derive(Default, Debug, PartialEq, Eq)]
        struct ExecOut {
            eax: u32,
            ecx: u32,
            edx: u32,
            r8d: u32,
            eflags: u64,
        }

        // Emits `mov r64, imm64`
        fn emit_mov_r64_imm64(buf: &mut Vec<u8>, code: u8, val: u64) {
            buf.push(0x48 | ((code >> 3) & 1));
            buf.push(0xB8 + (code & 7));
            buf.extend_from_slice(&val.to_le_bytes());
        }

        // Executes `snippet` with `base_reg = base_val`, `ecx = init_ecx`, returning ExecOut.
        fn run_snippet(rwx: *mut u8, snippet: &[u8], base_reg: u8, base_val: u64, init_ecx: u32) -> ExecOut {
            let mut code = Vec::with_capacity(128 + snippet.len());
            // Win64 ABI: RCX = out: *mut ExecOut
            // Save callee-saved regs (8 pushes) + push rcx (out ptr) => 9 pushes (stack 16B aligned).
            code.extend_from_slice(&[
                0x53, 0x55, 0x56, 0x57, // push rbx, rbp, rsi, rdi
                0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // push r12..r15
                0x51, // push rcx (out)
            ]);
            // Seed sentinel values in eax, ecx, edx, r8d before setting base_reg
            emit_mov_r64_imm64(&mut code, 0, 0xDEAD_BEEF);
            emit_mov_r64_imm64(&mut code, 1, u64::from(init_ecx));
            emit_mov_r64_imm64(&mut code, 2, 0x3333_4444);
            emit_mov_r64_imm64(&mut code, 8, 0x5555_6666);
            // Set base_reg (never RAX/RCX/RDX/R8 for [gfxContext+0x12198] sites, nor RSP/RIP)
            assert!(
                !matches!(base_reg, 0 | 1 | 2 | 4 | 8 | 16),
                "base_reg {base_reg} collided with CAS scratch reg"
            );
            emit_mov_r64_imm64(&mut code, base_reg, base_val);

            // Inline the exact machine code bytes under test!
            code.extend_from_slice(snippet);

            // Capture EFLAGS immediately before any flag-modifying op, then store outputs.
            code.extend_from_slice(&[
                0x9C, // pushfq
                0x41, 0x5B, // pop r11 (eflags)
                0x41, 0x5A, // pop r10 (out)
                0x41, 0x89, 0x02, // mov [r10 + 0], eax
                0x41, 0x89, 0x4A, 0x04, // mov [r10 + 4], ecx
                0x41, 0x89, 0x52, 0x08, // mov [r10 + 8], edx
                0x45, 0x89, 0x42, 0x0C, // mov [r10 + 12], r8d
                0x4D, 0x89, 0x5A, 0x10, // mov [r10 + 16], r11
                0x41, 0x5F, 0x41, 0x5E, 0x41, 0x5D, 0x41, 0x5C, // pop r15..r12
                0x5F, 0x5E, 0x5D, 0x5B, // pop rdi, rsi, rbp, rbx
                0xC3, // ret
            ]);
            assert!(code.len() <= 4096);
            unsafe {
                std::ptr::copy_nonoverlapping(code.as_ptr(), rwx, code.len());
                let func: extern "C" fn(*mut ExecOut) = std::mem::transmute(rwx);
                let mut out = ExecOut::default();
                func(&mut out);
                out
            }
        }

        let rwx = unsafe { VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as *mut u8;
        assert!(!rwx.is_null(), "VirtualAlloc RWX failed");

        // Backing buffer covering disp 0..0x20000 safely
        let mut backing = vec![0u8; 0x20000];
        const ARITH_FLAGS_MASK: u64 = 0x08D5; // CF(0) | PF(2) | AF(4) | ZF(6) | SF(7) | OF(11)
        let test_vals: [u32; 5] = [0x0000_0000, 0x1234_5678, 0xFC00_0000, 0x7FFF_FFFF, 0xFFFF_FFFF];

        for site in &CAS_SITES {
            let span = site.span_rva as u64;
            let insns = decode_all(site.expected, span);
            let bytes = |ip: u64| &site.expected[(ip - span) as usize..];
            let &(cmpxchg_ip, cmpxchg) = insns.iter().find(|(_, i)| i.map == 1 && i.opcode == 0xB1 && i.lock).unwrap();
            let &(lea_ip, lea) = insns.iter().find(|(ip, i)| i.map == 0 && i.opcode == 0x8D && *ip == site.lea_rva as u64).unwrap();
            let (base, index, _, disp) = cmpxchg.memory(bytes(cmpxchg_ip)).unwrap();
            assert_eq!(index, None);
            let base_reg = base.unwrap();
            let disp = disp as usize;
            assert!(disp + 4 <= backing.len(), "disp {disp:#x} too large for test buffer");
            let base_val = backing.as_ptr() as u64;
            let lea_dst = ((lea.modrm(bytes(lea_ip)).unwrap() >> 3) & 7) | ((lea.rex & 4) << 1);

            for &init in &test_vals {
                // Run expected
                backing[disp..disp + 4].copy_from_slice(&init.to_le_bytes());
                let out_exp = run_snippet(rwx, site.expected, base_reg, base_val, init);
                let mem_exp = u32::from_le_bytes(backing[disp..disp + 4].try_into().unwrap());

                // Run patch
                backing[disp..disp + 4].copy_from_slice(&init.to_le_bytes());
                let out_pat = run_snippet(rwx, site.patch, base_reg, base_val, init);
                let mem_pat = u32::from_le_bytes(backing[disp..disp + 4].try_into().unwrap());

                let expected_mem = init.wrapping_add(site.delta as u32);
                assert_eq!(mem_exp, expected_mem, "exp mem wrong at {:#x} init={init:#x}", site.lea_rva);
                assert_eq!(mem_pat, expected_mem, "pat mem mismatch at {:#x} init={init:#x}", site.lea_rva);

                if matches!(site.kind, CasPatchKind::XaddFull | CasPatchKind::XaddNoCmp) {
                    assert_eq!(out_pat.eax, out_exp.eax, "EAX mismatch at {:#x} init={init:#x}", site.lea_rva);
                    assert_eq!(out_pat.ecx, out_exp.ecx, "ECX mismatch at {:#x} init={init:#x}", site.lea_rva);
                    match lea_dst {
                        2 => assert_eq!(out_pat.edx, out_exp.edx, "EDX mismatch at {:#x}", site.lea_rva),
                        8 => assert_eq!(out_pat.r8d, out_exp.r8d, "R8D mismatch at {:#x}", site.lea_rva),
                        other => panic!("unexpected lea dst {other} at {:#x}", site.lea_rva),
                    }
                }
                if site.kind == CasPatchKind::XaddFull {
                    assert_eq!(
                        out_pat.eflags & ARITH_FLAGS_MASK,
                        out_exp.eflags & ARITH_FLAGS_MASK,
                        "EFLAGS mismatch at {:#x} init={init:#x}",
                        site.lea_rva
                    );
                }
            }
        }

        unsafe { VirtualFree(rwx.cast(), 0, MEM_RELEASE) };
    }

    #[test]
    fn scan_4da9ec0_body_decodes_to_the_proven_loops() {
        let insns = decode_all(&SCAN_4DA9EC0_FULL_BODY, SCAN_4DA9EC0_RVA as u64);
        // The detour displaces exactly the first three instructions (push, push, sub).
        let mut displaced = 0;
        for (_, i) in insns.iter().take(3) {
            displaced += i.len;
            assert_eq!(i.target, None);
        }
        assert_eq!(displaced, SCAN_4DA9EC0_PROLOGUE.len());
        let calls: Vec<u64> = insns.iter().filter(|(_, i)| i.map == 0 && i.opcode == 0xE8).map(|(_, i)| i.target.unwrap()).collect();
        assert_eq!(calls, [SCAN_4DA9EC0_SETUP_RVA as u64, SCAN_4DA9EC0_CB_RVA as u64, SCAN_4DA9EC0_CB_RVA as u64]);
        // No branch leaves the body or enters the displaced prologue.
        let end = (SCAN_4DA9EC0_RVA + SCAN_4DA9EC0_FULL_BODY.len()) as u64;
        for (_, i) in &insns {
            if let Some(t) = i.target
                && i.opcode != 0xE8
            {
                assert!(t >= (SCAN_4DA9EC0_RVA + SCAN_4DA9EC0_PROLOGUE.len()) as u64 && t < end);
            }
        }
        assert_eq!(insns.last().unwrap().1.opcode, 0xC3);
    }

    #[test]
    fn sparse_scan_matches_the_retail_loops() {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        thread_local! {
            static SEEN: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
        }
        unsafe extern "system" fn record(gctx: *mut u8, val: usize) {
            SEEN.with(|s| s.borrow_mut().push((gctx as usize, val)));
        }
        let mut rng = 0x4da9_ec00_dead_beefu64;
        for density in [0u64, 1, 3, 17, 255] {
            let mut ctx = vec![0usize; 0x12200 / 8];
            let mut want = Vec::new();
            for slot in (0xdb40 / 8)..(0x12180 / 8) {
                rng = rng.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
                if density != 0 && (rng >> 56) < density {
                    ctx[slot] = (rng | 1) as usize;
                    want.push(ctx[slot]);
                }
            }
            // Sentinels just outside the scanned range stay untouched.
            ctx[0xdb40 / 8 - 1] = 0x1111;
            ctx[0x12180 / 8] = 0x2222;
            let gctx = ctx.as_mut_ptr().cast::<u8>();
            SEEN.with(|s| s.borrow_mut().clear());
            unsafe { scan_sparse_qwords_avx2(gctx, record) };
            let seen: Vec<usize> = SEEN.with(|s| s.borrow().iter().map(|&(g, v)| {
                assert_eq!(g, gctx as usize);
                v
            }).collect());
            assert_eq!(seen, want, "density {density}");
            assert!(ctx[(0xdb40 / 8)..(0x12180 / 8)].iter().all(|&v| v == 0));
            assert_eq!((ctx[0xdb40 / 8 - 1], ctx[0x12180 / 8]), (0x1111, 0x2222));
        }
    }
}

#[cfg(test)]
mod in_the_program {
    /// All that joins, wakes, waits and counts goes into the program itself, in the order [`super::super::install`] has, and each place is changed.
    #[test]
    #[ignore = "needs the game's executable (CLANCY_TEST_GAME_EXE)"]
    fn every_change_of_the_jobs_goes_in() {
        let base = crate::engine::title_exe::mapped();
        let file = std::fs::read(std::env::var_os("CLANCY_TEST_GAME_EXE").unwrap()).unwrap();
        let info = clancy_native_pe::ImageInfo::parse(&file).unwrap();
        // SAFETY: the copy; none of it is touched outside its size.
        let read = |rva: usize| unsafe { ((base + rva) as *const [u8; 5]).read() };
        // Wakes, a worker's sleep, a job taken, the lock, the scan, the division, two of the counters.
        let places = [0x4DA_4240, 0x221_C3B9, 0x4D9_DA60, 0x4B40, 0x4DA_9EC0, 0x4D9_F2C9, 0x5_6AB7, 0x32_5B229];
        let before = places.map(read);
        // SAFETY: the copy, which nobody runs.
        unsafe {
            assert!(crate::engine::joinwake::fits(base), "the places a join's wake reads");
            crate::engine::jobs::install(base).unwrap();
        }
        crate::engine::spins::install(base);
        let began = std::time::Instant::now();
        super::install(base, &info);
        println!("the look through the whole program took {:?}", began.elapsed());
        for (rva, old) in places.into_iter().zip(before) {
            let new = read(rva);
            assert_ne!(new, old, "{rva:#x} is as it was");
        }
    }
}
