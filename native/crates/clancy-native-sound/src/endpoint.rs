//! The output the engine plays through, when the one Windows names will not do.
//!
//! The engine plays through Windows' spatial sound and asks the default output for it, no other. Some outputs have none (those that programs of
//! headsets put in the place of the real ones, for example), and the game would stay silent. The engine's own function goes first here, as always;
//! only when it fails are other ways tried, each through that same function: the same output with the engine's switch for plain stereo, then every
//! other output there is, the likeliest first.
//!
//! When it begins the engine asks once. When it has lost an output later (one was unplugged, or Windows names another), a thread of its own asks
//! ten times a second until something works. An output that was just plugged in may need a moment, and must not lose the game's sound to another
//! one for that: so then it is tried alone for a second, and what is wrong is said once and not each time.
//!
//! Its thread begins to ask when Windows reports a change of outputs or when a stream breaks off, and there is neither if none was ever begun, or if
//! another program had the right output for itself and gives it back. So somebody here tells the engine then ([`watch`]).
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, DEVICE_STATE_ACTIVE, IAudioClient, IMMDevice, IMMDeviceEnumerator, ISpatialAudioClient, MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ};
use windows::Win32::System::Variant::{VT_LPWSTR, VT_UI4};
use windows::core::{GUID, HSTRING, Interface, PCWSTR};

use crate::{guard, lock, program};

/// The engine's function: its object, the output, whether that is worn on the head, whether it is another than before, its settings; whether it
/// worked ([`yes`]).
type Begin = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, *const c_void) -> u32;

/// Where it can be called once ours stands in its place.
pub static ENGINES: AtomicUsize = AtomicUsize::new(0);

/// The engine's yes or no is the lowest byte; the others are whatever was in the register.
fn yes(word: u32) -> bool {
    word & 0xFF != 0
}

/// Failures in a row. It begins as if there had been [`PATIENCE`] of them already, for at the start the engine asks only once.
static FAILED: AtomicU32 = AtomicU32::new(PATIENCE);
/// So many failures are the engine's own matter; after them others are tried, at the next one and then at every so many.
const PATIENCE: u32 = 10;
const EVERY: u32 = 20;

/// At a failure with so many `before` it: whether to try other outputs, and whether to say why.
fn others_too(before: u32) -> (bool, bool) {
    let more = before.checked_sub(PATIENCE);
    (more.is_some_and(|more| more.is_multiple_of(EVERY)), more == Some(0))
}

/// # Safety
/// The engine's arguments.
pub unsafe extern "system" fn begin(this: *mut c_void, output: *mut c_void, worn: u32, changed: u32, settings: *const c_void) -> u32 {
    match ENGINES.load(Acquire) {
        0 => 0,
        // SAFETY: the engine's function, whose place this one took, and its own arguments.
        engines => unsafe { begin_with(std::mem::transmute::<usize, Begin>(engines), this, output, worn, changed, settings) },
    }
}

/// # Safety
/// The engine's function and arguments.
unsafe fn begin_with(engines: Begin, this: *mut c_void, output: *mut c_void, worn: u32, changed: u32, settings: *const c_void) -> u32 {
    // SAFETY: by contract; only the output and how it is worn may be others.
    let begin = move |output, worn| unsafe { engines(this, output, worn, changed, settings) };
    // SAFETY: the output is the engine's as long as it is in here.
    let named = unsafe { IMMDevice::from_raw_borrowed(&output) };
    guard((), || rich_again(named));
    let there = guard(None, || named.and_then(speakers));
    let worn = heard(worn, there);
    let named_id = guard(None, || named.and_then(id_of));
    let unsteady = lock(&BREAKS).again(Instant::now(), named_id.as_deref());
    if unsteady && let Some(named) = named {
        // SAFETY: the engine's switch.
        let answer = unsafe { in_stereo(program::stereo_switch(), || begin(output, worn)) };
        if yes(answer) {
            guard((), || {
                let (output, _) = look_at(named);
                set_active_output(output.id.clone());
                tracing::warn!("sound: {} broke off {OFTEN} times in a row, each time after moments: it plays in plain stereo from now on", output.name());
                stereo_for(&output);
            });
            became(this, Now::Plays);
            FAILED.store(0, Relaxed);
            lock(&BREAKS).began(Instant::now(), named_id);
            return answer;
        }
    }
    let mut answer = begin(output, worn);
    let mut started_id = None;
    if yes(answer) {
        tracing::info!("sound: plays on the output Windows names (worn on the head: {}, another than before: {})", yes(worn), yes(changed));
        if let Some(named) = named {
            guard((), || {
                let (output, _) = look_at(named);
                set_active_output(output.id.clone());
                tracing::info!("sound: {} (form {:?}, {} spatial formats): {}", output.name(), output.form, output.formats, layout(there, program::layout()));
            });
        }
        started_id = named_id;
        became(this, Now::Plays);
    } else if let (true, say) = others_too(FAILED.fetch_add(1, Relaxed)) {
        let (fallback_answer, fallback_id) = guard((0, None), || {
            let (answer, now, id) = elsewhere(named, worn, program::stereo_switch(), &begin, say);
            became(this, now);
            (answer, id)
        });
        answer = fallback_answer;
        started_id = fallback_id;
    }
    if yes(answer) {
        FAILED.store(0, Relaxed);
        lock(&BREAKS).began(Instant::now(), started_id);
    }
    answer
}

