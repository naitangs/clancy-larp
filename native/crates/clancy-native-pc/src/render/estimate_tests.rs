//! The light estimate behind programs of the tests' that have the sums of the engine's.
use clancy_native_game::settings::Light;

use super::super::super::records;
use super::super::estimate::{ROLES, Role, Wanted, set};
use super::*;

const SCENE: u8 = 0;
const WRITTEN: u8 = 1;
const SIZE: u32 = 8;

const KEEPS: &str = "RWTexture2D<float3> o : register(u0, space2);
    [numthreads(8, 8, 1)] void main(uint2 p : SV_DispatchThreadID) { o[p] = float3(2, 1, 0.5); }";
const RESOLVES: &str = "RWTexture2D<uint> o : register(u0, space2); Texture2D<float> depth : register(t0, space2);
    [numthreads(8, 8, 1)] void main(uint2 p : SV_DispatchThreadID) { o[p] = depth[p] < 0 ? 1 : 0x12345678; }";
/// The same as a program of ours has it that takes the depth from the heap by its number: nothing of it is at a register.
const RESOLVES_BY_NUMBER: &str = "RWTexture2D<uint> o : register(u0, space2);
    [numthreads(8, 8, 1)] void main(uint2 p : SV_DispatchThreadID) { o[p] = 0x12345678; }";
const MISSES: &str = "RWTexture2D<float3> o : register(u0, space2);
    [numthreads(8, 8, 1)] void main(uint2 p : SV_DispatchThreadID) { o[p] = 1; }";
const AIR: &str = "RWTexture3D<float3> o : register(u0, space2);
    [numthreads(8, 8, 8)] void main(uint3 p : SV_DispatchThreadID) { o[p] = 100; }";
const NOTHING: &str = "[numthreads(1, 1, 1)] void main() {}";
/// Draws nothing, but has the picture it reads.
const DRAWS_NOTHING: &str = "Texture2D<float4> colours : register(t0, space2);
    float4 main(float4 at : SV_Position) : SV_Target { if (colours[uint2(at.xy)].x < 2) discard; return 1; }";
const SHOWS: &str = "Texture2D<uint> whole : register(t0, space2); Texture2D<float4> flat : register(t1, space2); Texture3D<float4> deep : register(t2, space2);
    RWByteAddressBuffer o : register(u4, space1);
    [numthreads(8, 8, 1)] void main(uint2 p : SV_DispatchThreadID) {
        uint at = 64 * (p.y * 8 + p.x);
        o.Store(at, whole[p]); o.Store4(at + 16, asuint(flat[p])); o.Store4(at + 32, asuint(deep[uint3(p, 4)])); }";

fn shape(format: u32, flags: u32, deep: u32) -> [u32; 14] {
    [if deep > 1 { 4 } else { 3 }, 0, 0, 0, SIZE, 0, SIZE, deep | 1 << 16, format, 1, 0, 0, flags, 0]
}

/// A desk with a program of each role, and pictures for them.
struct Room {
    d: Desk,
    programs: Vec<usize>,
    /// Of the light's bits, the light, the reflections, the air, the depth: the objects.
    pictures: [usize; 5],
}
const LIGHT_BITS: usize = 0;
const KEPT: usize = 1;
const REFLECTED: usize = 2;
const DEEP: usize = 3;
const FAR: usize = 4;

