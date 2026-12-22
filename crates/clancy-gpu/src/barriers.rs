//! The title's barrier groups and the layer's own waits on host lists.
//!
//! The title records its orderings as barrier groups only (`BarrierX`,
//! `crate::list` `barrier_groups`): PC `D3D12_BARRIER_GROUP`s of buffer and
//! texture barriers, the values PC sync, access and layout constants.
//! Each call goes to the host as one `Barrier` call: its buffer
//! entries as global barriers, one per entry with its four values
//! unchanged (those that order nothing on the host, SyncBefore or
//! SyncAfter NONE, are dropped), and its texture entries as texture
//! barriers on the host textures ([`Read::texture`]). A buffer barrier's
//! resource has no host counterpart: a title buffer's bytes are served by
//! whichever host buffer holds their address (its host copy,
//! `crate::shadow`; the graphics heap's one buffer, `crate::heapfeed`; a
//! piece's buffer, `crate::pieces`), so no one host
//! resource stands for it. The layer's own waits become global barriers
//! that name what follows them ([`Wait`]).
//!
//! # Textures
//!
//! A title texture's host texture is in the layout the title's records
//! state, subresource by subresource, at every point of the order in which
//! the lists are submitted. The title makes that true by itself: it creates
//! the texture with its initial layout (the host texture is made in it,
//! `crate::resource` `hosted`, at its first use or at the first barrier
//! that names it, so that none is recorded without it), records a barrier
//! wherever a use needs another layout, and states a list's first use of a
//! texture in a list of its own that it submits ahead.
//! The layer changes no title texture's
//! layout for a use that mirrors a title command (a draw's targets, a
//! table's views, a copy, a clear, a resolve): the title recorded the
//! layout each needs. A host texture named by enhanced barriers is named by
//! no legacy `ResourceBarrier` (the specification allows the two on one
//! texture only through the common state): a legacy transition of the
//! title's is recorded as the texture barrier it stands for
//! ([`title_transition`]), its other legacy barriers of a texture name no
//! resource (`crate::list` `host_barrier`). The layer's own textures (a
//! depth texture's twins, an object at a loaded handle,
//! `crate::resource::HostTexture::rest`) keep legacy states, and an entry
//! of the title's that names one is not passed.
//!
//! An entry is translated by itself, so the layout before one entry is the
//! layout after the entry before it without the layer keeping any
//! ([`side`]):
//! - SHADER_RESOURCE becomes GENERIC_READ, and an access SHADER_RESOURCE
//!   in a read layout also has COPY_SOURCE, its sync COPY: a texture the
//!   title's shaders read is one the layer's copies read too (frame
//!   generation's copies of the upscaler's inputs, a cast view's copy),
//!   with no barrier of the layer's. A list cannot bracket such a read: it
//!   does not know the layout a texture has at its start.
//! - Layout 31, the back buffer handed to the display (state 22), becomes
//!   the common layout with any access: the layer reads the frame from it
//!   there (`crate::host` `present`).
//! - UNORDERED_ACCESS on a depth texture becomes the common layout with
//!   any access. The host gives a depth texture no unordered access: the
//!   shaders write its colour twin (`crate::resource::Twin`), and the
//!   common layout holds the reads and writes of the copies between the
//!   two, which stand at these entries: behind one that enters the layout
//!   the depth texture is copied to the twin, ahead of one that leaves it
//!   the twin to the depth texture ([`Read::twins`]). The entry's sync
//!   and access are also passed as a global barrier, which orders the
//!   twin's writes and reads: the texture barrier does not name the twin.
//! - An entry that leaves UNDEFINED with SyncBefore NONE has SyncBefore
//!   ALL ([`before_side`]): it orders a member of the alias pool taken up
//!   after the one let go, which another list of the same call may hold.
//! - Everything else, the subresource range and the flags, is the title's.
//!
//! What the layer records of its own on a title texture outside these: at
//! a submission, ahead of or behind its lists (uploads, the copy back of
//! written textures, the capture, the present), bracketed from and to the
//! layout each subresource has there ([`bracket`]), which each list's
//! entries are applied to when the list is submitted
//! (`crate::host::HostList::layouts_submitted`).
//!
//! An indirect record is ordered before its fetch by the title's barriers
//! alone, passed through, wherever they stand on the one host queue, and by
//! its waits for memory values, which need no barrier: the write a queue
//! waits for ends its `ExecuteCommandLists` call
//! (`crate::host::Host::send_groups`), the waiter's list is sent after it,
//! and D3D12 finishes and flushes a call's work at its completion
//! (DirectX-Specs `D3D12EnhancedBarriers.md`). The layer orders only what it
//! writes itself, the clamp's scratch ([`Wait::ClampAfter`]).
//!
//! With diagnostics each call and each wait of the layer's own is a line of
//! the frame dump's ops file, and the diagnostics report counts them.

use windows::Win32::Graphics::Direct3D12::{
    D3D12_BARRIER_GROUP, D3D12_BARRIER_GROUP_0, D3D12_BARRIER_TYPE_GLOBAL, D3D12_BARRIER_TYPE_TEXTURE,
    D3D12_GLOBAL_BARRIER, D3D12_TEXTURE_BARRIER, ID3D12GraphicsCommandList, ID3D12GraphicsCommandList7, ID3D12Resource,
};
use windows::core::Interface;

use crate::host::HostList;

// D3D12_BARRIER_SYNC bits.
pub(crate) const SYNC_NONE: u32 = 0;
pub(crate) const SYNC_ALL: u32 = 0x1;
const SYNC_DEPTH_STENCIL: u32 = 0x20;
const SYNC_COMPUTE_SHADING: u32 = 0x80;
pub(crate) const SYNC_COPY: u32 = 0x200;
pub(crate) const SYNC_EXECUTE_INDIRECT: u32 = 0x800;
pub(crate) const SYNC_ALL_SHADING: u32 = 0x1000;
// D3D12_BARRIER_ACCESS bits.
pub(crate) const ACCESS_COMMON: u32 = 0;
pub(crate) const ACCESS_UNORDERED_ACCESS: u32 = 0x10;
const ACCESS_DEPTH_STENCIL_WRITE: u32 = 0x20;
pub(crate) const ACCESS_SHADER_RESOURCE: u32 = 0x80;
pub(crate) const ACCESS_INDIRECT_ARGUMENT: u32 = 0x200;
pub(crate) const ACCESS_COPY_DEST: u32 = 0x400;
pub(crate) const ACCESS_COPY_SOURCE: u32 = 0x800;
const ACCESS_NO_ACCESS: u32 = 0x8000_0000;
// D3D12_BARRIER_LAYOUT values; 31 is the console's for a back buffer handed
// to the display.
pub(crate) const LAYOUT_UNDEFINED: u32 = u32::MAX;
pub(crate) const LAYOUT_COMMON: u32 = 0;
const LAYOUT_GENERIC_READ: u32 = 1;
pub(crate) const LAYOUT_RENDER_TARGET: u32 = 2;
pub(crate) const LAYOUT_UNORDERED_ACCESS: u32 = 3;
const LAYOUT_DEPTH_STENCIL_WRITE: u32 = 4;
const LAYOUT_DEPTH_STENCIL_READ: u32 = 5;
const LAYOUT_SHADER_RESOURCE: u32 = 6;
pub(crate) const LAYOUT_COPY_SOURCE: u32 = 7;
pub(crate) const LAYOUT_COPY_DEST: u32 = 8;
const LAYOUT_RESOLVE_SOURCE: u32 = 9;
const LAYOUT_RESOLVE_DEST: u32 = 10;
const LAYOUT_SHADING_RATE_SOURCE: u32 = 11;
const LAYOUT_DIRECT_GENERIC_READ: u32 = 19;
const LAYOUT_DISPLAYED: u32 = 31;

/// The sync bits the title's sync mapping gives (`gctx_state_code_to_barrier_sync`
/// 0x144E3A780; the title's global barrier ORs pending ones): ALL,
/// INDEX_INPUT, VERTEX_SHADING, PIXEL_SHADING, DEPTH_STENCIL, RENDER_TARGET,
/// COMPUTE_SHADING, COPY, RESOLVE, EXECUTE_INDIRECT, ALL_SHADING.
const SYNC_IMAGE: u32 = 0x1 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000;
/// The access bits its access mapping gives (`gctx_state_code_to_barrier_access`
/// 0x144E3A820); NO_ACCESS only alone.
const ACCESS_IMAGE: u32 =
    0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x2000 | 0x10000;

/// The accesses each texture layout allows, for the layouts no other
/// contains (the specification's "Layout Access Compatibility", a direct
/// queue's): COMMON (SHADER_RESOURCE, COPY_DEST, COPY_SOURCE,
/// UNORDERED_ACCESS), GENERIC_READ (SHADER_RESOURCE, COPY_SOURCE,
/// DEPTH_STENCIL_READ, RESOLVE_SOURCE, SHADING_RATE_SOURCE), RENDER_TARGET,
/// DEPTH_STENCIL_WRITE (with DEPTH_STENCIL_READ), RESOLVE_DEST. The other
/// access bits are a buffer's, which has no layout.
const LAYOUTS: [u32; 5] = [0x80 | 0x400 | 0x800 | 0x10, 0x80 | 0x800 | 0x40 | 0x2000 | 0x10000, 0x8, 0x20 | 0x40, 0x1000];

/// The most groups a title call has (its batch holds 256), and records of
/// one kind (1,024).
const MOST_GROUPS: u32 = 256;
const MOST_RECORDS: u32 = 1024;

const GROUP_TEXTURE: u32 = 1;
const GROUP_BUFFER: u32 = 2;

/// `D3D12_BARRIER_GROUP` as the title builds it.
#[repr(C)]
struct Group {
    kind: u32,
    count: u32,
    records: *const u8,
}

/// `D3D12_BUFFER_BARRIER`.
#[repr(C)]
struct BufferRecord {
    sync: [u32; 2],
    access: [u32; 2],
    resource: usize,
    offset: u64,
    size: u64,
}

/// `D3D12_TEXTURE_BARRIER`, with its `D3D12_BARRIER_SUBRESOURCE_RANGE`
/// (first mip, mips, first slice, slices, first plane, planes).
#[repr(C)]
struct TextureRecord {
    sync: [u32; 2],
    access: [u32; 2],
    layout: [u32; 2],
    resource: usize,
    sub: [u32; 6],
    flags: u32,
    _pad: u32,
}
/// A texture barrier's first mip level when it names every subresource.
const ALL_SUBRESOURCES: u32 = u32::MAX;
const _: () = assert!(size_of::<Group>() == 16);
const _: () = assert!(size_of::<BufferRecord>() == 40);
const _: () = assert!(size_of::<TextureRecord>() == 64);
const _: () = assert!(size_of::<Global>() == size_of::<D3D12_GLOBAL_BARRIER>());
const _: () = assert!(size_of::<Texture>() == size_of::<D3D12_TEXTURE_BARRIER>());
const _: () = assert!(size_of::<Texture>() == size_of::<TextureRecord>());

/// A texture barrier on a host texture (`D3D12_TEXTURE_BARRIER`'s layout):
/// sync, access and layout before and after, the texture (borrowed: whoever
/// records the barrier holds it), the subresource range (an index with no
/// mip count, all of them for `u32::MAX`; or first mip, mips, first slice,
/// slices, first plane, planes) and the flags (1: discard).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Texture {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
    pub(crate) layout: [u32; 2],
    resource: *mut core::ffi::c_void,
    pub(crate) sub: [u32; 6],
    flags: u32,
}

/// Every subresource of a texture, as a barrier's range.
pub(crate) const WHOLE: [u32; 6] = [ALL_SUBRESOURCES, 0, 0, 0, 0, 0];

/// The title layouts in which the title writes a texture (target,
/// unordered access, depth write, copy and resolve destination, the direct
/// queue's of these): a list whose entry takes a texture to one names it
/// as written for the order between the host queues
/// (`crate::host::HostList::stated`).
fn written_layout(layout: u32) -> bool {
    matches!(layout, 2 | 3 | 4 | 8 | 10 | 20 | 23)
}

/// One side of a title texture entry on the host: the layout, access and
/// sync of the title's `(layout, access, sync)` (the module's notes say why
/// each). `depth_unordered`: the texture is a depth texture the title also
/// asks unordered access for.
fn side(layout: u32, access: u32, sync: u32, depth_unordered: bool) -> (u32, u32, u32) {
    // (ALL names every stage: no other bit goes with it. NONE goes with no
    // access.)
    let with_copy = |sync: u32| if sync & SYNC_ALL != 0 || sync == SYNC_NONE { sync } else { sync | SYNC_COPY };
    let (layout, access, sync) = match layout {
        LAYOUT_DISPLAYED => (LAYOUT_COMMON, ACCESS_COMMON, SYNC_ALL),
        LAYOUT_UNORDERED_ACCESS if depth_unordered => {
            if access == ACCESS_NO_ACCESS {
                (LAYOUT_COMMON, access, sync)
            } else {
                (LAYOUT_COMMON, ACCESS_COMMON, with_copy(sync))
            }
        }
        LAYOUT_SHADER_RESOURCE | LAYOUT_GENERIC_READ | LAYOUT_DIRECT_GENERIC_READ => {
            let layout = if layout == LAYOUT_SHADER_RESOURCE { LAYOUT_GENERIC_READ } else { layout };
            if access != ACCESS_NO_ACCESS && access & ACCESS_SHADER_RESOURCE != 0 {
                (layout, access | ACCESS_COPY_SOURCE, with_copy(sync))
            } else {
                (layout, access, sync)
            }
        }
        _ => (layout, access, sync),
    };
    // The enhanced-barrier spec requires NONE to pair with NO_ACCESS and
    // ALL to stand alone. Widen malformed title scopes conservatively.
    let sync = if sync & SYNC_ALL != 0 || (sync == SYNC_NONE && access != ACCESS_NO_ACCESS) {
        SYNC_ALL
    } else {
        sync
    };
    (layout, access, sync)
}

/// The side before of a title texture entry, from [`side`]'s: one that
/// leaves UNDEFINED with SyncBefore NONE (a member of the alias pool taken
/// up, its memory another member's until then) waits for all work before
/// it. NONE orders the entry after nothing: within a list a barrier that
/// left the other member with SyncAfter NONE comes first, but the title
/// sends the lists that let a member go and take one up in one
/// `ExecuteCommandLists` call, and no barrier of one list orders work of
/// another there, so the new member's first writes may run beside the old
/// one's last. The access stays NO_ACCESS, which ALL goes with. The side
/// after is left as it is: a wait there would hold all the work behind it.
fn before_side(before: (u32, u32, u32)) -> (u32, u32, u32) {
    match before {
        (LAYOUT_UNDEFINED, access, SYNC_NONE) => (LAYOUT_UNDEFINED, access, SYNC_ALL),
        before => before,
    }
}

