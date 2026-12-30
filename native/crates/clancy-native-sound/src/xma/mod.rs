//! The engine's wave decoder: the object it has for a sound made of XMA2 waves, and what it asks of it.
//!
//! The engine's part of the object stays as it is: a ring of samples its mixer takes from, records of the two waves it can hold, a state. What it
//! did with the console's hardware is ours: queue a wave ([`queue`]), bring over the samples that were decoded ([`update`], every step of the
//! mixer), give a wave back ([`give_back`], when the engine stops the sound or takes the object down). The samples come from a voice of ours
//! ([`voice`]); positions in a wave are the matter of [`wave`].
#[cfg(test)]
pub mod testing;
mod voice;
pub mod wave;

use std::mem::offset_of;

pub use voice::{VOICES, Voices};
use wave::Wave;

use crate::{Sound, guard, sound};

/// The object, as much of it as is touched here.
#[repr(C)]
pub struct Decoder {
    _0: [u32; 3],
    /// One of the four rates that the decoder knows, the one for the sound's own, `played`.
    rate: u32,
    ring: Ring,
    _samples: [u8; 0x1F00],
    waves: [Record; 2],
    /// The wave being played and the place for the next one.
    read: u32,
    write: u32,
    state: u32,
    channels: u32,
    played: u32,
    _200c: u32,
    bytes: u32,
    queued: i32,
    /// Another wave may be queued.
    ready: u8,
    _2019: [u8; 15],
}

/// The engine's ring of 16-bit samples, which it writes with a function of its own.
#[repr(C)]
pub struct Ring {
    _0: [u32; 3],
    /// Bytes for each reader (these rings have one).
    room: u32,
    _10: [u32; 9],
    readers: u32,
    reader: *mut Reader,
    _40: [u32; 6],
}

#[repr(C)]
struct Reader {
    _0: [u32; 2],
    held: u32,
    _c: u32,
}

/// What the engine reads of a wave: its number (to give it back), and how many samples it has left (`end` less `heard`, also in a loop, whose end is
/// not in here).
#[repr(C)]
struct Record {
    number: i32,
    _4: [u32; 5],
    end: u32,
    heard: u32,
    _20: [u32; 2],
    /// Not 0 for a loop, which has no end.
    again: u32,
    _2c: [u32; 7],
}

const _: () = {
    assert!(offset_of!(Decoder, ring) == 0x10 && offset_of!(Decoder, waves) == 0x1F68 && offset_of!(Decoder, read) == 0x1FF8);
    assert!(offset_of!(Decoder, state) == 0x2000 && offset_of!(Decoder, played) == 0x2008 && offset_of!(Decoder, bytes) == 0x2010);
    assert!(offset_of!(Decoder, ready) == 0x2018 && size_of::<Decoder>() == 0x2028);
    assert!(offset_of!(Ring, readers) == 0x34 && offset_of!(Ring, reader) == 0x38 && size_of::<Ring>() == 0x58);
    assert!(offset_of!(Record, end) == 0x18 && offset_of!(Record, again) == 0x28 && size_of::<Record>() == 0x48);
};

/// The states the engine asks for: samples are coming, the last wave is over, a wave was refused. (0: nothing was ever queued.)
const DECODING: u32 = 1;
const OVER: u32 = 2;
const REFUSED: u32 = 3;
const NO_WAVE: i32 = -1;

/// A wave as the engine queues it. Samples are counted from the beginning of the data.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Request {
    data: *const u8,
    _seek: usize,
    bytes: u32,
    begin: u32,
    /// One past the last sample; 0 for all there are.
    end: u32,
    /// The first and the last sample of a loop; the last is 0 for none.
    loop_first: i32,
    loop_last: u32,
}

/// The engine's function that writes into a ring: ring, samples, bytes, which reader's part, whether they count at once. The bytes it wrote.
pub type WriteRing = unsafe extern "system" fn(*mut Ring, *const i16, u32, u32, u8) -> u32;

