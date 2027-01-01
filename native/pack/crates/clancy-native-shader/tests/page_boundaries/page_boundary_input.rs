//! Synthetic console compute container for the page-directory tests.

fn write_word(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_qword(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// Packages GFX10 instructions and one four-DWORD root-constants parameter
/// (input and output guest addresses) using the layouts in `native.rs`.
pub(crate) fn boundary_container(
    code: &[u32],
    vgprs: u16,
    rsrc2: u32,
    threads: [u32; 3],
) -> Vec<u8> {
    container_of(code, vgprs, rsrc2, threads, &[[0, 0, 4, 0, 0]], &[]) // s[0:3].
}

/// The same with any root layout and list of used resources, as `native.rs` has their entries.
pub(crate) fn container_of(
    code: &[u32],
    vgprs: u16,
    rsrc2: u32,
    threads: [u32; 3],
    layout: &[[u32; 5]],
    used: &[[u32; 5]],
) -> Vec<u8> {
    let mut stage_data = vec![0; 0x34];
    write_word(&mut stage_data, 0x24, rsrc2);
    for (axis, size) in threads.into_iter().enumerate() {
        write_word(&mut stage_data, 0x28 + 4 * axis, size);
    }
    packaged(0x50066, 0x60, code, vgprs, &stage_data, layout, used) // Compute SM 6.6.
}

/// A pixel program in the same way, which is handed its pixel's place in v0 and v1 and writes one target. Without the signatures.
#[allow(dead_code)]
pub(crate) fn pixel_container_of(code: &[u32], vgprs: u16, layout: &[[u32; 5]], used: &[[u32; 5]]) -> Vec<u8> {
    const PATCHES: usize = 0x14c;
    const PATCH: usize = 4 + 10 * 10 * 4;
    let mut stage_data = vec![0; PATCHES + 8 * PATCH];
    write_word(&mut stage_data, 0x134, 0x300); // The place's x and y.
    write_word(&mut stage_data, 0x13c, 0xf);
    for target in 0..8 {
        write_word(&mut stage_data, PATCHES + target * PATCH, u32::MAX);
    }
    packaged(0x66, 0x30, code, vgprs, &stage_data, layout, used) // Pixel SM 6.6.
}

/// `slot`: where the stage's record is named; `model`: the stage and the shader model, as DXIL has them.
fn packaged(model: u32, slot: usize, code: &[u32], vgprs: u16, stage_data: &[u8], layout: &[[u32; 5]], used: &[[u32; 5]]) -> Vec<u8> {
    const RECORD: usize = 0x68;
    const STAGE_DATA: usize = RECORD + 0x54;
    let root_layout = STAGE_DATA + stage_data.len();
    let used_at = root_layout + 20 * layout.len();
    let code_at = used_at + 20 * used.len();

    let mut payload = vec![0; root_layout];
    write_qword(&mut payload, 0, 6);
    for none in [0x08, 0x10, 0x18, 0x20, 0x28, 0x30, 0x48, 0x60] {
        write_qword(&mut payload, none, 0xDEAD_BEEF_DEAD_BEEF);
    }
    write_qword(&mut payload, slot, RECORD as u64);
    write_qword(&mut payload, RECORD, code_at as u64);
    write_qword(&mut payload, RECORD + 8, (code.len() * 4) as u64);
    write_word(&mut payload, RECORD + 0x14, 1 << 5); // Wave32.
    write_qword(&mut payload, RECORD + 0x28, root_layout as u64);
    write_qword(&mut payload, RECORD + 0x30, used_at as u64);
    write_word(&mut payload, RECORD + 0x38, layout.len() as u32);
    write_word(&mut payload, RECORD + 0x3c, used.len() as u32);
    write_word(&mut payload, RECORD + 0x50, u32::from(vgprs));
    payload[STAGE_DATA..].copy_from_slice(stage_data);
    payload.extend(layout.iter().chain(used).flatten().flat_map(|word| word.to_le_bytes()));
    payload.extend(code.iter().flat_map(|word| word.to_le_bytes()));

    let mut fssm = b"FSSM".to_vec();
    fssm.extend(0x101_u32.to_le_bytes());
    fssm.extend((payload.len() as u64).to_le_bytes());
    fssm.extend(payload);
    let mut compressed = vec![0; zlib_rs::compress_bound(fssm.len())];
    let (packed, status) = zlib_rs::compress_slice(&mut compressed, &fssm, Default::default());
    assert_eq!(status, zlib_rs::ReturnCode::Ok);

    const DXIL_PART: usize = 36;
    const PART_DATA: usize = DXIL_PART + 8;
    const XDAT: usize = PART_DATA + 24;
    const NATIVE_BLOB: usize = XDAT + 24;

    let mut container = vec![0; NATIVE_BLOB];
    container[..4].copy_from_slice(b"DXBC");
    write_word(&mut container, 20, 1); // Container version.
    write_word(&mut container, 28, 1);
    write_word(&mut container, 32, DXIL_PART as u32);
    container[DXIL_PART..DXIL_PART + 4].copy_from_slice(b"DXIL");
    write_word(&mut container, PART_DATA, model);
    container[PART_DATA + 8..PART_DATA + 12].copy_from_slice(b"DXIL");
    write_word(&mut container, PART_DATA + 12, 0x106);
    container[XDAT..XDAT + 4].copy_from_slice(b"XDAT");
    write_word(&mut container, XDAT + 4, 1);
    write_word(&mut container, XDAT + 8, 0x24);
    write_word(&mut container, XDAT + 12, 0x0d); // Native code.
    write_word(&mut container, XDAT + 16, (NATIVE_BLOB - PART_DATA) as u32);
    write_word(&mut container, XDAT + 20, (24 + packed.len()) as u32);
    container.extend(b"XBCH");
    container.extend(3_u32.to_le_bytes());
    container.extend((packed.len() as u64).to_le_bytes());
    container.extend((fssm.len() as u64).to_le_bytes());
    container.extend_from_slice(packed);

    let size = container.len().next_multiple_of(4);
    container.resize(size, 0);
    write_word(&mut container, 24, size as u32);
    write_word(&mut container, DXIL_PART + 4, (size - PART_DATA) as u32);
    write_word(
        &mut container,
        PART_DATA + 4,
        ((size - PART_DATA) / 4) as u32,
    );
    container
}