/// The layout a title texture's host texture is made in for the layout the
/// title creates it with ([`side`]'s; a texture the title creates in no
/// layout, a member of its alias pool, in the common one: the first
/// barrier that names it leaves UNDEFINED, which any layout may be left
/// as).
pub(crate) fn made_in(layout: u32, depth_unordered: bool) -> u32 {
    match side(layout, ACCESS_COMMON, SYNC_ALL, depth_unordered).0 {
        LAYOUT_UNDEFINED => LAYOUT_COMMON,
        layout => layout,
    }
}

/// A legacy resource state the title creates a texture in, as the layout
/// the enhanced barriers specification gives a texture created in it.
pub(crate) fn state_layout(state: u32) -> u32 {
    match crate::host::texture_state(state) {
        0 => LAYOUT_COMMON,
        0x4 => LAYOUT_RENDER_TARGET,
        0x8 => LAYOUT_UNORDERED_ACCESS,
        0x10 => LAYOUT_DEPTH_STENCIL_WRITE,
        0x20 => LAYOUT_DEPTH_STENCIL_READ,
        0x40 | 0x80 | 0xc0 => LAYOUT_SHADER_RESOURCE,
        0x400 => LAYOUT_COPY_DEST,
        0x800 => LAYOUT_COPY_SOURCE,
        0x1000 => LAYOUT_RESOLVE_DEST,
        0x2000 => LAYOUT_RESOLVE_SOURCE,
        0x100_0000 => LAYOUT_SHADING_RATE_SOURCE,
        // Several read states together: with the depth read, the direct
        // queue's (every host queue is one), which holds it.
        state if state & 0x20 != 0 => LAYOUT_DIRECT_GENERIC_READ,
        _ => LAYOUT_GENERIC_READ,
    }
}

/// Whether a texture in host layout `layout` may be used with `access`
/// (one of COPY_SOURCE, COPY_DEST, SHADER_RESOURCE) with no change of
/// layout, by the specification's table of the accesses each layout is
/// compatible with.
pub(crate) fn holds(layout: u32, access: u32) -> bool {
    match access {
        ACCESS_SHADER_RESOURCE => matches!(layout, 0 | 1 | 6 | 18 | 19 | 21),
        ACCESS_COPY_SOURCE => matches!(layout, 0 | 1 | 7 | 18 | 19 | 22),
        ACCESS_COPY_DEST => matches!(layout, 0 | 8 | 18 | 23),
        _ => false,
    }
}

/// Whether `D3D12_BARRIER_SUBRESOURCE_RANGE` `sub` covers flattened
/// `subresource` on a texture of `shape = [mips, slices, planes]`.
pub(crate) fn subresource_in_range(shape: [u32; 3], sub: [u32; 6], subresource: u32) -> bool {
    let [mips, slices, planes] = shape;
    let Some(total) = mips.checked_mul(slices).and_then(|n| n.checked_mul(planes)) else {
        return false;
    };
    if subresource >= total {
        return false;
    }
    if sub[1] == 0 {
        return sub[0] == u32::MAX || sub[0] == subresource;
    }
    let mip = subresource % mips;
    let slice = (subresource / mips) % slices;
    let plane = subresource / (mips * slices);
    mip >= sub[0]
        && mip < sub[0].saturating_add(sub[1])
        && slice >= sub[2]
        && slice < sub[2].saturating_add(sub[3])
        && plane >= sub[4]
        && plane < sub[4].saturating_add(sub[5])
}

/// Resolves the current host layout of flattened `subresource` starting from
/// `initial` and applying barrier `(sub, layout)` entries in recording order.
pub(crate) fn resolve_subresource_layout(
    shape: [u32; 3],
    initial: u32,
    entries: impl IntoIterator<Item = ([u32; 6], u32)>,
    subresource: u32,
) -> Option<u32> {
    let [mips, slices, planes] = shape;
    let total = mips.checked_mul(slices)?.checked_mul(planes)?;
    if subresource >= total {
        return None;
    }
    let mut layout = initial;
    for (sub, stated) in entries {
        if subresource_in_range(shape, sub, subresource) {
            layout = stated;
        }
    }
    Some(layout)
}

/// The texture barriers that take host texture `texture` of a title
/// texture, at a submission (ahead of or behind its lists: the layouts it
/// has are those of the lists submitted, `HostTexture::layouts`), to a
/// layout in which a list of the layer's may use it with `access`
/// ([`ACCESS_COPY_SOURCE`], [`ACCESS_COPY_DEST`] or, for a shader of the
/// layer's that reads it, [`ACCESS_SHADER_RESOURCE`]), and those that take
/// it back: none for a subresource whose layout holds the access. One in
/// no layout (the title's last barrier left it UNDEFINED) is taken from
/// and back to UNDEFINED with no access, as the specification asks.
pub(crate) fn bracket(texture: &crate::resource::HostTexture, access: u32) -> (Vec<Texture>, Vec<Texture>) {
    let mut there = Vec::new();
    let mut back = Vec::new();
    for (sub, layout) in texture.layouts() {
        if holds(layout, access) {
            continue;
        }
        let [to, from] = around(&texture.texture, sub, layout, access);
        there.push(to);
        back.push(from);
    }
    #[cfg(feature = "diagnostics")]
    stats::add(stats::BRACKETS, there.len() as u64);
    (there, back)
}

/// The barrier that initialises every subresource of `texture`, a
/// texture placed in a heap and not used yet, in host layout `layout`, the
/// one it was made in: from the undefined layout with the discard flag
/// (`crate::poolheap::init_on`).
pub(crate) fn discard_whole(texture: &ID3D12Resource, layout: u32) -> Texture {
    use windows::core::Interface;
    // D3D12_TEXTURE_BARRIER_FLAG_DISCARD (d3d12.h).
    const DISCARD: u32 = 0x1;
    Texture {
        sync: [SYNC_NONE, SYNC_ALL],
        access: [ACCESS_NO_ACCESS, ACCESS_COMMON],
        layout: [LAYOUT_UNDEFINED, layout],
        resource: texture.as_raw(),
        sub: WHOLE,
        flags: DISCARD,
    }
}

/// The two barriers that take the subresources `sub` of `texture` from
/// `layout` to the layout of `access` ([`ACCESS_COPY_SOURCE`],
/// [`ACCESS_COPY_DEST`] or [`ACCESS_SHADER_RESOURCE`]) and back.
pub(crate) fn around(texture: &ID3D12Resource, sub: [u32; 6], layout: u32, access: u32) -> [Texture; 2] {
    use windows::core::Interface;
    let (to, used) = match access {
        ACCESS_COPY_DEST => (LAYOUT_COPY_DEST, SYNC_COPY),
        ACCESS_SHADER_RESOURCE => (LAYOUT_SHADER_RESOURCE, SYNC_ALL_SHADING),
        _ => (LAYOUT_COPY_SOURCE, SYNC_COPY),
    };
    let resource = texture.as_raw();
    // (UNDEFINED holds no access, and is left and entered with no sync.)
    let (sync, held) = if layout == LAYOUT_UNDEFINED { (SYNC_NONE, ACCESS_NO_ACCESS) } else { (SYNC_ALL, ACCESS_COMMON) };
    [
        Texture { sync: [sync, used], access: [held, access], layout: [layout, to], resource, sub, flags: 0 },
        Texture { sync: [used, sync], access: [access, held], layout: [to, layout], resource, sub, flags: 0 },
    ]
}

/// Diagnostics (the pass recorder's and the capture's copies inside a
/// title list): the two barriers around a copy out of the first
/// subresource of title texture `texture` where a command of the title's
/// in the list just used it with legacy state `last`
/// (`crate::host::HostList::last_use`), by the layout that use needs: a
/// target's, an unordered access view's, a written depth plane's. None
/// where the layout holds the copy's read: any use that reads the texture
/// through a shader's view ([`side`]), and unordered access to a depth
/// texture, which is its twin's. (Not told apart: a depth view that
/// writes the stencil plane alone, which has the depth plane in a read
/// layout; a depth view that writes no plane and is not sampled, whose
/// layout, DEPTH_STENCIL_READ, does not hold the copy's read.)
#[cfg(feature = "diagnostics")]
pub(crate) fn read_first(texture: &ID3D12Resource, last: u32, depth: bool) -> Option<[Texture; 2]> {
    let layout = match last {
        0x4 => LAYOUT_RENDER_TARGET,
        0x8 if !depth => LAYOUT_UNORDERED_ACCESS,
        0x10 => LAYOUT_DEPTH_STENCIL_WRITE,
        _ => return None,
    };
    Some(around(texture, [0, 0, 0, 0, 0, 0], layout, ACCESS_COPY_SOURCE))
}

/// One `Barrier` call of the texture barriers `barriers` into `list`, a
/// list of the layer's own (nothing for none).
pub(crate) fn record_textures(list: &ID3D12GraphicsCommandList, barriers: &[Texture]) {
    if barriers.is_empty() {
        return;
    }
    match list.cast::<ID3D12GraphicsCommandList7>() {
        Ok(list7) => record(&list7, &[], barriers),
        Err(e) => crate::host::fail(format_args!("a host list is no ID3D12GraphicsCommandList7 ({e})")),
    }
}

/// The barriers that take the whole of a depth texture from the common
/// layout to DEPTH_STENCIL_WRITE and back: around the pass that draws a
/// depth plane's twin into the plane (`crate::host::HostList::twin_out`),
/// where an entry takes the whole texture out of UNORDERED_ACCESS.
pub(crate) fn depth_written(texture: &crate::resource::HostTexture) -> [Texture; 2] {
    use windows::core::Interface;
    let resource = texture.texture.as_raw();
    let (common, write) = (LAYOUT_COMMON, LAYOUT_DEPTH_STENCIL_WRITE);
    [
        Texture {
            sync: [SYNC_ALL, SYNC_DEPTH_STENCIL],
            access: [ACCESS_COMMON, ACCESS_DEPTH_STENCIL_WRITE],
            layout: [common, write],
            resource,
            sub: WHOLE,
            flags: 0,
        },
        Texture {
            sync: [SYNC_DEPTH_STENCIL, SYNC_ALL],
            access: [ACCESS_DEPTH_STENCIL_WRITE, ACCESS_COMMON],
            layout: [write, common],
            resource,
            sub: WHOLE,
            flags: 0,
        },
    ]
}

/// A global barrier: sync before and after, access before and after
/// (`D3D12_GLOBAL_BARRIER`'s layout).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Global {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
}

/// What a group of an unknown type or an entry with a value outside the
/// title's mappings becomes: everything before, everything after.
pub(crate) const FULL: Global = Global { sync: [SYNC_ALL, SYNC_ALL], access: [ACCESS_COMMON, ACCESS_COMMON] };

impl Global {
    /// Whether what follows it reads indirect arguments behind it: SyncAfter
    /// covers execute-indirect and AccessAfter names indirect arguments or
    /// any access (the test vkd3d-proton makes,
    /// `d3d12_barrier_invalidates_indirect_arguments`).
    pub(crate) fn orders_indirect(&self) -> bool {
        self.sync[1] & (SYNC_ALL | SYNC_EXECUTE_INDIRECT) != 0
            && (self.access[1] == ACCESS_COMMON || self.access[1] & ACCESS_INDIRECT_ARGUMENT != 0)
    }

    /// Whether D3D12 takes its access pair in a global barrier. A global
    /// barrier changes no texture's layout, so it "may not be used in
    /// transitions that otherwise would require a layout change"
    /// (Microsoft's D3D12EnhancedBarriers.md, "Global Barriers"; the debug
    /// layer's id 1331, and the list does not close): the accesses a
    /// texture can be given, before and after together, must be ones a
    /// single layout allows ([`LAYOUTS`]; that this is the runtime's test
    /// is read from its two refusals, DEPTH_STENCIL_WRITE to
    /// SHADER_RESOURCE and the rule for COMMON, not from the
    /// specification). Any access before (COMMON) goes with any after
    /// alone, and NO_ACCESS is no global barrier's.
    fn global_takes(&self) -> bool {
        let [before, after] = self.access;
        if before == ACCESS_COMMON || after == ACCESS_COMMON {
            return after == ACCESS_COMMON && before != ACCESS_NO_ACCESS;
        }
        if before == ACCESS_NO_ACCESS || after == ACCESS_NO_ACCESS {
            return false;
        }
        let textures = (before | after) & LAYOUTS.iter().fold(0, |all, l| all | l);
        LAYOUTS.iter().any(|layout| textures & !layout == 0)
    }