/// With fewer samples than this in the engine's ring, and none of ours, a frame is decoded on the engine's own thread: four steps of its mixer.
const LOW: usize = 1024;

/// Low-water sample threshold for synchronous decode fallback on the mixer thread.
/// Clamped to half the ring's usable sample capacity so low-latency rings do not force in-place decodes every tick.
fn low_water_samples(ring_bytes: u32) -> usize {
    let usable = (ring_bytes as usize / 2).saturating_sub(1);
    LOW.min(usable / 2).max(usize::from(usable > 0))
}

impl Decoder {
    fn held(&self) -> usize {
        // SAFETY: the engine made the ring with its readers.
        let held = unsafe { self.ring.reader.as_ref() }.map_or(self.ring.room, |reader| reader.held);
        held as usize / 2
    }

    fn ready(&self) -> u8 {
        (self.state != DECODING || self.read != self.write) as u8
    }

    /// Queues a wave behind the one there may be.
    ///
    /// # Safety
    /// The request's data may be read until the wave is over or given back.
    unsafe fn queue(&mut self, sound: &Sound, request: &Request) {
        let Request { data, bytes, begin, end, loop_first, loop_last, .. } = *request;
        if data.is_null() || !(data as usize).is_multiple_of(0x800) || self.channels != 1 {
            once!(warn, "sound: a wave at {data:?} for {} channels was refused", self.channels);
            self.state = REFUSED;
            return;
        }
        let place = self.write as usize & 1;
        if self.waves[place].number >= 0 {
            // It asks first whether there is room.
            once!(error, "sound: a third wave for one voice");
            return;
        }
        // SAFETY: by contract.
        let samples = wave::samples(unsafe { std::slice::from_raw_parts(data, bytes as usize) });
        if samples.is_none() {
            once!(warn, "sound: a wave of {bytes} bytes is not XMA2: silence for its length");
        }
        let end = match (end, samples) {
            (0, samples) => samples.unwrap_or(0),
            (end, samples) => end.min(samples.unwrap_or(end)),
        };
        // The console's decoder played a loop from the first of the 128 samples that its first is one of to the last of those with its last.
        let (first, last) = (loop_first.max(0) as u32 & !127, (loop_last | 127).saturating_add(1).min(samples.unwrap_or(u32::MAX)));
        let again = loop_last != 0 && first < last;
        let wave = if again { Wave::new(begin, last, Some(first)) } else { Wave::new(begin, end, None) };
        let beside = Some(self.waves[place ^ 1].number).filter(|&number| number >= 0);
        let data = std::ptr::slice_from_raw_parts(data, bytes as usize);
        // SAFETY: by contract.
        let Some(number) = (unsafe { sound.queue_in_voice(beside, place, wave, data, self.rate, self.played) }) else {
            once!(error, "sound: no voice is free for a wave");
            self.state = REFUSED;
            return;
        };
        let record = &mut self.waves[place];
        (record.number, record.end, record.heard, record.again) = (number, end, begin, again as u32);
        self.write = place as u32 ^ 1;
        self.bytes = self.bytes.wrapping_add(bytes);
        self.queued += 1;
        self.state = DECODING;
        if self.write == self.read {
            self.ready = 0;
        }
    }

    /// Brings the samples that were decoded over into the engine's ring, and from one wave to the next.
    ///
    /// # Safety
    /// `write` is the engine's, or behaves like it.
    unsafe fn update(&mut self, sound: &Sound, write: WriteRing) {
        while self.state != OVER {
            let place = self.read as usize & 1;
            let wave = &mut self.waves[place];
            if wave.again == 0 && wave.end <= wave.heard {
                let number = std::mem::replace(&mut wave.number, NO_WAVE);
                if number >= 0 {
                    sound.wave_over(number);
                }
                self.queued -= 1;
                if self.queued > 0 {
                    self.read = place as u32 ^ 1;
                    continue;
                }
                // The engine learns of the end one step after it got the last samples, as it always did.
                (self.queued, self.read, self.write, self.state, self.ready) = (0, 0, 0, OVER, 1);
                return;
            }
            let number = wave.number;
            self.ready = self.ready();
            if number < 0 {
                return;
            }
            // SAFETY: by contract.
            unsafe {
                self.bring(sound, write, place);
                if self.held() < low_water_samples(self.ring.room) {
                    sound.decode_in_place(number);
                    self.bring(sound, write, place);
                }
            }
            sound.seen_voice(number, self.held() == 0);
            let wave = &self.waves[place];
            // On with the next wave at once: there is no gap between the two.
            if wave.again != 0 || wave.heard < wave.end || self.queued <= 1 {
                return;
            }
        }
    }

