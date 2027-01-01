//! Words that come over the picture by themselves for a few seconds: an achievement, a picture taken.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::overlay::card::{Dot, Says};
use super::{Event, lock, tell};

/// How long each is seen.
const STAYS: Duration = Duration::from_secs(6);
/// How long one is seen that says why the game may not go on: it can come while somebody waits for the game to begin and looks away.
const LASTS: Duration = Duration::from_secs(40);
/// How long what a key just did is seen.
const BRIEF: Duration = Duration::from_millis(1800);
/// So many may wait; what comes then is only in the log.
const MOST: usize = 16;

/// What one says: a line in small letters, and what it is about.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Notice {
    /// (Nothing: only the text, and for a shorter time.)
    head: String,
    text: String,
    stays: Duration,
    /// It tells of something that is not as it should be.
    warns: bool,
}

static WAITING: Mutex<VecDeque<Notice>> = Mutex::new(VecDeque::new());
static AT_ONCE: Mutex<Option<Notice>> = Mutex::new(None);

/// Shows it as soon as those before it have been seen. From any thread; it does not wait.
pub(crate) fn show(head: impl Into<String>, text: impl Into<String>) {
    put(Notice { head: head.into(), text: text.into(), stays: STAYS, warns: false });
}

/// The same for something that is not as it should be.
pub(crate) fn warn(head: impl Into<String>, text: impl Into<String>) {
    put(Notice { head: head.into(), text: text.into(), stays: STAYS, warns: true });
}

/// The same with a sentence or two to read: for twice as long.
pub(super) fn hint(head: impl Into<String>, text: impl Into<String>) {
    put(Notice { head: head.into(), text: text.into(), stays: 2 * STAYS, warns: true });
}

/// The same for what may keep the game from going on: it is seen for longer.
pub(crate) fn lasting(head: impl Into<String>, text: impl Into<String>) {
    put(Notice { head: head.into(), text: text.into(), stays: LASTS, warns: true });
}

/// Whether one waits to be seen. (One may come before there is anybody to show it.)
pub(super) fn waits() -> bool {
    !lock(&WAITING).is_empty()
}

fn put(notice: Notice) {
    tracing::info!("notice: {}: {}", notice.head, notice.text);
    let mut waiting = lock(&WAITING);
    if waiting.len() < MOST {
        waiting.push_back(notice);
        drop(waiting);
        tell(Event::Changed);
    }
}

/// Shows what a key just did, at once and in the place of what is seen: that comes again afterwards, unless it was one of these.
pub(crate) fn brief(text: &str) {
    tracing::info!("notice: {text}");
    *lock(&AT_ONCE) = Some(Notice { head: String::new(), text: text.into(), stays: BRIEF, warns: false });
    tell(Event::Changed);
}

/// The one that is seen, and until when.
#[derive(Default)]
pub(super) struct Notices {
    now: Option<(Notice, Instant)>,
}

impl Notices {
    pub(super) fn until(&self) -> Option<Instant> {
        self.now.as_ref().map(|&(_, until)| until)
    }

    /// Goes on to the next one when it is time. Whether another is seen now, or none any more.
    pub(super) fn turn(&mut self, now: Instant) -> bool {
        let at_once = lock(&AT_ONCE).take();
        let mut waiting = lock(&WAITING);
        if let Some(brief) = at_once {
            self.interrupt(brief, &mut waiting, now);
            return true;
        }
        self.turn_with(&mut waiting, now)
    }

    fn interrupt(&mut self, brief: Notice, waiting: &mut VecDeque<Notice>, now: Instant) {
        if let Some((seen, until)) = self.now.replace((brief, now + BRIEF))
            && !seen.head.is_empty()
            && now < until
        {
            waiting.push_front(seen);
        }
    }

    fn turn_with(&mut self, waiting: &mut VecDeque<Notice>, now: Instant) -> bool {
        if self.until().is_some_and(|until| now < until) {
            return false;
        }
        let before = self.now.take().is_some();
        self.now = waiting.pop_front().map(|notice| {
            let until = now + notice.stays;
            (notice, until)
        });
        before || self.now.is_some()
    }

    /// The card for it.
    pub(super) fn says(&self) -> Option<Says> {
        let (notice, _) = self.now.as_ref()?;
        let dot = if notice.warns { Dot::Look } else { Dot::None };
        // (What a key did is one line: the title.)
        let (title, body) = if notice.head.is_empty() { (&notice.text, "") } else { (&notice.head, &*notice.text) };
        Some(Says { dot, title: title.clone(), body: body.to_owned(), ..Says::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(of: &Notices) -> Vec<String> {
        let says = of.says().unwrap();
        [says.title, says.body].into_iter().filter(|s| !s.is_empty()).collect()
    }

    #[test]
    fn one_after_the_other_each_for_its_time() {
        let of = |text: &str| Notice { head: "head".into(), text: text.into(), stays: STAYS, warns: false };
        let mut waiting = VecDeque::from([of("first"), of("second")]);
        let (mut notices, t) = (Notices::default(), Instant::now());
        assert!(notices.says().is_none());
        assert!(notices.turn_with(&mut waiting, t));
        assert_eq!(words(&notices), ["head", "first"]);
        assert!(!notices.turn_with(&mut waiting, t + STAYS / 2));
        assert!(notices.turn_with(&mut waiting, t + STAYS));
        assert_eq!(words(&notices), ["head", "second"]);
        assert!(notices.turn_with(&mut waiting, t + 2 * STAYS));
        assert!(notices.says().is_none() && !notices.turn_with(&mut waiting, t + 3 * STAYS));
        // One that matters more is still there when others would be gone.
        waiting.push_back(Notice { stays: LASTS, ..of("third") });
        assert!(notices.turn_with(&mut waiting, t + 4 * STAYS));
        assert!(!notices.turn_with(&mut waiting, t + 6 * STAYS) && words(&notices) == ["head", "third"]);
        assert!(notices.turn_with(&mut waiting, t + 4 * STAYS + LASTS) && notices.says().is_none());
    }

    #[test]
    fn what_a_key_did_is_seen_at_once_and_the_last_of_it_only() {
        let of = |head: &str, text: &str| Notice { head: head.into(), text: text.into(), stays: if head.is_empty() { BRIEF } else { STAYS }, warns: false };
        let mut waiting = VecDeque::from([of("head", "first")]);
        let (mut notices, t) = (Notices::default(), Instant::now());
        notices.turn_with(&mut waiting, t);
        notices.interrupt(of("", "on"), &mut waiting, t + STAYS / 2);
        notices.interrupt(of("", "off"), &mut waiting, t + STAYS / 2);
        assert_eq!(words(&notices), ["off"]);
        assert!(!notices.turn_with(&mut waiting, t + STAYS / 2 + BRIEF / 2));
        assert!(notices.turn_with(&mut waiting, t + STAYS / 2 + BRIEF));
        assert_eq!(words(&notices), ["head", "first"]);
    }
}