    /// Whether its values are in the image of the title's mappings.
    fn known(&self) -> bool {
        let access = |a: u32| a == ACCESS_NO_ACCESS || a & !ACCESS_IMAGE == 0;
        self.sync.iter().all(|&s| s & !SYNC_IMAGE == 0) && self.access.iter().all(|&a| access(a))
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn text(&self) -> String {
        format!(
            "sync {}>{} access {}>{}",
            sync_name(self.sync[0]),
            sync_name(self.sync[1]),
            access_name(self.access[0]),
            access_name(self.access[1])
        )
    }
}

#[cfg(feature = "diagnostics")]
const SYNC_NAMES: [(u32, &str); 19] = [
    (0x1, "ALL"),
    (0x2, "DRAW"),
    (0x4, "INDEX_INPUT"),
    (0x8, "VERTEX_SHADING"),
    (0x10, "PIXEL_SHADING"),
    (0x20, "DEPTH_STENCIL"),
    (0x40, "RENDER_TARGET"),
    (0x80, "COMPUTE_SHADING"),
    (0x100, "RAYTRACING"),
    (0x200, "COPY"),
    (0x400, "RESOLVE"),
    (0x800, "EXECUTE_INDIRECT"),
    (0x1000, "ALL_SHADING"),
    (0x2000, "NON_PIXEL_SHADING"),
    (0x4000, "EMIT_RTAS_POSTBUILD_INFO"),
    (0x8000, "CLEAR_UAV"),
    (0x80_0000, "BUILD_RTAS"),
    (0x100_0000, "COPY_RTAS"),
    (0x8000_0000, "SPLIT"),
];

#[cfg(feature = "diagnostics")]
const ACCESS_NAMES: [(u32, &str); 18] = [
    (0x1, "VERTEX_BUFFER"),
    (0x2, "CONSTANT_BUFFER"),
    (0x4, "INDEX_BUFFER"),
    (0x8, "RENDER_TARGET"),
    (0x10, "UNORDERED_ACCESS"),
    (0x20, "DEPTH_STENCIL_WRITE"),
    (0x40, "DEPTH_STENCIL_READ"),
    (0x80, "SHADER_RESOURCE"),
    (0x100, "STREAM_OUTPUT"),
    (0x200, "INDIRECT_ARGUMENT"),
    (0x400, "COPY_DEST"),
    (0x800, "COPY_SOURCE"),
    (0x1000, "RESOLVE_DEST"),
    (0x2000, "RESOLVE_SOURCE"),
    (0x4000, "RTAS_READ"),
    (0x8000, "RTAS_WRITE"),
    (0x1_0000, "SHADING_RATE_SOURCE"),
    (0x8000_0000, "NO_ACCESS"),
];

/// The names of the bits of `value`, joined by `|`; bits without a name in
/// hex; `zero` for none.
#[cfg(feature = "diagnostics")]
fn bit_names(value: u32, names: &[(u32, &str)], zero: &str) -> String {
    if value == 0 {
        return zero.to_owned();
    }
    let mut text = String::new();
    let mut left = value;
    for &(bit, name) in names {
        if value & bit != 0 {
            if !text.is_empty() {
                text.push('|');
            }
            text.push_str(name);
            left &= !bit;
        }
    }
    if left != 0 {
        if !text.is_empty() {
            text.push('|');
        }
        text.push_str(&format!("{left:#x}"));
    }
    text
}

#[cfg(feature = "diagnostics")]
fn sync_name(sync: u32) -> String {
    bit_names(sync, &SYNC_NAMES, "NONE")
}

#[cfg(feature = "diagnostics")]
fn access_name(access: u32) -> String {
    bit_names(access, &ACCESS_NAMES, "COMMON")
}

#[cfg(feature = "diagnostics")]
fn layout_name(layout: u32) -> String {
    if layout == u32::MAX { "UNDEFINED".to_owned() } else { layout.to_string() }
}

/// What a title call states, read.
#[derive(Default)]
pub(crate) struct Read {
    /// Entries kept, as global barriers, in the title's order.
    pub(crate) kept: Vec<Global>,
    /// Entries dropped: SyncBefore NONE; SyncAfter NONE (SyncBefore not).
    pub(crate) dropped: [u32; 2],
    /// Whether a kept entry orders execute-indirect after it
    /// ([`Global::orders_indirect`]).
    pub(crate) orders_indirect: bool,
    /// Kept entries given the clamp's read ([`Read::widen`]).
    widened: u32,
    /// Kept entries given any access ([`Read::host_access`]).
    any_access: u32,
    /// The call's texture entries as barriers on the host textures, in the
    /// title's order ([`Read::texture`]), and the host textures they
    /// borrow.
    textures: Vec<Texture>,
    copies: Vec<std::sync::Arc<crate::resource::HostTexture>>,
    /// What each of `textures` says of its texture to the list
    /// (`crate::host::HostList::stated`): its place in `copies`, and
    /// whether the entry goes to a layout the title writes it in.
    says: Vec<(usize, bool)>,
    /// The entries that take a depth texture with a colour twin into
    /// UNORDERED_ACCESS (true) or out of it: the texture's place in
    /// `copies`, its twin and the entry's subresource range. The twin is
    /// given what the depth texture holds behind the first kind, the depth
    /// texture what the twin holds ahead of the second (not where the
    /// other layout is UNDEFINED: nothing is held).
    twins: Vec<(bool, usize, std::sync::Arc<crate::resource::Twin>, [u32; 6])>,
    /// Texture entries whose texture has no host texture (the host refused
    /// it): not passed.
    refused: u32,
    /// The call is on a direct list (set before [`read`]): the only kind a
    /// target can be cleared on.
    direct: bool,
    /// The entries whose texture is given zeros ([`zeroing`]): the place in
    /// `textures`, how, and the side (layout, access, sync) the title named,
    /// which a second barrier takes it on to.
    zeroing: Vec<(usize, Zeroing, (u32, u32, u32))>,
    /// Diagnostics: what the call's texture entries that name a whole
    /// texture state of its layout, one entry a texture in the title's
    /// order: the resource and the layout its last entry goes to; and the
    /// textures of the entries that name a range ([`stated`]).
    #[cfg(feature = "diagnostics")]
    told: Vec<(usize, u32)>,
    #[cfg(feature = "diagnostics")]
    ranged_named: Vec<usize>,
}

/// The groups of a title call `(count, groups)`, read into `read` (emptied
/// first). A group of an unknown type or with a record count outside
/// 1..=1024, a call of more than 256 groups, and an entry with a value
/// outside the title's mappings, become [`FULL`] (counted).
pub(crate) fn read(count: u32, groups: *const u8, read: &mut Read) {
    read.kept.clear();
    read.dropped = [0; 2];
    read.orders_indirect = false;
    read.widened = 0;
    read.any_access = 0;
    read.textures.clear();
    read.copies.clear();
    read.says.clear();
    read.twins.clear();
    read.refused = 0;
    read.zeroing.clear();
    #[cfg(feature = "diagnostics")]
    {
        read.told.clear();
        read.ranged_named.clear();
    }
    if groups.is_null() || count > MOST_GROUPS {
        #[cfg(feature = "diagnostics")]
        stats::add(stats::UNKNOWN_GROUPS, 1);
        read.keep(FULL);
    } else {
        // SAFETY: the title passes `count` groups.
        let groups = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        #[cfg(feature = "diagnostics")]
        let mut pairs = stats::PAIRS.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(feature = "diagnostics")]
        let pairs = pairs.get_or_insert_with(Default::default);
        #[cfg(feature = "diagnostics")]
        let mut objects = stats::OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(feature = "diagnostics")]
        let objects = objects.get_or_insert_with(Default::default);
        for group in groups {
            if group.records.is_null() || group.count == 0 || group.count > MOST_RECORDS {
                #[cfg(feature = "diagnostics")]
                stats::add(stats::UNKNOWN_GROUPS, 1);
                read.keep(FULL);
                continue;
            }
            match group.kind {
                GROUP_BUFFER => {
                    // SAFETY: the group holds `count` buffer barriers.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<BufferRecord>(), group.count as usize)
                    };
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::BUFFER_ENTRIES, u64::from(group.count));
                    for r in records {
                        let g = Global { sync: r.sync, access: r.access };
                        #[cfg(feature = "diagnostics")]
                        {
                            *pairs.entry(g).or_insert(0) += 1;
                            *objects.entry(r.resource).or_insert(0) += 1;
                        }
                        read.take(g);
                    }
                }
                GROUP_TEXTURE => {
                    // SAFETY: the group holds `count` texture barriers.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<TextureRecord>(), group.count as usize)
                    };
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::TEXTURE_ENTRIES, u64::from(group.count));
                    for r in records {
                        #[cfg(feature = "diagnostics")]
                        {
                            *pairs.entry(Global { sync: r.sync, access: r.access }).or_insert(0) += 1;
                            if r.sub[1] != 0 || r.sub[0] != ALL_SUBRESOURCES {
                                read.ranged_named.push(r.resource);
                            } else if let Some(t) = read.told.iter_mut().find(|t| t.0 == r.resource) {
                                t.1 = r.layout[1];
                            } else {
                                read.told.push((r.resource, r.layout[1]));
                            }
                        }
                        read.texture(r);
                    }
                }
                _ => {
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::UNKNOWN_GROUPS, 1);
                    read.keep(FULL);
                }
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    {
        stats::add(stats::PASSED, read.kept.len() as u64);
        stats::add(stats::DROPPED_BEFORE, u64::from(read.dropped[0]));
        stats::add(stats::DROPPED_AFTER, u64::from(read.dropped[1]));
        stats::add(stats::CALLS, 1);
        stats::add(stats::TEXTURES_PASSED, read.textures.len() as u64);
        stats::add(stats::TEXTURES_REFUSED, u64::from(read.refused));
        if read.kept.is_empty() && read.textures.is_empty() {
            stats::add(stats::EMPTY_CALLS, 1);
        }
        if read.orders_indirect {
            stats::add(stats::CALLS_ORDERING_INDIRECT, 1);
        }
    }
}

impl Read {
    /// The kept entries that order execute-indirect after them also order
    /// the clamp's read of the record, a compute shader's (`crate::indirect`)
    /// that stands between them and the fetch: SyncAfter EXECUTE_INDIRECT gets
    /// COMPUTE_SHADING, AccessAfter INDIRECT_ARGUMENT gets SHADER_RESOURCE.
    /// (vkd3d-proton's mapping of the two has both already; D3D12 does not
    /// promise it.)
    fn widen(&mut self) {
        for g in &mut self.kept {
            let before = *g;
            if g.sync[1] & SYNC_EXECUTE_INDIRECT != 0 {
                g.sync[1] |= SYNC_COMPUTE_SHADING;
            }
            if g.access[1] & ACCESS_INDIRECT_ARGUMENT != 0 {
                g.access[1] |= ACCESS_SHADER_RESOURCE;
            }
            self.widened += u32::from(*g != before);
        }
    }

    /// The kept entries whose access pair D3D12 refuses in a global barrier
    /// ([`Global::global_takes`]: the title states them of one buffer)
    /// keep their syncs, which order, and name any access before and
    /// after.
    fn host_access(&mut self) {
        for g in &mut self.kept {
            if !g.global_takes() {
                g.access = [ACCESS_COMMON, ACCESS_COMMON];
                self.any_access += 1;
            }
        }
        #[cfg(feature = "diagnostics")]
        stats::add(stats::ANY_ACCESS, u64::from(self.any_access));
    }

    /// One texture entry of a group, as a barrier on the texture's host
    /// texture (made now if it is not: the module's notes), with what it
    /// says to the list and to the texture's twin.
    fn texture(&mut self, r: &TextureRecord) {
        use windows::core::Interface;
        let resource = r.resource as crate::object::This;
        let Some((copy, twin)) = (!resource.is_null()).then(|| crate::resource::host_side(resource)).flatten() else {
            self.refused += 1;
            return;
        };
        // A texture of the layer's own (an object at a loaded handle,
        // `crate::resource::HostTexture::rest`): its uses move it.
        if copy.rest().is_some() {
            return;
        }
        let depth_unordered = crate::resource::depth_and_unordered(resource);
        let [before, mut after] = [0, 1].map(|i| side(r.layout[i], r.access[i], r.sync[i], depth_unordered));
        let before = before_side(before);
        // A texture of the pool's heap the title reads unwritten: zeros
        // given between this barrier, which takes it where they are given,
        // and a second to the layout the title named ([`zeroing`]).
        let mut zeroed = false;
        if self.direct
            && r.layout[0] == LAYOUT_UNDEFINED
            && zeros_for(copy.pooled(), copy.committed_pool_target(), zeros_committed())
            && zeros_on()
        {
            // SAFETY: a plain query on a live resource.
            let d = unsafe { copy.texture.GetDesc() };
            if let Some(how) = zeroing(r.layout, r.flags, d.Flags.0 as u32, d.Dimension.0, d.SampleDesc.Count, d.Format.0 as u32)
                .filter(|&how| how == Zeroing::Clear || zeros_mode() == ZEROS_ALL)
            {
                self.zeroing.push((self.textures.len(), how, after));
                after = match how {
                    Zeroing::Clear => (LAYOUT_RENDER_TARGET, ACCESS_RENDER_TARGET, SYNC_RENDER_TARGET),
                    Zeroing::Copy => (LAYOUT_COPY_DEST, ACCESS_COPY_DEST, SYNC_COPY),
                };
                zeroed = true;
            }
        }
        let at = match self.copies.iter().position(|c| std::sync::Arc::ptr_eq(c, &copy)) {
            Some(at) => at,
            None => {
                self.copies.push(copy.clone());
                self.copies.len() - 1
            }
        };
        if let Some(twin) = twin {
            // The shaders' unordered access is the twin's, a texture the
            // entry does not name: its sync and access also as a global
            // barrier, which orders the twin's writes and reads as the
            // entry orders the depth texture's.
            self.take(Global { sync: r.sync, access: r.access });
            let [from, to] = r.layout;
            if to == LAYOUT_UNORDERED_ACCESS && !matches!(from, LAYOUT_UNORDERED_ACCESS | LAYOUT_UNDEFINED) {
                self.twins.push((true, at, twin, r.sub));
            } else if from == LAYOUT_UNORDERED_ACCESS && !matches!(to, LAYOUT_UNORDERED_ACCESS | LAYOUT_UNDEFINED) {
                self.twins.push((false, at, twin, r.sub));
            }
        }
        self.textures.push(Texture {
            sync: [before.2, after.2],
            access: [before.1, after.1],
            layout: [before.0, after.0],
            resource: copy.texture.as_raw(),
            sub: r.sub,
            flags: r.flags,
        });
        self.says.push((at, zeroed || written_layout(r.layout[1])));
    }

    fn keep(&mut self, g: Global) {
        self.orders_indirect |= g.orders_indirect();
        self.kept.push(g);
    }

    /// One entry of a group: kept, dropped, or made [`FULL`].
    fn take(&mut self, g: Global) {
        if !g.known() {
            #[cfg(feature = "diagnostics")]
            stats::add(stats::UNKNOWN_VALUES, 1);
            self.keep(FULL);
        } else if g.sync[0] == SYNC_NONE {
            self.dropped[0] += 1;
        } else if g.sync[1] == SYNC_NONE {
            self.dropped[1] += 1;
        } else {
            self.keep(g);
        }
    }
}

