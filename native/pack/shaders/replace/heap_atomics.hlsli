// heap_atomics.hlsli - the title's counts in buffers it declares with a format (`RWBuffer<uint>`), through the view heap. A raw one through such a view is
// not defined in Direct3D 12: NVIDIA's and AMD's cards do it, an Intel Arc reaches a quarter of the buffer (`clancy_native_shader::emit::typed_counts`).
// A source that has them includes this file. The build compiles it once more with `TYPED_COUNTS`, for Intel cards; without that word it is what it was.
//
// HEAP_ATOMICS(raw, slot): what `InterlockedAdd` and `InterlockedMax` are called on, with the byte of a dword as for a raw view; `raw` is the source's own
// function that takes the raw view from a slot of the heap. HEAP_ATOMICS_VIEW: its type.
// HEAP_ATOMICS_STRIDES: the source's own name for the list of what views are (t255), where it has one; set ahead of this file.
#ifdef TYPED_COUNTS
#include "counts.hlsli"

#ifndef HEAP_ATOMICS_STRIDES
ByteAddressBuffer heap_atomics_strides : register(t255, space1);
#define HEAP_ATOMICS_STRIDES heap_atomics_strides
#endif

struct TypedAtomics
{
    uint slot;
    void InterlockedAdd(uint at, uint value, out uint was) { was = counted_add(HEAP_ATOMICS_STRIDES, slot, at, value); }
    void InterlockedMax(uint at, uint value, out uint was) { was = counted_max(HEAP_ATOMICS_STRIDES, slot, at, value); }
};

TypedAtomics typed_atomics(uint slot)
{
    TypedAtomics view;
    view.slot = slot;
    return view;
}

#define HEAP_ATOMICS_VIEW TypedAtomics
#define HEAP_ATOMICS(raw, slot) typed_atomics(slot)
#else
#define HEAP_ATOMICS_VIEW RWByteAddressBuffer
#define HEAP_ATOMICS(raw, slot) raw(slot)
#endif
