//! The window with generated pictures between the engine's ([`generate`]). A part of [`super`]: it shares the window's lock.
//!
//! The pictures are made of the engine's without the interface, which is copied beside it (the engine draws into its own again before the last of
//! a frame's pictures is shown) and laid over each. A thread of ours shows them, the engine's own last, at even steps from when the card has made them.
//! Each is drawn into the window's buffer as soon as the one before is shown, and only handed over when its time comes: the card does not leave a long
//! piece of work for a picture, and one that is drawn when it is to be seen comes late by what is left of that.
//! A frame that has nothing to be made of (a menu, a film, a load), or nothing before it, is shown as if there were none of this.
use std::sync::{Condvar, Weak};
use std::time::Duration;

use super::super::dlssg::{self, For};
use super::super::even::Even;
use super::super::fsr::generated as fsrg;
use super::super::generate::{self, Generator, Lie, Next, One, View};
use super::super::warp;
use super::*;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};

/// Failures one after the other until it is left alone.
const ENOUGH: u32 = 8;
/// Windows wakes a thread somewhat late: the end of a wait is not slept.
const AWAKE: Duration = Duration::from_micros(1200);

/// Ours for a frame, at home between lists.
struct Pictures {
    real: ID3D12Resource,
    generated: Vec<ID3D12Resource>,
    over: Option<ID3D12Resource>,
    of: ([u32; 2], DXGI_FORMAT, u32, Option<([u32; 2], DXGI_FORMAT)>),
}

/// What a generator is made for: who it is, and marks of FSR's own.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Made {
    by: Generator,
    of: For,
    marks: u32,
}

enum Library {
    Dlss(dlssg::Feature),
    Fsr(fsrg::Generation),
}

/// A generator. It goes when the last list that used it has run: each keeps it until then.
struct Feature {
    library: Library,
    of: Made,
}

impl Feature {
    /// `list` is open.
    fn new(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, of: Made) -> Result<Feature, String> {
        let library = match of.by {
            Generator::Dlss => Library::Dlss(dlssg::Feature::new(list, of.of)?),
            Generator::Fsr => Library::Fsr(fsrg::Generation::new(device, of.of, of.marks)?),
            Generator::Xess => return Err("XeSS makes them at the present".into()),
        };
        Ok(Feature { library, of })
    }
}

/// What it takes to show a frame's pictures.
struct Frame {
    pictures: Arc<Pictures>,
    /// The signal behind the list that makes them ([`State::air`]).
    made: u64,
    canvas: Canvas,
    bright: bool,
    over_bright: bool,
    panes: Vec<Arc<Pane>>,
}

#[derive(Default)]
pub(super) struct Generated {
    each: u32,
    by: Option<Generator>,
    told: Option<(u32, Generator, Result<u32, String>)>,
    /// Those of the frames that wait, and those free for the next.
    pictures: Vec<Arc<Pictures>>,
    feature: Option<Arc<Feature>>,
    refused: Option<Made>,
    failures: u32,
    /// When the engine showed the frame before.
    shown: Option<Instant>,
    /// The camera of the frame before, if pictures can be made between it and the next.
    earlier: Option<View>,
    pace: generate::Pace<Arc<Frame>>,
    /// What the window's next buffer has already, and the signal behind the list that draws it.
    drawn: Option<(Arc<Frame>, One, u64)>,
    wake: Arc<Condvar>,
    paced: bool,
    made: u64,
    /// The times of what is shown; none inside: they are not to be had.
    even: Option<Option<Even>>,
    /// The picture as neural rendering made it, of a frame that came to nothing here afterwards: it is shown as it is, and that works on it once.
    pub(super) worked: Option<(ID3D12Resource, DXGI_FORMAT)>,
}

impl Generated {
    pub(super) fn on(&self) -> bool {
        self.each > 0
    }

    /// The window's buffers and their queue are other ones from here on.
    pub(super) fn anew(&mut self) {
        (self.even, self.drawn) = (None, None);
    }

    #[cfg(test)]
    pub(super) fn gaps(&self) -> Vec<f64> {
        self.even.iter().flatten().flat_map(|even| even.gaps().to_vec()).collect()
    }

    #[cfg(test)]
    pub(super) fn late(&self) -> usize {
        self.even.iter().flatten().map(Even::late).sum()
    }

    #[cfg(test)]
    pub(super) fn made(&self) -> u64 {
        self.made
    }
}