impl Room {
    fn new(by_number: bool) -> Option<Room> {
        let resolves = if by_number { RESOLVES_BY_NUMBER } else { RESOLVES };
        let sources = [KEEPS, resolves, MISSES, AIR, NOTHING, SHOWS].map(|s| ("cs_6_0", s)).into_iter().chain([("vs_6_0", PLACES), ("ps_6_0", DRAWS_NOTHING)]);
        let code: Vec<_> = sources.map_while(|(profile, s)| compiled(profile, s)).collect();
        let Ok([keeps, resolves, misses, air, nothing, shows, places, draws]) = <[Vec<u8>; 8]>::try_from(code) else { return None };
        let (scene, written) = (u32::from(SCENE), u32::from(WRITTEN));
        let of = |srvs, uavs| Data { srvs, uavs, ..Data::of(COMPUTE) };
        // (Beside the depth such a program names what it writes, and an entry that comes first and shows no depth.)
        let depth = |uavs| match by_number {
            true => Data { slot_views: vec![[scene, 0], [scene, 80], [written, 22]], ..of(vec![], uavs) },
            false => of(vec![[0, scene, 80, 2]], uavs),
        };
        let sums = |role| ROLES.iter().find(|r| r.1 == role).unwrap().0;
        let all = [
            (sums(Role::Keeps), of(vec![], vec![[0, written, 2, 2]]), keeps),
            (sums(Role::Resolves), depth(vec![[0, written, 22, 2]]), resolves),
            (sums(Role::Misses), of(vec![], vec![[0, written, 13, 2]]), misses),
            (sums(Role::Air), of(vec![], vec![[0, written, 4, 4]]), air),
            (sums(Role::Measures), of(vec![], vec![]), nothing),
            (0x60, Data { roots: [vec![], vec![], vec![4]], ..of(vec![[0, scene, 0, 2], [1, scene, 1, 2], [2, scene, 2, 4]], vec![]) }, shows),
        ];
        let mut objects: Vec<Object> = all.iter().map(|p| Object { programs: vec![(5, p.0)], parts: vec![] }).collect();
        let count = objects.len();
        let mut all: Vec<_> = all.into_iter().map(|(sum, data, code)| (sum, 3, 0, data.written(), code)).collect();
        let vertex = Data { words: vec![[0, u32::from(CONSTANTS), FROM_CONSTANTS, 1]], ..Data::of(VERTEX) };
        all.push((0x51, 1, 0, vertex.written(), places));
        for (role, entry) in [(Role::MirrorColours, 73), (Role::MirrorSky, 0)] {
            let sum = sums(role);
            all.push((sum, 2, 0, Data { srvs: vec![[0, scene, entry, 2]], ..Data::of(PIXEL) }.written(), draws.clone()));
            objects.push(drawing(3, sum, false));
        }
        let mut d = Desk::new("estimate", &all, &objects)?;
        d.r.estimate.without_rays.store(true, Relaxed);

        let shapes = [shape(42, UNORDERED, 1), shape(26, UNORDERED, 1), shape(26, UNORDERED, 1), shape(26, UNORDERED, 8), shape(40, DEPTH, 1)];
        let mut pictures = shapes.map(|s| api::plain(s, 0));
        // (What clears look at is the engine's object.)
        let (far, api, _) = d.texture(40, DEPTH, 1, false, 0);
        pictures[FAR] = api;
        put(far + 0x12, 1u16);
        let words = |format: u32, deep: bool, unordered: bool| match (deep, unordered) {
            (false, false) => [format, 4, 0x1688, 0, 0, 1, 0, 0, 0, 0],
            (true, false) => [format, 8, 0x1688, 0, 0, 1, 0, 0, 0, 0],
            (false, true) => [format, 4, 0, 0, 0, 0, 0, 0, 0, 0],
            (true, true) => [format, 8, 0, 0, 8, 0, 0, 0, 0, 0],
        };
        for (i, &object) in pictures.iter().enumerate() {
            let format = if i == FAR { 41 } else { shapes[i][8] };
            for unordered in [false, true].into_iter().take(if i == FAR { 1 } else { 2 }) {
                let slot = 40 + 2 * i as u32 + u32::from(unordered);
                put(d.record(slot), records::of_object(unordered, Name::of(object), Some(&words(format, i == DEEP, unordered)), 0).unwrap());
                // SAFETY: the record written above.
                unsafe { d.r.views.record(slot, d.record(slot) as u64) };
            }
            d.rec.first_use(object, [0xffff; 3], i != FAR);
        }
        // The bytes of two places' light.
        let bytes = api::buffer(RESULTS + 0x8000, 4096);
        put(d.record(60), records::of_object(true, Name::of(bytes), Some(&[39, 1, 0, 0, 28, 0, 0, 0, 1, 0]), 0).unwrap());
        // SAFETY: as above.
        unsafe { d.r.views.record(60, d.record(60) as u64) };

        let scene = d.layout(127, &[(4, 80), (4, 125), (6, 0), (8, 1), (10, 2)], &[], &[]);
        let written = d.layout(23, &[], &[(2, 22), (4, 2), (6, 13), (8, 4), (10, 3)], &[]);
        // (What resolves the light has the camera beside it.)
        let lit = d.layout(28, &[], &[(2, 22)], &[(4, 27)]);
        let programs = (1..=count)
            .map(|object| {
                let p = d.m.take(0x130);
                put(p + 0xe8, [scene, if object == 2 { lit } else { written }]);
                put(p + 0x108, [SCENE, WRITTEN, 0xff, 0xff]);
                put(p + 0x112, [4u8, 1]);
                put(p + 0x120, object);
                p
            })
            .collect();
        for (slot, record) in [(4, 48), (6, 40), (8, 42), (10, 46)] {
            d.bind(0, slot, d.record(record));
        }
        for (slot, record) in [(2, 41), (4, 43), (6, 45), (8, 47), (10, 60)] {
            d.bind(1, slot, d.record(record));
        }
        d.write(CAMERA, &camera_words());
        d.constants(4, CAMERA, 480);
        d.set(Pipe::Compute.values().3, RESULTS);
        // All of the picture at one depth: 0.02 of it, five metres away.
        let tracker = d.m.take(0x200);
        put(tracker + 0x84, 0.02f32);
        let trackers = d.m.of([tracker, tracker]);
        put(d.r.engine.trackers, trackers);
        let deep = d.onto(far, pictures[FAR], true, None);
        d.set(at::DEPTH, deep);
        // SAFETY: the context's thread.
        unsafe { d.rec.clear(0, true, false) };
        d.rec.texture_barrier([4, 6], pictures[FAR], [u32::MAX, 0, 0, 0, 0, 0]);
        Some(Room { d, programs, pictures })
    }

