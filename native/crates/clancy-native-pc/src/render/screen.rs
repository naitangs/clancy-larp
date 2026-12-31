//! The screen: what the engine shows goes into the buffer its window shows next (`docs/PC_RENDER.md`, "Present").
//!
//! The engine presents its picture and, in most modes, a second one over it: the interface, in a size of its own, its colours multiplied by how
//! much they cover. The console's display lays one over the other. Here a draw does, straight into the swap chain's buffer, when the engine's
//! thread that feeds the queues comes to the present: what drew the pictures is on its way by then, on the same queue, and it is certain which
//! buffer is next.
//!
//! Over both lie the panels of ours that are open ([`crate::panels`]): the draw reads their texels from ordinary memory, as they were painted.
//!
//! The window is the engine's own ([`crate::system`] makes it); [`frames`] counts what it shows, and [`pictures`] of it are for whoever asks.
use std::cell::Cell;
use std::collections::BTreeMap;
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{BOOL, Interface};

use super::canvas::{self, Canvas};
use super::laid::Wanted;
use super::slow::{self, On};
use super::submit::lock;
use super::textures::{Tex, Textures};
use super::{filters, frames, generate, hdr, pictures, reflex, refresh, streamline, warp, xess};
use crate::d3d::err;
use crate::panels::Pane;
use crate::system::{self, window};
use crate::title::get;

#[path = "screen_generated.rs"]
mod generated;
#[path = "screen_over.rs"]
mod over;
use generated::{Engines, Generated};

/// Buffers of the window: one is on the screen, one waits for it, one is drawn into.
const BUFFERS: u32 = 3;
/// Lists of a present the card may not be through with. The next one waits.
const IN_THE_AIR: usize = 8;
const CORNER: &[u8] = include_bytes!("../../shaders/screen_corner.dxil");
const TEXEL: &[u8] = include_bytes!("../../shaders/screen_texel.dxil");
/// As [`TEXEL`], with the player's filters ([`filters`]).
const FINISHED: &[u8] = include_bytes!("../../shaders/screen_finished.dxil");
const PANE: &[u8] = include_bytes!("../../shaders/screen_pane.dxil");

/// One of the pictures of a present, as the engine describes it. (Each covers the whole screen: it asks for nothing else.)
#[repr(C)]
pub(crate) struct Plane {
    token: u64,
    count: u32,
    resources: *const usize,
    part: [usize; 2],
    colours: u32,
    rest: [u32; 7],
}
const _: () = assert!(size_of::<Plane>() == 72);
/// The colours of a picture for a screen in HDR (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`).
const BRIGHT: u32 = 12;

/// Somebody who wants to have what the window shows.
pub(crate) trait Shots: Send {
    fn wants(&self, frame: u64) -> bool;
    fn take(&self, frame: u64, shot: Shot);
}

/// What the window showed.
pub(crate) struct Shot {
    pub(crate) size: [u32; 2],
    pub(crate) format: DXGI_FORMAT,
    /// From one row to the next.
    pub(crate) pitch: usize,
    pub(crate) rows: Vec<u8>,
    /// As [`Laid::white`].
    pub(crate) white: f32,
}

pub(crate) struct Screen(Arc<Mutex<State>>);

struct State {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    /// Whose queue that is, if it may be made anew ([`super::renew`]).
    lists: Option<Arc<super::submit::Submission>>,
    textures: Arc<Textures>,
    shots: Box<dyn Shots>,
    /// The window for pictures of a size, once there is one.
    window: fn([u32; 2]) -> Option<usize>,
    /// What of ours lies over a picture of a size.
    over: fn([u32; 2]) -> Vec<Arc<Pane>>,
    sheets: Vec<Sheet>,
    pass: Pass,
    air: Air,
    /// While we make pictures: what the window shows goes to the card by a queue of its own ([`Front`]).
    front: Option<Front>,
    chain: Option<Chain>,
    generated: Generated,
    /// The picture without what lies over it, for Streamline, and whether that wanted anything of the frame before.
    plain: Option<Plain>,
    gathered: bool,
    /// How large the window is inside.
    inside: Option<[u32; 2]>,
    warp: warp::Warp,
    /// The window is gone, and the run ends.
    lost: bool,
    shown: u64,
    covered: u64,
    microseconds: u64,
    whys: BTreeMap<String, u64>,
}

impl Screen {
    /// `queue`: the one the engine's graphics lists run on.
    pub(crate) fn new(
        device: &ID3D12Device,
        queue: ID3D12CommandQueue,
        textures: Arc<Textures>,
        shots: Box<dyn Shots>,
        window: fn([u32; 2]) -> Option<usize>,
        over: fn([u32; 2]) -> Vec<Arc<Pane>>,
    ) -> Result<Screen, String> {
        Ok(Screen(Arc::new(Mutex::new(State {
            device: device.clone(),
            queue,
            lists: None,
            textures,
            shots,
            window,
            over,
            sheets: Vec::new(),
            pass: Pass::new(device)?,
            air: Air::new(device)?,
            front: None,
            chain: None,
            generated: Generated::default(),
            plain: None,
            gathered: false,
            inside: None,
            warp: warp::Warp::default(),
            lost: false,
            shown: 0,
            covered: 0,
            microseconds: 0,
            whys: BTreeMap::new(),
        }))))
    }

    /// Its queue is one of these, which are made anew when they have to be.
    pub(crate) fn of(self, lists: Arc<super::submit::Submission>) -> Screen {
        lock(&self.0).lists = Some(lists);
        self
    }

    /// The engine shows a frame of `count` pictures.
    ///
    /// # Safety
    /// So many of them are at `first`, as the engine describes them. What draws them was given to the queue.
    pub(crate) unsafe fn show(&self, count: u32, first: *const Plane) {
        // (From before the lock on: the thread that shows generated pictures may have it.)
        let began = Instant::now();
        let mut s = lock(&self.0);
        if s.lost || count == 0 || first.is_null() {
            return;
        }
        // SAFETY: the caller's.
        let done = s.show(unsafe { std::slice::from_raw_parts(first, count as usize) });
        s.has_pacer(&self.0);
        s.microseconds += began.elapsed().as_micros() as u64;
        slow::spent(On::Screen, began.elapsed());
        if let Err(why) = done {
            super::neural::not_run();
            ends_if_gone(&s.device, &why);
            note(&mut s.whys, why);
        }
    }

    pub(crate) fn line(&self) -> String {
        let s = lock(&self.0);
        let chain = s.chain.as_ref().map_or("no window yet".into(), |c| {
            let white = if c.white > 0.0 { format!(", in HDR with white at {} nits", c.white) } else { String::new() };
            format!("{}x{} of format {}{}{white}", c.size[0], c.size[1], c.format.0, if c.tears { ", not held by the screen's refresh" } else { "" })
        });
        format!(
            "screen: {} frames shown, {} with something laid over the picture ({chain}); {:.1} ms in that; {} lists; not shown: {:?}",
            s.shown,
            s.covered,
            s.microseconds as f64 / 1000.0,
            s.air.all.len(),
            s.whys
        ) + &s.chain.as_ref().and_then(|c| c.intel.as_ref()).map_or(String::new(), |intel| format!("; {}", intel.line()))
    }
}

fn is_gone(device: &ID3D12Device) -> bool {
    // SAFETY: a plain query.
    unsafe { device.GetDeviceRemovedReason() }.is_err()
}

/// Something was not shown. If the card's device is gone, the game ends: it does not come back, and nothing would be seen of what runs on.
fn ends_if_gone(device: &ID3D12Device, why: &str) {
    if is_gone(device) {
        let told = super::crash::told(device);
        super::neural::lost();
        system::lost(&format!("a present: {why}{told}"));
    }
}

/// Something was not shown. The log has it once.
fn note(whys: &mut BTreeMap<String, u64>, why: String) {
    if !whys.contains_key(&why) {
        tracing::warn!("PC renderer: not shown: {why}");
    }
    *whys.entry(why).or_default() += 1;
}