/// What the engine shows, for [`State::generates`].
pub(super) struct Engines<'a> {
    pub(super) picture: &'a Arc<Tex>,
    pub(super) bright: bool,
    pub(super) over: Option<&'a (Arc<Tex>, DXGI_FORMAT, bool)>,
    pub(super) size: [u32; 2],
    /// Where it lies in the window.
    pub(super) canvas: Canvas,
    pub(super) format: DXGI_FORMAT,
    pub(super) panes: &'a [Arc<Pane>],
}

/// Shows what waits, each at its time, for as long as there is a screen.
fn paces(screen: Weak<Mutex<State>>, wake: Arc<Condvar>) {
    /// How often the card is asked how far it is.
    const ASKS: Duration = Duration::from_micros(500);
    while let Some(screen) = screen.upgrade() {
        let mut s = lock(&screen);
        // SAFETY: a plain query.
        let done = unsafe { s.air.fence.GetCompletedValue() };
        let now = Instant::now();
        let next = s.generated.pace.next(done, now);
        if !matches!(next, Next::Show(..)) && s.draws_ahead() {
            continue;
        }
        let sleeps = match next {
            Next::Nothing => Duration::from_millis(500),
            Next::Card => ASKS,
            Next::At(at) => {
                let left = at.saturating_duration_since(now);
                if left <= AWAKE {
                    drop(s);
                    while now.elapsed() < left {
                        std::thread::yield_now();
                    }
                    continue;
                }
                if s.generated.pace.makes() { ASKS.min(left - AWAKE) } else { left - AWAKE }
            }
            Next::Show(frame, one) => {
                if let Err(why) = s.put(&frame, one) {
                    // (The engine's own thread hands its frames over to this one, and hears of no failure here.)
                    ends_if_gone(&s.device, &format!("a generated frame: {why}"));
                    note(&mut s.whys, format!("a generated frame: {why}"));
                }
                continue;
            }
        };
        drop(wake.wait_timeout(s, sleeps));
    }
}

/// Records a copy of the first picture of `from`, which is at home, into `to`.
///
/// # Safety
/// An open list; both live until it has run, and `to` is to be copied into.
unsafe fn copy(list: &ID3D12GraphicsCommandList7, from: &ID3D12Resource, to: &ID3D12Resource) {
    let whole = |r: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer nobody releases.
        pResource: unsafe { std::mem::transmute_copy(r) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    };
    // SAFETY: the caller's.
    unsafe { list.CopyTextureRegion(&whole(to), 0, 0, 0, &whole(from), None) };
}

impl State {
    /// How many are made to each frame from here on; what changes is said, and what is not needed any more goes.
    pub(super) fn each(&mut self) -> u32 {
        generate::sweep();
        let now = generate::stands();
        let (count, who) = (now.0, now.1);
        let each = now.2.clone().unwrap_or(0);
        let g = &mut self.generated;
        if g.told.as_ref() != Some(&now) {
            match &now.2 {
                Ok(0) if g.told.is_some() => tracing::info!("frame generation: off"),
                Ok(0) => {}
                Ok(n) => tracing::info!("frame generation: on, {}x by {who} ({}x was asked for)", n + 1, count + 1),
                Err(why) => tracing::warn!("frame generation: off, {}x was asked for: {why}", count + 1),
            }
            g.told = Some(now);
        }
        if g.by.replace(who) != Some(who) {
            // (Lists that still use the other's have it.)
            (g.feature, g.refused, g.earlier, g.failures) = (None, None, None, 0);
            generate::refused(false);
        }
        if each != g.each {
            g.each = each;
            g.earlier = None;
            if each == 0 {
                // (Lists that still use them have them.)
                (g.pictures, g.feature, g.refused) = (Vec::new(), None, None);
                generate::refused(false);
                generate::let_go();
            }
        }
        each
    }

    /// The thread that shows them, once there are any.
    pub(super) fn has_pacer(&mut self, of: &Arc<Mutex<State>>) {
        // (Intel's shows its own.)
        if self.generated.each == 0 || self.generated.paced || self.front.is_none() {
            return;
        }
        self.generated.paced = true;
        let (screen, wake) = (Arc::downgrade(of), self.generated.wake.clone());
        if let Err(e) = std::thread::Builder::new().name("pc-generated".into()).spawn(move || {
            // SAFETY: this thread's own priority.
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
            paces(screen, wake);
        }) {
            generate::give_up(generate::stands().1, format!("no thread shows them: {e}"));
        }
    }

