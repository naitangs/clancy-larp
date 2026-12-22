//! CLANCY_PHOTO_DUMP=<folder>: the phone photo's readback block, written
//! as the photo readers find it (diagnostics builds only; off unless set).
//!
//! The photo readers (`crate::copyback` `linear_layout_init`) read the
//! readback item's block, the copy of the picture's texture the card made.
//! With the variable set, the first of the three readers of each picture
//! writes the block to the folder before it reads it: the rows as they lie
//! (`<n>-<w>x<h>-f<format>-p<pitch>.bin`, `rows * pitch` bytes) and, for
//! an R8G8B8A8 picture, a 32-bit BMP of the texels. One picture is written
//! once whatever number of readers reads it (by its bytes' hash). A line in
//! the log says, per 8x8 cell of the picture, how many hold any texel that
//! is not zero and how many hold such texels in their top four rows only:
//! a picture whose cells are mostly the second kind is the card's own data
//! read raw, not a picture.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

/// The folder of CLANCY_PHOTO_DUMP, if set, in a diagnostics build (a
/// plain release build never writes the dump). Read once, said once.
pub(crate) fn folder() -> Option<&'static PathBuf> {
    if !cfg!(feature = "diagnostics") {
        return None;
    }
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOLDER
        .get_or_init(|| {
            let folder = std::env::var_os("CLANCY_PHOTO_DUMP")
                .filter(|v| !v.to_string_lossy().trim().is_empty())
                .map(PathBuf::from);
            if let Some(f) = &folder {
                tracing::info!(folder = %f.display(), "copies back: the phone photo's readback block is written as the readers find it (CLANCY_PHOTO_DUMP)");
            }
            folder
        })
        .as_ref()
}

/// DXGI R8G8B8A8_UNORM, the picture's format.
const RGBA8: u8 = 0x1C;

/// A top-down 32-bit BMP of `width` x `height` R8G8B8A8 texels whose rows
/// lie `pitch` bytes apart in `data`. `None` if `data` is too short or the
/// size does not fit a BMP.
pub(crate) fn bmp_rgba8(width: u32, height: u32, pitch: usize, data: &[u8]) -> Option<Vec<u8>> {
    let row = (width as usize).checked_mul(4)?;
    if width == 0 || height == 0 || pitch < row {
        return None;
    }
    let need = pitch.checked_mul(height as usize - 1)?.checked_add(row)?;
    if data.len() < need {
        return None;
    }
    let pixels = row.checked_mul(height as usize)?;
    let size = u32::try_from(pixels.checked_add(54)?).ok()?;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&i32::try_from(width).ok()?.to_le_bytes());
    // Negative: rows top to bottom.
    out.extend_from_slice(&(-i32::try_from(height).ok()?).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&u32::try_from(pixels).ok()?.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for y in 0..height as usize {
        for texel in data[y * pitch..y * pitch + row].chunks_exact(4) {
            out.extend_from_slice(&[texel[2], texel[1], texel[0], texel[3]]);
        }
    }
    Some(out)
}

/// Of the whole 8x8 cells of a `width` x `height` picture of `bytes`-wide
/// texels, rows `pitch` apart in `data`: how many there are, how many hold
/// a byte that is not zero, and how many of those hold all of them in
/// their top four rows. `None` if `data` is too short.
pub(crate) fn cell_counts(width: u32, height: u32, bytes: usize, pitch: usize, data: &[u8]) -> Option<[u64; 3]> {
    let (cw, ch) = (width as usize / 8, height as usize / 8);
    if cw == 0 || ch == 0 || bytes == 0 {
        return Some([0; 3]);
    }
    let need = pitch.checked_mul(ch * 8 - 1)?.checked_add(cw * 8 * bytes)?;
    if data.len() < need || pitch < cw * 8 * bytes {
        return None;
    }
    let mut counts = [0u64; 3];
    for cy in 0..ch {
        for cx in 0..cw {
            let any = |rows: std::ops::Range<usize>| {
                rows.into_iter().any(|r| {
                    let at = (cy * 8 + r) * pitch + cx * 8 * bytes;
                    data[at..at + 8 * bytes].iter().any(|&b| b != 0)
                })
            };
            counts[0] += 1;
            let (top, bottom) = (any(0..4), any(4..8));
            if top || bottom {
                counts[1] += 1;
            }
            if top && !bottom {
                counts[2] += 1;
            }
        }
    }
    Some(counts)
}