    fn run(&mut self, program: usize, first: u32) {
        self.d.set(Pipe::Compute.values().1, first);
        self.d.set(at::PROGRAM, self.programs[program]);
        self.d.raise(engine::table_bits(0) | engine::table_bits(1));
        // SAFETY: the context is as the engine leaves it before a dispatch, and this is its thread.
        unsafe { self.d.rec.dispatch([1, 1, 1], None) };
    }

    /// The light's bits, and the picture `of`, at a texel in the middle.
    fn shows(&mut self, of: usize) -> (u32, [f32; 3], [f32; 3]) {
        self.d.bind(0, 8, self.d.record(40 + 2 * of as u32));
        for p in &self.pictures[..FAR] {
            self.d.rec.texture_barrier([3, 6], *p, [u32::MAX, 0, 0, 0, 0, 0]);
        }
        self.run(5, 0);
        let all = self.d.results(64 * 16);
        for p in &self.pictures[..FAR] {
            self.d.rec.texture_barrier([6, 3], *p, [u32::MAX, 0, 0, 0, 0, 0]);
        }
        let at = &all[16 * (4 * 8 + 4)..];
        let three = |i: usize| std::array::from_fn(|c| f32::from_bits(at[i + c]));
        (at[0], three(4), three(8))
    }
}

/// A mirror's view: its mask is made from its colours, then its sky is drawn. What is in the picture of its light after that, in a row of it.
fn mirrored(room: &mut Room, colour: u32) -> Vec<u32> {
    let d = &mut room.d;
    let [colours, target] = [colour, 0].map(|_| api::plain(shape(28, TARGET, 1), 0));
    // (Both begin as what the engine clears them to.)
    let tracker = d.m.take(0x200);
    put(d.r.engine.trackers, d.m.of([tracker, tracker]));
    let onto = [colours, target].map(|o| d.onto(0, o, false, None));
    let texture = d.texture(28, TARGET, 1, false, 0).0;
    d.set(at::TARGET_COUNT, 1u32);
    d.set(at::DEPTH, 0usize);
    for (view, value) in [(onto[1], [0f32, 0.0, 0.0, 0.5]), (onto[0], [1.0, 0.5, 0.0, 1.0])] {
        put(view + 8, texture);
        put(tracker + 0x84, value);
        d.set(at::TARGETS, [view, 0]);
        d.raise(engine::TARGETS);
        // SAFETY: the context's thread, as all here.
        unsafe { d.rec.clear(1, false, false) };
    }
    for (slot, object, format) in [(70, colours, colour), (71, target, 28)] {
        put(d.record(slot), records::of_object(false, Name::of(object), Some(&[format, 4, 0x1688, 0, 0, 1, 0, 0, 0, 0]), 0).unwrap());
        // SAFETY: the record written above.
        unsafe { d.r.views.record(slot, d.record(slot) as u64) };
    }
    let whole = [u32::MAX, 0, 0, 0, 0, 0];
    d.rec.texture_barrier([2, 6], colours, whole);

    let table = d.layout(74, &[(12, 73), (12, 0)], &[], &[]);
    let layout = d.m.take(0x90);
    put(layout + 0x30, table);
    put(layout + 0x50, [SCENE, 0xff, 0xff, 0xff]);
    put(layout + 0x56, [CONSTANTS, 2]);
    d.set(at::LAYOUT, layout);
    d.bind(0, 12, d.record(70));
    d.set(Pipe::Graphics.values().1, [0u32, 0.5f32.to_bits()]);
    d.set(at::TARGETS, [onto[1], 0]);
    d.set(at::VIEWPORT, [0f32, 0.0, 8.0, 8.0, 0.0, 1.0]);
    // The mirror takes the left half of its picture.
    d.set(at::SCISSOR, [0i32, 0, 4, 8]);
    d.set(at::TOPOLOGY, 4u8);
    d.write(HIGH, &[-1f32, 1.0, 3.0, 1.0, -1.0, -3.0].map(f32::to_bits));
    d.write(HIGH + 0x100, &[0; 16]);
    let buffers = [(HIGH, 3u32, 8u16), (HIGH + 0x100, 3, 16)].map(|(address, count, stride)| {
        let o = d.m.take(0x40);
        put(o + 0x38, address);
        put(o + 8, count);
        put(o + 0xc, stride);
        o
    });
    d.set(at::VERTEX, buffers);
    d.set(at::VERTEX_COUNT, 2u32);
    d.set(at::VERTEX_PLACE, [8u64, 16]);
    for object in [7usize, 8] {
        let p = d.m.take(0x40);
        put(p + 0x1d, 0x80u8);
        put(p + 0x38, object);
        d.set(at::PIPELINE, p);
        d.raise(engine::PIPELINE | engine::TARGETS | engine::table_bits(0));
        // SAFETY: the context is as the engine leaves it before a draw.
        unsafe { d.rec.draw(Work::Vertices { count: 3, instances: 1, first: 0 }) };
    }
    d.rec.texture_barrier([2, 6], target, whole);
    d.bind(0, 8, d.record(71));
    room.run(5, 0);
    let all = room.d.results(64 * 16);
    (0..8).map(|x| std::array::from_fn::<_, 4, _>(|c| ((f32::from_bits(all[16 * (3 * 8 + x) + 4 + c]) * 255.0).round() as u32) << (8 * c)).iter().sum()).collect()
}