    /// As many of the wave's samples as there are and the ring has room for.
    ///
    /// # Safety
    /// As for [`Decoder::update`].
    unsafe fn bring(&mut self, sound: &Sound, write: WriteRing, place: usize) {
        // The engine never fills a ring to its last sample; neither do we.
        let room = (self.ring.room as usize / 2).saturating_sub(self.held() + 1);
        let wave = &mut self.waves[place];
        let left = if wave.again != 0 { usize::MAX } else { (wave.end - wave.heard) as usize };
        let ring = &raw mut self.ring;
        let count = sound.take_from_voice(wave.number, room.min(left), |samples| {
            // SAFETY: the engine's ring, which has room for them.
            unsafe { write(ring, samples.as_ptr(), size_of_val(samples) as u32, 0, 1) };
        });
        wave.heard = wave.heard.wrapping_add(count as u32);
    }
}

/// # Safety
/// The engine's object, and the wave it wants queued.
pub unsafe extern "system" fn queue(object: *mut Decoder, request: *const Request) {
    // SAFETY: by contract; the engine has the object to itself.
    guard((), || unsafe { (*object).queue(sound(), &*request) });
}

/// # Safety
/// The engine's object.
pub unsafe extern "system" fn update(object: *mut Decoder) {
    // SAFETY: by contract.
    guard((), || unsafe { (*object).update(sound(), crate::program::write_ring()) });
}

pub extern "system" fn give_back(number: i32) {
    if number >= 0 {
        guard((), || sound().stop_voice(number));
    }
}

/// The hardware is not looked for: our threads begin instead.
pub extern "system" fn begin() -> bool {
    guard((), || sound().begin());
    true
}

pub extern "system" fn end() {
    guard((), || sound().stop_voices());
}

#[cfg(test)]
mod tests {
    use super::testing::{Aligned, Dice, RATE, linear, stream};
    use super::*;

    /// The engine's object with its ring, and a mixer that takes from it.
    struct Engine {
        object: Box<Decoder>,
        _reader: Box<Reader>,
        heard: Vec<i16>,
    }

    /// What the engine's function does: here the samples go straight to the "mixer's" list, and the reader's count grows.
    unsafe extern "system" fn write_ring(ring: *mut Ring, samples: *const i16, bytes: u32, reader: u32, counts: u8) -> u32 {
        // SAFETY: the test's ring; behind its first member is the list the samples go to.
        unsafe {
            assert_eq!((reader, counts, bytes % 2), (0, 1, 0));
            let reader = &mut *(*ring).reader;
            assert!(reader.held + bytes < (*ring).room, "the ring overflows");
            reader.held += bytes;
            let list = ((*ring)._0[0] as u64 | ((*ring)._0[1] as u64) << 32) as *mut Vec<i16>;
            (*list).extend_from_slice(std::slice::from_raw_parts(samples, bytes as usize / 2));
        }
        bytes
    }

    fn request(data: &Aligned) -> Request {
        Request { data: data.as_ptr(), _seek: 0, bytes: data.len() as u32, begin: 0, end: 0, loop_first: -1, loop_last: 0 }
    }