/// The ops line of a title call `(count, groups)` that [`read`] read into
/// `read`: each entry in the title's order, then what was kept, and what the
/// host was given (`recorded`).
#[cfg(feature = "diagnostics")]
pub(crate) fn describe(count: u32, groups: *const u8, read: &Read, recorded: &str) -> String {
    let mut text = String::from("title barriers:");
    if groups.is_null() || count > MOST_GROUPS {
        text.push_str(&format!(" {count} groups at {groups:?}: not read"));
    } else {
        // SAFETY: as in `read`.
        let groups = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        let mut first = true;
        for group in groups {
            let mut entry = |s: String| {
                text.push_str(if first { " " } else { "; " });
                text.push_str(&s);
                first = false;
            };
            match group.kind {
                _ if group.records.is_null() || group.count == 0 || group.count > MOST_RECORDS => {
                    entry(format!("group of type {} with {} records: not read", group.kind, group.count))
                }
                GROUP_BUFFER => {
                    // SAFETY: as in `read`.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<BufferRecord>(), group.count as usize)
                    };
                    for r in records {
                        let range = if (r.offset, r.size) == (0, u64::MAX) {
                            String::new()
                        } else {
                            format!(" range {:#x}+{:#x}", r.offset, r.size)
                        };
                        entry(format!(
                            "buffer {:#x}{range} {}",
                            r.resource,
                            Global { sync: r.sync, access: r.access }.text()
                        ));
                    }
                }
                GROUP_TEXTURE => {
                    // SAFETY: as in `read`.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<TextureRecord>(), group.count as usize)
                    };
                    for r in records {
                        let s = r.sub;
                        entry(format!(
                            "texture {:#x} sub {}+{} {}+{} plane {}+{} {} layout {}>{} flags {:#x}",
                            r.resource,
                            s[0],
                            s[1],
                            s[2],
                            s[3],
                            s[4],
                            s[5],
                            Global { sync: r.sync, access: r.access }.text(),
                            layout_name(r.layout[0]),
                            layout_name(r.layout[1]),
                            r.flags
                        ));
                    }
                }
                kind => entry(format!("group of unknown type {kind} with {} records", group.count)),
            }
        }
    }
    let widened = if read.widened > 0 {
        format!(" ({} given COMPUTE_SHADING / SHADER_RESOURCE for the clamp's read)", read.widened)
    } else {
        String::new()
    };
    let widened = if read.any_access > 0 {
        format!("{widened} ({} given any access: pairs no global barrier takes)", read.any_access)
    } else {
        widened
    };
    text.push_str(&format!(
        " -> {} global{widened}, {} dropped (SyncBefore NONE {}, SyncAfter NONE {}){}; {recorded}",
        read.kept.len(),
        read.dropped[0] + read.dropped[1],
        read.dropped[0],
        read.dropped[1],
        if read.orders_indirect { ", orders execute-indirect" } else { "" },
    ));
    text
}

/// The wait before a copy on the card ([`Wait::CopyBefore`],
/// [`copy_wait_on`]): everything before it, with the writes a copy may read
/// or write over named (a shader's unordered access, a copy's), to the copy
/// after, which reads and writes. Any access (COMMON) before and after, as
/// it was, ordered nothing on NVIDIA: its driver takes COMMON with COPY after
/// as no access, and the copy read a counter ahead of the atomic writes of
/// the dispatch before it, which the title then read as zero. Nor does a
/// legacy UAV barrier, which orders a shader's unordered accesses before
/// later ones, not before a copy. The pair is one the common layout holds,
/// so D3D12 takes it in a global barrier ([`Global::global_takes`]); the
/// sync before stays ALL, as it was.
const COPY_WAIT: Global = Global {
    sync: [SYNC_ALL, SYNC_COPY],
    access: [ACCESS_UNORDERED_ACCESS | ACCESS_COPY_DEST, ACCESS_COPY_SOURCE | ACCESS_COPY_DEST],
};

/// [`COPY_WAIT`] on a list of the layer's own ahead of its copies of what
/// shaders wrote (a list's prelude of fills on the card, the copies back
/// of readback objects), behind the legacy UAV barrier there.
pub(crate) fn copy_wait_on(list: &ID3D12GraphicsCommandList) {
    if let Ok(list7) = list.cast::<ID3D12GraphicsCommandList7>() {
        record(&list7, &[COPY_WAIT], &[]);
    }
}

/// A wait of the layer's own: what follows it, and why.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// After the clamp's dispatch, before the executions read its scratch
    /// (`crate::indirect`).
    ClampAfter,
    /// After the DOF temporal resolve compute dispatch on native Windows
    /// NVIDIA Blackwell (`c89f7bd38af4f529`), before typed history reads.
    BlackwellDofAfter,
    /// After a dispatch of the distant windows' emissive culling
    /// (`CS_DistanceWindowEmissivesCulling`, [`WINDOW_CULL_HASH`]), before
    /// any later work reads the visibility list and draw arguments it writes
    /// ([`after_compute`]).
    WindowVisibility,
    /// Before a copy on the card (`crate::list` `copy_owned`, the texture
    /// and buffer copies of memory the GPU owns).
    CopyBefore,
    /// Between the two copies through a list buffer of `copy_owned`.
    CopyBetween,
    /// After a copy on the card.
    CopyAfter,
    /// Before the byte dump's copies (`CLANCY_DUMP_DRAW_BYTES`).
    #[cfg(feature = "diagnostics")]
    Dump,
}

impl Wait {
    /// The global barrier it is: from the accesses that may have written
    /// what follows reads, to the access that follows.
    /// - After the clamp: its compute writes before; the fetch after.
    /// - Before a copy: earlier accesses, including copies and uploads
    ///   recorded outside this helper; the copy after ([`COPY_WAIT`]).
    /// - Between the two copies through a list buffer: the first copy's
    ///   read of a range the second writes.
    /// - After a copy: its reads and writes before; anything after.
    /// - Before the dump's copies: anything before; the copies after.
    ///
    /// A global barrier whose access before is any (COMMON) has any after:
    /// D3D12 refuses another (the list does not close; vkd3d-proton takes
    /// it), so such a wait names what follows by its sync.
    fn global(self) -> Global {
        match self {
            Wait::ClampAfter => Global {
                sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
            },
            Wait::BlackwellDofAfter => Global {
                sync: [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
            },
            Wait::WindowVisibility => Global {
                sync: [SYNC_COMPUTE_SHADING, SYNC_ALL],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_COMMON],
            },
            Wait::CopyBefore => COPY_WAIT,
            Wait::CopyBetween => Global { sync: [SYNC_COPY, SYNC_COPY], access: [ACCESS_COPY_SOURCE, ACCESS_COPY_DEST] },
            Wait::CopyAfter => Global { sync: [SYNC_COPY, SYNC_ALL], access: [ACCESS_COPY_SOURCE | ACCESS_COPY_DEST, ACCESS_COMMON] },
            #[cfg(feature = "diagnostics")]
            Wait::Dump => COPY_WAIT,
        }
    }

    #[cfg(feature = "diagnostics")]
    fn name(self) -> &'static str {
        match self {
            Wait::ClampAfter => "after a clamp",
            Wait::BlackwellDofAfter => "after Blackwell DOF temporal resolve",
            Wait::WindowVisibility => "after the distant windows' culling",
            Wait::CopyBefore => "before a copy on the card",
            Wait::CopyBetween => "between the copies through a list buffer",
            Wait::CopyAfter => "after a copy on the card",
            Wait::Dump => "before the dump's copies of the draw above",
        }
    }

    #[cfg(feature = "diagnostics")]
    fn site(self) -> usize {
        match self {
            Wait::ClampAfter => stats::SITE_CLAMP_AFTER,
            Wait::BlackwellDofAfter => stats::SITE_BLACKWELL_DOF_AFTER,
            Wait::WindowVisibility => stats::SITE_WINDOW_VISIBILITY,
            Wait::CopyBefore => stats::SITE_COPY_BEFORE,
            Wait::CopyBetween => stats::SITE_COPY_BETWEEN,
            Wait::CopyAfter => stats::SITE_COPY_AFTER,
            Wait::Dump => stats::SITE_DUMP,
        }
    }
}

/// `CS_DistanceWindowEmissivesCulling`: culls the distant windows' emissive
/// cards on the GPU, writing the visibility list and the draw arguments the
/// draws after it read.
pub(crate) const WINDOW_CULL_HASH: &str = "a1f6cdf8874960a9";

/// Whether a global barrier follows each dispatch of the distant windows'
/// culling ([`Wait::WindowVisibility`]): `CLANCY_WINDOW_CULL_BARRIER`, on
/// unless set to `0`. Without it the work after the dispatch could read the
/// visibility list and draw arguments before the dispatch wrote them: windows
/// at night that flicker or are missing.
fn window_cull_barrier_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("CLANCY_WINDOW_CULL_BARRIER").is_none()
            || clancy_core::switch::on("CLANCY_WINDOW_CULL_BARRIER");
        tracing::info!(
            on,
            "a global barrier after the distant windows' culling dispatch (CLANCY_WINDOW_CULL_BARRIER)"
        );
        on
    })
}

/// The wait of the layer's own that follows a dispatch, direct or indirect,
/// of the compute program `hash`, if any.
pub(crate) fn after_compute(hash: &str) -> Option<Wait> {
    after_compute_for(hash, window_cull_barrier_on)
}

/// [`after_compute`] with the switch's reading given (read only for the
/// culling's program).
fn after_compute_for(hash: &str, on: impl FnOnce() -> bool) -> Option<Wait> {
    (hash == WINDOW_CULL_HASH && on()).then_some(Wait::WindowVisibility)
}

/// Records the wait `wait` of the layer's own into `list`: its global
/// barrier ([`Wait::global`]).
pub(crate) fn wait(list: &HostList, wait: Wait) {
    list.noted_barrier();
    #[cfg(feature = "diagnostics")]
    {
        let line = || format!("wait (ours, {}): global {}", wait.name(), wait.global().text());
        if wait == Wait::Dump {
            // (Not the dump's draw's number for what follows.)
            crate::capture::keep_last_op(|| list.note_op(line));
        } else {
            list.note_op(line);
        }
        recorded(list, wait.site());
    }
    #[cfg(feature = "diagnostics")]
    crate::passes::by(wait.site());
    record(&list.list7, &[wait.global()], &[]);
}

/// Records a global barrier of everything before and everything after ([`FULL`]) into `list`:
/// around the layer's clears of a dropped ray-tracing dispatch's outputs (`crate::draw`,
/// `CLANCY_RT_DROP_CLEAR`), whose sync (a clear of an unordered view) the title's barriers
/// around the dispatch, made for a compute shader's, do not name.
pub(crate) fn full(list: &HostList) {
    list.noted_barrier();
    record(&list.list7, &[FULL], &[]);
}

/// One `Barrier` call of the global barriers `globals` and the texture
/// barriers `textures` (not both empty), a group of each kind there is.
/// With `CLANCY_BARRIER_BATCH` the groups are made shorter first, with the
/// same effect ([`texture_runs`], [`distinct_globals`]).
fn record(list7: &ID3D12GraphicsCommandList7, globals: &[Global], textures: &[Texture]) {
    if (textures.len() > 1 || globals.len() > 1) && batch_on() {
        let (globals, textures) = (distinct_globals(globals), texture_runs(textures));
        return record_groups(list7, &globals, &textures);
    }
    record_groups(list7, globals, textures);
}

/// `CLANCY_BARRIER_BATCH=1`: in each `Barrier` call the layer makes (the
/// title's calls and its own), neighbouring texture barriers of one
/// texture that differ only in their range, ranges that make one larger
/// range, are one barrier ([`joined`]), and a global barrier given twice
/// is given once. A group's barriers take effect together, so the call
/// does what it did: the same textures and subresources, from and to the
/// same layouts, with the same syncs and accesses, in the same call. Off
/// by default.
fn batch_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = clancy_core::switch::on("CLANCY_BARRIER_BATCH");
        tracing::info!(on, "barriers: neighbouring texture ranges joined, repeated global barriers given once (CLANCY_BARRIER_BATCH)");
        on
    })
}

/// D3D12_BARRIER_SYNC_SPLIT: half of a split barrier.
const SYNC_SPLIT: u32 = 0x8000_0000;

/// Texture barriers `a` and then `b` as one, where that is the same: the
/// same texture, syncs, accesses and layouts, no flags (a discard is left
/// as it is), neither half of a split barrier, both explicit ranges (mips,
/// slices, planes; never a flat subresource index, whose range needs the
/// texture's shape) of the same planes, and the same in one of mips and
/// slices while in the other `b`'s range starts where `a`'s ends. `None`
/// otherwise, and for a range that would wrap.
fn joined(a: &Texture, b: &Texture) -> Option<Texture> {
    if a.resource != b.resource
        || a.sync != b.sync
        || a.access != b.access
        || a.layout != b.layout
        || a.flags != 0
        || b.flags != 0
        || a.sync.contains(&SYNC_SPLIT)
        || a.sub[4..] != b.sub[4..]
        || a.sub[5] == 0
    {
        return None;
    }
    let mut one = *a;
    let mut grown = false;
    // Mips (0, 1), then slices (2, 3).
    for i in [0, 2] {
        let (first, n, next, m) = (a.sub[i], a.sub[i + 1], b.sub[i], b.sub[i + 1]);
        if n == 0 || m == 0 {
            return None;
        }
        if (first, n) == (next, m) {
            continue;
        }
        if grown || first.checked_add(n)? != next {
            return None;
        }
        next.checked_add(m)?;
        one.sub[i + 1] = n.checked_add(m)?;
        grown = true;
    }
    grown.then_some(one)
}

/// `textures` in order, with each run of neighbours that join ([`joined`])
/// as one barrier: two mips joined, then that with the next two, and so on;
/// two runs of mips of neighbouring slices as one of both.
fn texture_runs(textures: &[Texture]) -> std::borrow::Cow<'_, [Texture]> {
    use std::borrow::Cow;
    let Some(first) = textures.windows(2).position(|w| joined(&w[0], &w[1]).is_some()) else {
        return Cow::Borrowed(textures);
    };
    let mut runs: Vec<Texture> = Vec::with_capacity(textures.len());
    runs.extend_from_slice(&textures[..=first]);
    for &texture in &textures[first + 1..] {
        let mut next = texture;
        while let Some(one) = runs.last().and_then(|last| joined(last, &next)) {
            runs.pop();
            next = one;
        }
        runs.push(next);
    }
    Cow::Owned(runs)
}

/// `globals` with each barrier once, the first of each in its place.
fn distinct_globals(globals: &[Global]) -> std::borrow::Cow<'_, [Global]> {
    use std::borrow::Cow;
    let repeated = globals.iter().enumerate().any(|(i, g)| globals[..i].contains(g));
    if !repeated {
        return Cow::Borrowed(globals);
    }
    let mut once: Vec<Global> = Vec::with_capacity(globals.len());
    for g in globals {
        if !once.contains(g) {
            once.push(*g);
        }
    }
    Cow::Owned(once)
}

/// [`record`]'s call, of the groups as given.
fn record_groups(list7: &ID3D12GraphicsCommandList7, globals: &[Global], textures: &[Texture]) {
    let mut groups = [D3D12_BARRIER_GROUP::default(), D3D12_BARRIER_GROUP::default()];
    let mut count = 0;
    if !globals.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: globals.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: globals.as_ptr().cast() },
        };
        count += 1;
    }
    if !textures.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: textures.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: textures.as_ptr().cast() },
        };
        count += 1;
    }
    // SAFETY: an open list; `Global` has `D3D12_GLOBAL_BARRIER`'s layout
    // and `Texture` `D3D12_TEXTURE_BARRIER`'s, the barriers outlive the
    // call, and the textures they borrow are held by the caller.
    unsafe { list7.Barrier(&groups[..count]) };
}