/// The Windows endpoint ID currently carrying active playback, if known.
static ACTIVE_OUTPUT: Mutex<Option<String>> = Mutex::new(None);

fn set_active_output(id: Option<String>) {
    *lock(&ACTIVE_OUTPUT) = id;
}

fn active_output() -> Option<String> {
    lock(&ACTIVE_OUTPUT).clone()
}

/// Optional escape hatch to restore legacy behavior that restarts playback on any endpoint notification.
fn restart_any() -> bool {
    static ANY: OnceLock<bool> = OnceLock::new();
    *ANY.get_or_init(|| std::env::var("CLANCY_AUDIO_RESTART_ANY").ok().is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES")))
}

fn should_restart_on_state(active: Option<&str>, changed_id: Option<&str>, new_state: u32, restart_any: bool) -> bool {
    if new_state > 8 {
        return false;
    }
    if restart_any {
        return true;
    }
    match active {
        None => new_state == DEVICE_STATE_ACTIVE.0,
        Some(active_id) => {
            new_state != DEVICE_STATE_ACTIVE.0 && changed_id.is_none_or(|id| id.eq_ignore_ascii_case(active_id))
        }
    }
}

fn should_restart_on_default(active: Option<&str>, flow: u32, role: u32, default_id: Option<&str>, restart_any: bool) -> bool {
    if restart_any {
        return true;
    }
    if flow != eRender.0 as u32 || role != eConsole.0 as u32 {
        return false;
    }
    match active {
        None => true,
        Some(active_id) => default_id.is_none_or(|id| !id.eq_ignore_ascii_case(active_id)),
    }
}

/// Replacement for `IMMNotificationClient::OnDeviceStateChanged`: ignores unrelated device changes.
///
/// # Safety
/// Called by Windows MMDevice notification thread with a valid listener pointer and optional UTF-16 device ID.
pub unsafe extern "system" fn on_device_state(this: *mut c_void, device_id: PCWSTR, new_state: u32) -> i32 {
    guard((), || {
        // SAFETY: Windows passes either null or a NUL-terminated UTF-16 string for the duration of the callback.
        let changed_id = unsafe { (!device_id.is_null()).then(|| device_id.to_string().ok()).flatten() };
        let active = active_output();
        if should_restart_on_state(active.as_deref(), changed_id.as_deref(), new_state, restart_any()) {
            program::notify_output_changed(this as usize);
        } else {
            tracing::debug!("sound: ignoring unrelated device state change (state={new_state}, id={changed_id:?})");
        }
    });
    0
}

/// Replacement for `IMMNotificationClient::OnDefaultDeviceChanged`: ignores non-render, non-console, or redundant updates.
///
/// # Safety
/// Called by Windows MMDevice notification thread with a valid listener pointer and optional UTF-16 device ID.
pub unsafe extern "system" fn on_default_device(this: *mut c_void, flow: u32, role: u32, default_id: PCWSTR) -> i32 {
    guard((), || {
        // SAFETY: Windows passes either null or a NUL-terminated UTF-16 string for the duration of the callback.
        let new_default = unsafe { (!default_id.is_null()).then(|| default_id.to_string().ok()).flatten() };
        let active = active_output();
        if should_restart_on_default(active.as_deref(), flow, role, new_default.as_deref(), restart_any()) {
            program::notify_output_changed(this as usize);
        } else {
            tracing::debug!("sound: ignoring unrelated default device change (flow={flow}, role={role}, id={new_default:?})");
        }
    });
    0
}

/// Tracks repeated short-lived playback sessions per output endpoint so switching devices
/// does not falsely trigger the plain-stereo fallback.
#[derive(Default)]
struct Breaks {
    output: Option<String>,
    began: Option<Instant>,
    in_a_row: u32,
}

static BREAKS: Mutex<Breaks> = Mutex::new(Breaks { output: None, began: None, in_a_row: 0 });
/// So many times in a row, none of which held for so long, are no accident.
const OFTEN: u32 = 4;
const HELD: Duration = Duration::from_secs(6);

impl Breaks {
    /// The engine begins again on `id`; returns whether that output has broken off repeatedly.
    fn again(&mut self, now: Instant, id: Option<&str>) -> bool {
        let same_output = match (self.output.as_deref(), id) {
            (Some(prev), Some(curr)) => prev.eq_ignore_ascii_case(curr),
            (None, None) => true,
            _ => false,
        };
        if !same_output {
            return false;
        }
        match self.began.take() {
            Some(began) if now.duration_since(began) < HELD => self.in_a_row += 1,
            Some(_) => self.in_a_row = 0,
            // (It could not begin meanwhile: that is another matter, [`FAILED`].)
            None => {}
        }
        self.in_a_row >= OFTEN
    }

    fn began(&mut self, now: Instant, id: Option<String>) {
        let same_output = match (self.output.as_deref(), id.as_deref()) {
            (Some(prev), Some(curr)) => prev.eq_ignore_ascii_case(curr),
            (None, None) => true,
            _ => false,
        };
        if !same_output {
            self.output = id;
            self.in_a_row = 0;
        } else if let Some(prev) = self.began.take() {
            if now.duration_since(prev) < HELD {
                self.in_a_row += 1;
            } else {
                self.in_a_row = 0;
            }
        }
        self.began = Some(now);
    }
}
// ---- Who tells the engine that it could begin again --------------------------------------------------------------------------------------

/// What came of the last try.
#[derive(Clone, Debug, PartialEq)]
enum Now {
    Plays,
    /// No output would.
    Silent,
    /// It plays on another one, for somebody has the one Windows names for himself: this one.
    Elsewhere(String),
}

struct Watch {
    /// The engine's object of the last try.
    object: usize,
    now: Now,
    /// There is somebody who watches.
    watched: bool,
}

static WATCH: Mutex<Watch> = Mutex::new(Watch { object: 0, now: Now::Plays, watched: false });
static BECAME: Condvar = Condvar::new();
/// The outputs are looked at so often while something is not as it should be.
const LOOKS: Duration = Duration::from_secs(2);

/// How often the engine was told to go back to the right output although it could not begin there: once too often, and it stays where it is. There is a
/// gap in the sound each time.
#[derive(Default)]
struct Back {
    last: Option<Instant>,
    in_vain: u32,
}

impl Back {
    fn may(&mut self, now: Instant) -> bool {
        const TRIES: u32 = 3;
        // (Somebody took the output again much later: that is another matter.)
        if self.last.take().is_some_and(|last| now.duration_since(last) < Duration::from_secs(60)) {
            self.in_vain += 1;
        } else if self.in_vain < TRIES {
            self.in_vain = 0;
        }
        self.in_vain < TRIES
    }
}

fn became(this: *mut c_void, now: Now) {
    let mut watch = lock(&WATCH);
    (watch.object, watch.now) = (this as usize, now);
    if watch.now != Now::Plays && !watch.watched {
        watch.watched = std::thread::Builder::new().name("sound: outputs".into()).spawn(|| guard((), self::watch)).is_ok();
    }
    drop(watch);
    BECAME.notify_one();
}

/// Tells the engine to begin anew: every so often while it is silent, and as soon as it can have the output Windows names when it plays on another.
fn watch() {
    // SAFETY: this thread has not used COM yet.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut back = Back::default();
    loop {
        let (object, now) = {
            let mut watch = lock(&WATCH);
            while watch.now == Now::Plays {
                watch = BECAME.wait(watch).unwrap_or_else(|e| e.into_inner());
            }
            (watch.object, watch.now.clone())
        };
        std::thread::sleep(LOOKS);
        let tells = match &now {
            Now::Plays => false,
            Now::Silent => true,
            Now::Elsewhere(id) => by_id(id).is_some_and(|output| lets_others(&output)) && back.may(Instant::now()),
        };
        let mut watch = lock(&WATCH);
        if !tells || watch.now != now {
            continue;
        }
        if matches!(now, Now::Elsewhere(_)) {
            back.last = Some(Instant::now());
            // (What the engine begins next says how it is then.)
            watch.now = Now::Plays;
            tracing::info!("sound: the output Windows names is free again");
        }
        drop(watch);
        program::outputs_changed(object);
    }
}

/// How many loudspeakers Windows mixes for on an output.
fn speakers(output: &IMMDevice) -> Option<u16> {
    // SAFETY: Windows' interfaces; the format is Windows' own and is freed.
    unsafe {
        let format = output.Activate::<IAudioClient>(CLSCTX_ALL, None).ok()?.GetMixFormat().ok()?;
        let channels = format.read_unaligned().nChannels;
        CoTaskMemFree(Some(format.cast()));
        Some(channels)
    }
}

/// Whether the engine is to take an output as worn on the head. Some sound cards say they are headphones and have six loudspeakers; the engine would
/// give those two channels. Nobody wears six: what Windows mixes 5.1 for gets 5.1.
fn heard(worn: u32, speakers: Option<u16>) -> u32 {
    if speakers == Some(6) { 0 } else { worn }
}

/// What Windows mixes for and what the engine made of it: a player with more than two loudspeakers sees here which of the two left some out. (The
/// engine asks the same question, and has a layout for two, for six, and for eight and more; on the head it takes two or eight.)
fn layout(speakers: Option<u16>, engines: u32) -> String {
    let speakers = speakers.map_or("an unknown number of".to_owned(), |n| n.to_string());
    let engines = match engines {
        0 => "stereo".to_owned(),
        3 => "5.1".to_owned(),
        10 => "7.1 or more".to_owned(),
        other => format!("number {other}"),
    };
    format!("Windows mixes for {speakers} channels on it, the engine's layout is {engines}")
}

fn by_id(id: &str) -> Option<IMMDevice> {
    // SAFETY: Windows' interface for it, on a thread that has begun COM.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        all.GetDevice(&HSTRING::from(id)).ok()
    }
}

