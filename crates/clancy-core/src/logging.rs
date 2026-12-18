//! One tracing setup for every binary.
//!
//! Filter with `CLANCY_LOG` (falls back to `RUST_LOG`), e.g.
//! `CLANCY_LOG=clancy_loader=trace,info`. A plain release build logs info
//! and above whatever the filter asks for; a build with the `diagnostics`
//! feature can log every level and by default logs the layer's own debug
//! lines too.
//!
//! # Levels
//!
//! - `error`: something failed and has consequences the layer cannot
//!   cover (the device is removed, a call with no fallback fails).
//! - `warn`: something went wrong or is not supported and the layer fell
//!   back in a way that may show (a feature refused, a file missing, a view
//!   left null). Once per kind, with a count if it repeats; never for an
//!   expected event.
//! - `info`, what a release build shows: what is running (build, console,
//!   title, device, the settings and switches in effect, the upscaler),
//!   milestones (the world is running, the title exited), and the periodic
//!   frame line with the presents' timing. A few dozen lines at the start,
//!   then a few lines each report.
//! - `debug`, what a diagnostics build shows: the periodic reports of
//!   counters, once-per-kind notes, the debugging switches' states, and
//!   events that come at most a few hundred times a run.
//! - `trace`: one line per object, call or frame beyond that; shown only
//!   when `CLANCY_LOG` asks for it.
//!
//! # Form
//!
//! - A message starts with its subject and a colon (`copy queue: ...`,
//!   `pipelines: ...`): the thing it is about, in plain words, not the
//!   module, which the target already names.
//! - Then what happened, in plain words. A report says what it counts and
//!   over what (`per frame`, `since the last line`).
//! - Every number has a label and a unit (`sent 12.3 MB/frame`,
//!   `waited 0.4 ms`); identifiers are fields (`hash=...`).
//! - No history and no commentary: no "as before", run names, or why the
//!   code is as it is. That is for comments.
//! - A count that shows a wrong premise when it is not 0 says `expected 0`.
//! - A long report continues on lines indented two spaces; no line much
//!   past 200 characters.
//!
//! # Writer
//!
//! A thread that logs writes its line to stderr itself. With
//! `CLANCY_ASYNC_LOG=1` it formats the line and leaves it to a thread of the
//! log's own, which writes the lines in order, many at a time
//! ([`queue`]): [`flush`] waits for the lines given so far, and [`close`]
//! also has every later line written by its own thread, for the end of the
//! process.

use std::io::Write;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The most verbose level this build can log.
const CAP: LevelFilter = if cfg!(feature = "diagnostics") {
    LevelFilter::TRACE
} else {
    LevelFilter::INFO
};

/// The filter without `CLANCY_LOG`: info, and in a diagnostics build the
/// debug lines of the layer's own crates (every target starting `clancy`).
const DEFAULT: &str = if cfg!(feature = "diagnostics") {
    "info,clancy=debug"
} else {
    "info"
};

mod queue;

/// The log's own writer thread, with `CLANCY_ASYNC_LOG` ([`queue`]).
static QUEUE: std::sync::OnceLock<std::sync::Arc<queue::Queue>> = std::sync::OnceLock::new();

/// How long [`flush`] and [`close`] wait for the lines given so far.
const FLUSH_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

pub fn init() {
    let filter = filter(
        std::env::var("CLANCY_LOG").ok(),
        std::env::var("RUST_LOG").ok(),
    );
    if crate::switch::on("CLANCY_ASYNC_LOG")
        && let Some(queue) = queue::Queue::start(std::sync::Arc::new(to_stderr))
    {
        let queue = std::sync::Arc::new(queue);
        if install(filter, queue::Lines(queue.clone())) {
            let _ = QUEUE.set(queue);
            tracing::info!("log: lines written by a thread of the log's own (CLANCY_ASYNC_LOG)");
        }
        return;
    }
    install(filter, std::io::stderr);
}

/// The subscriber, its lines going to `writer`; whether it was installed.
fn install<W>(filter: EnvFilter, writer: W) -> bool
where
    W: for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::registry()
        .with(CAP)
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_target(true)
                .with_writer(writer),
        )
        .try_init()
        .is_ok()
}