/// A title call `(count, groups)` on `list`: read, and recorded as one
/// `Barrier` call of its buffer entries as global barriers (those
/// ordering execute-indirect widened for the clamp's read,
/// [`Read::widen`]) and its texture entries as texture barriers (nothing
/// when no entry is left), with the copies of depth textures' twins ahead
/// of and behind it ([`Read::twins`]). The list is told what the entries
/// say of each texture (`HostList::stated`). Whether an entry orders
/// execute-indirect after it.
pub(crate) fn title_groups(list: &HostList, count: u32, groups: *const u8) -> bool {
    thread_local! {
        static READ: std::cell::RefCell<Read> = Default::default();
    }
    READ.with_borrow_mut(|read| {
        // SAFETY: a plain query on a live list.
        read.direct = unsafe { list.list7.GetType() } == windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT;
        self::read(count, groups, read);
        read.widen();
        read.host_access();
        #[cfg(feature = "diagnostics")]
        list.note_op(|| {
            let recorded = if read.kept.is_empty() && read.textures.is_empty() {
                "nothing recorded".to_owned()
            } else {
                format!(
                    "one Barrier call of {} global and {} texture barriers ({} twins given their depth textures, {} depth textures their twins)",
                    read.kept.len(),
                    read.textures.len(),
                    read.twins.iter().filter(|t| t.0).count(),
                    read.twins.iter().filter(|t| !t.0).count(),
                )
            };
            describe(count, groups, read, &recorded)
        });
        #[cfg(feature = "diagnostics")]
        stated(list, read);
        #[cfg(feature = "diagnostics")]
        for (texture, &(at, _)) in read.textures.iter().zip(&read.says) {
            left_elsewhere(list, &read.copies[at], texture);
        }
        for (i, (texture, &(at, says))) in read.textures.iter().zip(&read.says).enumerate() {
            // (One given zeros ends in the layout the title named.)
            let layout = read.zeroing.iter().find(|z| z.0 == i).map_or(texture.layout[1], |z| z.2.0);
            list.stated(&read.copies[at], texture.sub, layout, says);
        }
        for (_, at, twin, sub) in read.twins.iter().filter(|t| !t.0) {
            list.twin_out(&read.copies[*at], twin, *sub);
        }
        if !(read.kept.is_empty() && read.textures.is_empty()) {
            if !read.kept.is_empty() {
                list.noted_barrier();
            }
            #[cfg(feature = "diagnostics")]
            crate::passes::by(stats::SITE_TITLE);
            record(&list.list7, &read.kept, &read.textures);
            #[cfg(feature = "diagnostics")]
            recorded(list, stats::SITE_TITLE);
        }
        if !read.zeroing.is_empty() {
            let mut on = Vec::with_capacity(read.zeroing.len());
            for &(i, how, title) in &read.zeroing {
                let t = &read.textures[i];
                give_zeros(list, &read.copies[read.says[i].0], t.sub, how);
                note_zeroed(how);
                on.push(Texture {
                    sync: [t.sync[1], title.2],
                    access: [t.access[1], title.1],
                    layout: [t.layout[1], title.0],
                    resource: t.resource,
                    sub: t.sub,
                    flags: 0,
                });
            }
            record(&list.list7, &[], &on);
        }
        for (_, at, twin, sub) in read.twins.iter().filter(|t| t.0) {
            list.twin_in(&read.copies[*at], twin, *sub);
        }
        // (The list holds the textures from here: `HostList::stated`.)
        read.textures.clear();
        read.copies.clear();
        read.twins.clear();
        read.orders_indirect
    })
}

// ---- zeros for pooled textures the title reads unwritten ----

const ACCESS_RENDER_TARGET: u32 = 0x8;
const SYNC_RENDER_TARGET: u32 = 0x40;
const LAYOUT_DIRECT_UNORDERED_ACCESS: u32 = 20;
/// D3D12_TEXTURE_BARRIER_FLAG_DISCARD.
const FLAG_DISCARD: u32 = 0x1;

/// How a texture of the alias pool's heap is given zeros where the title
/// takes it into use for its shaders to read ([`zeroing`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Zeroing {
    /// Cleared as a render target.
    Clear,
    /// Zeros copied in, a band of rows at a time (`crate::shadow::copy_zeros`).
    Copy,
}

/// Which zeros are given (`CLANCY_POOL_ZEROS`): `clear` (the default) the
/// clears of render targets only, `all` the copies into textures only
/// shaders write too, `0` / `off` none. The title takes such textures into
/// use every frame: at a world's start the copies came to some 3,000 in
/// ten seconds and cost a fifth of the frame rate on a card run as 8 GB (37.9 to 29.9 fps),
/// where the clears cost little (36.7; a target's clear is the card's own).
fn zeros_mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let value = std::env::var("CLANCY_POOL_ZEROS").unwrap_or_default().trim().to_ascii_lowercase();
        let mode = match value.as_str() {
            "0" | "off" | "false" | "no" => ZEROS_NONE,
            "all" | "copy" => ZEROS_ALL,
            _ => ZEROS_CLEAR,
        };
        tracing::info!(mode = ["none", "clears", "clears and copies"][usize::from(mode)], "alias pool: zeros for pooled textures the title reads unwritten (CLANCY_POOL_ZEROS)");
        mode
    })
}
const ZEROS_NONE: u8 = 0;
const ZEROS_CLEAR: u8 = 1;
const ZEROS_ALL: u8 = 2;

fn zeros_on() -> bool {
    zeros_mode() != ZEROS_NONE
}

/// `CLANCY_POOL_ZEROS_COMMITTED` (off; `1` turns it on): the alias pool's
/// textures with a clear value that have memory of their own
/// (`crate::resource::HostTexture::committed_pool_target`) are given zeros
/// at a discard as those of the pool's heap are ([`zeroing`]). Their memory
/// holds what they themselves held before, which the title reads where the
/// console gives zero (stale texels a frame on). Read once.
fn zeros_committed() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = clancy_core::switch::on("CLANCY_POOL_ZEROS_COMMITTED");
        if on {
            tracing::info!("alias pool: its targets with memory of their own given zeros at a discard too (CLANCY_POOL_ZEROS_COMMITTED)");
        }
        on
    })
}

/// Whether a texture may be given zeros at a discard ([`zeroing`]): one of
/// the pool's heap, and with `committed` an alias pool target with a clear
/// value and memory of its own.
fn zeros_for(pooled: bool, committed_pool_target: bool, committed: bool) -> bool {
    pooled || (committed && committed_pool_target)
}

/// What a texture of the alias pool's heap gets at a title entry of
/// `layout` (before, after) and `flags`, with resource flags `made`,
/// dimension `dimension`, `samples` and DXGI `format`; `None`: it is left
/// as it is.
///
/// The title takes some of its textures out of the undefined layout with
/// the discard flag straight into one its shaders read (or read and write)
/// and reads texels it never wrote: on the console the discard of a
/// compressed target leaves its metadata saying cleared, and those reads
/// give zero. On the host a discard leaves the memory as it is, which in
/// the pool's heap (shared on cards under 10 GB) is what another member
/// wrote last: blocks of colour over the focus view, fringes on the water.
/// So such a texture is given zeros: cleared if it is a render target of a
/// typed format, else zeros copied in if shaders write it; a texture of
/// several samples, a depth texture, one of a 3D or 1D shape, or one the
/// title takes into a layout it then writes whole, is left alone.
pub(crate) fn zeroing(layout: [u32; 2], flags: u32, made: u32, dimension: i32, samples: u32, format: u32) -> Option<Zeroing> {
    const ALLOW_RENDER_TARGET: u32 = 0x1;
    const ALLOW_DEPTH_STENCIL: u32 = 0x2;
    const ALLOW_UNORDERED_ACCESS: u32 = 0x4;
    const TEXTURE_2D: i32 = 3;
    if layout[0] != LAYOUT_UNDEFINED || layout[1] == LAYOUT_UNDEFINED || flags & FLAG_DISCARD == 0 {
        return None;
    }
    let unordered = matches!(layout[1], LAYOUT_UNORDERED_ACCESS | LAYOUT_DIRECT_UNORDERED_ACCESS);
    if (written_layout(layout[1]) && !unordered) || samples > 1 || dimension != TEXTURE_2D || made & ALLOW_DEPTH_STENCIL != 0 {
        return None;
    }
    let (_, block) = crate::resource::element(format)?;
    if made & ALLOW_RENDER_TARGET != 0 && !typeless(format) {
        Some(Zeroing::Clear)
    } else if made & ALLOW_UNORDERED_ACCESS != 0 && block == 1 {
        Some(Zeroing::Copy)
    } else {
        None
    }
}

/// Whether DXGI `format` is a typeless one (no render target view clears it).
fn typeless(format: u32) -> bool {
    matches!(format, 1 | 5 | 9 | 15 | 19 | 23 | 27 | 33 | 39 | 44 | 48 | 53 | 60 | 70 | 73 | 76 | 79 | 82 | 87 | 91 | 94 | 97)
}

/// Counts the textures given zeros, said once a while into play.
fn note_zeroed(how: Zeroing) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    const SAID_AT: u64 = 1 << 12;
    static N: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    let i = how as usize;
    let n = N[i].fetch_add(1, Relaxed) + 1;
    if n == 1 || (N[0].load(Relaxed) + N[1].load(Relaxed)) == SAID_AT {
        tracing::info!(
            cleared = N[0].load(Relaxed),
            copied = N[1].load(Relaxed),
            "alias pool: textures the title reads unwritten after a discard given zeros (CLANCY_POOL_ZEROS=0 leaves them)"
        );
    }
}

/// The subresources `sub` of `copy` given zeros on `list` ([`Zeroing`]),
/// the texture in RENDER_TARGET (a clear) or COPY_DEST (a copy). False
/// where nothing could be given (no view, no buffer of zeros).
fn give_zeros(list: &HostList, copy: &crate::resource::HostTexture, sub: [u32; 6], how: Zeroing) -> bool {
    use windows::Win32::Graphics::Direct3D12::*;
    let Some(host) = crate::host::host() else { return false };
    // SAFETY: a plain query on a live resource.
    let desc = unsafe { copy.texture.GetDesc() };
    let shape = copy.shape();
    let (mips, slices) = (shape[0].max(1), shape[1].max(1));
    let named = crate::resource::subresources_named(sub, shape);
    match how {
        Zeroing::Clear => {
            for index in named {
                let (mip, slice) = (index % mips, (index / mips) % slices);
                let view = D3D12_RENDER_TARGET_VIEW_DESC {
                    Format: desc.Format,
                    ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2DARRAY,
                    Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 {
                        Texture2DArray: D3D12_TEX2D_ARRAY_RTV { MipSlice: mip, FirstArraySlice: slice, ArraySize: 1, PlaneSlice: 0 },
                    },
                };
                let handle = host.rtv(0, Some(&copy.texture), Some(&view));
                // SAFETY: an open direct list; a view of a live texture in RENDER_TARGET.
                unsafe { list.list.ClearRenderTargetView(handle, &[0.0; 4], None) };
            }
            true
        }
        Zeroing::Copy => {
            let Some(zeros) = crate::shadow::copy_zeros() else { return false };
            let Some((bytes, _)) = crate::resource::element(desc.Format.0 as u32) else { return false };
            for index in named {
                let mip = index % mips;
                let width = (desc.Width >> mip).max(1);
                let height = (desc.Height >> mip).max(1);
                let pitch = (width * bytes).next_multiple_of(256);
                let rows = (crate::shadow::COPY_ZEROS_BYTES / pitch).min(u64::from(height));
                if rows == 0 {
                    return false;
                }
                let mut y = 0;
                while y < u64::from(height) {
                    let band = rows.min(u64::from(height) - y);
                    // SAFETY: locations naming a live buffer and texture; the
                    // footprint lies in the buffer (`band * pitch` bytes).
                    unsafe {
                        let to = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&copy.texture),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: index },
                        };
                        let from = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(zeros),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                                    Offset: 0,
                                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                        Format: desc.Format,
                                        Width: width as u32,
                                        Height: band as u32,
                                        Depth: 1,
                                        RowPitch: pitch as u32,
                                    },
                                },
                            },
                        };
                        list.list.CopyTextureRegion(&to, 0, y as u32, 0, &from, None);
                    }
                    y += band;
                }
            }
            true
        }
    }
}

/// A legacy transition of the title's (`ResourceBarrier`) of title texture
/// `resource` from state `before` to `after`, of one subresource or all
/// (`u32::MAX`): the texture barrier between the layouts the specification
/// gives the two states, with every access either holds, recorded as a
/// title entry is ([`title_groups`]). A title texture is driven by
/// enhanced barriers alone.
pub(crate) fn title_transition(list: &HostList, resource: usize, subresource: u32, before: u32, after: u32) {
    let record = TextureRecord {
        sync: [SYNC_ALL, SYNC_ALL],
        access: [ACCESS_COMMON, ACCESS_COMMON],
        layout: [state_layout(before), state_layout(after)],
        resource,
        sub: [subresource, 0, 0, 0, 0, 0],
        flags: 0,
        _pad: 0,
    };
    let group = Group { kind: GROUP_TEXTURE, count: 1, records: std::ptr::from_ref(&record).cast() };
    title_groups(list, 1, std::ptr::from_ref(&group).cast());
}

/// The title's wait for earlier work (pipeline sync 0x420) on `list`: a
/// global barrier ALL / COMMON to ALL / COMMON.
pub(crate) fn sync_wait(list: &HostList) {
    list.noted_barrier();
    #[cfg(feature = "diagnostics")]
    crate::passes::by(stats::SITE_SYNC);
    record(&list.list7, &[FULL], &[]);
    #[cfg(feature = "diagnostics")]
    recorded(list, stats::SITE_SYNC);
}

/// The title's wait for earlier work as [`sync_wait`] records it, into
/// `list`, a list of ours; the error of its cast to
/// `ID3D12GraphicsCommandList7` if that fails (the host device's lists
/// have the interface, `crate::host` `enhanced_barriers`).
pub(crate) fn sync_on(list: &ID3D12GraphicsCommandList) -> windows::core::Result<()> {
    record(&list.cast()?, &[FULL], &[]);
    Ok(())
}