/// The engine's constants of a camera at the world's middle that looks along -z.
const CAMERA: u64 = HIGH + 0x400;
fn camera_words() -> [u32; 120] {
    let mut words = [0f32; 120];
    for at in [0, 32] {
        (0..4).for_each(|i| words[at + 5 * i] = 1.0);
    }
    // (Its near plane at 0.1, and depths that begin at 1 there.)
    (words[16], words[21], words[27], words[30]) = (1.0, 1.0, -1.0, 0.1);
    words.map(f32::to_bits)
}

/// The light in R9G9B9E5.
fn unpacked(v: u32) -> [f32; 3] {
    let by = ((v >> 27) as f32 - 24.0).exp2();
    [0, 9, 18].map(|at| (v >> at & 511) as f32 * by)
}

const USUAL: Wanted = Wanted { share: 0.8, neutral: 0.0, reflections: 0.0, air: 1.0, mirror: 1.0, probes: true };

fn choose(w: Wanted) {
    let of = [(Light::Estimate, w.share), (Light::Neutral, w.neutral), (Light::Reflections, w.reflections), (Light::Air, w.air), (Light::Mirror, w.mirror), (Light::Probes, f32::from(u8::from(w.probes)))];
    of.into_iter().for_each(|(l, v)| set(l, Some(v.into())));
}