/// The formats a window shows, without what they say of how colours are kept: what the display is given is what lies in the texture.
fn shown_as(format: u32) -> Option<DXGI_FORMAT> {
    Some(match format {
        27..=29 => DXGI_FORMAT_R8G8B8A8_UNORM,
        87 | 90 | 91 => DXGI_FORMAT_B8G8R8A8_UNORM,
        23 | 24 => DXGI_FORMAT_R10G10B10A2_UNORM,
        9 | 10 => DXGI_FORMAT_R16G16B16A16_FLOAT,
        _ => return None,
    })
}

impl State {
    fn show(&mut self, planes: &[Plane]) -> Result<(), String> {
        let frame = frames::so_far() + 1;
        // The picture is the one for a bright screen, if there is one (it comes second then); else the first.
        let under = planes.iter().position(|p| p.colours == BRIGHT).unwrap_or(0);
        let texture = |p: &Plane| -> Result<(Arc<Tex>, DXGI_FORMAT), String> {
            if p.count == 0 || p.resources.is_null() {
                return Err("a present without a picture".into());
            }
            // SAFETY: the engine's array of as many resources.
            let object = unsafe { get::<usize>(p.resources as usize) };
            let tex = self.textures.get(object).ok_or("nothing was drawn into its picture")?;
            let format = shown_as(tex.format).ok_or_else(|| format!("no window shows format {}", tex.format))?;
            Ok((tex, format))
        };
        let (picture, format) = texture(&planes[under])?;
        // (More than one over the picture never comes.)
        let over = planes.iter().enumerate().find(|&(i, _)| i != under && !crate::trainer::interface_hidden()).map(|(_, p)| texture(p).map(|(t, f)| (t, f, p.colours == BRIGHT))).transpose()?;
        let size = [picture.title.width as u32, picture.title.height];
        super::figures::shows(size);
        let shown = hdr::buffers(format);
        // (While it is put away, a window has no size: it keeps the one it had.)
        self.inside = window::inside().or(self.inside);
        let meant = canvas::meant_for(size);
        let canvas = Canvas::of(canvas::on_screen(meant, window::screens_size()), self.inside);
        let picture_is = size;
        let size = canvas.size;
        if self.chain.as_ref().is_some_and(|c| c.through) && streamline::is_over() {
            // (A window has one set of buffers at a time: these go first.)
            self.settle()?;
            streamline::gives_back();
            self.let_go();
            self.plain = None;
        }
        self.has_front()?;
        self.renews()?;
        let window = match &self.chain {
            Some(chain) => chain.window,
            None => {
                let window = (self.window)(meant).ok_or("there is no window")?;
                window::shows(meant);
                self.chain = Some(Chain::new(&self.device, self.front.as_ref().map_or(&self.queue, |f| &f.queue), window, size, shown, self.intels())?);
                window
            }
        };
        if !window::lives(window) {
            self.lost = true;
            system::end("its window is gone");
            return Ok(());
        }
        self.generated.worked = None;
        let intels = self.chain.as_ref().is_some_and(|c| c.intel.is_some());
        reflex::by_intel(self.chain.as_ref().and_then(|c| c.intel.as_ref()).map(xess::Proxy::latency));
        // (The menu changes it while the game runs.)
        if let Some(chain) = self.chain.as_mut().filter(|c| c.white > 0.0) {
            chain.white = hdr::white();
        }
        if self.chain.as_ref().is_some_and(|c| (c.size, c.format) != (size, shown)) {
            self.catch_up()?;
            self.settle()?;
            let chain = self.chain.as_mut().ok_or("there is no window")?;
            window::shows(meant);
            if chain.through {
                streamline::off();
            }
            if let Some(intel) = &chain.intel {
                intel.off();
            }
            if let Err(why) = chain.change(&self.device, size, shown) {
                if chain.through {
                    streamline::retire(why.clone());
                }
                return Err(why);
            }
        }
        // (Streamline makes them at the present, or we do, never both.)
        let through = self.chain.as_ref().is_some_and(|c| c.through);
        let panes = (self.over)(size);
        let engines = Engines { picture: &picture, bright: planes[under].colours == BRIGHT, over: over.as_ref(), size: picture_is, canvas, format, panes: &panes };
        // (Intel's makes and shows them itself, at the present.)
        let each = if intels { self.each() } else { 0 };
        if !through && !intels && self.generates(&engines, self.shots.wants(frame))? {
            self.shown += 1;
            self.covered += u64::from(over.is_some());
            frames::shown();
            return Ok(());
        }
        self.catch_up()?;
        let gathers = through && self.gathers();
        let inputs = if gathers || each > 0 { generate::take() } else { None };
        // (To the world's first frames it makes none: then all is as while it is switched off.)
        let (inputs, each) = if each > 0 && generate::held_back(generate::Generator::Xess, inputs.is_some()) { (None, 0) } else { (inputs, each) };
        // (Apart from it, if there is something apart. Intel's wants it in any case.)
        let apart = inputs.is_some() && (intels || over.is_some() || !panes.is_empty());
        // (A frame is not to be lost for it.)
        let plain = apart.then(|| self.plain(size, shown).map_err(|why| if intels { generate::give_up(generate::Generator::Xess, why) } else { streamline::retire(why) }).ok()).flatten();
        let chain = self.chain.as_ref().ok_or("there is no window")?;
        // (By the window's own queue, if there is one: behind what the engine drew until now, and before what it draws next, maybe into the same pictures.)
        if let Some(front) = &self.front {
            let n = self.air.mark(&self.queue)?;
            self.air.before(&front.queue, n)?;
        }
        let (air, queue) = match &mut self.front {
            Some(front) => (&mut front.air, &front.queue),
            None => (&mut self.air, &self.queue),
        };
        let n = air.open(&self.device)?;
        let flight = &mut air.all[n];
        let list = flight.list.clone();
        // SAFETY: a plain query.
        let turn = unsafe { chain.swap.GetCurrentBackBufferIndex() } as usize;
        let (buffer, view) = &chain.targets[turn];
        let mut field = None;
        // SAFETY: an open list of ours; the buffer, the pictures (kept with the list) and the panels' sheets live until it has run.
        let read = unsafe {
            let bright = planes[under].colours == BRIGHT;
            // (These two take it in `COMMON` alone. The window's own passes read it at home.)
            let opened = super::neural::asked() || warp::wanted();
            if opened {
                super::layouts::lay_open(&list, &picture, true);
            }
            // (Before the interface and the panels come over it.)
            let worked = match self.generated.worked.take() {
                Some(worked) => {
                    flight.keeps.push(Box::new(worked.0.clone()));
                    Some(worked)
                }
                None => super::neural::over(&self.device, &list, &picture.resource, bright.then_some(chain.white), &mut flight.keeps),
            };
            let (texture, format_of_it) = worked.as_ref().map_or((&picture.resource, format), |(t, f)| (t, *f));
            let turned = if gathers {
                let of = warp::Picture { texture, size: picture_is, format: format_of_it };
                let turned = self.warp.before_streamline(&self.device, &list, of, inputs.as_ref(), size, &mut flight.keeps);
                turned.map(|(texture, said)| {
                    field = Some(said);
                    texture
                })
            } else if self.generated.on() {
                if intels {
                    self.warp.stands_aside();
                }
                None
            } else {
                self.warp.shows(&self.device, &list, warp::Picture { texture, size: picture_is, format: format_of_it }, &mut flight.keeps)
            };
            if opened {
                super::layouts::lay_open(&list, &picture, false);
            }
            let under = || Part { texture: turned.as_ref().unwrap_or(texture), format: format_of_it, bright };
            if let Some((plain, view)) = &plain {
                let laid = Laid { under: under(), over: None, white: chain.white };
                target(&list, plain, true);
                self.pass.draw(&self.device, &list, n as u32, *view, canvas, picture_is, shown, &laid, false)?;
                target(&list, plain, false);
                flight.keeps.push(Box::new(plain.clone()));
            }
            barrier(&list, buffer, Use::Shown, Use::Target);
            let laid = Laid {
                under: under(),
                over: over.as_ref().map(|(t, f, bright)| Part { texture: &t.resource, format: *f, bright: *bright }),
                white: chain.white,
            };
            self.pass.draw(&self.device, &list, n as u32, *view, canvas, picture_is, shown, &laid, true)?;
            for pane in &panes {
                let sheet = Sheet::of(&mut self.sheets, &self.device, pane, air.fence.GetCompletedValue());
                let laid = sheet.and_then(|at| self.pass.lay(&self.device, &list, shown, pane, at, chain.white));
                // (The picture is shown without it, then.)
                if let Err(why) = laid {
                    note(&mut self.whys, format!("a panel: {why}"));
                }
            }
            let mut now = Use::Target;
            let read = if self.shots.wants(frame) {
                barrier(&list, buffer, now, Use::CopiedFrom);
                now = Use::CopiedFrom;
                Some(read_back(&self.device, &list, buffer)?)
            } else {
                None
            };
            barrier(&list, buffer, now, Use::Shown);
            if let Some(intel) = &chain.intel {
                let of = inputs.as_ref().zip(plain.as_ref());
                // (Its buffers may be new since the frame began.)
                reflex::by_intel(Some(intel.latency()));
                intel.tells(&list, reflex::next_present(), of.map(|(inputs, plain)| xess::Work { inputs, plain: &plain.0, canvas, each }));
                flight.keeps.extend(inputs.as_ref().map(|i| Box::new(i.copies.clone()) as _));
            }
            read
        };
        flight.pictures.push(picture);
        self.covered += u64::from(over.is_some());
        flight.pictures.extend(over.map(|(t, ..)| t));
        air.fly(n, queue)?;
        self.sheets.iter_mut().filter(|s| s.until == u64::MAX).for_each(|s| s.until = air.n);
        if let Some((bytes, footprint)) = read {
            air.settle(queue)?;
            let shot = Shot { size, format: shown, pitch: footprint.RowPitch as usize, rows: mapped(&bytes)?, white: chain.white };
            self.shots.take(frame, shot);
        }
        if let Some(front) = &self.front {
            front.air.before(&self.queue, front.air.n)?;
        }
        let marked = reflex::present_begin();
        if through {
            let plain = plain.as_ref().map(|p| &p.0);
            streamline::before_present(&streamline::Shows { frame: marked, size, inputs: inputs.as_ref(), plain, field: field.as_ref(), canvas });
            // SAFETY: a plain query.
            streamline::rested([self.air.n, unsafe { self.air.fence.GetCompletedValue() }]);
        }
        // (Who sees to the times of generated pictures wants no wait here.)
        if let Some(intel) = &chain.intel {
            intel.present_begins();
        }
        // (Here the engine's own picture alone is shown.)
        super::antilag::frame_ends();
        super::antilag::shows(false);
        let done = chain.present(if through { streamline::on() } else { intels || self.generated.on() });
        reflex::present_end(marked);
        let by_intel = chain.intel.as_ref().map_or(0, xess::Proxy::present_ends);
        if intels && let Err(why) = &done {
            generate::give_up(generate::Generator::Xess, why.clone());
        }
        if through && let Err(why) = &done {
            streamline::retire(why.clone());
        }
        super::lead::whole(marked);
        done?;
        let between = if through { streamline::after_present() } else { by_intel };
        (0..between).for_each(|_| frames::given(true));
        frames::given(false);
        self.shown += 1;
        frames::shown();
        Ok(())
    }
}

