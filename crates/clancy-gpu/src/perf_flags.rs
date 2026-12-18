//! Environment-variable feature flags for GPU CPU-overhead optimizations.
//! Every optimization defaults to ON; set `<FLAG>=0` or `<FLAG>=off` to
//! disable it for A/B testing without rebuilding.

use std::sync::OnceLock;

#[inline]
pub(crate) fn env_bool(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| {
        let on = flag_on(std::env::var_os(var).as_deref());
        tracing::info!(on, "perf: {label} ({var})");
        on
    })
}

/// Whether a flag's value leaves its optimization on: unset, or anything but
/// `0` / `off`. The value is trimmed first: `set CLANCY_OPT_COPY_BATCH=0 ` in a
/// `.cmd` keeps the space, and the switch must still turn the path off.
pub(crate) fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("off"))
}

/// Owned host copies placed together in 16 MiB heaps (`crate::ownedslab`)
/// rather than each committed on its own (`CLANCY_COPY_SLAB`, on by default,
/// `=0` commits each). The heaps keep room for copies to come, so off can
/// leave more of a small card's memory free; a switch to try where the card
/// runs short.
#[inline]
pub(crate) fn copy_slab() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "CLANCY_COPY_SLAB", "owned host copies placed together in shared heaps")
}

/// An indirect dispatch the host runs in parts goes in as many parts of
/// 65,535 groups in x as the output size needs, up to eight (524,280
/// groups), in place of two (131,070) (`CLANCY_INDIRECT_PARTS`, on by
/// default, `=0` for two; `crate::indirect` `parts`). The title's final gather of indirect light asks 8 groups
/// for each 16x16 tile of its render size: 115,200 at 2560x1440, 154,800
/// at 3440x1440, 259,200 at 3840x2160. Past two parts the clamp ran 65,535
/// of them, and the tiles past those kept what they showed before.
#[inline]
pub(crate) fn indirect_parts() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "CLANCY_INDIRECT_PARTS", "an indirect dispatch in parts: eight parts in place of two")
}

/// The title's threads that record command lists run at least at the
/// priority of its highest job threads (`CLANCY_RECORD_PRIORITY`, on by
/// default, `0` turns it off; `crate::list` `raise_recording_thread`). On the console the
/// title keeps them on cores of their own; here they share the host's
/// cores with the job threads, which the title runs a step higher and
/// which then take the processor from them while a frame's recording
/// waits. Never lowers a priority.
#[inline]
pub(crate) fn record_priority() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "CLANCY_RECORD_PRIORITY", "the title's recording threads run as high as its job threads")
}

#[inline]
pub(crate) fn fast_heap_tables() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "CLANCY_FAST_HEAP_TABLES", "fast heap table cache")
}

#[inline]
pub(crate) fn opt_copy_batch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "CLANCY_OPT_COPY_BATCH", "copy-upload batching & coalescing")
}

#[inline]
pub(crate) fn opt_view_mirror() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "CLANCY_OPT_VIEW_MIRROR", "descriptor view mirror fast path")
}

#[inline]
pub(crate) fn opt_list_reuse() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "CLANCY_OPT_LIST_REUSE", "command-list reset/recycle fast path")
}

/// What the title lets go of waits for every list live then to have run
/// (the staged views' order of lists), then for the submissions running
/// (the next one if none is), in place of only the submissions running
/// then (`CLANCY_RETIRE_HOLD=1`, off by default; `crate::host::retire`). A
/// list the title recorded but has not submitted yet can still name the
/// object, idle card or busy: freed sooner, the card reads a freed texture or
/// heap when that list runs (the page faults in freed placed textures and
/// heaps that the removal dumps of the 8 GB cards named). Off by default: held
/// to 8 GB on an RX 7800 XT it doubled the objects waiting, kept ~170 MB more
/// at peaks and made the slowest 1% of frames ~7 ms slower, with the same
/// average frame rate; a switch for the cards that crash there until the hold
/// is narrowed to the lists not submitted yet. [`retire_hold_heaps`] is the
/// same hold for the kinds of objects those dumps named only.
#[inline]
pub(crate) fn retire_hold() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = skip_untouched_asked(std::env::var_os("CLANCY_RETIRE_HOLD").as_deref());
        tracing::info!(on, "perf: what is let go waits for every list live then to have run (CLANCY_RETIRE_HOLD)");
        on
    })
}