/// What `crate::barriers` keeps of a host list's draws and barrier calls
/// (`crate::host::HostList::barrier_marks`), for the list numbered `id`
/// ([`HostList::id`]): taken anew when the number is not the list's now.
#[cfg(feature = "diagnostics")]
#[derive(Default)]
pub(crate) struct Marks {
    id: u64,
    /// A key of the target set of the list's last draw, and the barrier
    /// calls recorded since ([`drawn`]).
    targets: u64,
    since_draw: u32,
    /// Barrier calls of any kind recorded into the list ([`recorded`],
    /// [`other_barrier`]).
    calls: u64,
    /// The title's barrier calls ordering execute-indirect after them, and
    /// its syncs 0x420 ([`title_ordered_indirect`]).
    ordering: u64,
    /// The layout the title's barriers in this list last stated of each
    /// texture they named ([`stated`]): of the whole texture, or none where
    /// its last entry named a range of subresources.
    stated: std::collections::HashMap<usize, Option<u32>>,
    /// The uses in this list of textures no barrier of the list had named,
    /// each its texture, the host state the use needs and the use's place
    /// in the code: counted when the list is submitted ([`submitted`]).
    pending: Vec<(usize, u32, (&'static str, u32))>,
}

#[cfg(feature = "diagnostics")]
fn marks(list: &HostList) -> std::sync::MutexGuard<'_, Marks> {
    let mut marks = list.barrier_marks();
    let id = list.id();
    if marks.id != id {
        *marks = Marks { id, ..Default::default() };
    }
    marks
}

/// Diagnostics: the layouts a title call states of its textures are kept
/// for the list ([`Marks::stated`]), for [`used`] and
/// [`submitted`]. (A texture a call names both whole and by a range counts
/// as named by the range: the call's order between the two is not kept.)
#[cfg(feature = "diagnostics")]
fn stated(list: &HostList, read: &Read) {
    if read.told.is_empty() && read.ranged_named.is_empty() {
        return;
    }
    let mut marks = marks(list);
    for &(resource, after) in &read.told {
        marks.stated.insert(resource, Some(after));
    }
    for &resource in &read.ranged_named {
        marks.stated.insert(resource, None);
    }
}

/// The host states a texture in layout `layout` (a `D3D12_BARRIER_LAYOUT`)
/// may be used in, by the enhanced barriers specification's table of the
/// accesses each layout is compatible with: shader reads 0x40 | 0x80, depth
/// read 0x20 and write 0x10, render target 0x4, unordered access 0x8, copy
/// destination 0x400 and source 0x800, resolve destination 0x1000 and
/// source 0x2000; as the host has the title's layout ([`side`]). A layout
/// not in the table holds none.
#[cfg(feature = "diagnostics")]
fn layout_holds(layout: u32) -> u32 {
    const SHADER: u32 = 0x40 | 0x80;
    match layout {
        // COMMON; GENERIC_READ.
        0 => SHADER | 0x400 | 0x800,
        1 => SHADER | 0x800,
        // RENDER_TARGET, UNORDERED_ACCESS, DEPTH_STENCIL_WRITE and _READ,
        // SHADER_RESOURCE, COPY_SOURCE, COPY_DEST, RESOLVE_SOURCE and _DEST.
        2 => 0x4,
        3 => 0x8,
        4 => 0x10 | 0x20,
        5 => 0x20,
        // (GENERIC_READ on the host, [`side`].)
        6 => SHADER | 0x800,
        7 => 0x800,
        8 => 0x400,
        9 => 0x2000,
        10 => 0x1000,
        // The back buffer handed to the display: the common layout on the
        // host ([`side`]).
        31 => SHADER | 0x400 | 0x800,
        // The direct queue's COMMON, GENERIC_READ, UNORDERED_ACCESS,
        // SHADER_RESOURCE, COPY_SOURCE, COPY_DEST.
        18 => SHADER | 0x400 | 0x800 | 0x8,
        19 => SHADER | 0x800 | 0x20 | 0x2000,
        20 => 0x8,
        21 => SHADER,
        22 => 0x800,
        23 => 0x400,
        _ => 0,
    }
}

/// The subresources of a texture of `shape` a barrier's range `sub` names,
/// at most `most` of them, in order.
#[cfg(any(test, feature = "diagnostics"))]
fn named_subresources(shape: [u32; 3], sub: [u32; 6], most: usize) -> Vec<u32> {
    let [mips, slices, planes] = shape;
    let total = mips.saturating_mul(slices).saturating_mul(planes);
    (0..total).filter(|&s| subresource_in_range(shape, sub, s)).take(most).collect()
}

/// Diagnostics: the subresources of `copy` a title entry `texture` leaves
/// from a layout other than the one the layer has them in at that point of
/// `list` (`HostList::layout_of_now`), each with the layout it has; none
/// for an entry that leaves UNDEFINED (any layout may be left so).
#[cfg(feature = "diagnostics")]
fn left_from_another(list: &HostList, copy: &std::sync::Arc<crate::resource::HostTexture>, texture: &Texture) -> Vec<(u32, u32)> {
    if texture.layout[0] == LAYOUT_UNDEFINED {
        return Vec::new();
    }
    named_subresources(copy.shape(), texture.sub, 64)
        .into_iter()
        .filter_map(|s| list.layout_of_now(copy, s).map(|now| (s, now)))
        .filter(|&(_, now)| now != texture.layout[0])
        .collect()
}

/// Diagnostics: a title entry that leaves a layout its texture is not in
/// (D3D12 leaves that undefined; on AMD it can leave the compression
/// metadata wrong, and a later copy or view reads the compressed bytes as
/// texels): counted, and the first 32 said with the texture.
#[cfg(feature = "diagnostics")]
fn left_elsewhere(list: &HostList, copy: &std::sync::Arc<crate::resource::HostTexture>, texture: &Texture) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static N: AtomicU64 = AtomicU64::new(0);
    let wrong = left_from_another(list, copy, texture);
    let Some(&(sub, now)) = wrong.first() else { return };
    let n = N.fetch_add(1, Relaxed);
    if n < 32 {
        // SAFETY: a live texture.
        let d = unsafe { copy.texture.GetDesc() };
        tracing::debug!(
            "barriers: a title entry leaves layout {} of a texture the layer has in layout {now} (subresource {sub}, \
             {} of the {} it names): {}x{} f{} flags {:#x} levels {}; to layout {}, range {:?} (the {}th since the \
             start)",
            texture.layout[0],
            wrong.len(),
            named_subresources(copy.shape(), texture.sub, 64).len(),
            d.Width,
            d.Height,
            d.Format.0,
            d.Flags.0,
            d.MipLevels,
            texture.layout[1],
            texture.sub,
            n + 1,
        );
    }
}

/// Diagnostics: a command of the title's in `list` uses title texture
/// `resource` in a way that needs host state `wanted` (the legacy state of
/// the use: a target, a depth target read or written, a shader's read or
/// unordered access, a copy's or resolve's side), at `at` in the code.
/// Counted by what the title's own barriers said of the texture
/// ([`stats::Moved`]): the layer records no layout change for the use, so
/// the layout the title states must hold it. With a barrier of the texture
/// in the list already, by that; else when the list is submitted
/// ([`submitted`]), by the barriers of the lists submitted before it: the
/// title states a list's first use of a texture in a list of its own,
/// recorded when the lists are submitted and submitted ahead of them
/// (`gctx_barrier_record_transition`'s first uses).
#[cfg(feature = "diagnostics")]
pub(crate) fn used(list: &HostList, resource: usize, wanted: u32, at: &'static std::panic::Location<'static>) {
    use stats::Moved;
    let site = (at.file(), at.line());
    let said = {
        let mut marks = marks(list);
        let Some(&said) = marks.stated.get(&resource) else {
            marks.pending.push((resource, wanted, site));
            return;
        };
        said
    };
    count_move(said, wanted, site, [Moved::Stated, Moved::Other, Moved::Ranged]);
}

/// Diagnostics: `list` is submitted, in the title's order. Its uses of
/// textures no barrier of its own had named ([`used`]) are counted
/// by what the lists submitted before it said, and what its own barriers
/// say is kept for the lists after it ([`stats::NAMED`]).
#[cfg(feature = "diagnostics")]
pub(crate) fn submitted(list: &HostList) {
    use stats::Moved;
    let (pending, stated) = {
        let mut marks = marks(list);
        let stated: Vec<(usize, Option<u32>)> = marks.stated.iter().map(|(&r, &s)| (r, s)).collect();
        (std::mem::take(&mut marks.pending), stated)
    };
    if pending.is_empty() && stated.is_empty() {
        return;
    }
    let said: Vec<Option<Option<u32>>> = {
        let mut named = stats::NAMED.lock().unwrap_or_else(|e| e.into_inner());
        let named = named.get_or_insert_with(Default::default);
        let said = pending.iter().map(|p| named.get(&p.0).copied()).collect();
        named.extend(stated);
        said
    };
    for (&(_, wanted, site), said) in pending.iter().zip(said) {
        match said {
            Some(said) => count_move(said, wanted, site, [Moved::EarlierStated, Moved::EarlierOther, Moved::EarlierRanged]),
            None => count_move(None, wanted, site, [Moved::Never; 3]),
        }
    }
}