impl State {
    /// Until the card is through with all of ours.
    fn settle(&mut self) -> Result<(), String> {
        self.air.settle(&self.queue)?;
        self.front.as_mut().map_or(Ok(()), |front| front.air.settle(&front.queue))
    }

    /// The window's buffers go: a window has one set at a time, and other ones are to come. (The card is through with every present.)
    fn let_go(&mut self) {
        let Some(mut chain) = self.chain.take() else { return };
        chain.targets.clear();
        // (Programs that draw into the window's buffers, as overlays do, hold them until these change their size, and hold them for good if they
        // never do.)
        // SAFETY: nobody of ours has a buffer any more.
        if let Err(e) = unsafe { chain.swap.ResizeBuffers(chain.buffers, 8, 8, chain.format, flags(chain.tears)) } {
            tracing::info!("PC renderer: the window's old buffers go as they are: {e}");
        }
    }

    /// Whether the window's buffers are to be Intel's, which makes the pictures between then ([`xess`]).
    fn intels(&self) -> bool {
        let has = self.chain.as_ref().is_some_and(|c| c.intel.is_some());
        let (asked, who, wanted) = generate::stands();
        // (Not for every film without generated pictures.)
        who == generate::Generator::Xess && !streamline::live() && wanted.is_ok_and(|each| each > 0 || has && asked > 0)
    }

    /// New queues for the engine's lists, if that is due. From here on this frame is given to the new one, and so is all the engine draws after it.
    fn renews(&mut self) -> Result<(), String> {
        let Some(lists) = self.lists.clone() else { return Ok(()) };
        match super::renew::next() {
            super::renew::Do::Nothing => return Ok(()),
            super::renew::Do::LetGo => {
                lists.let_go();
                return Ok(());
            }
            super::renew::Do::Renew => {}
        }
        // (Streamline's belongs to the window for good.)
        let graphics = !streamline::has_queue();
        let had_front = self.front.is_some();
        if graphics {
            // The window's buffers (and optional frame-generation front queue) belong to the queues that go.
            self.catch_up()?;
            self.settle()?;
            self.let_go();
            self.sheets.iter_mut().for_each(|s| s.until = 0);
            self.generated.anew();
            self.front = None;
        }
        let done = lists.renew(graphics);
        // (Also if it stopped half way: what counts is where the engine's lists go now.)
        self.queue = lists.queue(0);
        if graphics && had_front {
            self.front = Some(Front::new(&self.device)?);
        }
        done
    }

    /// The window has a queue of its own for as long as we make pictures and show them. Its buffers belong to one queue, so they are made anew when that changes.
    fn has_front(&mut self) -> Result<(), String> {
        let through = self.chain.as_ref().is_some_and(|c| c.through) || self.chain.is_none() && streamline::live();
        // (Not for every film without generated pictures.)
        let intels = self.intels();
        let wanted = !through && !intels && generate::wanted().is_ok_and(|each| each > 0 || self.front.is_some() && generate::stands().0 > 0);
        if wanted == self.front.is_some() && self.chain.as_ref().is_none_or(|c| c.intel.is_some() == intels) {
            return Ok(());
        }
        self.catch_up()?;
        self.settle()?;
        self.let_go();
        // (Numbers of the other queue's.)
        self.sheets.iter_mut().for_each(|s| s.until = 0);
        self.generated.anew();
        if wanted != self.front.is_some() {
            self.front = if wanted { Some(Front::new(&self.device)?) } else { None };
        }
        reflex::generates(wanted);
        Ok(())
    }
}

/// A picture of the window's size and format, and the view it is drawn into by.
struct Plain {
    texture: ID3D12Resource,
    views: ID3D12DescriptorHeap,
    of: ([u32; 2], DXGI_FORMAT),
}

impl State {
    /// Whether pictures are wanted of Streamline now. What was gathered for them goes when they are not.
    fn gathers(&mut self) -> bool {
        generate::sweep();
        let wants = streamline::wants() > 0;
        if std::mem::replace(&mut self.gathered, wants) && !wants {
            self.plain = None;
            generate::let_go();
        }
        wants
    }

    /// The texture for what the window would show without the interface and the panels, at home.
    fn plain(&mut self, size: [u32; 2], format: DXGI_FORMAT) -> Result<(ID3D12Resource, D3D12_CPU_DESCRIPTOR_HANDLE), String> {
        if self.plain.as_ref().is_none_or(|p| p.of != (size, format)) {
            let texture = generate::texture(&self.device, &generate::plain(size, format, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET))?;
            let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() };
            // SAFETY: a plain creation, and a view of a live texture in a heap with room for it.
            let views: ID3D12DescriptorHeap = unsafe {
                let views: ID3D12DescriptorHeap = self.device.CreateDescriptorHeap(&desc).map_err(err("a view of a picture of ours"))?;
                self.device.CreateRenderTargetView(&texture, None, views.GetCPUDescriptorHandleForHeapStart());
                views
            };
            self.plain = Some(Plain { texture, views, of: (size, format) });
        }
        let plain = self.plain.as_ref().ok_or("no picture of ours")?;
        // SAFETY: a plain question.
        Ok((plain.texture.clone(), unsafe { plain.views.GetCPUDescriptorHandleForHeapStart() }))
    }
}