/// [`retire_hold`] for the objects whose early release the removal dumps
/// named, and only for them (`CLANCY_RETIRE_HOLD_HEAPS`; `crate::host::Retiring`):
/// host textures placed in the layer's heaps, the alias pool's heaps,
/// host copies of title memory (the small ones packed in shared heaps) and
/// ray tracing's structure memory, its views and its slabs of prebuilt
/// structures. Each waits for every list live when it was let go to have
/// run, then for the submissions running. The RDNA2 dumps had page faults
/// inside such freed heaps, one after 312 minutes of play; a list recorded
/// but not submitted yet still named them. On by default on AMD cards,
/// every generation, off on the others; `1`/`on` turns it on, `0`/`off`
/// off. What it keeps longer is in the card memory summary
/// (`held_for_lists_mb`).
#[inline]
pub(crate) fn retire_hold_heaps() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if let Some(on) = ON.get() {
        return *on;
    }
    // Read once the host device has been made (its maker tells whether the
    // card is AMD): an object let go before then is not held.
    if crate::host::host_cell().get().is_none() {
        return heaps_hold_asked(std::env::var_os("CLANCY_RETIRE_HOLD_HEAPS").as_deref(), false);
    }
    *ON.get_or_init(|| {
        let amd = clancy_shader::emit::host_is_amd_now();
        let on = heaps_hold_asked(std::env::var_os("CLANCY_RETIRE_HOLD_HEAPS").as_deref(), amd);
        tracing::info!(
            on,
            amd,
            "perf: placed textures, heaps, host copies and ray tracing structures let go wait for every list live \
             then to have run (CLANCY_RETIRE_HOLD_HEAPS)"
        );
        on
    })
}

/// [`retire_hold_heaps`]' value: `1`/`on` on, `0`/`off` off (trimmed, any
/// case); unset or another word, on for an AMD card.
fn heaps_hold_asked(value: Option<&std::ffi::OsStr>, amd: bool) -> bool {
    match value.and_then(|v| v.to_str()).map(str::trim) {
        Some(v) if v == "1" || v.eq_ignore_ascii_case("on") => true,
        Some(v) if v == "0" || v.eq_ignore_ascii_case("off") => false,
        _ => amd,
    }
}

#[inline]
pub(crate) fn opt_release_held() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "CLANCY_OPT_RELEASE_HELD",
        "non-blocking release_held + bounded COM reaper",
    )
}

/// The title's graphics heap fed straight into card memory the CPU maps
/// (`CLANCY_FED_MAPPED`, on unless `0` / `off`): where the host has
/// CPU-visible card heaps (`GPUUploadHeapSupported`, a large BAR), the fed
/// heap's card buffer lies in one, and an announcement's bytes go from
/// title memory into it at once (`crate::heapfeed`), with no copy on the
/// copy queue and no host queue waiting for one. Elsewhere the copies stay.
/// Measured on an RX 7800 XT, the first two minutes in the world, three
/// runs without and two with, same scene: median the same (29.7-29.95 ms
/// against 29.55-29.77), P95 37.3-39.2 against 36.6 ms, P99 45.7-53.6
/// against 43.3-44.4 ms, frames over 50 ms 15-23 against 14; preparing
/// 2.4 against 1.4 ms a frame; working set 0.4 GB less, card memory
/// 70 MB more; captures the same.
#[inline]
pub(crate) fn fed_mapped() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = flag_on(std::env::var_os("CLANCY_FED_MAPPED").as_deref());
        tracing::info!(on, "perf: the fed graphics heap in card memory the CPU maps (CLANCY_FED_MAPPED)");
        on
    })
}

/// Whether to install the title's native fence wait detour on supported builds.
pub fn opt_fence_wait() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "CLANCY_OPT_FENCE_WAIT", "title fence wait")
}