/// Whether an output plays what several programs give it. It does not while one of them has it for itself, nor while it is not quite there yet.
fn lets_others(output: &IMMDevice) -> bool {
    // SAFETY: Windows' interfaces; the format is Windows' own and is freed. Nothing is played: the stream goes before it began.
    unsafe {
        let Ok(client) = output.Activate::<IAudioClient>(CLSCTX_ALL, None) else { return false };
        let Ok(format) = client.GetMixFormat() else { return false };
        let begun = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 0, 0, format, None);
        CoTaskMemFree(Some(format.cast()));
        begun.is_ok()
    }
}

/// The output for which the switch for plain stereo is on, if that was done here: another one may have the rich formats.
static STEREO: Mutex<Option<Option<String>>> = Mutex::new(None);

fn rich_again(named: Option<&IMMDevice>) {
    let mut stereo = lock(&STEREO);
    if stereo.as_ref().is_some_and(|only| named.is_none_or(|named| id_of(named) != *only)) {
        *stereo = None;
        // SAFETY: the engine's switch, which was off before it was set here.
        unsafe { program::stereo_switch().write_volatile(0) };
    }
}

fn stereo_for(output: &Output) {
    *lock(&STEREO) = Some(output.id.clone());
}

/// What an output says of itself.
#[derive(Clone, Debug, Default, PartialEq)]
struct Output {
    id: Option<String>,
    name: Option<String>,
    /// Windows' `EndpointFormFactor`.
    form: Option<u32>,
    /// How many formats of spatial sound it has.
    formats: u32,
}