/// The writer thread's output: stderr, a write error ignored as the
/// formatter's own writer ignores it.
fn to_stderr(bytes: &[u8]) {
    let _ = std::io::stderr().write_all(bytes);
}

/// With `CLANCY_ASYNC_LOG`, waits (up to half a second) until every line
/// logged so far is written; nothing without it. Takes no lock and makes no
/// allocation: a crash handler may call it. For a crash report, a panic,
/// and anything that ends the process without returning from `main`.
pub fn flush() {
    if let Some(queue) = QUEUE.get() {
        queue.flush(FLUSH_WAIT);
    }
}

/// [`flush`], then every line logged later written by its own thread, as
/// without `CLANCY_ASYNC_LOG`: for the end of the process, before other
/// threads are ended (a thread ended in the queue's lock would leave it
/// taken).
pub fn close() {
    if let Some(queue) = QUEUE.get() {
        queue.close(FLUSH_WAIT);
    }
}

/// The id of the log's writer thread (`CLANCY_ASYNC_LOG`), for whoever ends
/// the process' other threads: ended in a write, it would leave stderr's
/// lock taken.
pub fn writer_thread() -> Option<u32> {
    QUEUE.get()?.writer_thread()
}

/// The filter `CLANCY_LOG`'s value asks for, else `RUST_LOG`'s, else
/// [`DEFAULT`]. Whitespace goes, as cmd keeps it (`set CLANCY_LOG=info && ...`
/// stores `"info "`, which the filter would read as a target named `info `)
/// and as a user writes it after commas or around `=`; an empty value, or
/// one with only commas and spaces, is as unset (the filter reads it as no
/// level at all, not even errors). A value that is set but does not parse
/// is reported on stderr (tracing is not installed yet) before [`DEFAULT`]
/// is used.
fn filter(clancy: Option<String>, rust: Option<String>) -> EnvFilter {
    filter_to(clancy, rust, &mut std::io::stderr())
}

/// [`filter`], with the warning for an unparseable value going to `warn`.
/// Write errors are ignored so a closed or detached stderr (a GUI launch
/// without a console) never turns a bad env value into a panic.
fn filter_to(clancy: Option<String>, rust: Option<String>, warn: &mut impl Write) -> EnvFilter {
    let Some((source, v)) = [("CLANCY_LOG", clancy), ("RUST_LOG", rust)]
        .into_iter()
        .filter_map(|(source, value)| normalize_filter_value(&value?).map(|v| (source, v)))
        .next()
    else {
        return EnvFilter::new(DEFAULT);
    };
    let parsed = if v.split(',').any(is_invalid_bare_numeric_level) {
        Err("invalid bare numeric level".to_owned())
    } else {
        EnvFilter::try_new(&v).map_err(|error| error.to_string())
    };
    match parsed {
        Ok(filter) => filter,
        Err(error) => {
            let shown = truncated_filter_value(&v);
            let _ = writeln!(
                warn,
                "clancy: {source} value {shown:?} could not be parsed ({error}); \
                 using the default filter"
            );
            EnvFilter::new(DEFAULT)
        }
    }
}

/// Each comma-separated directive trimmed, empty ones dropped, rejoined with
/// `,`, or `None` when nothing remains. Trimming before `try_new` matters:
/// upstream splits on `,` and `Directive::parse` slices its input by offsets
/// from the trimmed string, so a leading space after a comma can slice
/// inside a multibyte character and panic. For a directive without `[`,
/// spaces around the first `=` go too; span/field directives upstream
/// already split naively on `,` and are not rescued here.
fn normalize_filter_value(value: &str) -> Option<String> {
    let chunks: Vec<String> = value
        .split(',')
        .map(|chunk| {
            let chunk = chunk.trim();
            if chunk.contains('[') {
                chunk.to_owned()
            } else if let Some(eq) = chunk.find('=') {
                let (target, level) = chunk.split_at(eq);
                format!("{}={}", target.trim_end(), level[1..].trim_start())
            } else {
                chunk.to_owned()
            }
        })
        .filter(|chunk| !chunk.is_empty())
        .collect();
    (!chunks.is_empty()).then(|| chunks.join(","))
}