    /// Something is shown that is no turn's: the last frame that waits is shown now, and what was generated is left out.
    pub(super) fn catch_up(&mut self) -> Result<(), String> {
        let done = self.generated.pace.over().map_or(Ok(()), |frame| self.put(&frame, One::Real));
        // (What comes next goes into that buffer.)
        self.generated.drawn = None;
        done
    }

    /// Makes the pictures between the last frame and this one, and begins to show them. `false`: the frame is shown as it is. `plain`: it has to be.
    pub(super) fn generates(&mut self, of: &Engines, plain: bool) -> Result<bool, String> {
        let each = self.each();
        if each == 0 || self.front.is_none() {
            return Ok(false);
        }
        // (Whatever ends this early leaves the next frame without one before it.)
        let earlier = self.generated.earlier.take();
        let now = Instant::now();
        // (How long the frame took, for AMD's.)
        let milliseconds = self.generated.shown.replace(now).map_or(0.0, |last| now.saturating_duration_since(last).as_secs_f32() * 1000.0);
        if earlier.is_none() && let Some(Some(even)) = &mut self.generated.even {
            even.anew();
        }
        let by = self.generated.by.unwrap_or(Generator::Dlss);
        let taken = generate::take();
        let back = generate::held_back(by, taken.is_some());
        let Some((inputs, view)) = taken.filter(|_| !plain && !back).and_then(|i| i.view.map(|view| (i, view))) else { return Ok(false) };
        let bright = of.format == DXGI_FORMAT_R16G16B16A16_FLOAT || of.bright && self.chain.as_ref().is_some_and(|c| c.white > 0.0);
        let made_for = Made {
            by,
            of: For { size: of.size, format: of.format, render: inputs.said.render },
            marks: if by == Generator::Fsr { fsrg::marks(&inputs.said, of.format, bright) } else { 0 },
        };
        if self.generated.refused == Some(made_for) {
            generate::refused(true);
            return Ok(false);
        }
        let pictures = match self.pictures(of, each) {
            Ok(pictures) => pictures,
            Err(why) => {
                generate::give_up(by, why);
                return Ok(false);
            }
        };
        let reset = inputs.said.reset || earlier.is_none() || milliseconds >= generate::HITCH_RESET_MS;
        let bright_white = self.chain.as_ref().filter(|_| of.bright).map(|c| c.white);
        let n = self.air.open(&self.device)?;
        let list = self.air.all[n].list.clone();
        let opened = super::super::neural::asked();
        if opened {
            super::super::layouts::lay_open(&list, of.picture, true);
        }
        // SAFETY: an open list of ours; the engine's picture is in `COMMON` and kept with the list.
        let worked = unsafe { super::super::neural::over(&self.device, &list, &of.picture.resource, bright_white, &mut self.air.all[n].keeps) };
        if opened {
            super::super::layouts::lay_open(&list, of.picture, false);
        }
        // (Neural rendering's has the format of the engine's, or a kin the card copies.)
        let copies: Vec<_> = std::iter::once((worked.as_ref().map_or(&of.picture.resource, |w| &w.0), &pictures.real)).chain(of.over.map(|o| &o.0.resource).zip(pictures.over.as_ref())).collect();
        let into: Vec<_> = copies.iter().map(|&(_, to)| to).collect();
        // SAFETY: an open list of ours; the engine's pictures are at home, as are ours, and all are kept with the list.
        unsafe {
            generate::turn(&list, &into, Lie::Home, Lie::CopiedInto);
            copies.iter().for_each(|(from, to)| copy(&list, from, to));
            generate::turn(&list, &into, Lie::CopiedInto, Lie::Home);
        }
        let mut keeps = warp::Keeps::new();
        let turned = warp::Picture { texture: &pictures.real, size: of.size, format: of.format };
        let field = if by == Generator::Dlss {
            self.warp.before_generated(&self.device, &list, turned, &inputs, &view, reset, &mut keeps)
        } else {
            self.warp.stands_aside();
            None
        };
        let feature = match self.generated.feature.clone().filter(|f| f.of == made_for) {
            Some(feature) => Ok(feature),
            None => Feature::new(&self.device, &list, made_for).map(Arc::new),
        };
        let done = feature.as_ref().map_err(String::clone).and_then(|feature| {
            let field = field.as_ref().map(|f| &f.texture);
            let reads: Vec<_> = [&pictures.real, &inputs.copies.depth, &inputs.copies.vectors].into_iter().chain(field).collect();
            let writes: Vec<_> = pictures.generated.iter().collect();
            let before = earlier.as_ref();
            let earlier = before.unwrap_or(&view);
            let (picture, into, inputs, view) = (&pictures.real, &pictures.generated[..], &inputs, &view);
            // SAFETY: as above; the feature is kept with the list too.
            unsafe {
                match &feature.library {
                    Library::Dlss(feature) => {
                        generate::turn(&list, &reads, Lie::Home, Lie::Read);
                        generate::turn(&list, &writes, Lie::Home, Lie::Written);
                        let done = dlssg::Work { feature, picture, into, inputs, view, earlier, reset, bright, field }.record(&list);
                        generate::turn(&list, &writes, Lie::Written, Lie::Home);
                        generate::turn(&list, &reads, Lie::Read, Lie::Home);
                        done
                    }
                    Library::Fsr(feature) => {
                        let swap_chain = self.chain.as_ref().map_or(std::ptr::null_mut(), |c| c.swap.as_raw());
                        feature.record(&list, &fsrg::Work { swap_chain, picture, into, inputs, view, earlier: before, milliseconds, reset, bright })
                    }
                }
            }
        });
        let flight = &mut self.air.all[n];
        flight.pictures.extend(std::iter::once(of.picture).chain(of.over.map(|o| &o.0)).cloned());
        flight.keeps.push(Box::new((pictures.clone(), inputs.copies.clone(), feature.clone().ok())));
        flight.keeps.append(&mut keeps);
        if let Some(front) = &self.front {
            // (The pictures it writes may be those of a frame that is on its way to the window.)
            front.air.before(&self.queue, front.air.n)?;
        }
        self.air.fly(n, &self.queue)?;
        let g = &mut self.generated;
        g.worked = worked;
        match feature {
            Ok(feature) => g.feature = Some(feature),
            Err(_) => g.refused = Some(made_for),
        }
        generate::refused(g.refused == Some(made_for));
        let frame = Arc::new(Frame { pictures, made: self.air.n, canvas: of.canvas, bright: of.bright, over_bright: of.over.is_some_and(|o| o.2), panes: of.panes.to_vec() });
        if let Err(why) = done {
            ends_if_gone(&self.device, &format!("a generated frame: {why}"));
            if field.is_some() {
                // (It may be what DLSS does not take: the next goes without.)
                self.warp.refuses(of.size);
            }
            g.failures += 1;
            if by == Generator::Dlss && dlssg::never(&why) {
                // (Where the player left it open who does it, AMD's goes on from the next frame.)
                generate::give_up(by, why.clone());
            } else if g.failures == ENOUGH {
                let help = if by == Generator::Dlss { " (a newer nvngx_dlssg.dll in the folder dlss beside the program may help)" } else { "" };
                generate::give_up(by, format!("{ENOUGH} failures one after the other, the last: {why}{help}"));
            }
            note(&mut self.whys, format!("a generated frame: {why}"));
            self.turn(frame, 0);
            return Ok(true);
        }
        g.failures = 0;
        g.earlier = Some(view);
        if reset {
            // (Between this and what was before there is nothing to be made: the engine's own is shown.)
            self.turn(frame, 0);
            return Ok(true);
        }
        if g.made == 0 {
            tracing::info!("frame generation: the first pictures are made: {}x by {by}, {:?}, interface {}", each + 1, made_for.of, if of.over.is_some() { "beside it" } else { "none or in the picture" });
        }
        g.made += u64::from(each);
        self.turn(frame, each);
        Ok(true)
    }