impl Output {
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or("an output without a name")
    }

    /// Which are tried first: headphones and headsets, then loudspeakers, then the other real ones, then all of which one cannot tell.
    fn rank(&self) -> u8 {
        match self.form {
            Some(3 | 5) => 0,
            Some(1) => 1,
            Some(2 | 6..=9) => 2,
            _ => 3,
        }
    }

    /// Whether it is worn on the head; `otherwise` where one cannot tell.
    fn worn(&self, otherwise: u32) -> u32 {
        match self.form {
            Some(3 | 5) => 1,
            Some(1 | 2 | 7..=9) => 0,
            _ => otherwise,
        }
    }
}

/// The outputs that may do instead of `failed`, the likeliest first.
fn in_order(outputs: &[Output], failed: Option<&str>) -> Vec<usize> {
    let same = |id: &Option<String>| id.as_deref().zip(failed).is_some_and(|(id, failed)| id.eq_ignore_ascii_case(failed));
    let mut order: Vec<usize> = (0..outputs.len()).filter(|&at| outputs[at].formats > 0 && !same(&outputs[at].id)).collect();
    order.sort_by_key(|&at| (outputs[at].rank(), std::cmp::Reverse(outputs[at].formats)));
    order
}

/// Tries `begin` with the engine's switch for plain stereo on. It stays on if that worked; if it was on already there is nothing new to try.
///
/// # Safety
/// `switch` is null or the engine's.
unsafe fn in_stereo(switch: *mut u8, begin: impl FnOnce() -> u32) -> u32 {
    // SAFETY: by contract.
    unsafe {
        if switch.is_null() || switch.read_volatile() != 0 {
            return 0;
        }
        switch.write_volatile(1);
        let answer = begin();
        if !yes(answer) {
            switch.write_volatile(0);
        }
        answer
    }
}