/// A bare chunk of digits (optionally `-`-led) outside `0`..=`5`, the levels
/// `LevelFilter` parses. Upstream would read it as a dead target at `TRACE`
/// with no warning, unlike `clancy=6`, which fails to parse.
fn is_invalid_bare_numeric_level(chunk: &str) -> bool {
    let digits = chunk.strip_prefix('-').unwrap_or(chunk);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    if chunk.starts_with('-') {
        return true;
    }
    let digits = digits.trim_start_matches('0');
    match digits.as_bytes() {
        [] => false,
        [digit] => *digit > b'5',
        _ => true,
    }
}

fn truncated_filter_value(value: &str) -> String {
    const MAX_CHARS: usize = 200;
    if value.chars().count() <= MAX_CHARS {
        value.to_owned()
    } else {
        let truncated: String = value.chars().take(MAX_CHARS).collect();
        format!("{truncated}…")
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT, filter, filter_to};
    use std::io::Write;
    use tracing_subscriber::filter::LevelFilter;

    fn read(clancy: Option<&str>, rust: Option<&str>) -> String {
        filter(clancy.map(str::to_owned), rust.map(str::to_owned)).to_string()
    }

    #[test]
    fn an_empty_value_is_as_unset() {
        assert_eq!(read(Some(""), None), DEFAULT);
        assert_eq!(read(Some("  "), None), DEFAULT);
        assert_eq!(read(Some(""), Some("warn")), "warn");
        let off = filter(Some(String::new()), None).max_level_hint();
        assert_ne!(
            off,
            Some(LevelFilter::OFF),
            "an empty CLANCY_LOG must not silence every line"
        );
    }

    #[test]
    fn the_spaces_cmd_keeps_are_not_part_of_the_filter() {
        assert_eq!(read(Some("info "), None), "info");
        assert_eq!(
            read(Some("clancy_loader=trace,info "), None),
            "clancy_loader=trace,info"
        );
        assert_eq!(read(None, Some(" debug\r")), "debug");
    }

    #[test]
    fn clancy_log_wins_over_rust_log() {
        assert_eq!(read(Some("warn"), Some("trace")), "warn");
        assert_eq!(read(None, Some("trace")), "trace");
        assert_eq!(read(None, None), DEFAULT);
    }

    fn read_warning(clancy: Option<&str>, rust: Option<&str>) -> (String, String) {
        let mut buf = Vec::new();
        let f = filter_to(clancy.map(str::to_owned), rust.map(str::to_owned), &mut buf);
        (f.to_string(), String::from_utf8(buf).expect("UTF-8 warning"))
    }

    #[test]
    fn an_unparseable_value_warns_and_falls_back_to_default() {
        let (filter, warning) = read_warning(Some("clancy_gpu=trac"), None);
        assert_eq!(filter, DEFAULT);
        assert!(warning.contains("\"clancy_gpu=trac\""));
        assert!(warning.contains("default filter"));
    }

    #[test]
    fn the_selected_value_is_the_one_reported() {
        // CLANCY_LOG wins, so a good RUST_LOG does not rescue a bad CLANCY_LOG.
        let (filter, warning) = read_warning(Some("clancy_gpu=trac"), Some("warn"));
        assert_eq!(filter, DEFAULT);
        assert!(warning.contains("clancy_gpu=trac"));
        // A bad RUST_LOG behind an unset CLANCY_LOG is reported too.
        let (_, warning) = read_warning(Some(" "), Some("clancy_gpu=trac"));
        assert!(warning.contains("clancy_gpu=trac"));
    }

    #[test]
    fn unset_empty_and_valid_values_do_not_warn() {
        for (clancy, rust) in [
            (None, None),
            (Some(""), None),
            (Some("  "), Some("")),
            (Some("info "), None),
            (None, Some("warn")),
        ] {
            let (_, warning) = read_warning(clancy, rust);
            assert!(warning.is_empty(), "{clancy:?}/{rust:?} warned: {warning}");
        }
    }

    #[test]
    fn the_warning_survives_a_broken_stderr() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        // Must not panic when stderr is closed.
        let f = filter_to(Some("clancy_gpu=trac".into()), None, &mut Broken);
        assert_eq!(f.to_string(), DEFAULT);
    }

    #[test]
    fn spaces_after_commas_do_not_panic_or_discard_a_directive() {
        let (filter, warning) = read_warning(Some("info, clancy=debug"), None);
        assert!(warning.is_empty(), "valid value warned: {warning}");
        assert_eq!(filter, "clancy=debug,info");
        // A leading space before a multibyte character used to slice inside
        // it and panic in upstream parsing; it must simply parse now.
        let (filter, warning) = read_warning(Some("info, é=info"), None);
        assert!(warning.is_empty(), "valid value warned: {warning}");
        assert_eq!(filter, "é=info,info");
    }

    #[test]
    fn spaces_around_equals_are_not_part_of_the_filter() {
        for value in ["clancy =trace", "clancy= trace", "clancy = trace", "clancy=trace ,info"] {
            let (filter, warning) = read_warning(Some(value), None);
            assert!(warning.is_empty(), "{value:?} warned: {warning}");
            if value == "clancy=trace ,info" {
                assert_eq!(filter, "clancy=trace,info", "{value:?}");
            } else {
                assert_eq!(filter, "clancy=trace", "{value:?}");
            }
        }
        let (shown, warning) = read_warning(Some("info, debug"), None);
        assert!(warning.is_empty(), "valid value warned: {warning}");
        assert_eq!(shown, "debug");
        let level = filter(Some("info, debug".into()), None).max_level_hint();
        assert_eq!(level, Some(LevelFilter::DEBUG));
    }

    #[test]
    fn a_comma_only_value_is_as_unset() {
        for value in [",", ",,", " , "] {
            let (filter, warning) = read_warning(Some(value), None);
            assert_eq!(filter, DEFAULT, "{value:?}");
            assert!(warning.is_empty(), "{value:?} warned: {warning}");
        }
        assert_eq!(read(Some(","), Some("warn")), "warn");
        assert_eq!(read(Some("info,"), None), "info");
        let level = filter(Some(",".into()), None).max_level_hint();
        assert_ne!(
            level,
            Some(LevelFilter::OFF),
            "a comma-only CLANCY_LOG must not silence every line"
        );
    }

    #[test]
    fn bare_numeric_levels_outside_0_to_5_warn_and_fall_back_to_default() {
        for value in ["6", "99", "-1", "info,6"] {
            let (filter, warning) = read_warning(Some(value), None);
            assert_eq!(filter, DEFAULT, "{value:?}");
            assert!(warning.contains("default filter"), "{value:?}: {warning}");
        }
        // Within 0..=5 the numbers are levels themselves: 5 is trace, 0 off.
        assert_eq!(read(Some("5"), None), "trace");
        assert_eq!(read(Some("0"), None), "off");
        let (_, warning) = read_warning(Some("5"), None);
        assert!(warning.is_empty(), "valid value warned: {warning}");
    }

    #[test]
    fn a_bare_typo_word_stays_a_dead_target_at_trace() {
        // Pinned: upstream reads a bare word it does not know as a target at
        // trace, silently. Only the level after `=` (or a bare number) warns.
        let (filter, warning) = read_warning(Some("trac"), None);
        assert!(warning.is_empty(), "pinned behaviour warned: {warning}");
        assert_eq!(filter, "trac=trace");
    }

    #[test]
    fn an_empty_level_stays_trace() {
        // Pinned: upstream reads `a=` as target `a` at trace.
        let (filter, warning) = read_warning(Some("a="), None);
        assert!(warning.is_empty(), "pinned behaviour warned: {warning}");
        assert_eq!(filter, "a=trace");
    }

    #[test]
    fn the_warning_names_the_variable_and_truncates_the_value() {
        let (_, warning) = read_warning(Some("clancy_gpu=trac"), None);
        assert!(warning.contains("CLANCY_LOG"), "{warning}");
        assert!(warning.contains("error parsing"), "{warning}");
        let (_, warning) = read_warning(None, Some("clancy_gpu=trac"));
        assert!(warning.contains("RUST_LOG"), "{warning}");

        let long = format!("{}=trac", "x".repeat(300));
        let (_, warning) = read_warning(Some(&long), None);
        assert!(!warning.contains(&"x".repeat(201)), "value not truncated");
        assert!(warning.contains('…'), "{warning}");
    }
}
