//! Broken texels, on the card.
use super::super::testgpu::{Gpu, committed};
use super::super::textures::Textures;
use super::*;

const SIZE: [u32; 2] = [32, 16];
const PITCH: u32 = 256;

fn made(all: &Textures, object: usize, format: u32) -> Arc<Tex> {
    all.of(object, &[3, 0, 0, 0, SIZE[0], 0, SIZE[1], 1 | 1 << 16, format, 1, 0, 0, 5, 0]).unwrap()
}

fn fill<const N: usize>(gpu: &Gpu, tex: &ID3D12Resource, format: DXGI_FORMAT, texel: impl Fn(u32, u32) -> [u8; N]) {
    let mut rows = vec![0u8; (PITCH * SIZE[1]) as usize];
    for y in 0..SIZE[1] {
        for x in 0..SIZE[0] {
            let at = (y * PITCH) as usize + x as usize * N;
            rows[at..at + N].copy_from_slice(&texel(x, y));
        }
    }
    let buffer = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, rows.len() as u64, D3D12_RESOURCE_FLAG_NONE);
    gpu.write_buffer(&buffer, 0, &rows);
    gpu.copy_rows(tex, &buffer, format, SIZE, PITCH, true);
}

fn read(gpu: &Gpu, tex: &ID3D12Resource, format: DXGI_FORMAT) -> Vec<u8> {
    let buffer = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, (PITCH * SIZE[1]).into(), D3D12_RESOURCE_FLAG_NONE);
    gpu.copy_rows(tex, &buffer, format, SIZE, PITCH, false);
    gpu.read_buffer(&buffer, 0, (PITCH * SIZE[1]).into())
}

const ONE: u16 = 0x3c00;
const TWO: u16 = 0x4000;
const NONE: u16 = 0x7e00;
const ENDLESS: u16 = 0x7c00;

fn four(v: [u16; 4]) -> [u8; 8] {
    let mut bytes = [0; 8];
    bytes.chunks_exact_mut(2).zip(v).for_each(|(b, v)| b.copy_from_slice(&v.to_le_bytes()));
    bytes
}

#[test]
fn a_broken_texel_takes_those_around_it_and_a_broken_movement_is_none() {
    let Some(gpu) = Gpu::get() else { return };
    let all = Textures::new(&gpu.device).unwrap();
    let (color, vectors) = (made(&all, 0x100, 10), made(&all, 0x200, 34));
    // One broken among ones with a single bright one beside it, one below nought, and a whole broken corner.
    let texel = |x, y| match (x, y) {
        (10, 8) => four([NONE, ONE, ONE, ONE]),
        (11, 8) => four([TWO, TWO, TWO, ONE]),
        (20, 8) => four([0xbc00, ONE, ONE, ONE]),
        (24.., 0..8) => four([ENDLESS; 4]),
        _ => four([ONE; 4]),
    };
    fill(&gpu, &color.resource, DXGI_FORMAT_R16G16B16A16_FLOAT, texel);
    fill(&gpu, &vectors.resource, DXGI_FORMAT_R16G16_FLOAT, |x, _| if x == 3 { [0, 0x7e, 0, 0xbc] } else { [0, 0xbc, 0, 0x3c] });
    let mut copies = [None, None];
    gpu.run(|l| copies = record(&gpu.device, l, [(&color, SIZE), (&vectors, SIZE)]));
    let [Some(clean), Some(moved)] = copies else { panic!("no copies") };
    let (clean, moved) = (read(&gpu, &clean, DXGI_FORMAT_R16G16B16A16_FLOAT), read(&gpu, &moved, DXGI_FORMAT_R16G16_FLOAT));
    let at = |x: u32, y: u32| -> [u16; 3] { std::array::from_fn(|i| u16::from_le_bytes([clean[(y * PITCH + 8 * x) as usize + 2 * i], clean[(y * PITCH + 8 * x) as usize + 2 * i + 1]])) };
    // (The mean of ones, as near to one as the card divides.)
    let near = |v: [u16; 3]| v.iter().all(|v| v.abs_diff(ONE) <= 1);
    assert!(near(at(10, 8)), "{:x?}", at(10, 8));
    assert_eq!((at(11, 8), at(20, 8), at(5, 5)), ([TWO; 3], [0xbc00, ONE, ONE], [ONE; 3]), "a sound one stays, one below nought too");
    // (Too far inside for the ones around it.)
    assert!(at(31, 0) == [0; 3] && near(at(24, 4)), "{:x?}", at(24, 4));
    assert_eq!((&moved[12..16], &moved[16..20]), (&[0, 0, 0, 0xbc][..], &[0, 0xbc, 0, 0x3c][..]));
    assert!(gpu.complaints().is_empty(), "{:?}", gpu.complaints());
}

#[test]
fn color_flags_set_non_negative_bit_only_when_requested() {
    assert_eq!(color_flags(false), 2);
    assert_eq!(color_flags(true), 3);
}

#[test]
fn clamping_negative_color_keeps_negative_motion_vectors() {
    let Some(gpu) = Gpu::get() else { return };
    let all = Textures::new(&gpu.device).unwrap();
    let (color, vectors) = (made(&all, 0x300, 10), made(&all, 0x400, 34));
    fill(&gpu, &color.resource, DXGI_FORMAT_R16G16B16A16_FLOAT, |x, y| {
        if (x, y) == (4, 4) { four([0xbc00, ONE, 0xbc00, ONE]) } else { four([ONE; 4]) }
    });
    fill(&gpu, &vectors.resource, DXGI_FORMAT_R16G16_FLOAT, |_, _| [0, 0xbc, 0, 0x3c]);
    let mut copies = [None, None];
    gpu.run(|l| copies = record_with(&gpu.device, l, [(&color, SIZE), (&vectors, SIZE)], true));
    let [Some(clean), Some(moved)] = copies else { panic!("no copies") };
    let (clean, moved) = (read(&gpu, &clean, DXGI_FORMAT_R16G16B16A16_FLOAT), read(&gpu, &moved, DXGI_FORMAT_R16G16_FLOAT));
    let at = |x: u32, y: u32| -> [u16; 3] {
        std::array::from_fn(|i| u16::from_le_bytes([clean[(y * PITCH + 8 * x) as usize + 2 * i], clean[(y * PITCH + 8 * x) as usize + 2 * i + 1]]))
    };
    assert_eq!(at(4, 4), [0, ONE, 0]);
    assert_eq!(&moved[0..4], &[0, 0xbc, 0, 0x3c][..]);
    assert!(gpu.complaints().is_empty(), "{:?}", gpu.complaints());
}