    /// The frame waits for its time with so many generated pictures.
    fn turn(&mut self, frame: Arc<Frame>, each: u32) {
        // (Reflex counts the engine's frames: this is where one is handed over.)
        let marked = reflex::present_begin();
        super::super::lead::whole(marked);
        super::super::antilag::frame_ends();
        let made = frame.made;
        self.generated.pace.plan(frame, each, made);
        reflex::present_end(marked);
        self.generated.wake.notify_one();
    }

    fn pictures(&mut self, of: &Engines, each: u32) -> Result<Arc<Pictures>, String> {
        let over = of.over.map(|(t, format, _)| ([t.title.width as u32, t.title.height], *format));
        let key = (of.size, of.format, each, over);
        let g = &mut self.generated;
        g.pictures.retain(|p| p.of == key);
        // (Of the frames that wait each has its own. What the card still has of one that waits no more is over before it writes there: [`Self::generates`].)
        let waits = |p: &Arc<Pictures>| g.pace.waiting().any(|frame| Arc::ptr_eq(&frame.pictures, p));
        if let Some(pictures) = g.pictures.iter().find(|p| !waits(p)) {
            return Ok(pictures.clone());
        }
        let texture = |size, format, flags| generate::texture(&self.device, &generate::plain(size, format, flags));
        let made = Arc::new(Pictures {
            real: texture(of.size, of.format, D3D12_RESOURCE_FLAG_NONE)?,
            generated: (0..each).map(|_| texture(of.size, of.format, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)).collect::<Result<_, _>>()?,
            over: over.map(|(size, format)| texture(size, format, D3D12_RESOURCE_FLAG_NONE)).transpose()?,
            of: key,
        });
        self.generated.pictures.push(made.clone());
        Ok(made)
    }