/// The hashes of the blocks written, so each picture is written once.
static WRITTEN: Mutex<Vec<[u8; 32]>> = Mutex::new(Vec::new());
static NEXT: AtomicU32 = AtomicU32::new(0);

/// Writes the picture of `width` x `height`, DXGI `format`, whose rows lie
/// `pitch` bytes apart in `rows` rows at `block`, to the folder (once per
/// content).
///
/// # Safety
/// `block` is readable for `pitch * rows` bytes.
pub(crate) unsafe fn dump(folder: &std::path::Path, block: usize, width: u32, height: u32, format: u8, pitch: u32, rows: u32) {
    let Some(len) = (pitch as usize).checked_mul(rows as usize).filter(|&n| n > 0 && block != 0) else {
        return;
    };
    // SAFETY: by the caller.
    let data = unsafe { std::slice::from_raw_parts(block as *const u8, len) };
    let hash = *blake3::hash(data).as_bytes();
    {
        let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
        if written.contains(&hash) {
            return;
        }
        written.push(hash);
    }
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let stem = format!("{n:03}-{width}x{height}-f{format:#04x}-p{pitch}");
    let _ = std::fs::create_dir_all(folder);
    let raw = folder.join(format!("{stem}.bin"));
    if let Err(e) = std::fs::write(&raw, data) {
        tracing::warn!(path = %raw.display(), "copies back: the phone photo's block not written: {e}");
        return;
    }
    let counts = (format == RGBA8).then(|| cell_counts(width, height, 4, pitch as usize, data)).flatten();
    if format == RGBA8
        && let Some(bmp) = bmp_rgba8(width, height, pitch as usize, data)
    {
        let path = folder.join(format!("{stem}.bmp"));
        if let Err(e) = std::fs::write(&path, bmp) {
            tracing::warn!(path = %path.display(), "copies back: the phone photo's picture not written: {e}");
        }
    }
    tracing::info!(
        path = %raw.display(),
        "copies back: the phone photo's block written ({width}x{height} format {format:#x}, rows {pitch} bytes apart); \
         8x8 cells [all, with a texel not zero, with those in their top four rows only]: {counts:?}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bmp_holds_the_texels_top_down_in_bgra() {
        // 2x2 texels, rows 12 bytes apart (4 bytes of padding each).
        let data = [
            1, 2, 3, 4, 5, 6, 7, 8, 0xEE, 0xEE, 0xEE, 0xEE, //
            9, 10, 11, 12, 13, 14, 15, 16,
        ];
        let bmp = bmp_rgba8(2, 2, 12, &data).expect("a picture");
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(u32::from_le_bytes(bmp[2..6].try_into().unwrap()) as usize, bmp.len());
        assert_eq!(bmp.len(), 54 + 16);
        assert_eq!(i32::from_le_bytes(bmp[18..22].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(bmp[22..26].try_into().unwrap()), -2);
        assert_eq!(u16::from_le_bytes(bmp[28..30].try_into().unwrap()), 32);
        assert_eq!(&bmp[54..], &[3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16]);
    }

    #[test]
    fn a_bmp_of_too_few_bytes_or_a_short_pitch_is_none() {
        assert!(bmp_rgba8(2, 2, 12, &[0; 19]).is_none());
        assert!(bmp_rgba8(2, 2, 7, &[0; 64]).is_none());
        assert!(bmp_rgba8(0, 2, 8, &[0; 64]).is_none());
        assert!(bmp_rgba8(2, 0, 8, &[0; 64]).is_none());
    }

    #[test]
    fn cells_are_counted_by_where_their_texels_are() {
        // 16x8 texels of one byte, rows 16 apart: two cells.
        let mut data = [0u8; 128];
        assert_eq!(cell_counts(16, 8, 1, 16, &data), Some([2, 0, 0]));
        // The first cell: a byte in its top rows only.
        data[3 * 16 + 2] = 1;
        assert_eq!(cell_counts(16, 8, 1, 16, &data), Some([2, 1, 1]));
        // The second: one in its bottom rows.
        data[5 * 16 + 9] = 1;
        assert_eq!(cell_counts(16, 8, 1, 16, &data), Some([2, 2, 1]));
        // Too few bytes.
        assert_eq!(cell_counts(16, 8, 1, 16, &data[..100]), None);
        // A picture smaller than a cell has none.
        assert_eq!(cell_counts(4, 4, 4, 16, &data), Some([0; 3]));
    }
}
