//! The log's lines written by a thread of their own (`CLANCY_ASYNC_LOG`).
//!
//! A thread that logs formats its line as before and puts it in a bounded
//! queue; the writer thread takes the lines in order and writes many of them
//! with one write, so a thread on the frame's path no longer waits on the
//! log's file. Nothing is lost on the way out:
//!
//! - An error line is not dropped. Its thread waits until the writer has
//!   written it, and writes it itself when the writer has not taken it in
//!   [`ERROR_WAIT`] (out of order, but written).
//! - Any other line waits up to [`ROOM_WAIT`] for room in a full queue; past
//!   that it is dropped and counted, and the count is written with the next
//!   lines. A full queue means the output is stalled: a thread writing to it
//!   itself would have waited longer.
//! - [`Queue::flush`] waits, for a bounded time, until every line put in the
//!   queue so far is written: at a crash report, a panic and the process'
//!   end. It takes no lock and makes no allocation, so a crash handler can
//!   call it. [`Queue::close`] flushes and has every later line written by
//!   its own thread, for the end of the process, when other threads are
//!   ended and the queue's lock could be left taken.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tracing_subscriber::fmt::MakeWriter;

/// Lines the queue holds.
pub(super) const CAPACITY: usize = 4096;
/// The most lines written with one write.
const BATCH: usize = 256;
/// How long a line that is not an error waits for room in a full queue.
const ROOM_WAIT: Duration = Duration::from_millis(20);
/// How long an error line waits for the writer to write it.
pub(super) const ERROR_WAIT: Duration = Duration::from_millis(250);

/// Where the lines go: stderr in a run, a buffer in the tests.
pub(super) type Sink = Arc<dyn Fn(&[u8]) + Send + Sync>;

enum Msg {
    Line(Vec<u8>),
    /// An error line, taken by whoever writes it: the writer, or its own
    /// thread once [`ERROR_WAIT`] is over.
    Error(Arc<Mutex<Option<Vec<u8>>>>),
}

pub(super) struct Queue {
    tx: SyncSender<Msg>,
    sink: Sink,
    /// Lines given to the queue.
    queued: AtomicU64,
    /// Of those, the ones written, dropped or taken back by their thread.
    done: Arc<AtomicU64>,
    /// Lines dropped and not yet reported.
    dropped: Arc<AtomicU64>,
    /// Set by [`Queue::close`]: every line is written by its own thread.
    closed: AtomicBool,
    /// The writer thread's id (0 until it runs).
    writer: Arc<AtomicU32>,
}

impl Queue {
    /// A queue and its writer thread, writing to `sink`; `None` when the
    /// thread cannot be made.
    pub(super) fn start(sink: Sink) -> Option<Queue> {
        let (tx, rx) = std::sync::mpsc::sync_channel(CAPACITY);
        let done = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let writer = Arc::new(AtomicU32::new(0));
        let (d, n, w, s) = (done.clone(), dropped.clone(), writer.clone(), sink.clone());
        std::thread::Builder::new()
            .name("clancy-log".into())
            .spawn(move || {
                w.store(this_thread(), Ordering::Release);
                write_lines(rx, &*s, &d, &n);
            })
            .ok()?;
        Some(Queue {
            tx,
            sink,
            queued: AtomicU64::new(0),
            done,
            dropped,
            closed: AtomicBool::new(false),
            writer,
        })
    }

    /// The writer thread's id, once it runs.
    pub(super) fn writer_thread(&self) -> Option<u32> {
        Some(self.writer.load(Ordering::Acquire)).filter(|&id| id != 0)
    }