    /// Draws what is shown next, if that is known and not done.
    fn draws_ahead(&mut self) -> bool {
        let Some((frame, one)) = self.generated.pace.ahead() else { return false };
        // (What was drawn may be of a frame that was left out since.)
        if self.generated.drawn.as_ref().is_some_and(|(of, which, _)| Arc::ptr_eq(of, &frame) && *which == one) {
            return false;
        }
        // (It is tried again when its time comes, and whoever does that says why it fails.)
        let Ok(until) = self.draw(&frame, one) else { return false };
        self.generated.drawn = Some((frame, one, until));
        true
    }

    /// One of a frame's pictures goes to the window.
    fn put(&mut self, frame: &Arc<Frame>, one: One) -> Result<(), String> {
        let until = match self.generated.drawn.take() {
            Some((of, which, until)) if Arc::ptr_eq(&of, frame) && which == one => until,
            _ => self.draw(frame, one)?,
        };
        let chain = self.chain.as_ref().ok_or("there is no window")?;
        super::super::antilag::shows(one != One::Real);
        chain.present(true)?;
        if let Some(Some(even)) = &mut self.generated.even {
            even.given(until);
        }
        frames::given(one != One::Real);
        Ok(())
    }

    /// One of a frame's pictures goes into the window's next buffer, with what lies over it. The signal behind the list that does it.
    fn draw(&mut self, frame: &Frame, one: One) -> Result<u64, String> {
        let chain = self.chain.as_ref().ok_or("there is no window")?;
        let front = self.front.as_mut().ok_or("the window has no queue of its own")?;
        let pictures = &frame.pictures;
        let texture = match one {
            One::Generated(i) => &pictures.generated[i],
            One::Real => &pictures.real,
        };
        let n = front.air.open(&self.device)?;
        let list = front.air.all[n].list.clone();
        // SAFETY: a plain query.
        let (buffer, view) = &chain.targets[unsafe { chain.swap.GetCurrentBackBufferIndex() } as usize];
        let over = pictures.over.as_ref().zip(pictures.of.3).map(|(t, (_, format))| Part { texture: t, format, bright: frame.over_bright });
        let laid = Laid { under: Part { texture, format: pictures.of.1, bright: frame.bright }, over, white: chain.white };
        // SAFETY: an open list of ours; the buffer, our pictures (kept with the list) and the panels' sheets live until it has run.
        unsafe {
            barrier(&list, buffer, Use::Shown, Use::Target);
            self.pass.draw(&self.device, &list, n as u32, *view, frame.canvas, pictures.of.0, chain.format, &laid, true)?;
            for pane in &frame.panes {
                let sheet = Sheet::of(&mut self.sheets, &self.device, pane, front.air.fence.GetCompletedValue());
                if let Err(why) = sheet.and_then(|at| self.pass.lay(&self.device, &list, chain.format, pane, at, chain.white)) {
                    note(&mut self.whys, format!("a panel: {why}"));
                }
            }
            barrier(&list, buffer, Use::Target, Use::Shown);
        }
        // SAFETY: a plain query.
        let (until, done) = (front.air.n + 1, unsafe { front.air.fence.GetCompletedValue() });
        let even = self.generated.even.get_or_insert_with(|| Even::new(&self.device, &front.queue).inspect_err(|e| tracing::warn!("frame generation: no times of its pictures: {e}")).ok());
        if let Some(even) = even {
            even.mark(&list, until, done);
        }
        front.air.all[n].keeps.push(Box::new(pictures.clone()));
        // (What makes them may not have run yet.)
        self.air.before(&front.queue, frame.made)?;
        front.air.fly(n, &front.queue)?;
        self.sheets.iter_mut().filter(|s| s.until == u64::MAX).for_each(|s| s.until = front.air.n);
        Ok(front.air.n)
    }
}