/// One use counted ([`stats::MOVED`]): `said`, the layout
/// the title's last barrier left the whole texture in (none: it named a
/// range), holds host state `wanted`, does not, or is none, as `classes`.
#[cfg(feature = "diagnostics")]
fn count_move(said: Option<u32>, wanted: u32, site: (&'static str, u32), classes: [stats::Moved; 3]) {
    // (The common state, no bit: held by the common layouts alone.)
    let holds = |layout: u32| {
        if wanted == 0 { matches!(layout, 0 | 18) } else { layout_holds(layout) & wanted == wanted }
    };
    let class = match said {
        Some(layout) if holds(layout) => classes[0],
        Some(layout) => {
            let mut other = stats::MOVED_OTHER.lock().unwrap_or_else(|e| e.into_inner());
            *other.get_or_insert_with(Default::default).entry((layout, wanted)).or_insert(0) += 1;
            classes[1]
        }
        None => classes[2],
    };
    let mut moved = stats::MOVED.lock().unwrap_or_else(|e| e.into_inner());
    moved.get_or_insert_with(Default::default).entry(site).or_insert([0; 7])[class as usize] += 1;
}

/// A host barrier call of site `site` was recorded into `list`.
#[cfg(feature = "diagnostics")]
pub(crate) fn recorded(list: &HostList, site: usize) {
    stats::add(site, 1);
    let mut marks = marks(list);
    marks.since_draw += 1;
    marks.calls += 1;
}

/// A barrier call of no site above was recorded into `list` (the title's
/// legacy barriers): for [`epochs`] only.
#[cfg(feature = "diagnostics")]
pub(crate) fn other_barrier(list: &HostList) {
    marks(list).calls += 1;
}

/// A title barrier call with an entry ordering execute-indirect after it,
/// or a sync 0x420, was recorded into `list`: for [`epochs`].
#[cfg(feature = "diagnostics")]
pub(crate) fn title_ordered_indirect(list: &HostList) {
    marks(list).ordering += 1;
}

/// The barrier calls of any kind recorded into `list` so far, and the
/// title's calls ordering execute-indirect ([`Marks`]): what
/// `crate::draw::State`'s count of unordered views compares.
#[cfg(feature = "diagnostics")]
pub(crate) fn epochs(list: &HostList) -> (u64, u64) {
    let marks = marks(list);
    (marks.calls, marks.ordering)
}

/// A draw into the target set `targets` (a key of its handles) is
/// recorded into `list`: the barrier calls recorded since the list's last
/// draw into the same set are counted (each may end a render pass that
/// the draws could have shared).
#[cfg(feature = "diagnostics")]
pub(crate) fn drawn(list: &HostList, targets: u64) {
    let mut marks = marks(list);
    if marks.targets == targets {
        stats::add(stats::BETWEEN_DRAWS, u64::from(marks.since_draw));
    }
    marks.targets = targets;
    marks.since_draw = 0;
}

/// What orders the record of an indirect execution of the title's own
/// record on the host (counted).
#[cfg(feature = "diagnostics")]
pub(crate) enum Execution {
    /// Unclamped, the record in an unordered access range bound earlier in
    /// its host list; whether a title barrier ordering execute-indirect
    /// stands after the last such bind.
    Bound(bool),
    /// Unclamped, the record bound as a UAV nowhere earlier in its host
    /// list (written in another list, or not by a shader).
    Elsewhere,
    /// Clamped (the clamp reads the record in a shader).
    Clamped,
}

/// An indirect execution of the title's record, `first` of its host list.
#[cfg(feature = "diagnostics")]
pub(crate) fn execution(e: Execution, first: bool) {
    stats::add(
        match e {
            Execution::Bound(true) => stats::INDIRECT_BOUND_ORDERED,
            Execution::Bound(false) => stats::INDIRECT_BOUND_OPEN,
            Execution::Elsewhere => stats::INDIRECT_ELSEWHERE,
            Execution::Clamped => stats::INDIRECT_CLAMPED,
        },
        1,
    );
    if first {
        stats::add(stats::INDIRECT_FIRST, 1);
    }
}

/// A command binding an unordered access view that a command which may
/// store bound earlier in its host list, with no barrier call between
/// (`indirect`: an indirect execution), counted.
#[cfg(feature = "diagnostics")]
pub(crate) fn unordered(indirect: bool) {
    stats::add(if indirect { stats::UNORDERED_INDIRECT } else { stats::UNORDERED_OTHER }, 1);
}

/// A pipeline sync of the title's: vt+0x418 (`cache`, a cache write-back
/// or invalidate) or vt+0x420 (a wait for earlier work), counted and noted.
#[cfg(feature = "diagnostics")]
pub(crate) fn sync_seen(list: &HostList, cache: bool, flags: u32, control: u32, recorded: &str) {
    stats::add(if cache { stats::SYNC_418 } else { stats::SYNC_420 }, 1);
    list.note_op(|| {
        format!(
            "pipeline sync {} flags {flags:#x} control {control:#x}: {recorded}",
            if cache { "0x418 (caches)" } else { "0x420 (wait for earlier work)" }
        )
    });
}

#[cfg(feature = "diagnostics")]
pub(crate) mod stats {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use super::Global;

    pub(crate) const CALLS: usize = 0;
    pub(crate) const BUFFER_ENTRIES: usize = 1;
    pub(crate) const TEXTURE_ENTRIES: usize = 2;
    pub(crate) const PASSED: usize = 3;
    pub(crate) const DROPPED_BEFORE: usize = 4;
    pub(crate) const DROPPED_AFTER: usize = 5;
    pub(crate) const EMPTY_CALLS: usize = 6;
    pub(crate) const UNKNOWN_GROUPS: usize = 7;
    pub(crate) const UNKNOWN_VALUES: usize = 8;
    pub(crate) const CALLS_ORDERING_INDIRECT: usize = 9;
    pub(crate) const INDIRECT_FIRST: usize = 10;
    pub(crate) const INDIRECT_BOUND_ORDERED: usize = 11;
    pub(crate) const INDIRECT_BOUND_OPEN: usize = 12;
    pub(crate) const INDIRECT_ELSEWHERE: usize = 13;
    pub(crate) const INDIRECT_CLAMPED: usize = 14;
    pub(crate) const SITE_TITLE: usize = 15;
    pub(crate) const SITE_COPY_BEFORE: usize = 16;
    pub(crate) const SITE_COPY_BETWEEN: usize = 17;
    pub(crate) const SITE_COPY_AFTER: usize = 18;
    pub(crate) const SITE_DUMP: usize = 19;
    pub(crate) const SITE_SYNC: usize = 20;
    pub(crate) const BETWEEN_DRAWS: usize = 21;
    pub(crate) const SYNC_418: usize = 22;
    pub(crate) const SYNC_420: usize = 23;
    pub(crate) const SITE_CLAMP_AFTER: usize = 24;
    pub(crate) const UNORDERED_INDIRECT: usize = 25;
    pub(crate) const UNORDERED_OTHER: usize = 26;
    pub(crate) const ANY_ACCESS: usize = 27;
    pub(crate) const TEXTURES_PASSED: usize = 28;
    pub(crate) const TEXTURES_REFUSED: usize = 29;
    pub(crate) const BRACKETS: usize = 30;
    pub(crate) const TWINS_IN: usize = 31;
    pub(crate) const TWINS_OUT: usize = 32;
    pub(crate) const TWINS_NOT: usize = 33;
    pub(crate) const SITE_BLACKWELL_DOF_AFTER: usize = 34;
    pub(crate) const SITE_WINDOW_VISIBILITY: usize = 35;
    const COUNTERS: usize = 36;

    static COUNT: [AtomicU64; COUNTERS] = [const { AtomicU64::new(0) }; COUNTERS];
    /// Entries by their four values (all read, kept or not).
    pub(crate) static PAIRS: Mutex<Option<HashMap<Global, u64>>> = Mutex::new(None);
    /// Buffer entries by the object they name.
    pub(crate) static OBJECTS: Mutex<Option<HashMap<usize, u64>>> = Mutex::new(None);

    pub(crate) fn add(c: usize, n: u64) {
        COUNT[c].fetch_add(n, Relaxed);
    }

    /// What the title's barriers said of a texture a command of the
    /// title's uses (`super::used`). The last one in the same list: left the
    /// whole texture in a layout that holds the use; in one that does not;
    /// named a range of its subresources. With none in the list yet, the
    /// last one of the lists submitted before it (`super::submitted`), the
    /// same three. Or no barrier of the title's in a list submitted before
    /// named the texture.
    #[derive(Clone, Copy)]
    pub(crate) enum Moved {
        Stated = 0,
        Other = 1,
        Ranged = 2,
        EarlierStated = 3,
        EarlierOther = 4,
        EarlierRanged = 5,
        Never = 6,
    }
    /// The uses by their place in the code and [`Moved`].
    pub(crate) static MOVED: Mutex<Option<HashMap<(&'static str, u32), [u64; 7]>>> = Mutex::new(None);
    /// Those of [`Moved::Other`] and [`Moved::EarlierOther`] by the
    /// title's layout and the host state the use needs.
    pub(crate) static MOVED_OTHER: Mutex<Option<HashMap<(u32, u32), u64>>> = Mutex::new(None);
    /// The textures a title barrier named in a list submitted so far, each
    /// with the layout the last one left the whole of it in (none: it named
    /// a range), in the order of submission. By the resource object's
    /// address: one made again at an address has what was said of the one
    /// before.
    pub(crate) static NAMED: Mutex<Option<HashMap<usize, Option<u32>>>> = Mutex::new(None);

    /// The barrier lines of the diagnostics report, per frame.
    pub(crate) fn report(frames: f64) {
        let c: Vec<f64> = COUNT.iter().map(|a| a.swap(0, Relaxed) as f64 / frames).collect();
        let pairs = PAIRS.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        let objects = OBJECTS.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        let mut objects: Vec<(usize, u64)> = objects.into_iter().collect();
        objects.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let most = objects.first().map_or_else(
            || "none".to_owned(),
            |&(object, n)| {
                let size = crate::resource::buffer_bytes(object as crate::object::This)
                    .map_or_else(|| "not a title buffer now".to_owned(), |(_, size)| format!("{size:#x} bytes"));
                format!("{:.1} name the most-named object {object:#x} ({size})", n as f64 / frames)
            },
        );
        let others: u64 = objects.iter().skip(1).map(|&(_, n)| n).sum();
        tracing::debug!(
            "  title barriers per frame: {:.1} calls ({:.1} with nothing passed to the host, {:.1} with an entry \
             ordering execute-indirect after it); entries {:.1} buffer, {:.1} texture; of the buffer entries {:.1} \
             kept as global barriers ({:.1} of them given any access, their pair being none a global barrier takes), \
             dropped {:.1} with SyncBefore NONE and {:.1} with SyncAfter NONE; of the texture entries {:.1} passed as \
             texture barriers on their host textures and {:.1} not (the host refused the texture; must be 0); {:.1} \
             groups of an unknown type or count and {:.1} entries with a value outside the title's mappings, each \
             made a full barrier; of the buffer entries {most}, {:.1} name {} other objects",
            c[CALLS],
            c[EMPTY_CALLS],
            c[CALLS_ORDERING_INDIRECT],
            c[BUFFER_ENTRIES],
            c[TEXTURE_ENTRIES],
            c[PASSED],
            c[ANY_ACCESS],
            c[DROPPED_BEFORE],
            c[DROPPED_AFTER],
            c[TEXTURES_PASSED],
            c[TEXTURES_REFUSED],
            c[UNKNOWN_GROUPS],
            c[UNKNOWN_VALUES],
            others as f64 / frames,
            objects.len().saturating_sub(1),
        );
        tracing::debug!(
            "  the layer's own on title textures per frame: {:.1} subresource ranges taken to a copy layout and back at \
             a submission (uploads, the copy back, the capture, the present); at the title's barriers of depth \
             textures with a colour twin, {:.1} twins given what the depth texture holds (entering UNORDERED_ACCESS) \
             and {:.1} depth textures what the twin holds (leaving it), {:.1} not given (a range of a depth texture \
             with a stencil plane; must be 0)",
            c[BRACKETS],
            c[TWINS_IN],
            c[TWINS_OUT],
            c[TWINS_NOT],
        );
        {
            let moved = MOVED.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            let other = MOVED_OTHER.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            let mut sites: Vec<((&'static str, u32), [u64; 7])> = moved.into_iter().collect();
            sites.sort_by_key(|(_, n)| std::cmp::Reverse(n.iter().sum::<u64>()));
            let mut all = [0u64; 7];
            for (_, n) in &sites {
                for (a, n) in all.iter_mut().zip(n) {
                    *a += n;
                }
            }
            let per = |n: u64| n as f64 / frames;
            let row = |n: &[u64; 7]| {
                let n: Vec<String> = n.iter().map(|&n| format!("{:.1}", per(n))).collect();
                n.join(" / ")
            };
            let by_site: Vec<String> = sites
                .iter()
                .take(16)
                .map(|((file, line), n)| format!("{}:{line} {}", file.rsplit(['/', '\\']).next().unwrap_or(file), row(n)))
                .collect();
            let mut other: Vec<((u32, u32), u64)> = other.into_iter().collect();
            other.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
            let other: Vec<String> = other
                .iter()
                .take(8)
                .map(|((layout, wanted), n)| {
                    format!("layout {} for state {wanted:#x} {:.1}", super::layout_name(*layout), per(*n))
                })
                .collect();
            tracing::debug!(
                "  uses of title textures by the title's commands per frame (once a list and texture and kind of use), by \
                 what the title's barriers said of the texture (its last one in the same list left the whole texture \
                 in a layout that holds the use / in one that does not / named a range of it / none in the list yet, \
                 and the last one of the lists submitted before it left it in a layout that holds the use / in one \
                 that does not / named a range of it / no title barrier submitted before named it: a texture the \
                 title does not track, in the common layout): {} in all; by the use's place in the code: {}; those \
                 in a layout that does not hold the use (must be none): {}",
                row(&all),
                by_site.join("; "),
                if other.is_empty() { "none".to_owned() } else { other.join(", ") },
            );
        }
        let mut pairs: Vec<(Global, u64)> = pairs.into_iter().collect();
        pairs.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let all = pairs.len();
        let top: Vec<String> =
            pairs.iter().take(10).map(|(g, n)| format!("{} {:.1}", g.text(), *n as f64 / frames)).collect();
        tracing::debug!(
            "  title barrier entries per frame by their values, the ten most frequent of {all}: {}",
            top.join(", ")
        );
        tracing::debug!(
            "  indirect executions of the title's own record per frame, by what orders the record: {:.1} unclamped \
             with the record in a UAV range bound earlier in its host list, {:.1} of them with a title barrier \
             ordering execute-indirect after the last such bind and {:.1} with none; {:.1} unclamped with the record \
             bound as a UAV nowhere earlier in its host list (written in another list or not by a shader: the dump's \
             scan places them); {:.1} clamped; {:.1} the first of their host list",
            c[INDIRECT_BOUND_ORDERED] + c[INDIRECT_BOUND_OPEN],
            c[INDIRECT_BOUND_ORDERED],
            c[INDIRECT_BOUND_OPEN],
            c[INDIRECT_ELSEWHERE],
            c[INDIRECT_CLAMPED],
            c[INDIRECT_FIRST],
        );
        tracing::debug!(
            "  commands per frame binding an unordered access view that a command which may store bound earlier in \
             the same host list, with no barrier call between: {:.1} indirect executions, {:.1} draws and dispatches \
             (views: textures by resource, buffers by title range, root views by address and set size, a table \
             entry's first view; views a program picks from the heap by index are not seen)",
            c[UNORDERED_INDIRECT],
            c[UNORDERED_OTHER],
        );
        tracing::debug!(
            "  host barrier calls per frame by site: {:.1} for the title's groups, {:.1} before, {:.1} between and \
             {:.1} after copies on the card, {:.1} before the dump's copies, {:.1} for pipeline syncs, {:.1} after a \
             clamp, {:.1} after Blackwell DOF, {:.1} after the distant windows' culling; {:.1} of these between \
             two draws of one target set in a host list (an upper bound on the render passes they end); pipeline \
             syncs seen: {:.1} 0x420, {:.1} 0x418",
            c[SITE_TITLE],
            c[SITE_COPY_BEFORE],
            c[SITE_COPY_BETWEEN],
            c[SITE_COPY_AFTER],
            c[SITE_DUMP],
            c[SITE_SYNC],
            c[SITE_CLAMP_AFTER],
            c[SITE_BLACKWELL_DOF_AFTER],
            c[SITE_WINDOW_VISIBILITY],
            c[BETWEEN_DRAWS],
            c[SYNC_420],
            c[SYNC_418],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Committed alias pool targets are given zeros only with their switch; the pool's
    /// heap's always (as `CLANCY_POOL_ZEROS` says).
    #[test]
    fn committed_pool_targets_zeroed_with_their_switch() {
        assert!(zeros_for(true, false, false));
        assert!(zeros_for(true, false, true));
        assert!(!zeros_for(false, true, false));
        assert!(zeros_for(false, true, true));
        assert!(!zeros_for(false, false, true));
    }

    /// A barrier of texture `n` over mips `mips` and slices `slices` of
    /// plane 0, to the shader-read layout.
    fn ranged(n: usize, mips: [u32; 2], slices: [u32; 2]) -> Texture {
        Texture {
            sync: [SYNC_ALL, SYNC_COMPUTE_SHADING],
            access: [ACCESS_COMMON, ACCESS_SHADER_RESOURCE],
            layout: [LAYOUT_COMMON, LAYOUT_SHADER_RESOURCE],
            resource: (0x1000 * n) as *mut core::ffi::c_void,
            sub: [mips[0], mips[1], slices[0], slices[1], 0, 1],
            flags: 0,
        }
    }

    fn shape(t: &[Texture]) -> Vec<(usize, [u32; 6])> {
        t.iter().map(|t| (t.resource as usize, t.sub)).collect()
    }

    #[test]
    fn neighbouring_mips_and_slices_of_one_texture_are_one_barrier() {
        // Mips 0, 1, 2 of slices 0-5: one barrier of mips 0-2.
        let mips = [ranged(1, [0, 1], [0, 6]), ranged(1, [1, 1], [0, 6]), ranged(1, [2, 1], [0, 6])];
        assert_eq!(shape(&texture_runs(&mips)), [(0x1000, [0, 3, 0, 6, 0, 1])]);
        // Slices one at a time, all mips: one barrier of the slices.
        let slices: Vec<_> = (0..4).map(|s| ranged(1, [0, 10], [s, 1])).collect();
        assert_eq!(shape(&texture_runs(&slices)), [(0x1000, [0, 10, 0, 4, 0, 1])]);
        // Mips of slice 0, then mips of slice 1: one run each, then both.
        let grid = [
            ranged(1, [0, 1], [0, 1]),
            ranged(1, [1, 1], [0, 1]),
            ranged(1, [0, 1], [1, 1]),
            ranged(1, [1, 1], [1, 1]),
        ];
        assert_eq!(shape(&texture_runs(&grid)), [(0x1000, [0, 2, 0, 2, 0, 1])]);
        // What joins is left in its place among the others.
        let mixed = [ranged(2, [0, 1], [0, 1]), ranged(1, [0, 1], [0, 1]), ranged(1, [1, 1], [0, 1]), ranged(3, [0, 1], [0, 1])];
        assert_eq!(
            shape(&texture_runs(&mixed)),
            [(0x2000, [0, 1, 0, 1, 0, 1]), (0x1000, [0, 2, 0, 1, 0, 1]), (0x3000, [0, 1, 0, 1, 0, 1])]
        );
    }

    #[test]
    fn barriers_that_differ_or_do_not_touch_stay_apart() {
        let a = ranged(1, [0, 1], [0, 1]);
        let apart = |b: Texture| {
            let two = [a, b];
            let runs = texture_runs(&two);
            assert!(matches!(runs, std::borrow::Cow::Borrowed(_)), "{:?}", shape(&runs));
        };
        // A gap, the same range, an overlap, another texture.
        apart(ranged(1, [2, 1], [0, 1]));
        apart(ranged(1, [0, 1], [0, 1]));
        apart(ranged(1, [0, 2], [0, 1]));
        apart(ranged(2, [1, 1], [0, 1]));
        // Both axes at once: not a rectangle.
        apart(ranged(1, [1, 1], [1, 1]));
        let b = ranged(1, [1, 1], [0, 1]);
        // Another layout, access or sync.
        apart(Texture { layout: [LAYOUT_COMMON, LAYOUT_UNORDERED_ACCESS], ..b });
        apart(Texture { access: [ACCESS_COMMON, ACCESS_COPY_SOURCE], ..b });
        apart(Texture { sync: [SYNC_ALL, SYNC_COPY], ..b });
        // Another plane.
        apart(Texture { sub: [1, 1, 0, 1, 1, 1], ..b });
        // A discard, a split barrier.
        apart(Texture { flags: FLAG_DISCARD, ..b });
        let split = Texture { sync: [SYNC_SPLIT, SYNC_COMPUTE_SHADING], ..a };
        let two = [split, Texture { sync: split.sync, ..b }];
        assert_eq!(texture_runs(&two).len(), 2);
        // Flat subresource indices (NumMipLevels 0), whole textures among them.
        let flat = |i| Texture { sub: [i, 0, 0, 0, 0, 0], ..a };
        assert_eq!(texture_runs(&[flat(0), flat(1)]).len(), 2);
        assert_eq!(texture_runs(&[Texture { sub: WHOLE, ..a }, Texture { sub: WHOLE, ..a }]).len(), 2);
        // A range that would wrap.
        let top = Texture { sub: [u32::MAX - 1, 1, 0, 1, 0, 1], ..a };
        let wraps = Texture { sub: [u32::MAX, 1, 0, 1, 0, 1], ..a };
        assert!(joined(&top, &wraps).is_none());
    }

    #[test]
    fn joined_ranges_cover_the_same_subresources() {
        // Every pair of neighbours a test above joins: the union of their
        // subresources, mip by slice, is the joined barrier's.
        let covered = |t: &Texture| -> std::collections::BTreeSet<(u32, u32)> {
            (t.sub[0]..t.sub[0] + t.sub[1]).flat_map(|m| (t.sub[2]..t.sub[2] + t.sub[3]).map(move |s| (m, s))).collect()
        };
        for (a, b) in [
            (ranged(1, [0, 2], [0, 3]), ranged(1, [2, 3], [0, 3])),
            (ranged(1, [1, 4], [2, 1]), ranged(1, [1, 4], [3, 5])),
        ] {
            let one = joined(&a, &b).expect("neighbours");
            let mut both = covered(&a);
            both.extend(covered(&b));
            assert_eq!(covered(&one), both);
            assert!(covered(&a).is_disjoint(&covered(&b)));
        }
    }

    #[test]
    fn a_repeated_global_barrier_is_given_once() {
        let g = Global { sync: [SYNC_COMPUTE_SHADING; 2], access: [ACCESS_UNORDERED_ACCESS; 2] };
        let h = Global { sync: [SYNC_ALL; 2], access: [ACCESS_COMMON; 2] };
        assert!(matches!(distinct_globals(&[g, h]), std::borrow::Cow::Borrowed(_)));
        assert_eq!(distinct_globals(&[g, h, g, g, h]).as_ref(), [g, h]);
        assert_eq!(distinct_globals(&[FULL, FULL]).as_ref(), [FULL]);
        assert!(distinct_globals(&[]).is_empty());
    }

    #[test]
    fn only_pooled_textures_taken_unwritten_into_a_read_layout_get_zeros() {
        const RT: u32 = 0x1;
        const DS: u32 = 0x2;
        const UAV: u32 = 0x4;
        const T2D: i32 = 3;
        const RGBA8: u32 = 28;
        let read = [LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE];
        // A typed render target discarded into a read layout: cleared.
        assert_eq!(zeroing(read, FLAG_DISCARD, RT, T2D, 1, RGBA8), Some(Zeroing::Clear));
        // Into unordered access (shaders write part of it, others read the rest): cleared too.
        assert_eq!(zeroing([LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS], FLAG_DISCARD, RT | UAV, T2D, 1, RGBA8), Some(Zeroing::Clear));
        // A texture only shaders write: zeros copied in.
        assert_eq!(zeroing([LAYOUT_UNDEFINED, LAYOUT_DIRECT_UNORDERED_ACCESS], FLAG_DISCARD, UAV, T2D, 1, RGBA8), Some(Zeroing::Copy));
        // A typeless target is copied into when shaders write it, else left.
        assert_eq!(zeroing(read, FLAG_DISCARD, RT | UAV, T2D, 1, 27), Some(Zeroing::Copy));
        assert_eq!(zeroing(read, FLAG_DISCARD, RT, T2D, 1, 27), None);
        // Left: no discard, not from undefined, into a layout written whole,
        // several samples, a depth texture, another shape, a compressed copy.
        assert_eq!(zeroing(read, 0, RT, T2D, 1, RGBA8), None);
        assert_eq!(zeroing([LAYOUT_COMMON, LAYOUT_SHADER_RESOURCE], FLAG_DISCARD, RT, T2D, 1, RGBA8), None);
        assert_eq!(zeroing([LAYOUT_UNDEFINED, LAYOUT_RENDER_TARGET], FLAG_DISCARD, RT, T2D, 1, RGBA8), None);
        assert_eq!(zeroing([LAYOUT_UNDEFINED, LAYOUT_COPY_DEST], FLAG_DISCARD, RT, T2D, 1, RGBA8), None);
        assert_eq!(zeroing(read, FLAG_DISCARD, RT, T2D, 4, RGBA8), None);
        assert_eq!(zeroing(read, FLAG_DISCARD, DS, T2D, 1, 40), None);
        assert_eq!(zeroing(read, FLAG_DISCARD, RT, 4, 1, RGBA8), None);
        assert_eq!(zeroing(read, FLAG_DISCARD, UAV, T2D, 1, 71), None);
        assert_eq!(zeroing([LAYOUT_UNDEFINED, LAYOUT_UNDEFINED], FLAG_DISCARD, RT, T2D, 1, RGBA8), None);
    }

    #[test]
    fn a_range_names_its_subresources_in_order() {
        // Three levels, two slices, one plane.
        let shape = [3, 2, 1];
        assert_eq!(named_subresources(shape, WHOLE, 64), [0, 1, 2, 3, 4, 5]);
        assert_eq!(named_subresources(shape, WHOLE, 2), [0, 1]);
        assert_eq!(named_subresources(shape, [4, 0, 0, 0, 0, 0], 64), [4]);
        assert!(named_subresources(shape, [6, 0, 0, 0, 0, 0], 64).is_empty());
        // Levels 1 and 2 of slice 1.
        assert_eq!(named_subresources(shape, [1, 2, 1, 1, 0, 1], 64), [4, 5]);
    }

    #[test]
    fn copy_source_holds_only_compatible_layouts() {
        for layout in [LAYOUT_COMMON, LAYOUT_GENERIC_READ, LAYOUT_COPY_SOURCE, LAYOUT_DIRECT_GENERIC_READ] {
            assert!(holds(layout, ACCESS_COPY_SOURCE), "layout {layout} should allow COPY_SOURCE");
        }
        for layout in [
            LAYOUT_RENDER_TARGET,
            LAYOUT_UNORDERED_ACCESS,
            LAYOUT_COPY_DEST,
            LAYOUT_SHADER_RESOURCE,
            LAYOUT_UNDEFINED,
        ] {
            assert!(!holds(layout, ACCESS_COPY_SOURCE), "layout {layout} must be bracketed before COPY_SOURCE");
        }
    }

    #[test]
    fn sync_none_is_kept_only_with_no_access() {
        let cases = [
            (LAYOUT_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE, false),
            (LAYOUT_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS, true),
            (LAYOUT_COPY_DEST, ACCESS_COPY_DEST, false),
            (LAYOUT_RENDER_TARGET, ACCESS_COMMON, false),
        ];
        for (layout, access, depth_unordered) in cases {
            let (_, actual_access, sync) = side(layout, access, SYNC_NONE, depth_unordered);
            assert_ne!(actual_access, ACCESS_NO_ACCESS);
            assert_eq!(sync, SYNC_ALL);
        }

        assert_eq!(
            side(LAYOUT_SHADER_RESOURCE, ACCESS_NO_ACCESS, SYNC_NONE, false),
            (LAYOUT_GENERIC_READ, ACCESS_NO_ACCESS, SYNC_NONE),
        );
        assert_eq!(
            side(LAYOUT_UNDEFINED, ACCESS_NO_ACCESS, SYNC_NONE, false),
            (LAYOUT_UNDEFINED, ACCESS_NO_ACCESS, SYNC_NONE),
        );
    }

    /// An entry that takes a texture out of UNDEFINED with no sync before
    /// (an alias pool member taken up) waits for all work before it; the
    /// side after, and every other side before, is [`side`]'s.
    #[test]
    fn leaving_undefined_with_no_sync_before_waits_for_all_work() {
        let taken_up = side(LAYOUT_UNDEFINED, ACCESS_NO_ACCESS, SYNC_NONE, false);
        assert_eq!(before_side(taken_up), (LAYOUT_UNDEFINED, ACCESS_NO_ACCESS, SYNC_ALL));
        let read = side(LAYOUT_SHADER_RESOURCE, ACCESS_NO_ACCESS, SYNC_NONE, false);
        assert_eq!(before_side(read), read);
        let ordered = side(LAYOUT_UNDEFINED, ACCESS_NO_ACCESS, SYNC_COMPUTE_SHADING, false);
        assert_eq!(before_side(ordered), ordered);
    }

    /// The wait before a copy names the writes before it and the copy's
    /// reads and writes after it, never any access, and D3D12 takes it in a
    /// global barrier.
    #[test]
    fn the_wait_before_a_copy_names_the_writes_and_the_copy() {
        assert_eq!(COPY_WAIT.sync, [SYNC_ALL, SYNC_COPY]);
        assert_ne!(COPY_WAIT.access[0], ACCESS_COMMON);
        assert_ne!(COPY_WAIT.access[1], ACCESS_COMMON);
        assert_ne!(COPY_WAIT.access[0] & ACCESS_UNORDERED_ACCESS, 0);
        assert_ne!(COPY_WAIT.access[1] & ACCESS_COPY_SOURCE, 0);
        assert!(COPY_WAIT.global_takes());
        assert!(COPY_WAIT.known());
        assert!(Wait::CopyBefore.global() == COPY_WAIT);
    }

    #[test]
    fn sync_all_is_never_combined_with_other_scopes() {
        let (_, _, sync) = side(
            LAYOUT_SHADER_RESOURCE,
            ACCESS_SHADER_RESOURCE,
            SYNC_ALL | SYNC_COPY,
            false,
        );
        assert_eq!(sync, SYNC_ALL);
    }

    #[test]
    fn multi_subresource_nonzero_mip_and_slice_layouts_require_copy_source_bracket() {
        // 4 mips x 3 array slices x 1 plane (12 subresources total)
        let shape = [4, 3, 1];
        let mip2_slice0 = 2; // mip 2, slice 0
        let mip1_slice2 = 1 + 2 * 4; // mip 1, slice 2 => flattened index 9

        let entries = [
            // Whole texture starts in shader resource
            (WHOLE, LAYOUT_SHADER_RESOURCE),
            // Transition mip 2, slice 0 (single-subresource index) to render target
            ([mip2_slice0, 0, 0, 0, 0, 0], LAYOUT_RENDER_TARGET),
            // Transition mips 1..3 of slices 1..3 (range) to UAV
            ([1, 2, 1, 2, 0, 1], LAYOUT_UNORDERED_ACCESS),
            // Unrelated transition on slice 0 mip 0 must not overwrite mip 2 or slice 2
            ([0, 0, 0, 0, 0, 0], LAYOUT_COPY_SOURCE),
        ];

        let rt_layout = resolve_subresource_layout(shape, LAYOUT_COMMON, entries, mip2_slice0).unwrap();
        assert_eq!(rt_layout, LAYOUT_RENDER_TARGET);
        assert!(!holds(rt_layout, ACCESS_COPY_SOURCE));

        let uav_layout = resolve_subresource_layout(shape, LAYOUT_COMMON, entries, mip1_slice2).unwrap();
        assert_eq!(uav_layout, LAYOUT_UNORDERED_ACCESS);
        assert!(!holds(uav_layout, ACCESS_COPY_SOURCE));

        // Mip 0, slice 0 was moved to COPY_SOURCE and needs no layout bracket
        let copy_layout = resolve_subresource_layout(shape, LAYOUT_COMMON, entries, 0).unwrap();
        assert_eq!(copy_layout, LAYOUT_COPY_SOURCE);
        assert!(holds(copy_layout, ACCESS_COPY_SOURCE));

        // Out-of-bounds subresource returns None
        assert_eq!(resolve_subresource_layout(shape, LAYOUT_COMMON, entries, 12), None);
    }

    #[test]
    fn blackwell_dof_after_barrier_orders_compute_uav_to_all_shading_srv() {
        let b = Wait::BlackwellDofAfter.global();
        assert_eq!(b.sync, [SYNC_COMPUTE_SHADING, SYNC_ALL_SHADING]);
        assert_eq!(b.access, [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE]);
        assert!(b.global_takes());
        assert!(b.known());
    }

    #[test]
    fn the_window_culling_is_followed_by_a_wait_for_everything_after_unless_switched_off() {
        let wait = after_compute_for(WINDOW_CULL_HASH, || true);
        assert!(wait == Some(Wait::WindowVisibility));
        let b = Wait::WindowVisibility.global();
        assert_eq!(b.sync, [SYNC_COMPUTE_SHADING, SYNC_ALL]);
        assert_eq!(b.access, [ACCESS_UNORDERED_ACCESS, ACCESS_COMMON]);
        assert!(b.global_takes());
        assert!(b.known());
        // Draws and indirect executions after it read what it wrote.
        assert!(b.orders_indirect());
        // Switched off (CLANCY_WINDOW_CULL_BARRIER=0): none.
        assert!(after_compute_for(WINDOW_CULL_HASH, || false).is_none());
        // Other programs: none, and the switch is not read for them.
        assert!(after_compute_for("577248728544d74b", || panic!("read")).is_none());
    }
}