/// Our own picture is drawn into, or at home again.
///
/// # Safety
/// As [`barrier`].
unsafe fn target(list: &ID3D12GraphicsCommandList7, picture: &ID3D12Resource, begins: bool) {
    let home = (D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_LAYOUT_COMMON);
    // SAFETY: the caller's.
    unsafe { if begins { turn(list, picture, home, Use::Target.api()) } else { turn(list, picture, Use::Target.api(), home) } };
}

impl Drop for State {
    fn drop(&mut self) {
        // (Nothing goes while the card has it. Of a device that is gone nobody has anything.)
        let _ = self.settle();
    }
}

/// What a buffer of the window's is used for.
#[derive(Clone, Copy)]
enum Use {
    Shown,
    Target,
    CopiedFrom,
}

impl Use {
    fn api(self) -> (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS, D3D12_BARRIER_LAYOUT) {
        match self {
            Use::Shown => (D3D12_BARRIER_SYNC_NONE, D3D12_BARRIER_ACCESS_NO_ACCESS, D3D12_BARRIER_LAYOUT_PRESENT),
            Use::Target => (D3D12_BARRIER_SYNC_RENDER_TARGET, D3D12_BARRIER_ACCESS_RENDER_TARGET, D3D12_BARRIER_LAYOUT_RENDER_TARGET),
            Use::CopiedFrom => (D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_ACCESS_COPY_SOURCE, D3D12_BARRIER_LAYOUT_COPY_SOURCE),
        }
    }
}

/// # Safety
/// An open list; `buffer` lives until it has run.
unsafe fn barrier(list: &ID3D12GraphicsCommandList7, buffer: &ID3D12Resource, from: Use, to: Use) {
    // SAFETY: the caller's.
    unsafe { turn(list, buffer, from.api(), to.api()) };
}

type How = (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS, D3D12_BARRIER_LAYOUT);

/// # Safety
/// As [`barrier`].
unsafe fn turn(list: &ID3D12GraphicsCommandList7, buffer: &ID3D12Resource, (sync, access, layout): How, (next, wants, then): How) {
    let one = [D3D12_TEXTURE_BARRIER {
        SyncBefore: sync,
        SyncAfter: next,
        AccessBefore: access,
        AccessAfter: wants,
        LayoutBefore: layout,
        LayoutAfter: then,
        // SAFETY: a borrowed pointer the barrier never releases.
        pResource: unsafe { std::mem::transmute_copy(buffer) },
        Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
        Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
    }];
    let group = [D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_TEXTURE,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: one.as_ptr() },
    }];
    // SAFETY: the caller's.
    unsafe { list.Barrier(&group) };
}

/// Records a copy of `buffer`, which is to be copied from, into memory of the processor's.
///
/// # Safety
/// As [`barrier`].
unsafe fn read_back(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList7,
    buffer: &ID3D12Resource,
) -> Result<(ID3D12Resource, D3D12_SUBRESOURCE_FOOTPRINT), String> {
    let (mut at, mut bytes) = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(), 0);
    let mut to: Option<ID3D12Resource> = None;
    // SAFETY: questions about a live texture, a plain creation, and a copy of all of it into a buffer made for that.
    unsafe {
        device.GetCopyableFootprints(&buffer.GetDesc(), 0, 1, 0, Some(&mut at), None, None, Some(&mut bytes));
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut to)
            .map_err(err("memory for a picture of the window"))?;
        let to = to.as_ref().ok_or("no memory for a picture of the window")?;
        let place = |r: &ID3D12Resource, kind, what| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(r),
            Type: kind,
            Anonymous: what,
        };
        let from = place(buffer, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 });
        let into = place(to, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: at });
        list.CopyTextureRegion(&into, 0, 0, 0, &from, None);
    }
    Ok((to.ok_or("no memory for a picture of the window")?, at.Footprint))
}

/// What is in memory of the processor's that the card wrote.
fn mapped(from: &ID3D12Resource) -> Result<Vec<u8>, String> {
    let mut p = std::ptr::null_mut();
    // SAFETY: the card is through with it (the caller waited); read within its size.
    unsafe {
        from.Map(0, None, Some(&mut p)).map_err(err("a picture of the window"))?;
        let bytes = std::slice::from_raw_parts(p.cast::<u8>(), from.GetDesc().Width as usize).to_vec();
        from.Unmap(0, None);
        Ok(bytes)
    }
}

// ---------------------------------------------------------------------------
// The panels
// ---------------------------------------------------------------------------

/// Memory of the processor's that the card reads a panel from.
struct Sheet {
    buffer: ID3D12Resource,
    /// Where it lies for the processor, and how many texels fit.
    at: *mut u32,
    texels: usize,
    has: Arc<Pane>,
    /// The present that read it last ([`Air`]); [`u64::MAX`]: the one that is made now.
    until: u64,
}

// SAFETY: `at` is the buffer's own memory, which anybody may write who has the sheet.
unsafe impl Send for Sheet {}

impl Sheet {
    /// Where the card finds `pane`; the card is through with every present up to `done`. A sheet has a panel for as long as that is shown; then
    /// another gets it.
    fn of(all: &mut Vec<Sheet>, device: &ID3D12Device, pane: &Arc<Pane>, done: u64) -> Result<u64, String> {
        // (The card reads as many as the size says, whether they are there or not.)
        if pane.texels.len() != pane.size.iter().map(|&n| n as usize).product::<usize>() {
            return Err(format!("{} texels for {:?}", pane.texels.len(), pane.size));
        }
        let i = match all.iter().position(|s| Arc::ptr_eq(&s.has, pane)) {
            Some(i) => i,
            None => {
                let texels = pane.texels.len();
                let free = all.iter().position(|s| s.until <= done && s.texels >= texels);
                let i = match free {
                    Some(i) => i,
                    None => {
                        // (One that is too small is of no use any more.)
                        all.retain(|s| s.until > done);
                        all.push(Sheet::new(device, texels, pane.clone())?);
                        all.len() - 1
                    }
                };
                // SAFETY: there is room for as many; nobody reads it now.
                unsafe { std::ptr::copy_nonoverlapping(pane.texels.as_ptr(), all[i].at, texels) };
                all[i].has = pane.clone();
                i
            }
        };
        all[i].until = u64::MAX;
        // SAFETY: a plain question.
        Ok(unsafe { all[i].buffer.GetGPUVirtualAddress() })
    }

    fn new(device: &ID3D12Device, texels: usize, has: Arc<Pane>) -> Result<Sheet, String> {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 4 * texels.max(1) as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let (mut buffer, mut at): (Option<ID3D12Resource>, _) = (None, std::ptr::null_mut());
        // SAFETY: a plain creation; it stays mapped as long as it lives.
        unsafe {
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut buffer)
                .map_err(err("memory for a panel"))?;
            let buffer = buffer.ok_or("no memory for a panel")?;
            buffer.Map(0, Some(&D3D12_RANGE::default()), Some(&mut at)).map_err(err("memory for a panel"))?;
            Ok(Sheet { buffer, at: at.cast(), texels, has, until: 0 })
        }
    }
}

// ---------------------------------------------------------------------------
// The lists
// ---------------------------------------------------------------------------

/// One list, and what it needs until it has run.
struct Flight {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList7,
    until: u64,
    pictures: Vec<Arc<Tex>>,
    keeps: Vec<Box<dyn std::any::Any + Send>>,
}

/// The window's own queue, and its lists. On the engine's a picture whose time has come would wait for all the engine has drawn since: with a card that has
/// all it can do that is a frame or two, and the pictures between two frames would come out right behind one another. This one goes first.
struct Front {
    queue: ID3D12CommandQueue,
    air: Air,
}