fn elsewhere(named: Option<&IMMDevice>, worn: u32, switch: *mut u8, begin: &dyn Fn(*mut c_void, u32) -> u32, say: bool) -> (u32, Now, Option<String>) {
    let mut failed = None;
    if let Some(named) = named {
        let (output, why) = look_at(named);
        if say {
            let why = why.map_or("although it has formats for it".into(), |e| format!("({e})"));
            tracing::warn!("sound: no spatial sound on the output Windows names, {} (form {:?}) {why}", output.name(), output.form);
        }
        if output.formats > 0 {
            // SAFETY: the engine's switch.
            let answer = unsafe { in_stereo(switch, || begin(named.as_raw(), worn)) };
            if yes(answer) {
                tracing::info!("sound: plays on {} in stereo", output.name());
                stereo_for(&output);
                set_active_output(output.id.clone());
                return (answer, Now::Plays, output.id);
            }
        }
        failed = output.id;
    }
    let devices = match outputs() {
        Ok(devices) => devices,
        Err(e) => {
            if say {
                tracing::warn!("sound: Windows does not tell which other outputs there are: {e}");
            }
            set_active_output(None);
            return (0, Now::Silent, None);
        }
    };
    let outputs: Vec<Output> = devices.iter().map(|device| look_at(device).0).collect();
    for at in in_order(&outputs, failed.as_deref()) {
        let (output, raw) = (&outputs[at], devices[at].as_raw());
        let worn = output.worn(worn);
        let mut answer = begin(raw, worn);
        if !yes(answer) {
            // SAFETY: the engine's switch.
            answer = unsafe { in_stereo(switch, || begin(raw, worn)) };
            if yes(answer) {
                stereo_for(output);
            }
        }
        if yes(answer) {
            tracing::info!("sound: plays on {} instead (form {:?}, worn on the head: {})", output.name(), output.form, yes(worn));
            set_active_output(output.id.clone());
            // (Only what is in the way of the right one can go.)
            let right = failed.filter(|_| named.is_some_and(|named| !lets_others(named)));
            return (answer, right.map_or(Now::Plays, Now::Elsewhere), output.id.clone());
        }
    }
    if say {
        tracing::error!("sound: none of {} outputs has spatial sound: the game is silent until one has", outputs.len());
    }
    set_active_output(None);
    (0, Now::Silent, None)
}