/// Buffer objects' and taken buffers' copies in card memory the CPU maps,
/// written at the title's events (`CLANCY_BUFOBJ_MAPPED`, on unless `0` /
/// `off`; `crate::shadow` `upload_mapped_for`): no upload memory, no copy
/// on the copy queue, no host queue waiting for one. Where the host has no
/// such memory the copies stay. Measured on an RX 7800 XT, the first two
/// minutes in the world (10/12): the card idle behind the copy queue 0.33
/// -> 0.003 ms a frame, preparing 1.65 -> 1.22 ms a frame; at 1280x720 fps
/// 37.70-38.22 against 38.66-39.83, P99 41.6-42.3 against 37.9-39.9; at
/// 2560x1440 median 34.1-34.9 against 33.5-33.6 ms; debug layer clean,
/// captures the same; ~700 MB of card memory.
#[inline]
pub(crate) fn bufobj_mapped() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = flag_on(std::env::var_os("CLANCY_BUFOBJ_MAPPED").as_deref());
        tracing::info!(
            on,
            "perf: buffer objects' and taken buffers' copies in card memory the CPU maps (CLANCY_BUFOBJ_MAPPED)"
        );
        on
    })
}

/// Off by default (`CLANCY_OPT_SKIP_UNTOUCHED_LISTS=1` turns it on): on the
/// standard script on an RX 7800 XT, the first two minutes in the world ran at
/// 39.1 to 40.6 ms a frame with it and 35.5 to 36.4 ms without, in the same
/// scene (6,200 to 6,900 draws a frame); 1.3.2 ran at 36.0 to 38.4 ms there.
#[inline]
pub(crate) fn opt_skip_untouched_lists() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = skip_untouched_asked(std::env::var_os("CLANCY_OPT_SKIP_UNTOUCHED_LISTS").as_deref());
        tracing::info!(on, "perf: skip submitting untouched title command lists (CLANCY_OPT_SKIP_UNTOUCHED_LISTS)");
        on
    })
}

/// An opt-in switch (`CLANCY_OPT_SKIP_UNTOUCHED_LISTS`, `CLANCY_RETIRE_HOLD`):
/// on only with `1` or `on`.
fn skip_untouched_asked(value: Option<&std::ffi::OsStr>) -> bool {
    value.and_then(|v| v.to_str()).map(str::trim).is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("on"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn skipping_untouched_lists_is_off_unless_asked() {
        use super::skip_untouched_asked;
        use std::ffi::OsStr;
        assert!(!skip_untouched_asked(None));
        for v in ["", "0", "off", "yes", "2"] {
            assert!(!skip_untouched_asked(Some(OsStr::new(v))), "{v:?}");
        }
        for v in ["1", " on ", "ON"] {
            assert!(skip_untouched_asked(Some(OsStr::new(v))), "{v:?}");
        }
    }

    #[test]
    fn heaps_hold_follows_the_card_unless_asked() {
        use super::heaps_hold_asked;
        use std::ffi::OsStr;
        for amd in [false, true] {
            assert_eq!(heaps_hold_asked(None, amd), amd);
            for v in ["", "yes", "2", "default"] {
                assert_eq!(heaps_hold_asked(Some(OsStr::new(v)), amd), amd, "{v:?}");
            }
            for v in ["1", " on ", "ON", "1\r\n"] {
                assert!(heaps_hold_asked(Some(OsStr::new(v)), amd), "{v:?}");
            }
            for v in ["0", " off", "OFF", "0 "] {
                assert!(!heaps_hold_asked(Some(OsStr::new(v)), amd), "{v:?}");
            }
        }
    }

    use super::flag_on;
    use std::ffi::OsStr;

    #[test]
    fn unset_or_other_values_leave_the_optimization_on() {
        assert!(flag_on(None));
        assert!(flag_on(Some(OsStr::new("1"))));
        assert!(flag_on(Some(OsStr::new("on"))));
        assert!(flag_on(Some(OsStr::new(""))));
    }

    #[test]
    fn zero_or_off_turn_it_off_even_with_spaces() {
        for v in ["0", "off", "OFF", "Off", "0 ", " 0", "off ", "\t0\r\n"] {
            assert!(
                !flag_on(Some(OsStr::new(v))),
                "{v:?} should turn the flag off"
            );
        }
    }
}