impl Front {
    fn new(device: &ID3D12Device) -> Result<Front, String> {
        let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, Priority: D3D12_COMMAND_QUEUE_PRIORITY_HIGH.0, ..Default::default() };
        // SAFETY: a plain creation.
        let queue = unsafe { device.CreateCommandQueue(&desc) }.map_err(err("a queue for the window"))?;
        Ok(Front { queue, air: Air::new(device)? })
    }
}

/// The present's lists.
struct Air {
    fence: ID3D12Fence,
    n: u64,
    all: Vec<Flight>,
}

impl Air {
    fn new(device: &ID3D12Device) -> Result<Air, String> {
        // SAFETY: a plain creation.
        let fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(err("a fence for the present"))?;
        Ok(Air { fence, n: 0, all: Vec::new() })
    }

    /// What `queue` is given from now on runs once the card has come to `n`, whose signal is on its way. (0: nothing was ever sent.)
    fn before(&self, queue: &ID3D12CommandQueue, n: u64) -> Result<(), String> {
        if n == 0 {
            return Ok(());
        }
        // SAFETY: a fence of ours.
        unsafe { queue.Wait(&self.fence, n) }.map_err(err("a present"))
    }

    /// Until the card has come to `n`.
    fn wait(&self, n: u64) -> Result<(), String> {
        // SAFETY: a fence of ours. (Without an event the call itself waits.)
        unsafe {
            if self.fence.GetCompletedValue() < n {
                self.fence.SetEventOnCompletion(n, Default::default()).map_err(err("a present"))?;
            }
        }
        Ok(())
    }

    /// Until the card is through with all, the last present as well: it comes after its list, and has the window's buffer until it is done.
    fn settle(&mut self, queue: &ID3D12CommandQueue) -> Result<(), String> {
        let n = self.mark(queue)?;
        self.wait(n)
    }

    /// A signal behind all the queue was given: its number.
    fn mark(&mut self, queue: &ID3D12CommandQueue) -> Result<u64, String> {
        self.n += 1;
        // SAFETY: a fence of ours.
        unsafe { queue.Signal(&self.fence, self.n) }.map_err(err("a present"))?;
        Ok(self.n)
    }

    /// An open list: its place.
    fn open(&mut self, device: &ID3D12Device) -> Result<usize, String> {
        // SAFETY: a plain query.
        let done = unsafe { self.fence.GetCompletedValue() };
        let oldest = (0..self.all.len()).min_by_key(|&i| self.all[i].until);
        let i = match oldest {
            Some(i) if self.all[i].until <= done || self.all.len() >= IN_THE_AIR => i,
            _ => {
                // SAFETY: plain creations. (A new list is open; it is closed so that both kinds begin alike.)
                let (allocator, list) = unsafe {
                    let allocator: ID3D12CommandAllocator =
                        device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).map_err(err("memory for the present's list"))?;
                    let list: ID3D12GraphicsCommandList =
                        device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).map_err(err("the present's list"))?;
                    list.Close().map_err(err("the present's list"))?;
                    (allocator, list.cast::<ID3D12GraphicsCommandList7>().map_err(err("a list that knows barriers"))?)
                };
                self.all.push(Flight { allocator, list, until: 0, pictures: Vec::new(), keeps: Vec::new() });
                self.all.len() - 1
            }
        };
        self.wait(self.all[i].until)?;
        let f = &mut self.all[i];
        f.pictures.clear();
        f.keeps.clear();
        // SAFETY: the card is through with both.
        unsafe {
            f.allocator.Reset().map_err(err("the present's list again"))?;
            f.list.Reset(&f.allocator, None).map_err(err("the present's list again"))?;
        }
        Ok(i)
    }

    /// The list at `i` goes to the card.
    fn fly(&mut self, i: usize, queue: &ID3D12CommandQueue) -> Result<(), String> {
        let f = &mut self.all[i];
        self.n += 1;
        f.until = self.n;
        // SAFETY: a list of ours, closed here; what it uses is kept with it.
        unsafe {
            f.list.Close().map_err(err("the present's list closes"))?;
            queue.ExecuteCommandLists(&[Some(f.list.cast().map_err(err("the present's list"))?)]);
            queue.Signal(&self.fence, self.n).map_err(err("a present"))
        }
    }
}

// ---------------------------------------------------------------------------
// The window's buffers
// ---------------------------------------------------------------------------

struct Chain {
    swap: IDXGISwapChain3,
    window: usize,
    size: [u32; 2],
    format: DXGI_FORMAT,
    /// A present need not wait for the screen's refresh (one of variable refresh follows it).
    tears: bool,
    views: ID3D12DescriptorHeap,
    targets: Vec<(ID3D12Resource, D3D12_CPU_DESCRIPTOR_HANDLE)>,
    /// As [`Laid::white`].
    white: f32,
    buffers: u32,
    /// They are Streamline's, which generates at their present ([`streamline`]).
    through: bool,
    /// They lie on the window and are not its own: it still has others that somebody holds.
    _lies: Option<over::Over>,
    /// Presents so far; what the last answered; how Windows brought them to the screen.
    presents: Cell<u64>,
    answered: Cell<i32>,
    brought: Cell<i32>,
    /// They are Intel's, which makes pictures at their present. (Last: everything else of the chain's goes first.)
    intel: Option<xess::Proxy>,
}