    impl Engine {
        fn new() -> Box<Engine> {
            // SAFETY: numbers and pointers that may be null.
            let (object, reader): (Box<Decoder>, Box<Reader>) = unsafe { (Box::new(std::mem::zeroed()), Box::new(std::mem::zeroed())) };
            let mut engine = Box::new(Engine { object, _reader: reader, heard: Vec::new() });
            let list = &raw mut engine.heard as u64;
            let object = &mut *engine.object;
            object.ring._0[..2].copy_from_slice(&[list as u32, (list >> 32) as u32]);
            (object.ring.room, object.ring.readers, object.ring.reader) = (0x1F00, 1, &raw mut *engine._reader);
            (object.rate, object.played, object.channels, object.ready) = (RATE, RATE, 1, 1);
            object.waves.iter_mut().for_each(|wave| wave.number = NO_WAVE);
            engine
        }
        fn queue(&mut self, sound: &Sound, request: Request) {
            // SAFETY: the tests keep their waves.
            unsafe { self.object.queue(sound, &request) }
        }
        fn update(&mut self, sound: &Sound) {
            // SAFETY: the test's ring and its function.
            unsafe { self.object.update(sound, write_ring) }
        }
        /// The mixer takes `most` samples; how many there were.
        fn mix(&mut self, most: u32) -> u32 {
            // SAFETY: the test's reader.
            let reader = unsafe { &mut *self.object.ring.reader };
            let taken = reader.held.min(most * 2);
            reader.held -= taken;
            taken / 2
        }
        fn left(&self) -> u32 {
            let wave = &self.object.waves[self.object.read as usize];
            wave.end - wave.heard
        }
    }

    fn work(sound: &Sound) {
        while let Some(job) = sound.crew.take() {
            sound.work(job);
        }
    }

    #[test]
    fn a_wave_plays_from_its_first_sample_to_its_last_and_is_over_one_step_later() {
        let sound = Sound::new(None);
        let data = stream(33, 21);
        let whole = linear(&data);
        let mut engine = Engine::new();
        engine.queue(&sound, Request { begin: 0x100, end: 9000, ..request(&data) });
        assert_eq!((engine.object.state, engine.object.ready, engine.object.queued), (DECODING, 1, 1));
        assert_eq!((engine.object.bytes as usize, engine.left()), (data.len(), 9000 - 0x100));
        // The update that comes at once finds nothing and does not decode anything itself.
        engine.update(&sound);
        assert!(engine.heard.is_empty() && sound.counts.in_place.load(std::sync::atomic::Ordering::Relaxed) == 0);
        let mut steps = 0;
        while engine.object.state != OVER {
            work(&sound);
            let all = engine.left() == 0;
            engine.update(&sound);
            assert_eq!(engine.object.state == OVER, all, "over when the last samples had been brought the step before");
            engine.mix(256);
            steps += 1;
        }
        assert!(engine.heard == whole[0x100..9000]);
        assert!(steps > (9000 - 0x1F00 / 2) / 256, "the engine's ring held more than it can");
        assert_eq!((engine.object.ready, engine.object.queued, engine.object.read, engine.object.write), (1, 0, 0, 0));
        assert_eq!(engine.object.waves[0].number, NO_WAVE);
        // Asked again it does nothing.
        engine.update(&sound);
        assert_eq!(engine.object.state, OVER);
    }

