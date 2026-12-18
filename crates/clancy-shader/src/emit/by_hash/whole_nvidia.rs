// The entries of `by_hash::WHOLE_NVIDIA`: as `whole.rs`, read only with the NVIDIA forms
// (`crate::emit::nvidia_forms`), so that other hosts keep the forms they had.
&[
    // CS_TraceShadowRays_ScreenSpaceOnlyFullRes: 64-lane cross-half sums at 0x602c / 0x6080,
    // first-lane read at 0x6018, and the LDS tile word at 0x6304 / 0x6324; keeping both
    // 32-lane host waves in the wave-wide form merges the full 64-lane tile reductions.
    (0xeb9a_057a_81d1_8c42, Rule::WaveWide),
    // sr_tracing:CS_ResolveVolumetrics (8 x 8 x 1): sibling of CS_DeferredFallback_Fallback
    // (0x40bc5fd052acfdf4), with 0 LDS and 0 barriers. `WaveWideMade` fails `widen` /
    // `scalar_escapes` and falls back to 32-lane `with_local_waves`, whereas `LanePairs`
    // runs two console lanes per host thread with exact 64-lane probe-cell WaveActiveBitOr.
    (0x89ed0b98_1f99573c, Rule::LanePairs),
    // water_shading:CS_TransmissionVolumetrics_Tiled: unruled sibling of TV_Tiled_LocalLights
    // (0x6f225b641c5b0708). Has 24 whole-wave reductions behind 4 non-end skips and backward
    // branches that otherwise split 8 x 8 tile averages into 32-lane half-tiles.
    (0x5dc3b259_86622949, Rule::WaveWide),
    // ptx_prerender:ptfx_CS_lightAtlas_Trail: Trail sibling of ptfx_CS_lightAtlas_Sprite
    // (0x2561af9577c47289). Performs wave min/max/OR cluster bounds behind forward skips and
    // backward branches with scalar-made first-lane reads.
    (0xc06aa621_12ffba4c, Rule::WaveWideMade),
    // vfx_proj_decal_trail & vfx_triangleClip CS_DefragHeap_ComputeRelocations: 128-thread
    // defrag heap compute shaders whose unpatched form uses v_readlane_b32 ..., 63; run as
    // LanePairs so both 32-lane halves of a console wave execute together.
    (0x22338086_ea4c5364, Rule::LanePairs),
    (0x02384a60_fda6f2d0, Rule::LanePairs),
    // deferred_tiled:CS_WaterTransmittanceOpticalDepthProcessing: 3 whole-wave reductions behind
    // an s_cbranch_vccnz branch (not s_cbranch_execz), followed by a lane-0 image_store that
    // misses lanes 32..63 under half-wave lowering.
    (0xa9291095_52ce1e84, Rule::LanePairs),
]