/// The outputs that are there.
fn outputs() -> windows::core::Result<Vec<IMMDevice>> {
    // SAFETY: Windows' interface for it; the engine has begun COM on this thread, since it came with an output.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let there = all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        Ok((0..there.GetCount()?).filter_map(|at| there.Item(at).ok()).collect())
    }
}

pub(crate) fn id_of(output: &IMMDevice) -> Option<String> {
    // SAFETY: Windows' interface; what it allocated is freed.
    unsafe {
        let id = output.GetId().ok()?;
        let text = id.to_string().ok();
        CoTaskMemFree(Some(id.0.cast()));
        text
    }
}

const NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
const FORM: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e), pid: 0 };

/// What the output says, and why it has no format of spatial sound if it has none.
fn look_at(device: &IMMDevice) -> (Output, Option<windows::core::Error>) {
    let mut output = Output { id: id_of(device), ..Output::default() };
    // SAFETY: Windows' interfaces; what it allocated is freed, and a value is read as what it says it is.
    unsafe {
        if let Ok(store) = device.OpenPropertyStore(STGM_READ) {
            let read = |key: &PROPERTYKEY, take: &mut dyn FnMut(&PROPVARIANT)| {
                if let Ok(mut value) = store.GetValue(key) {
                    take(&value);
                    let _ = PropVariantClear(&mut value);
                }
            };
            read(&NAME, &mut |value| {
                let value = &value.Anonymous.Anonymous;
                if value.vt == VT_LPWSTR && !value.Anonymous.pwszVal.is_null() {
                    output.name = value.Anonymous.pwszVal.to_string().ok();
                }
            });
            read(&FORM, &mut |value| {
                let value = &value.Anonymous.Anonymous;
                if value.vt == VT_UI4 {
                    output.form = Some(value.Anonymous.ulVal);
                }
            });
        }
        let formats = device
            .Activate::<ISpatialAudioClient>(CLSCTX_ALL, None)
            .and_then(|client| client.GetSupportedAudioObjectFormatEnumerator())
            .and_then(|formats| formats.GetCount());
        match formats {
            Ok(formats) => output.formats = formats,
            Err(e) => return (output, Some(e)),
        }
    }
    (output, None)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn output(id: &str, form: Option<u32>, formats: u32) -> Output {
        Output { id: Some(id.into()), name: None, form, formats }
    }

    #[test]
    fn unrelated_device_events_do_not_restart_active_output() {
        let active = Some("{OUTPUT-MAIN}");
        assert!(!should_restart_on_state(active, Some("{OTHER-PAD}"), 8, false));
        assert!(!should_restart_on_state(active, Some("{OTHER-PAD}"), 1, false));
        assert!(!should_restart_on_state(active, Some("{output-main}"), 1, false));
        assert!(should_restart_on_state(active, Some("{output-main}"), 8, false));
        assert!(should_restart_on_state(active, None, 4, false));
        assert!(should_restart_on_state(None, Some("{NEW-SPK}"), 1, false));
        assert!(!should_restart_on_state(None, Some("{NEW-SPK}"), 8, false));
        assert!(!should_restart_on_state(active, Some("{OUTPUT-MAIN}"), 9, false));
        assert!(should_restart_on_state(active, Some("{OTHER-PAD}"), 8, true));

        let render = eRender.0 as u32;
        let capture = 1u32;
        let console = eConsole.0 as u32;
        let comms = 2u32;
        assert!(!should_restart_on_default(active, capture, console, Some("{MIC}"), false));
        assert!(!should_restart_on_default(active, render, comms, Some("{HEADSET}"), false));
        assert!(!should_restart_on_default(active, render, console, Some("{output-main}"), false));
        assert!(should_restart_on_default(active, render, console, Some("{HDMI}"), false));
        assert!(should_restart_on_default(None, render, console, Some("{HDMI}"), false));
        assert!(should_restart_on_default(active, capture, comms, Some("{MIC}"), true));
    }

    #[test]
    fn the_likeliest_output_comes_first_and_the_failed_one_not_again() {
        let outputs = [
            output("virtual", None, 9),
            output("screen", Some(9), 4),
            output("{FAILED}", Some(3), 9),
            output("loud", Some(1), 1),
            output("mute", Some(3), 0),
            output("loud too", Some(1), 5),
            output("ears", Some(5), 1),
            output("ears too", Some(3), 1),
        ];
        assert_eq!(in_order(&outputs, Some("{failed}")), [6, 7, 5, 3, 1, 0]);
        // Without a name to go by, none can be left out.
        assert_eq!(in_order(&outputs, None)[0], 2);
        assert!(in_order(&[], None).is_empty());
    }

    #[test]
    fn an_output_that_only_seems_to_be_free_is_not_gone_back_to_for_ever() {
        let (mut back, began) = (Back::default(), Instant::now());
        let mut may = |after: u64| {
            let may = back.may(began + Duration::from_secs(after));
            if may {
                back.last = Some(began + Duration::from_secs(after));
            }
            may
        };
        // Somebody has it now and then: each time it is given back, the sound goes back too.
        assert!((0..20).all(|n| may(n * 600)));
        // It is free, and yet the engine cannot begin there.
        assert_eq!([20_000, 20_005, 20_010, 20_015, 20_020, 30_000].map(may), [true, true, true, false, false, false]);
    }

    /// (Nothing is heard of it.)
    #[test]
    #[ignore = "asks this PC's outputs"]
    fn an_output_nobody_has_for_himself_lets_others() {
        // SAFETY: this thread has not used COM yet.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.unwrap();
        for device in outputs().unwrap() {
            let (output, why) = look_at(&device);
            println!("{}: form {:?}, {} formats {why:?}; lets others: {}", output.name(), output.form, output.formats, lets_others(&device));
            assert_eq!(by_id(output.id.as_deref().unwrap()).and_then(|same| id_of(&same)), output.id);
        }
        assert!(by_id("{no such output}").is_none());
    }

    #[test]
    fn what_is_worn_on_the_head_is_told_from_what_is_not() {
        let worn = |form, otherwise| output("", form, 1).worn(otherwise);
        assert_eq!([worn(Some(3), 0), worn(Some(5), 0), worn(Some(1), 1), worn(Some(9), 1)], [1, 1, 0, 0]);
        assert_eq!([worn(None, 1), worn(None, 0), worn(Some(10), 1), worn(Some(6), 1)], [1, 0, 1, 1]);
    }

    #[test]
    fn the_stereo_switch_stays_on_only_where_it_helped() {
        let mut switch = 0;
        let place = &raw mut switch;
        // SAFETY: the test's own switch, or none.
        unsafe {
            assert_eq!(in_stereo(place, || u32::from(place.read()) * 0x100), 0x100);
            assert_eq!(place.read(), 0, "an answer whose lowest byte is 0 is a failure");
            assert_eq!(in_stereo(place, || 0x101), 0x101);
            assert_eq!(place.read(), 1);
            assert_eq!(in_stereo(place, || panic!("it was on already")), 0);
            assert_eq!(in_stereo(std::ptr::null_mut(), || panic!("there is none")), 0);
        }
    }

    #[test]
    fn others_are_tried_at_the_start_or_when_the_right_one_had_its_time_and_why_is_said_once() {
        let of = |from: u32, what: fn((bool, bool)) -> bool| (from..60).filter(|&before| what(others_too(before))).collect::<Vec<_>>();
        assert_eq!((of(PATIENCE, |it| it.0), of(PATIENCE, |it| it.1)), (vec![10, 30, 50], vec![10]));
        assert_eq!((of(0, |it| it.0), of(0, |it| it.1)), (vec![10, 30, 50], vec![10]));
    }

    #[test]
    fn an_output_that_breaks_off_after_moments_again_and_again_is_unsteady() {
        let start = Instant::now();
        let play = |lasts: &[u64]| {
            let (mut breaks, mut at) = (Breaks::default(), start);
            assert!(!breaks.again(at, None), "the first time");
            breaks.began(at, None);
            lasts.iter().map(|&s| (at += Duration::from_secs(s), breaks.again(at, None), breaks.began(at, None)).1).collect::<Vec<_>>()
        };
        assert_eq!(play(&[2, 2, 2, 2, 2]), [false, false, false, true, true]);
        assert_eq!(play(&[2, 2, 2, 60, 2, 2, 2]), [false; 7], "it held once");
        assert_eq!(play(&[600, 3, 1800, 1]), [false; 4], "headphones that come and go");
    }

    #[test]
    fn breaks_are_isolated_per_output_and_case_insensitive() {
        let (mut breaks, mut at) = (Breaks::default(), Instant::now());
        breaks.began(at, Some("OUT-A".into()));
        for _ in 0..3 {
            at += Duration::from_secs(2);
            assert!(!breaks.again(at, Some("out-a")));
            breaks.began(at, Some("OUT-A".into()));
        }
        // Switching to OUT-B resets the counter instead of tripping stereo fallback on B.
        at += Duration::from_secs(2);
        assert!(!breaks.again(at, Some("OUT-B")));
        breaks.began(at, Some("OUT-B".into()));
        for _ in 0..3 {
            at += Duration::from_secs(2);
            assert!(!breaks.again(at, Some("out-b")));
            breaks.began(at, Some("OUT-B".into()));
        }
        at += Duration::from_secs(2);
        assert!(breaks.again(at, Some("out-b")));

        // Fallback output attribution: B is requested, C actually starts and breaks.
        let (mut breaks, mut at) = (Breaks::default(), Instant::now());
        breaks.began(at, Some("OUT-C".into()));
        for _ in 0..4 {
            at += Duration::from_secs(2);
            assert!(!breaks.again(at, Some("OUT-B")));
            breaks.began(at, Some("OUT-C".into()));
        }
        at += Duration::from_secs(2);
        assert!(breaks.again(at, Some("OUT-C")));
    }

    #[test]
    fn six_loudspeakers_are_no_headphones() {
        assert_eq!([heard(1, Some(6)), heard(0, Some(6)), heard(1, Some(2)), heard(1, Some(8)), heard(1, None), heard(0, Some(2))], [0, 0, 1, 1, 1, 0]);
    }

    #[test]
    fn the_log_says_how_many_loudspeakers_there_are_and_what_the_engine_made_of_it() {
        assert_eq!(layout(Some(6), 0), "Windows mixes for 6 channels on it, the engine's layout is stereo");
        assert_eq!(layout(Some(6), 3), "Windows mixes for 6 channels on it, the engine's layout is 5.1");
        assert_eq!(layout(None, 12), "Windows mixes for an unknown number of channels on it, the engine's layout is number 12");
    }

    /// The usual output of this PC, if there is one: only asked.
    #[test]
    fn an_output_says_how_many_loudspeakers_it_has() {
        // SAFETY: Windows' interfaces, on this test's own thread.
        let named = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let Ok(all) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return };
            let Ok(named) = all.GetDefaultAudioEndpoint(eRender, windows::Win32::Media::Audio::eConsole) else { return };
            named
        };
        let there = speakers(&named);
        println!("speakers: {there:?}");
        assert!(there.is_none_or(|n| (1..=32).contains(&n)));
    }

    #[test]
    fn an_output_that_works_is_begun_once_and_left_alone_and_one_that_was_lost_is_given_time() {
        thread_local!(static CALLS: Cell<usize> = const { Cell::new(0) });
        unsafe extern "system" fn engines(this: *mut c_void, output: *mut c_void, worn: u32, changed: u32, settings: *const c_void) -> u32 {
            CALLS.set(CALLS.get() + 1);
            if (this as usize, output as usize, worn, changed, settings as usize) == (1, 0, 1, 2, 3) { 0x101 } else { 0 }
        }
        // SAFETY: the test's function looks at nothing.
        let begin = |worn| unsafe { begin_with(engines, std::ptr::dangling_mut(), std::ptr::null_mut(), worn, 2, 3 as *const c_void) };
        assert_eq!(FAILED.load(Relaxed), PATIENCE);
        assert_eq!((begin(1), CALLS.get()), (0x101, 1));
        for _ in 0..PATIENCE {
            assert_eq!(begin(0), 0);
        }
        assert_eq!((CALLS.get(), FAILED.load(Relaxed)), (1 + PATIENCE as usize, PATIENCE));
        assert_eq!((begin(1), FAILED.load(Relaxed)), (0x101, 0));
    }
}
