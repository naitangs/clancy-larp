# Replacements as they were before their hit reads were guarded

Each `<hash>.<stage>.hlsl` here is the source of the replacement of the same name in `shaders/replace` as it
was before its reads of a committed ray query hit (instance, geometry, primitive, triangle face, barycentrics)
were put behind the test that there is a hit. D3D12 leaves those reads undefined on a miss; these sources read
them first and dropped a miss's values after (a select on the hit), so the picture is the same with either.

The build (`apps/clancy/build.rs`) compiles each one, with the includes of `shaders/replace`, into
`target/shader-replace/unguarded/` (and `unguarded/heap-2097152/` for the wide view heap). A run with
`CLANCY_RT_HIT_GUARD=0` uses them in place of the guarded builds (`crates/clancy-gpu/src/shader_replace.rs`);
the default uses the guarded ones on every card.

They are kept as they were: a change to a replacement goes to its source in `shaders/replace`, and the
same change to its copy here, or the copy is taken out (and with it the switch's effect on that program; the
build then deletes its compiled copies). `apps/clancy/tests/shader_sources.rs` fails while a copy and its
replacement differ in anything but the guard.