impl Chain {
    fn new(device: &ID3D12Device, queue: &ID3D12CommandQueue, window: usize, size: [u32; 2], format: DXGI_FORMAT, intels: bool) -> Result<Chain, String> {
        // SAFETY: a plain creation.
        let factory: IDXGIFactory5 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.map_err(err("a window's buffers"))?;
        let by_streamline = |rests| streamline::makes_buffers(&factory, rests).map(|by| by.and_then(|(front, queue)| Chain::made(device, &factory, (&front, &queue, streamline::BUFFERS), window, size, format)));
        match by_streamline(false) {
            Some(Ok(chain)) => {
                streamline::buffers_made();
                return Ok(Chain { through: true, ..chain });
            }
            Some(Err(why)) => streamline::retire(why),
            None => {}
        }
        let own = factory.cast().map_err(err("a window's buffers"))?;
        if intels {
            match Chain::by_intel(device, &factory, (&own, queue), window, size, format) {
                Ok(chain) => return Ok(chain),
                Err(why) => generate::give_up(generate::Generator::Xess, why),
            }
        }
        let plain = Chain::made(device, &factory, (&own, queue, BUFFERS), window, size, format);
        let Err(why) = &plain else { return plain };
        if let Some(Ok(chain)) = by_streamline(true) {
            // (What it had of the window did not go: its buffers show pictures all the same, and it makes none.)
            tracing::warn!("PC renderer: the window's buffers stay Streamline's, which does nothing with them");
            return Ok(chain);
        }
        // (Somebody holds the ones before, and nothing would be seen any more but the last picture in them.)
        match Chain::lies_on(device, &factory, (&own, queue), window, size, format) {
            Ok(chain) => {
                tracing::warn!("PC renderer: the window has buffers already that another program holds ({why}): ours lie on it");
                Ok(chain)
            }
            Err(also) => {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| tracing::warn!("PC renderer: buffers on the window: {also}"));
                plain
            }
        }
    }

    fn by_intel(device: &ID3D12Device, factory: &IDXGIFactory5, (own, queue): (&IDXGIFactory2, &ID3D12CommandQueue), window: usize, size: [u32; 2], format: DXGI_FORMAT) -> Result<Chain, String> {
        let tears = can_tear(factory);
        let (swap, intel) = xess::Proxy::new(device, own, queue, HWND(window as *mut _), &described(size, format, BUFFERS, tears))?;
        let chain = Chain::with(device, factory, swap, window, (size, format, BUFFERS, tears), None)?;
        Ok(Chain { intel: Some(intel), ..chain })
    }

    /// Buffers that Windows' desktop lays on a window which has others.
    fn lies_on(device: &ID3D12Device, factory: &IDXGIFactory5, (front, queue): (&IDXGIFactory2, &ID3D12CommandQueue), window: usize, size: [u32; 2], format: DXGI_FORMAT) -> Result<Chain, String> {
        let desc = described(size, format, BUFFERS, false);
        // SAFETY: a plain creation.
        let swap = unsafe { front.CreateSwapChainForComposition(queue, &desc, None) }.map_err(err("a window's buffers"))?;
        let lies = over::Over::new(window, &swap)?;
        Chain::with(device, factory, swap, window, (size, format, BUFFERS, false), Some(lies))
    }

    /// `by`: whose factory and queue make them, and how many.
    fn made(device: &ID3D12Device, factory: &IDXGIFactory5, by: (&IDXGIFactory2, &ID3D12CommandQueue, u32), window: usize, size: [u32; 2], format: DXGI_FORMAT) -> Result<Chain, String> {
        let (front, queue, buffers) = by;
        // SAFETY: plain creations for a window of this process.
        let (tears, swap) = unsafe {
            let tears = can_tear(factory);
            let desc = described(size, format, buffers, tears);
            (tears, front.CreateSwapChainForHwnd(queue, HWND(window as *mut _), &desc, None, None).map_err(err("a window's buffers"))?)
        };
        Chain::with(device, factory, swap, window, (size, format, buffers, tears), None)
    }

    fn with(device: &ID3D12Device, factory: &IDXGIFactory5, swap: IDXGISwapChain1, window: usize, what: ([u32; 2], DXGI_FORMAT, u32, bool), lies: Option<over::Over>) -> Result<Chain, String> {
        let (size, format, buffers, tears) = what;
        // SAFETY: plain creations for a window of this process.
        let mut chain = unsafe {
            // (Alt+Enter is the window's own affair: what DXGI makes of it shows nothing of a chain like this.)
            if let Err(e) = factory.MakeWindowAssociation(HWND(window as *mut _), DXGI_MWA_NO_ALT_ENTER) {
                tracing::warn!("PC renderer: DXGI still handles Alt+Enter: {e}");
            }
            let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: buffers, ..Default::default() };
            let views = device.CreateDescriptorHeap(&desc).map_err(err("views of a window's buffers"))?;
            let swap = swap.cast::<IDXGISwapChain3>().map_err(err("a window's buffers"))?;
            Chain { swap, window, size, format, tears, views, targets: Vec::new(), white: 0.0, buffers, through: false, intel: None, _lies: lies, presents: Cell::new(0), answered: Cell::new(0), brought: Cell::new(-1) }
        };
        chain.take(device)?;
        tracing::info!(
            "PC renderer: the window shows {}x{} of format {}, {buffers} buffers, on a screen of {:?}{}",
            size[0],
            size[1],
            format.0,
            window::screens_size().unwrap_or_default(),
            if chain.past_refresh() { ", not held by the screen's refresh" } else { "" }
        );
        Ok(chain)
    }

    /// The buffers as they are now.
    fn take(&mut self, device: &ID3D12Device) -> Result<(), String> {
        // SAFETY: views of live buffers in a heap that has room for them.
        unsafe {
            let first = self.views.GetCPUDescriptorHandleForHeapStart().ptr;
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            for i in 0..self.buffers {
                let buffer: ID3D12Resource = self.swap.GetBuffer(i).map_err(err("a window's buffer"))?;
                let view = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: first + step * i as usize };
                let desc = D3D12_RENDER_TARGET_VIEW_DESC { Format: self.format, ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                device.CreateRenderTargetView(&buffer, Some(&desc), view);
                self.targets.push((buffer, view));
            }
        }
        self.white = hdr::dress(&self.swap);
        Ok(())
    }

    /// The engine's picture has another size or format. (The card is through with every present.)
    fn change(&mut self, device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT) -> Result<(), String> {
        self.targets.clear();
        // SAFETY: nobody has a buffer any more.
        unsafe { self.swap.ResizeBuffers(self.buffers, size[0], size[1], format, flags(self.tears)) }.map_err(err("a window's buffers in another size"))?;
        (self.size, self.format) = (size, format);
        self.take(device)?;
        tracing::info!("PC renderer: the window shows {}x{} of format {} now", size[0], size[1], format.0);
        Ok(())
    }

    /// Whether a present goes past the screen's refresh. Pictures larger than the screen the window is on now are left to the desktop, which makes them
    /// smaller.
    fn past_refresh(&self) -> bool {
        self.tears && !window::larger_than_screen(self.size)
    }

    /// `paced`: a thread of ours or Streamline sees to the time, and nobody waits here.
    fn present(&self, paced: bool) -> Result<(), String> {
        let even = !paced && refresh::wait(&self.swap, frames::drawn());
        let interval = interval(paced, self.through && streamline::can_wait(), refresh::interval(), no_tears());
        let (interval, how) = match (interval, !even && self.past_refresh()) {
            (0, true) => (0, DXGI_PRESENT_ALLOW_TEARING),
            (n, _) => (n, DXGI_PRESENT(0)),
        };
        // SAFETY: the window's own buffers, which nothing draws into now but what was sent.
        let answer = unsafe { self.swap.Present(interval, how) };
        // (Some answers are no failures and yet say that nothing was seen.)
        if answer.is_ok() && self.answered.replace(answer.0) != answer.0 {
            tracing::info!("PC renderer: a present answers {:#010x} now (0: shown; 0x087a0001: nobody sees the window)", answer.0);
        }
        self.says_how(interval, how);
        answer.ok().map_err(err("a present"))
    }

    /// Says in the log how Windows brings the pictures to the screen, when that changes.
    fn says_how(&self, interval: u32, how: DXGI_PRESENT) {
        /// It is asked with every so many presents.
        const ASKS: u64 = 64;
        let n = self.presents.get() + 1;
        self.presents.set(n);
        if self.through || self.intel.is_some() || !n.is_multiple_of(ASKS) {
            return;
        }
        let mut now = DXGI_FRAME_STATISTICS_MEDIA::default();
        // SAFETY: a plain question about the window's own buffers. (Without an answer nothing is said.)
        if unsafe { self.swap.cast::<IDXGISwapChainMedia>().and_then(|media| media.GetFrameStatisticsMedia(&mut now)) }.is_err() {
            return;
        }
        let mode = now.CompositionMode;
        if self.brought.replace(mode.0) != mode.0 {
            let by = match mode {
                DXGI_FRAME_PRESENTATION_MODE_COMPOSED => "the desktop composes them",
                DXGI_FRAME_PRESENTATION_MODE_OVERLAY => "the display's own hardware lays them on the screen",
                DXGI_FRAME_PRESENTATION_MODE_NONE => "neither the desktop nor an overlay",
                _ => "Windows could not compose them",
            };
            tracing::info!("PC renderer: how the window's pictures get to the screen: {by} ({}); {}x{}, interval {interval}, flags {:#x}", mode.0, self.size[0], self.size[1], how.0);
        }
    }
}

pub(super) fn on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
}

/// A window's buffers can be shown past the screen's refresh here, and the player has nothing against it.
fn can_tear(factory: &IDXGIFactory5) -> bool {
    let mut can = BOOL(0);
    // SAFETY: a question with a place for its answer.
    let asked = unsafe { factory.CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING, (&raw mut can).cast(), size_of::<BOOL>() as u32) };
    asked.is_ok() && can.as_bool() && !no_tears()
}

/// The player wants no picture that begins in the middle of a refresh.
fn no_tears() -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| on("CLANCY_NO_TEARING"))
}

/// How many refreshes a present waits for. `asked`: by the player's own row; `can_wait`: Streamline makes the pictures between and says that they can
/// wait. It shows them itself, and with 0 they go past the refresh whatever the window's buffers are made for; more than 1 it does not know.
fn interval(paced: bool, can_wait: bool, asked: u32, no_tears: bool) -> u32 {
    match (paced, can_wait) {
        (false, _) => asked,
        (true, true) => u32::from(asked > 0 || no_tears),
        (true, false) => 0,
    }
}

fn described(size: [u32; 2], format: DXGI_FORMAT, buffers: u32, tears: bool) -> DXGI_SWAP_CHAIN_DESC1 {
    DXGI_SWAP_CHAIN_DESC1 {
        Width: size[0],
        Height: size[1],
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: buffers,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        Flags: flags(tears).0 as u32,
        ..Default::default()
    }
}