/// (All in one test: the choices are the program's, not a renderer's.)
#[test]
fn what_rays_would_find_is_estimated() {
    set(Light::Air, None);
    assert_eq!(Wanted::now(), USUAL, "as it is without a choice");
    let Some(mut room) = Room::new(false) else { return };
    // Off: all is as the engine's programs leave it, but for what rays without a hit reflect.
    choose(Wanted { share: 0.0, ..USUAL });
    (0..5).for_each(|p| room.run(p, 0));
    let (light, reflected, air) = room.shows(REFLECTED);
    assert_eq!((light, reflected, air), (0x1234_5678, [0.0; 3], [100.0; 3]), "{}", room.d.r.line());
    // Of water: that is the sky, which stays.
    room.run(2, 2);
    assert_eq!(room.shows(REFLECTED).1, [1.0; 3]);

    // Before any light is kept the engine's stays; after two frames there is an estimate in its colour, no brighter than the surfaces are.
    choose(USUAL);
    room.run(1, 0);
    assert_eq!(room.shows(LIGHT_BITS).0, 0x1234_5678);
    for _ in 0..3 {
        (0..5).for_each(|p| room.run(p, 0));
        room.d.r.frame();
    }
    let (light, kept, air) = room.shows(KEPT);
    let light = unpacked(light);
    assert_eq!(kept, [2.0, 1.0, 0.5], "the engine's own light is only read");
    assert!(light[0] > 0.2 && light[0] <= 2.0, "{light:?}");
    assert!((light[0] / light[1] - 2.0).abs() < 0.1 && (light[1] / light[2] - 2.0).abs() < 0.1, "{light:?}");
    // The air scatters no more than the light around, which is 1.2 bright.
    assert!(air[0] > 0.5 && air[0] < 1.5, "{air:?}");
    assert_eq!(room.shows(REFLECTED).1, [0.0; 3]);
    // Two places' light was measured: three times the light around at least.
    let half = |v: u32| {
        let v = v & 0xffff;
        (1.0 + (v & 1023) as f32 / 1024.0) * ((v >> 10) as f32 - 15.0).exp2()
    };
    room.run(4, 2);
    let measured = room.d.memory(RESULTS + 0x8000, 14 * 3);
    let want = 2.0 * 0.8 * 3.0 * 3.544_907_7;
    for at in [0, 14] {
        assert!((half(measured[at]) / want - 1.0).abs() < 0.01 && (half(measured[at] >> 16) / want - 0.5).abs() < 0.01, "{:x?}", &measured[at..at + 2]);
    }
    assert_eq!(measured[28..], [0; 14], "a third nobody measured");

    // Without the light by probes their rays are left alone, and the estimate is over the picture as ever.
    assert!(USUAL.follows(Role::Probes) && !Wanted { probes: false, ..USUAL }.follows(Role::Probes));
    assert!(!Wanted { share: 0.0, ..USUAL }.follows(Role::Probes));
    choose(Wanted { probes: false, ..USUAL });
    assert!(!Wanted::now().probes);
    (0..5).for_each(|p| room.run(p, 0));
    let over = unpacked(room.shows(KEPT).0);
    assert!(over.iter().zip(light).all(|(a, b)| (a / b - 1.0).abs() < 0.05), "{over:?} for {light:?}");

    // Half of the light around in the air, and more light with another share.
    choose(Wanted { share: 0.4, air: 0.5, ..USUAL });
    (0..5).for_each(|p| room.run(p, 0));
    let (less, _, thin) = room.shows(KEPT);
    assert!((unpacked(less)[0] / light[0] - 0.5).abs() < 0.05, "{less:x} for {light:?}");
    assert!((thin[0] / air[0] - 0.5).abs() < 0.05, "{thin:?} for {air:?}");
    // The air as the engine has it.
    choose(Wanted { air: 0.0, ..USUAL });
    room.run(3, 0);
    assert_eq!(room.shows(KEPT).2, [100.0; 3]);
    // The same light everywhere.
    choose(Wanted { neutral: 0.3, ..USUAL });
    room.run(1, 0);
    let even = unpacked(room.shows(KEPT).0);
    assert!(even.iter().zip([0.3, 0.294, 0.282]).all(|(a, b)| (a - b).abs() < 0.002), "{even:?}");
    // The estimate in reflections; the depth is not of twice the size here, so it is that of the light around.
    choose(Wanted { reflections: 1.0, ..USUAL });
    room.run(2, 1);
    let seen = room.shows(REFLECTED).1;
    assert!(seen[0] > 0.5 && seen[0] < 2.1 && (seen[0] / seen[1] - 2.0).abs() < 0.1, "{seen:?}");
    // A mirror's view gets a tenth of the light around (2, 1, 0.5) on its colours (1, 0.5, 0), where the mirror is; its alpha stays.
    choose(Wanted { share: 0.1, ..USUAL });
    let lit = mirrored(&mut room, 28);
    let near = |a: u32, b: u32| (0..32).step_by(8).all(|at| (a >> at & 255).abs_diff(b >> at & 255) <= 2);
    assert!(near(lit[1], 0x8000_0633) && near(lit[6], 0x8000_0000), "{lit:08x?} {}", room.d.r.line());
    choose(Wanted { mirror: 0.0, share: 0.1, ..USUAL });
    assert!(mirrored(&mut room, 28).iter().all(|p| near(*p, 0x8000_0000)));
    choose(USUAL);
    room.d.quiet();
    drop(room);

    // The same light where the program has no register for the depth, but takes it by its number.
    let Some(mut room) = Room::new(true) else { return };
    for _ in 0..3 {
        (0..2).for_each(|p| room.run(p, 0));
        room.d.r.frame();
    }
    let by_number = unpacked(room.shows(KEPT).0);
    assert!(by_number.iter().zip(light).all(|(a, b)| (a - b).abs() < 0.02), "{by_number:?} for {light:?}: {}", room.d.r.line());
    room.d.quiet();
}
