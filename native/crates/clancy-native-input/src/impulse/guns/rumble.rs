//! The grip rumble at its source, finer than the 30 a second the pad gets (build b99f876b).
use super::gunfire::Fresh;
use super::weapon::{read, u64_at};

const SOUND: usize = 0x0a92_4088;
const RUMBLE: u64 = 0x1578;
const RINGS: [u64; 2] = [0x28, 0x88];
const CAPACITY: usize = 0x0c;
const CHANNELS: usize = 0x34;
const CHANNEL: usize = 0x38;
const LENGTH: usize = 8;

#[derive(Debug, PartialEq)]
struct Ring {
    next: usize,
    filled: usize,
    bytes: [u8; LENGTH],
}

fn ring(at: u64) -> Result<Ring, &'static str> {
    let head = read::<0x40>(at).ok_or("ring not readable")?;
    let word = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap()) as usize;
    let long = |i: usize| u64::from_le_bytes(head[i..i + 8].try_into().unwrap());
    if word(CAPACITY) != LENGTH {
        return Err("ring of an unexpected size");
    }
    if word(CHANNELS) == 0 {
        return Err("ring without a channel");
    }
    let channel = read::<16>(long(CHANNEL)).ok_or("channel not readable")?;
    let part = |i: usize| u32::from_le_bytes(channel[i..i + 4].try_into().unwrap()) as usize;
    let (next, filled, start) = (part(4), part(8), part(12));
    if next >= LENGTH || filled > LENGTH || start != 0 {
        return Err("channel with unexpected places");
    }
    let bytes = read::<LENGTH>(long(0)).ok_or("bytes not readable")?;
    Ok(Ring {
        next,
        filled,
        bytes,
    })
}

fn look(title: usize) -> Result<[Ring; 2], &'static str> {
    if title == 0 {
        return Err("game not found");
    }
    let sound = u64_at((title + SOUND) as u64).ok_or("mixer not readable")?;
    if sound == 0 {
        return Err("no mixer yet");
    }
    let at = |i: usize| sound.wrapping_add(RUMBLE + RINGS[i]);
    Ok([ring(at(0))?, ring(at(1))?])
}

fn grip(sum: u32) -> f64 {
    match sum {
        0 => 0.0,
        n => (f64::from(n.min(255)) / 255.0 * 249.0 + 1.0) / 256.0,
    }
}

#[derive(Debug, Default)]
pub struct Source {
    next: Option<usize>,
}

impl Source {
    pub fn update(&mut self, title: usize) -> Fresh {
        let mut fresh = Fresh::default();
        let [a, b] = match look(title) {
            Ok(rings) => rings,
            Err(_) => {
                self.next = None;
                return fresh;
            }
        };
        if a.next != b.next {
            return fresh;
        }
        let Some(before) = self.next.replace(a.next) else {
            return fresh;
        };
        let new = ((a.next + LENGTH - before) % LENGTH)
            .min(a.filled)
            .min(b.filled);
        for i in (1..=new).rev() {
            let place = (a.next + LENGTH - i) % LENGTH;
            fresh.add(grip(u32::from(a.bytes[place]) + u32::from(b.bytes[place])));
        }
        fresh
    }
}