    #[test]
    fn pieces_of_a_sound_queued_in_turn_make_the_whole() {
        let sound = Sound::new(None);
        let whole = stream(90, 22);
        let samples = linear(&whole);
        // Pieces that begin with a frame, as long as two or three packets.
        let mut cuts: Vec<usize> = (0..whole.len()).step_by(2048).filter(|&p| whole[p] & 3 == 0 && whole[p + 1] == 0 && whole[p + 2] == 1).collect();
        cuts.push(whole.len());
        assert!(cuts.len() > 3, "{cuts:?}");
        let mut engine = Engine::new();
        let mut next = 0;
        let mut both = 0;
        while engine.object.state != OVER || next + 1 < cuts.len() {
            if engine.object.ready != 0 && next + 1 < cuts.len() {
                let (from, to) = (cuts[next], cuts[next + 1]);
                // SAFETY: inside the wave.
                let data = unsafe { whole.as_ptr().add(from) };
                engine.queue(&sound, Request { data, bytes: (to - from) as u32, ..request(&whole) });
                next += 1;
                both += (engine.object.ready == 0) as usize;
            }
            engine.update(&sound);
            work(&sound);
            engine.mix(256);
        }
        assert!(engine.heard == samples, "{} of {} samples", engine.heard.len(), samples.len());
        assert!(both > 2, "the engine never had two waves queued");
        assert_eq!(sound.counts.running.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn a_recording_is_what_the_voice_gave_at_the_rate_of_the_sound() {
        let folder = std::env::temp_dir().join(format!("clancy-native-sound-voice-{}", std::process::id()));
        let sound = Sound::new(Some(folder.clone()));
        let data = stream(9, 29);
        let mut engine = Engine::new();
        // The nearest rate the decoder knows is not the sound's own.
        engine.object.played = 44_800;
        engine.queue(&sound, Request { begin: 700, ..request(&data) });
        while engine.object.state != OVER {
            engine.update(&sound);
            work(&sound);
            engine.mix(256);
        }
        let file = folder.join("voice 01.wav");
        assert!(crate::crew::soon(|| std::fs::metadata(&file).is_ok_and(|file| file.len() == 44 + 2 * (9 * 512 - 700))));
        let bytes = std::fs::read(&file).unwrap();
        assert_eq!(bytes[24..28], 44_800u32.to_le_bytes());
        assert!(bytes[44..].as_chunks().0.iter().map(|&sample| i16::from_le_bytes(sample)).eq(engine.heard.iter().copied()));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_loop_goes_on_until_it_is_stopped() {
        let sound = Sound::new(None);
        let data = stream(20, 23);
        let whole = linear(&data);
        let mut engine = Engine::new();
        // A loop begins with the first of 128 samples and ends with the last of 128, whichever of them are named.
        engine.queue(&sound, Request { begin: 300, loop_first: 13 * 128 + 9, loop_last: 40 * 128 + 5, ..request(&data) });
        // For the engine it is as long as the whole wave.
        assert_eq!(engine.left(), 20 * 512 - 300);
        for _ in 0..200 {
            engine.update(&sound);
            work(&sound);
            engine.mix(300);
        }
        assert!(engine.heard.len() > 5 * 28 * 128);
        let mut at = 300;
        for (n, &sample) in engine.heard.iter().enumerate() {
            assert_eq!(sample, whole[at], "sample {n}, {at} of the wave");
            at = if at + 1 == 41 * 128 { 13 * 128 } else { at + 1 };
        }
        // The engine's own stop: gives both places back and says that the object is free.
        for place in 0..2 {
            let number = std::mem::replace(&mut engine.object.waves[place].number, NO_WAVE);
            if number >= 0 {
                sound.stop_voice(number);
            }
        }
        (engine.object.queued, engine.object.read, engine.object.write, engine.object.state) = (0, 0, 0, OVER);
        let heard = engine.heard.len();
        engine.update(&sound);
        work(&sound);
        assert_eq!((engine.heard.len(), sound.counts.running.load(std::sync::atomic::Ordering::Relaxed)), (heard, 0));
    }

    #[test]
    fn a_voice_whose_thread_is_late_is_decoded_by_the_mixer_itself() {
        let sound = Sound::new(None);
        let data = stream(20, 24);
        let whole = linear(&data);
        let mut engine = Engine::new();
        engine.queue(&sound, request(&data));
        engine.update(&sound);
        assert!(engine.heard.is_empty());
        // No thread ever comes. From the second update on there is a frame each time until the ring is no longer low.
        let mut silent = 0;
        while engine.object.state != OVER {
            engine.update(&sound);
            silent += (engine.mix(256) == 0 && engine.left() > 0) as usize;
        }
        assert_eq!(silent, 0);
        assert!(engine.heard == whole);
        assert_eq!(sound.counts.in_place.load(std::sync::atomic::Ordering::Relaxed), 20);
    }

    #[test]
    fn low_water_samples_clamps_for_small_rings() {
        assert_eq!(low_water_samples(0x1F00), LOW);
        assert_eq!(low_water_samples(2048), 511);
        assert_eq!(low_water_samples(1024), 255);
        assert_eq!(low_water_samples(0), 0);
    }

    #[test]
    fn what_cannot_be_played_does_not_hold_the_engine_up() {
        let sound = Sound::new(None);
        let data = stream(4, 25);
        let mut engine = Engine::new();
        // Not where a wave may begin: refused, and the next update makes it "over".
        // SAFETY: inside the wave; it is not read.
        engine.queue(&sound, Request { data: unsafe { data.as_ptr().add(4) }, ..request(&data) });
        assert_eq!(engine.object.state, REFUSED);
        engine.update(&sound);
        assert_eq!((engine.object.state, engine.object.ready), (OVER, 1));
        // Not XMA2: silence as long as the engine wanted it, or none if it did not say.
        let nonsense = {
            let mut data = stream(4, 25);
            data.fill(0xFF);
            data
        };
        for (end, samples) in [(3000, 3000), (0, 0)] {
            let mut engine = Engine::new();
            engine.queue(&sound, Request { end, ..request(&nonsense) });
            for _ in 0..40 {
                engine.update(&sound);
                work(&sound);
                engine.mix(256);
            }
            assert_eq!((engine.object.state, engine.heard.len()), (OVER, samples));
            assert!(engine.heard.iter().all(|&sample| sample == 0));
        }
        // More than there is ends where the data do; a beginning past the end is over at once.
        for (begin, end, samples) in [(0, 99_999, 2048), (5000, 0, 0), (2048, 2048, 0)] {
            let mut engine = Engine::new();
            engine.queue(&sound, Request { begin, end, ..request(&data) });
            for _ in 0..20 {
                engine.update(&sound);
                work(&sound);
                engine.mix(256);
            }
            assert_eq!((engine.object.state, engine.heard.len()), (OVER, samples), "{begin}..{end}");
        }
        assert_eq!(sound.counts.running.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn many_sounds_at_once_with_threads_and_uneven_steps() {
        let sound: &'static Sound = Box::leak(Box::new(Sound::new(None)));
        sound.begin();
        let waves: Vec<Aligned> = (0..6).map(|n| stream(30 + n, 40 + n as u64)).collect();
        let whole: Vec<Vec<i16>> = waves.iter().map(|data| linear(data)).collect();
        let mut dice = Dice(5);
        let mut playing: Vec<(Box<Engine>, usize, usize)> = Vec::new();
        let (mut done, mut stopped) = (0, 0);
        while done < 300 {
            while playing.len() < 40 {
                let (which, begin) = (dice.below(waves.len()), dice.below(5000));
                let mut engine = Engine::new();
                engine.queue(sound, Request { begin: begin as u32, ..request(&waves[which]) });
                playing.push((engine, which, begin));
            }
            for (engine, ..) in &mut playing {
                engine.update(sound);
                engine.mix(200 + dice.below(400) as u32);
            }
            std::thread::sleep(std::time::Duration::from_micros(300));
            playing.retain_mut(|(engine, which, begin)| {
                let stop = dice.below(150) == 0;
                if engine.object.state != OVER && !stop {
                    return true;
                }
                let all = &whole[*which][*begin..];
                assert!(engine.heard == all[..engine.heard.len()], "wave {which} from {begin}");
                assert!(stop || engine.heard.len() == all.len());
                let number = engine.object.waves[0].number;
                if number >= 0 {
                    sound.stop_voice(number);
                    stopped += 1;
                }
                done += 1;
                false
            });
        }
        assert!(stopped > 10);
        for (engine, ..) in playing {
            sound.stop_voice(engine.object.waves[0].number);
        }
        assert_eq!(sound.counts.running.load(std::sync::atomic::Ordering::Relaxed), 0);
    }
}