    /// One formatted line (or several, as the formatter gave them).
    pub(super) fn submit(&self, line: Vec<u8>, error: bool) {
        if line.is_empty() {
            return;
        }
        if self.closed.load(Ordering::Acquire) || self.on_writer() {
            return (self.sink)(&line);
        }
        self.queued.fetch_add(1, Ordering::AcqRel);
        if error {
            return self.submit_error(line);
        }
        let deadline = Instant::now() + ROOM_WAIT;
        let mut msg = Msg::Line(line);
        loop {
            match self.tx.try_send(msg) {
                Ok(()) => return,
                Err(TrySendError::Full(back)) if Instant::now() < deadline => {
                    msg = back;
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(_) => {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    self.done.fetch_add(1, Ordering::AcqRel);
                    return;
                }
            }
        }
    }

    fn submit_error(&self, line: Vec<u8>) {
        let target = self.queued.load(Ordering::Acquire);
        let slot = Arc::new(Mutex::new(Some(line)));
        let deadline = Instant::now() + ERROR_WAIT;
        let mut msg = Msg::Error(slot.clone());
        let sent = loop {
            match self.tx.try_send(msg) {
                Ok(()) => break true,
                Err(TrySendError::Full(back)) if Instant::now() < deadline => {
                    msg = back;
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(_) => break false,
            }
        };
        if sent {
            self.wait_done(target, deadline);
        }
        // Not taken by the writer in time: written here, out of order.
        let left = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(line) = left {
            (self.sink)(&line);
            self.done.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Waits until every line given so far is written, or `wait` is over;
    /// whether they were. No lock, no allocation: for crash handlers too.
    /// Returns at once on the writer thread itself.
    pub(super) fn flush(&self, wait: Duration) -> bool {
        if self.on_writer() {
            return false;
        }
        let target = self.queued.load(Ordering::Acquire);
        self.wait_done(target, Instant::now() + wait)
    }

    /// [`Queue::flush`], then every later line written by its own thread.
    pub(super) fn close(&self, wait: Duration) -> bool {
        let flushed = self.flush(wait);
        self.closed.store(true, Ordering::Release);
        flushed
    }

    fn wait_done(&self, target: u64, deadline: Instant) -> bool {
        let mut spins = 0u32;
        while self.done.load(Ordering::Acquire) < target {
            if Instant::now() >= deadline {
                return false;
            }
            spins += 1;
            if spins < 64 {
                std::thread::yield_now();
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        true
    }

    fn on_writer(&self) -> bool {
        let writer = self.writer.load(Ordering::Acquire);
        writer != 0 && writer == this_thread()
    }
}

/// The writer thread: lines in the order given, up to [`BATCH`] a write,
/// until the queue is let go.
fn write_lines(rx: Receiver<Msg>, sink: &(dyn Fn(&[u8]) + Send + Sync), done: &AtomicU64, dropped: &AtomicU64) {
    let mut out = Vec::with_capacity(64 << 10);
    while let Ok(first) = rx.recv() {
        out.clear();
        let mut lines = 0u64;
        for msg in std::iter::once(first).chain(rx.try_iter()).take(BATCH) {
            match msg {
                Msg::Line(line) => {
                    out.extend_from_slice(&line);
                    lines += 1;
                }
                Msg::Error(slot) => {
                    // Taken back by its thread already: it counts it.
                    let line = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                    if let Some(line) = line {
                        out.extend_from_slice(&line);
                        lines += 1;
                    }
                }
            }
        }
        let lost = dropped.swap(0, Ordering::Relaxed);
        if lost != 0 {
            out.extend_from_slice(format!("log: {lost} lines dropped while the log's output was stalled\n").as_bytes());
        }
        if !out.is_empty() {
            sink(&out);
        }
        done.fetch_add(lines, Ordering::AcqRel);
        if out.capacity() > 1 << 20 {
            out = Vec::with_capacity(64 << 10);
        }
    }
}

#[cfg(windows)]
fn this_thread() -> u32 {
    // SAFETY: a plain query of the calling thread.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

#[cfg(not(windows))]
fn this_thread() -> u32 {
    0
}

/// The formatter's writer: a line built in memory, given to the queue when
/// the formatter is done with it.
pub(super) struct Lines(pub(super) Arc<Queue>);

pub(super) struct Line<'a> {
    queue: &'a Queue,
    buf: Vec<u8>,
    error: bool,
}

impl<'a> MakeWriter<'a> for Lines {
    type Writer = Line<'a>;

    fn make_writer(&'a self) -> Line<'a> {
        Line {
            queue: &self.0,
            buf: Vec::with_capacity(256),
            error: false,
        }
    }

    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Line<'a> {
        let mut line = self.make_writer();
        line.error = *meta.level() == tracing::Level::ERROR;
        line
    }
}

impl std::io::Write for Line<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Line<'_> {
    fn drop(&mut self) {
        self.queue.submit(std::mem::take(&mut self.buf), self.error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    fn buffer() -> (Sink, Arc<Mutex<Vec<u8>>>) {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let b = buf.clone();
        (Arc::new(move |bytes: &[u8]| b.lock().unwrap().extend_from_slice(bytes)), buf)
    }

    fn text(buf: &Mutex<Vec<u8>>) -> String {
        String::from_utf8(buf.lock().unwrap().clone()).unwrap()
    }

    #[test]
    fn lines_are_written_in_order_and_flush_waits_for_them() {
        let (sink, buf) = buffer();
        let q = Queue::start(sink).unwrap();
        for n in 0..1000 {
            q.submit(format!("line {n}\n").into_bytes(), false);
        }
        assert!(q.flush(Duration::from_secs(5)));
        let want: String = (0..1000).map(|n| format!("line {n}\n")).collect();
        assert_eq!(text(&buf), want);
    }

    #[test]
    fn an_error_is_written_before_its_call_returns() {
        let (sink, buf) = buffer();
        let q = Queue::start(sink).unwrap();
        q.submit(b"before\n".to_vec(), false);
        q.submit(b"failed\n".to_vec(), true);
        // No flush: the error and the line before it are out already.
        assert_eq!(text(&buf), "before\nfailed\n");
    }

    /// A sink that blocks on its first write until the test lets it go.
    fn stalled() -> (Sink, Arc<Mutex<Vec<u8>>>, Arc<Barrier>) {
        let (inner, buf) = buffer();
        let gate = Arc::new(Barrier::new(2));
        let first = Arc::new(AtomicBool::new(true));
        let g = gate.clone();
        let sink: Sink = Arc::new(move |bytes: &[u8]| {
            if first.swap(false, Ordering::SeqCst) {
                g.wait();
                g.wait();
            }
            inner(bytes);
        });
        (sink, buf, gate)
    }

    #[test]
    fn a_stalled_output_drops_and_counts_lines_but_never_an_error() {
        let (sink, buf, gate) = stalled();
        let q = Arc::new(Queue::start(sink).unwrap());
        q.submit(b"stall\n".to_vec(), false);
        // The writer is in its first write now, and stays there.
        gate.wait();
        let extra = 10;
        for _ in 0..CAPACITY + extra {
            q.submit(b"info\n".to_vec(), false);
        }
        let started = Instant::now();
        q.submit(b"urgent\n".to_vec(), true);
        // Not taken in time: written by its own thread.
        assert!(started.elapsed() >= ERROR_WAIT);
        assert!(text(&buf).contains("urgent\n"));
        gate.wait();
        assert!(q.flush(Duration::from_secs(5)));
        let out = text(&buf);
        assert_eq!(out.matches("info\n").count(), CAPACITY);
        assert!(out.contains(&format!("log: {extra} lines dropped while the log's output was stalled\n")), "{out}");
        assert_eq!(out.matches("urgent\n").count(), 1);
    }

    #[test]
    fn flush_gives_up_on_a_stalled_output() {
        let (sink, _buf, gate) = stalled();
        let q = Queue::start(sink).unwrap();
        q.submit(b"stall\n".to_vec(), false);
        gate.wait();
        q.submit(b"waiting\n".to_vec(), false);
        assert!(!q.flush(Duration::from_millis(30)));
        gate.wait();
        assert!(q.flush(Duration::from_secs(5)));
    }

    #[test]
    fn after_close_each_line_is_written_by_its_thread() {
        let (sink, buf) = buffer();
        let q = Queue::start(sink).unwrap();
        q.submit(b"queued\n".to_vec(), false);
        assert!(q.close(Duration::from_secs(5)));
        q.submit(b"direct\n".to_vec(), false);
        assert_eq!(text(&buf), "queued\ndirect\n");
    }

    #[test]
    fn many_threads_lose_no_line() {
        let (sink, buf) = buffer();
        let q = Arc::new(Queue::start(sink).unwrap());
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let q = q.clone();
                std::thread::spawn(move || {
                    for n in 0..500 {
                        q.submit(format!("{t}:{n}\n").into_bytes(), n % 100 == 0);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert!(q.flush(Duration::from_secs(5)));
        let out = text(&buf);
        assert_eq!(out.lines().count(), 8 * 500);
        // Each thread's lines stay in its order.
        for t in 0..8 {
            let mine: Vec<u32> = out
                .lines()
                .filter_map(|l| l.strip_prefix(&format!("{t}:")))
                .map(|n| n.parse().unwrap())
                .collect();
            assert_eq!(mine, (0..500).collect::<Vec<_>>());
        }
    }

    #[test]
    fn the_formatter_writes_one_line_a_record() {
        let (sink, buf) = buffer();
        let q = Arc::new(Queue::start(sink).unwrap());
        let sub = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(Lines(q.clone()))
            .finish();
        tracing::subscriber::with_default(sub, || {
            tracing::info!(n = 1, "first");
            tracing::error!("second");
        });
        assert!(q.flush(Duration::from_secs(5)));
        let out = text(&buf);
        let lines: Vec<_> = out.lines().collect();
        assert_eq!(lines.len(), 2, "{out}");
        assert!(lines[0].contains("first") && lines[0].contains("n=1"), "{out}");
        assert!(lines[1].contains("ERROR") && lines[1].contains("second"), "{out}");
    }
}