fn flags(tears: bool) -> DXGI_SWAP_CHAIN_FLAG {
    if tears { DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING } else { DXGI_SWAP_CHAIN_FLAG(0) }
}

// ---------------------------------------------------------------------------
// The draw
// ---------------------------------------------------------------------------

/// A picture of the engine's.
struct Part<'a> {
    texture: &'a ID3D12Resource,
    format: DXGI_FORMAT,
    /// It is made for a screen in HDR.
    bright: bool,
}

/// What the window is to show.
struct Laid<'a> {
    under: Part<'a>,
    over: Option<Part<'a>>,
    /// On a screen in HDR: how bright white is that nobody made for it (nits). 0: the screen is none.
    white: f32,
}

/// What a pipeline of the present's draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Draws {
    Picture,
    /// The same, with the player's filters.
    Filtered,
    Pane,
}

struct Pass {
    signature: ID3D12RootSignature,
    /// [`Self::signature`] with room for what the filters are given, once one was on.
    filters: Option<ID3D12RootSignature>,
    /// Their pipeline cannot be made for this format: the picture is shown without them.
    no_filters: Option<DXGI_FORMAT>,
    /// Two views for each list.
    views: ID3D12DescriptorHeap,
    /// The pipelines for each format of a window.
    made: Vec<((DXGI_FORMAT, Draws), ID3D12PipelineState)>,
    /// What the player wants of the picture.
    wanted: fn() -> Wanted,
}

/// A root signature of the present's; `filtered`: its program is given what the filters are, too.
fn signature(device: &ID3D12Device, filtered: bool) -> Result<ID3D12RootSignature, String> {
    let numbers = |register: u32, count: usize| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER1_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: register, Num32BitValues: count as u32, ..Default::default() } },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
    };
    let mut parameters = vec![
        numbers(0, 19),
        // A panel's texels.
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 { Descriptor: D3D12_ROOT_DESCRIPTOR1::default() },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        },
    ];
    if filtered {
        parameters.extend([numbers(1, filters::FINISH), numbers(2, filters::GRADE)]);
    }
    let stretch = [D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MaxLOD: D3D12_FLOAT32_MAX,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        ..Default::default()
    }];
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: parameters.len() as u32,
                pParameters: parameters.as_ptr(),
                NumStaticSamplers: 1,
                pStaticSamplers: stretch.as_ptr(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
            },
        },
    };
    // SAFETY: descriptions that live for the calls.
    unsafe {
        let mut blob = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None).map_err(err("the present's root signature"))?;
        let blob = blob.ok_or("no root signature for the present")?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes).map_err(err("the present's root signature"))
    }
}

impl Pass {
    fn new(device: &ID3D12Device) -> Result<Pass, String> {
        // SAFETY: a description that lives for the call.
        unsafe {
            let heap = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2 * IN_THE_AIR as u32,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                ..Default::default()
            };
            Ok(Pass {
                signature: signature(device, false)?,
                filters: None,
                no_filters: None,
                views: device.CreateDescriptorHeap(&heap).map_err(err("views for the present"))?,
                made: Vec::new(),
                wanted: Wanted::now,
            })
        }
    }

    /// The root signature that goes with a pipeline.
    fn signature_of(&mut self, device: &ID3D12Device, draws: Draws) -> Result<ID3D12RootSignature, String> {
        if draws != Draws::Filtered {
            return Ok(self.signature.clone());
        }
        if self.filters.is_none() {
            self.filters = Some(signature(device, true)?);
        }
        self.filters.clone().ok_or_else(|| "no root signature for the filters".into())
    }

    /// Whether there is what draws the filters into a window of `format`.
    fn has_filters(&mut self, device: &ID3D12Device, format: DXGI_FORMAT) -> bool {
        if self.no_filters == Some(format) {
            return false;
        }
        let made = self.pipeline(device, format, Draws::Filtered);
        if let Err(why) = &made {
            tracing::warn!("PC renderer: the picture is shown without its filters: {why}");
            self.no_filters = Some(format);
        }
        made.is_ok()
    }

    fn pipeline(&mut self, device: &ID3D12Device, format: DXGI_FORMAT, draws: Draws) -> Result<ID3D12PipelineState, String> {
        if let Some((_, p)) = self.made.iter().find(|(of, _)| *of == (format, draws)) {
            return Ok(p.clone());
        }
        let signature = self.signature_of(device, draws)?;
        let code = |c: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: c.as_ptr().cast(), BytecodeLength: c.len() };
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(signature)),
            VS: code(CORNER),
            PS: code(match draws {
                Draws::Picture => TEXEL,
                Draws::Filtered => FINISHED,
                Draws::Pane => PANE,
            }),
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, ..Default::default() },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        desc.RTVFormats[0] = format;
        let blend = &mut desc.BlendState.RenderTarget[0];
        blend.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        if draws == Draws::Pane {
            // (Its colours are multiplied by how much it covers.)
            blend.BlendEnable = true.into();
            (blend.SrcBlend, blend.DestBlend, blend.BlendOp) = (D3D12_BLEND_ONE, D3D12_BLEND_INV_SRC_ALPHA, D3D12_BLEND_OP_ADD);
            (blend.SrcBlendAlpha, blend.DestBlendAlpha, blend.BlendOpAlpha) = (D3D12_BLEND_ZERO, D3D12_BLEND_ONE, D3D12_BLEND_OP_ADD);
        }
        // SAFETY: a description that lives for the call, with programs of ours.
        let made = unsafe { device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc) };
        // SAFETY: the reference it took above, once.
        unsafe { ManuallyDrop::drop(&mut desc.pRootSignature) };
        let made = made.map_err(err("the present's pipeline"))?;
        self.made.push(((format, draws), made.clone()));
        Ok(made)
    }

    /// Lays a panel over what [`Self::draw`] has drawn; its texels are at `sheet` for the card. `white`: as [`Laid::white`].
    ///
    /// # Safety
    /// The list [`Self::draw`] was called with last, still open; the sheet lives until it has run.
    unsafe fn lay(
        &mut self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList7,
        format: DXGI_FORMAT,
        pane: &Pane,
        sheet: u64,
        white: f32,
    ) -> Result<(), String> {
        let pipeline = self.pipeline(device, format, Draws::Pane)?;
        let ([x, y], [width, height]) = (pane.at, pane.size);
        let constants = [x, y, width, height, white.to_bits()];
        let room = RECT { left: x as i32, top: y as i32, right: (x + width) as i32, bottom: (y + height) as i32 };
        // SAFETY: the caller's.
        unsafe {
            list.SetPipelineState(&pipeline);
            list.SetGraphicsRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
            list.SetGraphicsRootShaderResourceView(1, sheet);
            list.RSSetScissorRects(&[room]);
            list.DrawInstanced(3, 1, 0, 0);
        }
        Ok(())
    }

    /// Draws it, a picture of the size `picture`, into `target`, a buffer as `canvas` says and of `format`. `n`: the list's place. `shown`: the window shows
    /// this one (what is only for Streamline says nothing of where the interface is).
    ///
    /// # Safety
    /// An open list; the pictures lie as the renderer leaves them (`layouts.rs`), and live until it has run.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw(
        &mut self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList7,
        n: u32,
        target: D3D12_CPU_DESCRIPTOR_HANDLE,
        canvas: Canvas,
        picture: [u32; 2],
        format: DXGI_FORMAT,
        laid: &Laid,
        shown: bool,
    ) -> Result<(), String> {
        const COVERED: u32 = 1;
        const UNDER_IS_PLAIN: u32 = 2;
        const OVER_IS_PLAIN: u32 = 4;
        let wanted = (self.wanted)();
        let filters = wanted.filters.as_ref().map(|f| f.of(picture, canvas.picture, laid.white, wanted.tint(laid.white > 0.0)));
        // (Its pipeline is made once: a moment at the first picture that has one on.)
        let filters = filters.filter(|_| self.has_filters(device, format));
        let draws = if filters.is_some() { Draws::Filtered } else { Draws::Picture };
        let (pipeline, signature) = (self.pipeline(device, format, draws)?, self.signature_of(device, draws)?);
        let slot = 2 * (n % IN_THE_AIR as u32);
        // SAFETY: the caller's; the slots are this list's alone.
        unsafe {
            let first = self.views.GetCPUDescriptorHandleForHeapStart().ptr;
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            for (i, part) in [Some(&laid.under), laid.over.as_ref()].into_iter().enumerate() {
                let Some(part) = part else { continue };
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: part.format,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
                };
                let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: first + step * (slot as usize + i) };
                device.CreateShaderResourceView(part.texture, Some(&desc), at);
            }
            let bright = laid.white > 0.0;
            let mut what = 0;
            if bright && !laid.under.bright {
                what |= UNDER_IS_PLAIN;
            }
            if let Some(over) = &laid.over {
                what |= COVERED | if bright && !over.bright { OVER_IS_PLAIN } else { 0 };
            }
            let size = canvas.picture;
            let own = laid.over.as_ref().map_or(size, |over| {
                let desc = over.texture.GetDesc();
                [desc.Width as u32, desc.Height]
            });
            let places = wanted.places(size, own);
            if shown && laid.over.is_some() && crate::engine::budget::wide() {
                static FIRST_OVERLAY: std::sync::Once = std::sync::Once::new();
                FIRST_OVERLAY.call_once(|| {
                    tracing::info!("Ultrawide: actual output {}x{} interface {}x{} fit={}", size[0], size[1], own[0], own[1], places[0]);
                });
            }
            if shown {
                clancy_native_input::interface_at(canvas.interface(places[0]));
            }
            let [fit, radar, edge] = places.map(f32::to_bits);
            let [left, top] = canvas.at.map(|n| (n as f32).to_bits());
            // (Only beside an interface there is something to make black.)
            let beside = if places[0] < 1.0 && laid.over.is_some() { canvas::beside() } else { 0.0 };
            let by = picture[0] as f32 / size[0] as f32;
            let [width, height] = size.map(|n| (n as f32).to_bits());
            let [red, green, blue] = wanted.tint(bright).map(f32::to_bits);
            let lift = wanted.lift.to_bits();
            #[rustfmt::skip]
            let constants = [
                slot, slot + 1, what, laid.white.to_bits(),
                width, height, wanted.times().to_bits(), fit,
                radar, edge, left, top,
                by.to_bits(), beside.to_bits(), lift, 0,
                red, green, blue,
            ];
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetGraphicsRootSignature(&signature);
            list.SetPipelineState(&pipeline);
            list.SetGraphicsRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
            if let Some(given) = &filters {
                list.SetGraphicsRoot32BitConstants(2, given.finish.len() as u32, given.finish.as_ptr().cast(), 0);
                list.SetGraphicsRoot32BitConstants(3, given.grade.len() as u32, given.grade.as_ptr().cast(), 0);
            }
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.RSSetViewports(&[D3D12_VIEWPORT { Width: canvas.size[0] as f32, Height: canvas.size[1] as f32, MaxDepth: 1.0, ..Default::default() }]);
            list.RSSetScissorRects(&[RECT { right: canvas.size[0] as i32, bottom: canvas.size[1] as i32, ..Default::default() }]);
            list.OMSetRenderTargets(1, Some(&target), false, None);
            list.DrawInstanced(3, 1, 0, 0);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Pictures of the window for the test scenes
// ---------------------------------------------------------------------------

/// For whoever asked for one ([`pictures`]).
pub(super) struct Asked;

impl Shots for Asked {
    fn wants(&self, frame: u64) -> bool {
        pictures::wanted(frame)
    }

    fn take(&self, frame: u64, shot: Shot) {
        let [width, height] = shot.size.map(|n| n as usize);
        let order = if shot.format == DXGI_FORMAT_B8G8R8A8_UNORM { [2, 1, 0] } else { [0, 1, 2] };
        let texels = plain(&shot).map(|rows| {
            let rows = rows.chunks(shot.pitch).take(height).flat_map(|row| row[..4 * width].chunks_exact(4));
            rows.flat_map(|t| order.map(|c| t[c])).collect()
        });
        let why = || format!("a picture of format {} is not written down", shot.format.0);
        pictures::give(frame, texels.map(|texels| (shot.size, texels)).ok_or_else(why));
    }
}

/// The picture with eight bits a colour, as an ordinary screen would show it.
fn plain(shot: &Shot) -> Option<Vec<u8>> {
    plain_up_to(shot, brightest(shot))
}

/// How bright a picture for a screen in HDR gets, as so many times white, leaving out the few brightest places (the sun, sparks). 1: not above white.
fn brightest(shot: &Shot) -> f64 {
    // (Of every 17th texel. More than this much has to share what is left below white with everything else.)
    const MOST: f64 = 6.0;
    if shot.white <= 0.0 || shot.format != DXGI_FORMAT_R10G10B10A2_UNORM {
        return 1.0;
    }
    let row = 4 * shot.size[0] as usize;
    let texels = shot.rows.chunks(shot.pitch).take(shot.size[1] as usize).flat_map(|r| r[..row].chunks_exact(4));
    let mut all: Vec<f64> = texels.step_by(17).map(|w| most(light(tenths(w), f64::from(shot.white)))).collect();
    if all.is_empty() {
        return 1.0;
    }
    let at = (all.len() - 1) * 995 / 1000;
    all.select_nth_unstable_by(at, f64::total_cmp).1.clamp(1.0, MOST)
}

/// A texel of ten bits a colour, each from 0 to 1.
fn tenths(w: &[u8]) -> [f64; 3] {
    let w = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
    [w & 1023, w >> 10 & 1023, w >> 20 & 1023].map(|c| f64::from(c) / 1023.0)
}

fn most(c: [f64; 3]) -> f64 {
    c.into_iter().fold(0.0, f64::max)
}

/// As [`plain`]; `top`: so many times white is what comes out as white ([`dimmed`]).
fn plain_up_to(shot: &Shot, top: f64) -> Option<Vec<u8>> {
    match shot.format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM => Some(shot.rows.clone()),
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            let word = |w: &[u8]| {
                let c = tenths(w);
                let [r, g, b] = if shot.white > 0.0 { dimmed(c, f64::from(shot.white), top) } else { c }.map(|c| (c * 255.0).round() as u8);
                [r, g, b, 255]
            };
            Some(shot.rows.chunks_exact(4).flat_map(word).collect())
        }
        _ => None,
    }
}

/// A colour for a screen in HDR as an ordinary one shows it, where white is `white` nits. What is brighter than that has no place there: for a picture
/// that gets `top` times as bright, all above half of white moves closer together, so that sky and water by day are not one white. The three colours
/// go together, or bright ones would change theirs. With a `top` of 1 all is as it was, and what is brighter is white.
fn dimmed(c: [f64; 3], white: f64, top: f64) -> [f64; 3] {
    const FROM: f64 = 0.5;
    let c = light(c, white);
    let bright = most(c);
    let less = if bright > FROM && top > 1.0 { (bright / FROM).powf(FROM.recip().ln() / (top / FROM).ln() - 1.0) } else { 1.0 };
    c.map(|c| (c * less).clamp(0.0, 1.0).powf(1.0 / 2.2))
}

/// How much light a colour for a screen in HDR is, as so many times white (`white` nits), in the colours of an ordinary one. (Those it has not are below 0.)
fn light(c: [f64; 3], white: f64) -> [f64; 3] {
    let nits = c.map(|c| {
        let p = c.powf(1.0 / 78.84375);
        10000.0 * ((p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p)).powf(1.0 / 0.1593017578125)
    });
    // BT.2020 to BT.709.
    const NARROW: [[f64; 3]; 3] = [[1.6604910, -0.5876411, -0.0728499], [-0.1245505, 1.1328999, -0.0083494], [-0.0181508, -0.1005789, 1.1187297]];
    NARROW.map(|row| row.iter().zip(nits).map(|(m, n)| m * n).sum::<f64>() / white)
}

#[cfg(test)]
#[path = "screen_tests.rs"]
mod tests;
