// The volumetric fog: the march through haze, clouds and local lights of one kind of tile. The title compiles one source into 32 programs. N, the
// number of the kind's list of tiles, is a set of features:
//   1 clustered local lights        2 cloud layers (coverage, noise, their own march towards the sun)
//   4 the cloud map's sheet         8 two height ramps         16 nothing more (a second set of lists)
// A program (`<hash>.compute.hlsl`) defines FOG_CLASS (N) and the registers its views have (AT_*, as the translator numbers them on NVIDIA's cards)
// and includes this file. One group is one tile of 8 x 4 and one wave of 32 lanes: a light's number is the same in every lane.
//
// What differs from the translation is the order of the work, not the arithmetic:
// - Buffer reads that are the same for all steps are read once, in one burst, at the start.
// - Nearly every fetch of a step depends on the step's position alone. They are issued in a few bursts, each followed by arithmetic that does not
//   need it, instead of one after the other between branches: a step without lights and clouds goes about 4 times to memory and back, the
//   translation's 15 times. A kind of tile has often a few dozen tiles on the picture: what such a dispatch takes is the longest ray, not the sum.
// - The sun's shadow taps and the lights go first, while little is alive. A light changes what the medium adds up to by a scale and an addend, so
//   the lights are summed without the medium and applied to it afterwards.
// - What reaches a cloud from the sun is a sum with one factor, the light left behind the layers above: the march towards the sun keeps that sum
//   and the factor, not the dozen terms they come from.
// - The march carries 15 or 16 values instead of 25 to 29: the half-resolution pixel is written where the ray crosses its depth, the clouds' drift
//   is one sum, the pixel's place is kept in the low bits of its two counters.
// - A constant's reciprocal is taken once and kept finite, so that zero times it is zero (the console's product rule).
//
// Origin: NOTICE.md.

#include "view_heap_layout.hlsli"

#define FOG_LIGHTS (FOG_CLASS & 1)
#define FOG_CLOUDS (FOG_CLASS & 2)
#define FOG_SHEET  (FOG_CLASS & 4)
#define FOG_RAMPS  (FOG_CLASS & 8)
#define FLOAT_MAX 3.402823466e+38f

cbuffer UserData : register(b0, space0) { uint4 ud[3]; };           // [1].xy table offsets, .w group base, [2].x how early the raw views begin
cbuffer Medium   : register(AT_Medium, space1) { float4 M[214]; };       // 0/101
cbuffer Shadow   : register(AT_Shadow, space1) { float4 S[36]; };        // 1/19
cbuffer Atmo     : register(AT_Atmo, space1) { float4 A[15]; };        // 0/99
cbuffer Cam      : register(AT_Cam, space1) { float4 C[30]; };        // 1/20

ByteAddressBuffer sceneBuf : register(AT_sceneBuf, space1);                // 0/9
ByteAddressBuffer skyBuf   : register(AT_skyBuf, space1);                // 0/8
ByteAddressBuffer expBuf   : register(AT_expBuf, space1);                // 0/6
ByteAddressBuffer camBuf   : register(AT_camBuf, space1);                // 1/2
ByteAddressBuffer lightBuf : register(AT_lightBuf, space1);                  // 0/11
ByteAddressBuffer sunBuf   : register(AT_sunBuf, space1);                  // 1/0

Texture3D<float4>      cellNoise     : register(AT_cellNoise, space2);        // 0/43
Texture3D<float4>      warpNoise     : register(AT_warpNoise, space2);        // 0/24
Texture2D<float4>      shadowMap     : register(AT_shadowMap, space2);        // 0/20
Texture2D<float4>      shadowColour  : register(AT_shadowColour, space2);        // 0/42
Texture2D<float4>      shadowDepth2  : register(AT_shadowDepth2, space2);        // 0/50
Texture2D<float4>      tileDepth     : register(AT_tileDepth, space2);       // 1/5
Texture2D<float4>      phaseLut      : register(AT_phaseLut, space2);       // 0/34
Texture2D<float4>      heightMap     : register(AT_heightMap, space2);       // 0/25
Texture2DArray<float4> skyLightHigh  : register(AT_skyLightHigh, space2);       // 0/31
Texture3D<float4>      stepLimit     : register(AT_stepLimit, space2);       // 0/35
Texture2DArray<float4> skyLightLow   : register(AT_skyLightLow, space2);       // 0/36
Texture3D<float4>      volumeMie     : register(AT_volumeMie, space2);       // 0/40
Texture3D<float4>      froxelDepth   : register(AT_froxelDepth, space2);       // 0/53
Texture2D<float4>      cloudShadow   : register(AT_cloudShadow, space2);       // 0/64
Texture2D<float4>      fogColour     : register(AT_fogColour, space2);       // 0/66
Texture2D<float4>      shadowRange   : register(AT_shadowRange, space2);       // 0/67
Texture3D<float4>      ambientVolume : register(AT_ambientVolume, space2);       // 0/79
Texture3D<float4>      volumeExt     : register(AT_volumeExt, space2);       // 0/80
Texture3D<float4>      volumeMulti   : register(AT_volumeMulti, space2);       // 0/83
Texture3D<float4>      volumeRay     : register(AT_volumeRay, space2);       // 0/87
Texture1D<float4>      sunTint       : register(AT_sunTint, space2);       // 0/89
Texture3D<float4>      volumeScat    : register(AT_volumeScat, space2);       // 0/92
Texture2D<float4>      waterColour   : register(AT_waterColour, space2);       // 0/19
Texture2D<uint4>       tileMask      : register(AT_tileMask, space2);       // 0/71
Texture2DArray<float4> blueNoise     : register(AT_blueNoise, space2);       // 0/75
Buffer<float4>         tileList      : register(AT_tileList, space2);       // 1/1
Texture2D<float4>      fullDepth     : register(AT_fullDepth, space2);       // 1/4
Texture2D<float4>      nearDepth     : register(AT_nearDepth, space2);       // 1/6
Texture2D<float4>      halfDepth     : register(AT_halfDepth, space2);       // 1/8
cbuffer FrameCb  : register(AT_FrameCb, space1) { uint4 frameRows[4096]; };  // 0/100: the frame's constants, and nine rows a light
#if FOG_LIGHTS
Buffer<float4>         lightColours  : register(AT_lightColours, space2);        // 0/5
Texture3D<uint4>       clusters      : register(AT_clusters, space2);        // 0/58
Texture2D<float4>      rayRange      : register(AT_rayRange, space2);       // 0/54
#endif
#if FOG_CLOUDS
Texture3D<float4>      coverage      : register(AT_coverage, space2);        // 0/26
Texture3D<float4>      cloudAmbient  : register(AT_cloudAmbient, space2);       // 0/97
#endif
#if FOG_SHEET
Texture2D<float4>      cloudMap      : register(AT_cloudMap, space2);       // 0/32
Texture2D<float4>      cloudMapTop   : register(AT_cloudMapTop, space2);       // 0/90
#endif

RWTexture3D<float4> sliceT      : register(AT_sliceT, space2);             // 1/11
RWTexture3D<float4> sliceL      : register(AT_sliceL, space2);             // 1/12
RWTexture2D<float4> rwBloom     : register(AT_rwBloom, space2);             // 1/13
RWTexture2D<float4> rwDensity   : register(AT_rwDensity, space2);             // 1/18
RWTexture2D<float4> rwHalfT     : register(AT_rwHalfT, space2);             // 1/9
RWTexture2D<float4> rwT         : register(AT_rwT, space2);             // 1/10
RWTexture2D<float4> rwHalfL     : register(AT_rwHalfL, space2);             // 1/14
RWTexture2D<float4> rwMotion    : register(AT_rwMotion, space2);             // 1/15
ByteAddressBuffer   slotTables  : register(t252, space1);           // the slots of the last two it writes

SamplerState           sLinear : register(s0, space0);
SamplerState           sVolume : register(s1, space0);
#if FOG_CLOUDS
SamplerState           sCover  : register(s2, space0);
SamplerState           sWarp   : register(s3, space0);
SamplerState           sNoise  : register(s4, space0);
SamplerState           sMap    : register(s5, space0);
SamplerState           sShadow : register(s6, space0);
SamplerComparisonState sCmp    : register(s7, space0);
#else
SamplerState           sWarp   : register(s2, space0);
SamplerState           sMap    : register(s3, space0);
SamplerState           sNoise  : register(s4, space0);
SamplerState           sShadow : register(s5, space0);
SamplerComparisonState sCmp    : register(s6, space0);
#endif

// The console's table: four frame offsets (integers), then the detail noise's (floats); everything past 32 is the same.
static const uint codeWords[33] = {
    0u, 2u, 1u, 3u, 0u, 0u, 0u, 1056964608u, 0u, 0u, 0u, 1056964608u, 0u, 0u, 0u, 1056964608u, 1056964608u,
    1056964608u, 0u, 1056964608u, 0u, 1056964608u, 0u, 1056964608u, 1056964608u, 1056964608u, 1056964608u, 1056964608u,
    0u, 0u, 0u, 3212902400u, 3214868480u
};

float max3(float3 v) { return max(max(v.x, v.y), v.z); }
// dxc regroups plain products and sums. These two stay as they are written, at the same cost: what decides the steps'
// lengths keeps the program's own rounding, or the last bits add up from step to step.
float mulAsIs(float a, float b) { return mad(a, b, 0.0f); }
float addAsIs(float a, float b) { return mad(-a, -1.0f, b); }      // (dxc makes a plain sum of a factor of 1)

// Finite, so that a zero times it is zero.
float rcpFinite(float x) { return clamp(1.0f / x, -FLOAT_MAX, FLOAT_MAX); }
float dot3(float3 a, float3 b) { return mad(a.z, b.z, mad(a.x, b.x, a.y * b.y)); }
// A constant's row by a point: x first, as the console adds them.
float row3(float3 r, float3 p) { return mad(r.z, p.z, mad(r.y, p.y, r.x * p.x)); }
// The square of a distance of the planet's size, whose last bits move the end of a ray by a thousandth of its length:
// the programs with lights add up rounded products, the others fuse them, and so does this.
float farSquare(float3 v)
{
#if FOG_LIGHTS
    return (v.z * v.z) + ((v.y * v.y) + (v.x * v.x));
#else
    return mad(v.z, v.z, mad(v.y, v.y, v.x * v.x));
#endif
}
// x^-1.5
float invPow15(float x) { return 1.0f / exp2(1.5f * log2(x)); }

float3 toShadow(float3 p)
{
    return mad(S[2].xyz, p.z, mad(S[1].xyz, p.y, S[0].xyz * p.x));
}

float cascadeEdge(float3 p, bool zEdge)
{
    float e = max(abs(p.x), abs(p.y));
    return zEdge ? max(5.0000005f * max(0.0f, abs(p.z - 0.5f) - 0.4f), e) : e;
}

// The first cascade that holds q. Written out: the constants are operands then, and nothing of a cascade stays alive.
void pickCascade(float3 q, float limit, bool first, bool zEdge, out uint id, out float3 p, out float edge)
{
    if (first)
    {
        p = mad(S[9].xyz, q, S[13].xyz);
        edge = cascadeEdge(p, zEdge);
        if (limit > edge) { id = 0u; return; }
    }
    p = mad(S[10].xyz, q, S[14].xyz);
    edge = cascadeEdge(p, zEdge);
    if (limit > edge) { id = 1u; return; }
    p = mad(S[11].xyz, q, S[15].xyz);
    edge = cascadeEdge(p, zEdge);
    if (limit > edge) { id = 2u; return; }
    id = 3u;
    p = mad(S[12].xyz, q, S[16].xyz);
    edge = cascadeEdge(p, zEdge);
}

// Atlas coordinate of a point in cascade id.
float3 atlas(uint id, float3 p) { return float3(0.5f + p.x, 0.25f * ((0.5f + float(id)) + p.y), p.z); }

float tapShadow(float3 uvz) { return shadowMap.SampleCmpLevelZero(sCmp, uvz.xy, uvz.z); }

#if FOG_LIGHTS
// What the falloff of a light does not need: detail noise, densities, colours.
#define LIGHT_REST \
    uint4 r4 = frameRows[row + 4u]; \
    uint r5w = frameRows[row + 5u].w; \
    float3 colour = lightColours.Load(light * 2u).xyz; \
    float3 glow = lightColours.Load(light * 2u + 1u).xyz;
#endif

#if FOG_CLOUDS
// One cloud layer's density from its coverage c: rows r .. r + 4 of the medium. n1, n2, n3: the three noises, -1..1.
#define CLOUD_LAYER(r, c, best) \
    [branch] if (0.0f < (c)) \
    { \
        float4 prof = mad(M[r + 1] - M[r], saturate(mad(h01, M[r + 2].w, M[r + 2].z)), M[r]); \
        float d = mad(mad(M[r + 4].x, n1.y, M[r + 3].x * n1.x), prof.x, mad(M[r + 4].y, n2.y, M[r + 3].y * n2.x) * prof.y); \
        d = mad(M[r + 4].w - M[r + 3].w, (c), M[r + 3].w) + mad(mad(M[r + 4].z, n3.y, M[r + 3].z * n3.x), prof.z, d); \
        d = max(0.0f, mulAsIs(prof.w, saturate(M[r + 2].x * (c))) * d); \
        best = max(best, mad(M[149].w - M[149].z, saturate(mad(abs((c) - d), M[149].y, M[149].x)), M[149].z) * d); \
    }
// The same with two noises, for the march towards the light: row r + 6 scales it.
#define CLOUD_LAYER_LIT(r, c, best) \
    [branch] if (0.0f < (c)) \
    { \
        float s = saturate(mad(lh, M[r + 2].w, M[r + 2].z)); \
        float d = mad(mad(M[r + 4].y, n2.y, M[r + 3].y * n2.x), mad(M[r + 1].y - M[r].y, s, M[r].y), mad(M[r + 4].w - M[r + 3].w, (c), M[r + 3].w)); \
        d = (mad(M[r + 1].w - M[r].w, s, M[r].w) * saturate(M[r + 2].x * (c))) * mad(mad(M[r + 4].x, n1.y, M[r + 3].x * n1.x), mad(M[r + 1].x - M[r].x, s, M[r].x), d); \
        d = max(0.0f, d); \
        best = max(best, mad(M[149].w - M[149].z, saturate(mad(abs(mad(-d, M[r + 6].x, (c))), M[149].y, M[149].x)), M[149].z) * (M[r + 6].x * d)); \
    }

// Density of the layers at a point of the march towards the light, from fetches that are already under way.
float litDensity(float lh, float4 cov, float2 n1, float2 n2)
{
    float best = 0.0f;
    if (1.0f > lh && 0.0f < lh)
    {
        cov = saturate(32.0f * lh) * cov;
        n1 = mad(n1, 2.0f, -1.0f);
        n2 = mad(n2, 2.0f, -1.0f);
        CLOUD_LAYER_LIT(186, cov.x, best)
        CLOUD_LAYER_LIT(193, cov.y, best)
        CLOUD_LAYER_LIT(200, cov.z, best)
        CLOUD_LAYER_LIT(207, cov.w, best)
    }
    return saturate(best);
}
#endif

[numthreads(8, 4, 1)]
void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID)
{
    uint biases = WaveReadLaneFirst(ud[2].x);
    uint sceneAt = ((biases >> (2u * EARLY_sceneBuf)) & 3u) << 2u;
    uint skyAt = ((biases >> (2u * EARLY_skyBuf)) & 3u) << 2u;
    uint expAt = ((biases >> (2u * EARLY_expBuf)) & 3u) << 2u;
    uint camAt = ((biases >> (2u * EARLY_camBuf)) & 3u) << 2u;
    uint lightAt = ((biases >> (2u * EARLY_lightBuf)) & 3u) << 2u;
    uint sunAt = ((biases >> (2u * EARLY_sunBuf)) & 3u) << 2u;

    // ---- what is the same for the whole group, in one burst, and one copy of it for the wave
    uint tile = asuint(tileList.Load(min(asuint(M[151].x) * asuint(M[151].y) * uint(FOG_CLASS) + (gid.x + ud[1].w), 0x7ffffffu)).x);
    float4 cam0 = camBuf.Load<float4>(camAt);
    float4 cam16 = camBuf.Load<float4>(camAt + 16u);
    float4 cam32 = camBuf.Load<float4>(camAt + 32u);
    float4 cam48 = camBuf.Load<float4>(camAt + 48u);
    float2 cam68 = camBuf.Load<float2>(camAt + 68u);
    float3 exposure = expBuf.Load<float3>(expAt);
    uint2 maskSize = sceneBuf.Load2(sceneAt + 900u);
    float hazeLimit = sceneBuf.Load<float>(sceneAt + 1224u);
    uint cascadeMode = sceneBuf.Load(sceneAt + 1324u);
    float regionTop = sceneBuf.Load<float>(sceneAt + 1756u);
#if FOG_SHEET
    float2 mapScale = skyBuf.Load<float2>(skyAt + 148u);
    float2 mapBias = skyBuf.Load<float2>(skyAt + 160u);
#endif
    float sliceRcp = skyBuf.Load<float>(skyAt + 576u);
    float4 sliceScale = skyBuf.Load<float4>(skyAt + 592u);      // .zw: the planet's centre
    uint ambientSlices = skyBuf.Load(skyAt + 1012u);
    float2 ambientDepth = skyBuf.Load<float2>(skyAt + 1024u);
    float3 skyMap = skyBuf.Load<float3>(skyAt + 1996u);
    float4 sunLight = lightBuf.Load<float4>(lightAt + 144u);
    float sunFog = lightBuf.Load<float>(lightAt + 240u);
    float3 sunDir = sunBuf.Load<float3>(sunAt + 272u);
#if FOG_LIGHTS
    float3 maskedSun = sunBuf.Load<float3>(sunAt + 328u);
    float2 clusterRange = asfloat(frameRows[1].xy);
#endif

    float2 lowRes = asfloat(frameRows[0].zw);

    // ---- the tile, its pixel and the ray
    tile = WaveReadLaneFirst(tile);
    uint2 tileAt = uint2((tile << 3u) & 2040u, ((tile >> 8u) & 255u) << 2u);
    uint2 px = tileAt + tid.xy;
    uint2 cell = (px * 43691u) >> 17u;          // px / 3
    uint2 at = cell * 3u;
    float2 own = tileDepth.Load(int3(px, 0)).xy;
    float d0 = tileDepth.Load(int3(at, 0)).y;
    float d1 = tileDepth.Load(int3(at + uint2(1u, 0u), 0)).y;
    float d2 = tileDepth.Load(int3(at + uint2(2u, 0u), 0)).y;
    float d3 = tileDepth.Load(int3(at + uint2(0u, 1u), 0)).y;
    float d4 = tileDepth.Load(int3(at + uint2(1u, 1u), 0)).y;
    float d5 = tileDepth.Load(int3(at + uint2(2u, 1u), 0)).y;
    float d6 = tileDepth.Load(int3(at + uint2(0u, 2u), 0)).y;
    float d7 = tileDepth.Load(int3(at + uint2(1u, 2u), 0)).y;
    float d8 = tileDepth.Load(int3(at + uint2(2u, 2u), 0)).y;
    cam0 = WaveReadLaneFirst(cam0);
    cam16 = WaveReadLaneFirst(cam16);
    cam32 = WaveReadLaneFirst(cam32);
    cam48 = WaveReadLaneFirst(cam48);
    cam68 = WaveReadLaneFirst(cam68);
    exposure = WaveReadLaneFirst(exposure);
    maskSize = WaveReadLaneFirst(maskSize);
    sliceRcp = rcpFinite(WaveReadLaneFirst(sliceRcp));
    sliceScale = WaveReadLaneFirst(sliceScale);
    float2 planet = sliceScale.zw;
#if FOG_LIGHTS
    lowRes = WaveReadLaneFirst(lowRes);
    clusterRange = WaveReadLaneFirst(clusterRange);
#endif
    float depth = own.y;
    // The farthest pixel of a 3x3 cell writes the cell's slices.
    bool writesSlices = depth == max(max(max(max(max(max(max(max(max(0.0f, d0), d1), d2), d3), d4), d5), d6), d7), d8);

    uint kind = uint(own.x);
    uint2 full = px << 1u;
    full.x |= (kind == 1u || kind == 2u) ? 1u : 0u;
    full.y |= (kind == 2u || kind == 3u) ? 1u : 0u;
    float2 uv = M[27].xy * (0.5f + float2(full));

    float2 ndc = float2(mad(uv.x, 2.0f, -1.0f), mad(uv.y, -2.0f, 1.0f));
    float3 ray = float3(mad(cam16.x, ndc.x, mad(ndc.y, cam16.y, cam16.z)), mad(cam16.w, ndc.x, mad(ndc.y, cam32.x, cam32.y)),
        mad(cam32.z, ndc.x, mad(ndc.y, cam32.w, cam48.x)));
    float camWater = cam48.z;           // +56

    uint2 maskPx = uint2(cam68 * uv);
    uint2 lowPx = uint2(lowRes * uv);
    uint maskBits = tileMask.Load(int3(min(maskSize.x - 1u, maskPx.x), min(maskSize.y - 1u, maskPx.y >> 4u), 0)).x;
    float jitter = blueNoise.Load(int4(full & 63u, 0, 0)).x;
    float nearLimit = nearDepth.Load(int3(lowPx, 0)).x;
#if FOG_LIGHTS
    float rangeFar = rayRange.Load(int3(lowPx, 0)).y;
#endif
    // The half-resolution pixel's depth; NO_HALF: it has none, HALF_DONE: the ray has passed it.
    static const uint NO_HALF = 0xbf800000u, HALF_DONE = 0xc0000000u;
    float halfT = asfloat(NO_HALF);
    if ((asuint(M[150].w) & 512u) != 0u)
    {
        halfT = halfDepth.Load(int3(px, 0)).x;
        halfT = asuint(halfT) != 0xffffffffu ? halfT : asfloat(NO_HALF);
    }

    float t = 0.0f;
    [branch] if ((maskBits & (1u << (maskPx.y & 15u))) != 0u)
    {
        float4 around = fullDepth.GatherRed(sLinear, uv);
        float nearest = min(min(min(around.x, around.y), around.z), around.w);
        if (0.0f < nearest)
        {
            t = max(0.0f, cam0.z * rcpFinite((cam0.w + 1.0f) - nearest));
        }
    }

    // ---- where the ray leaves the medium: its top and the ground of the planet (precise: see farSquare)
    float rr = dot3(ray, ray);
    bool noRay = 0.0f == rr;
    float inv2rr = rcpFinite(rr + rr);
    float3 toCentre = float3(-C[12].x - planet.x, -C[12].y - planet.y, M[145].z - C[12].z);
    float top = M[62].y + M[145].z;
    float b1 = mad(toCentre.z, ray.z, mad(toCentre.x, ray.x, toCentre.y * ray.y)) * 2.0f;
    precise float q1 = mad(b1, b1, -((farSquare(toCentre) - (top * top)) * (4.0f * rr)));
    bool miss1 = 0.0f > q1 || noRay;
    float s1 = sqrt(q1);
    precise float near1 = miss1 ? -1.0f : ((-b1 - s1) * inv2rr);
    precise float far1 = miss1 ? -1.0f : ((s1 - b1) * inv2rr);
    float3 kmCentre = float3(-0.001f * C[12].x - A[2].y, -0.001f * C[12].y - A[2].z, A[2].x + (-0.001f * C[12].z - A[2].w));
    float b2 = mad(kmCentre.z, ray.z, mad(kmCentre.x, ray.x, kmCentre.y * ray.y)) * 2.0f;
    precise float q2 = mad(b2, b2, -((farSquare(kmCentre) - (A[2].x * A[2].x)) * (4.0f * rr)));
    bool miss2 = 0.0f > q2 || noRay;
    float s2 = sqrt(q2);
    precise float ground = miss2 ? -1000.0f : (1000.0f * ((s2 - b2) * inv2rr));
    precise float groundNear = miss2 ? -1000.0f : (1000.0f * ((-b2 - s2) * inv2rr));
    float tEnd = (0.0f < near1 || 0.0f < far1) ? min(depth, max(near1, far1)) : 0.0f;
    if (0.0f < ground && 0.0f < groundNear && camWater < depth)
    {
        tEnd = min(min(depth, groundNear), ground);
    }
    tEnd = min(M[128].z, tEnd);

    jitter = frac(0.25f * float(int(codeWords[min(uint(int(M[75].x)) & 0x3fffffffu, 32u)])) + jitter);
    jitter = jitter >= 1.0f ? 0.99999994f : jitter;

    // ---- the state of the march
    float dt = 0.1f, budget = M[145].y;
    float3 L = 0.0f.xxx, T = 1.0f.xxx;
    float weightSum = 0.0f, weightT = 0.0f, drift = 0.0f, densest = 0.0f;
    uint steps = tid.x | (tid.y << 3u);                         // bits 0..4 the lane's place in the tile, above them the steps
    uint slices = (cell.x << 8u) | (cell.y << 20u);             // bits 0..7 the next slice, above them the 3x3 cell
    bool inWater = false;
    float sliceMul = 68.0f * sliceScale.x;
    float rcpClear = WaveReadLaneFirst(rcpFinite(1.0f - M[65].z));

    [branch] if (M[65].z < 1.0f && t <= tEnd)
    {
        // ---- what the steps share: one burst of buffer reads, then the phase functions
        float invLen = rsqrt(max(rr, 1.1754944e-38f));
        float3 dir = invLen * ray;
        float cosSun = min(max(mad(M[73].z, dir.z, mad(M[73].x, dir.x, M[73].y * dir.y)), -1.0f), 1.0f);
        bool towardsSun = 0.0f < cosSun;
        float absCos = abs(cosSun);
        float acosRoot = sqrt(1.0f - absCos);
        float acosPoly = mad(absCos, mad(absCos, mad(absCos, -0.0187293f, 0.074261f), -0.2121144f), 1.5707288f);
        float acosAbs = acosRoot * acosPoly;
        float3 lutSun = phaseLut.SampleLevel(sLinear, float2(towardsSun ? 0.4375f : 0.5625f, saturate(2.864789f * acosAbs)), 0.0f).xyz;

        float minus2Cos = -(cosSun + cosSun);
        float cos2 = mad(cosSun, cosSun, 1.0f);
        float phaseRay = 0.059683103f * cos2;
        float g2 = A[6].w * A[6].w;
        float phaseMie = ((0.119366206f * (1.0f - g2)) * (1.0f / (2.0f + g2))) * cos2 * invPow15(mad(A[6].w, minus2Cos, 1.0f + g2));
        float f2 = M[160].x * M[160].x;
        float phaseSky = M[160].y * (0.07957747f * ((1.0f - f2) * invPow15(mad(M[160].x, minus2Cos, 1.0f + f2))));
        float lutRow = saturate(1.9098593f * (-0.5235988f + (towardsSun ? mad(-acosRoot, acosPoly, 3.1415927f) : acosAbs)));
        lutSun = (towardsSun ? M[71].x : M[71].y) * lutSun;
#if FOG_CLOUDS
        // The droplets' phase function: two lobes whose shape follows the droplet size.
        float dA = WaveReadLaneFirst(exp2(-0.61882097f - 3.1837249f * (1.0f / (3.91029f + M[126].w))));
        float dB = WaveReadLaneFirst(exp2(-0.1429086f * (1.0f / (-1.67154f + M[126].w))));
        float dC = WaveReadLaneFirst(exp2(5.229611f - 11.964097f * (1.0f / (5.52825f + M[126].w))));
        float dW = WaveReadLaneFirst(exp2(-0.96067333f - 0.8642969f * (1.0f / (-0.641583f + M[126].w))));
        float lobeA = ((0.07957747f * (1.0f - dA * dA)) * invPow15(mad(minus2Cos, dA, 1.0f + dA * dA))) * mad(cosSun * cosSun, dC, 1.0f);
        float lobeB = (0.07957747f * (1.0f - dB * dB)) * invPow15(mad(minus2Cos, dB, 1.0f + dB * dB));
        float phaseCloud = mad(dW, mad(lobeA, 1.0f / mad(1.0f + (dA * dA + dA * dA), 0.33333334f * dC, 1.0f), -lobeB), lobeB);
#endif
#if FOG_LIGHTS
        float cam52 = cam48.y;
        float clusterScale = rcpFinite(max(min(rangeFar, cam52), min(max(rangeFar, cam52), clusterRange.y)) - clusterRange.x);
#endif

        // More shadow taps along a step near the camera and across the light.
        sunDir = WaveReadLaneFirst(sunDir);
        float cosTaps = mad(dir.z, -sunDir.z, mad(dir.x, -sunDir.x, dir.y * -sunDir.y));
        float across = saturate(1.0f - 0.31830987f * mad(mad(cosTaps * cosTaps, -0.698131f, -0.872664f), cosTaps, 1.5707964f));

#if FOG_SHEET
        mapScale = WaveReadLaneFirst(mapScale);
        mapBias = WaveReadLaneFirst(mapBias);
        float rcpBase = WaveReadLaneFirst(rcpFinite(M[62].x));
#endif
        float ambientStep = WaveReadLaneFirst(1.0f / float(ambientSlices));
        ambientDepth = WaveReadLaneFirst(ambientDepth);
        skyMap = WaveReadLaneFirst(skyMap);
        sunLight = WaveReadLaneFirst(sunLight);
        sunFog = WaveReadLaneFirst(sunFog);
        hazeLimit = WaveReadLaneFirst(hazeLimit);
        regionTop = WaveReadLaneFirst(regionTop);
        bool firstCascade = WaveReadLaneFirst(cascadeMode) == 0x3f800000u;
#if FOG_LIGHTS
        maskedSun = WaveReadLaneFirst(maskedSun) - 1.0f;
#endif
        bool noShadow = asuint(S[3].w) == 0u;
        bool zEdge = asuint(S[28].y) != 0u;
        float cascadeLimit = 0.5f - (S[23].z + S[23].z);
        float rcpStepEnd = WaveReadLaneFirst(rcpFinite(M[65].w));
        float rcpFogLod = WaveReadLaneFirst(rcpFinite(M[138].z));
        float rcpRing = WaveReadLaneFirst(rcpFinite(1.0f - M[141].w));
        float skyScale = 0.88622755f * exposure.z;
        float groundLift = min(0.05f, A[5].x - A[2].x);
#if FOG_CLOUDS
        float max53 = max3(M[53].xyz);
        bool driftOn = any(M[59].xyz != 0.0f);
#endif
        float max51 = max3(M[51].xyz);
        float rcpRegion = WaveReadLaneFirst(1.0f / (1e-07f + M[167].w));
#if FOG_SHEET
        float rcpTop = WaveReadLaneFirst(rcpFinite(-M[171].x));
#endif
        uint detailRow = asuint(M[31].z) * 3u;
        float3 detailA = WaveReadLaneFirst(asfloat(uint3(codeWords[min((detailRow + 4u) & 0x3fffffffu, 32u)],
            codeWords[min((detailRow + 5u) & 0x3fffffffu, 32u)], codeWords[min((detailRow + 6u) & 0x3fffffffu, 32u)])));
        float3 detailB = WaveReadLaneFirst(asfloat(uint3(codeWords[min((detailRow + 7u) & 0x3fffffffu, 32u)],
            codeWords[min((detailRow + 8u) & 0x3fffffffu, 32u)], codeWords[min((detailRow + 9u) & 0x3fffffffu, 32u)])));

        [loop] for (;;)
        {
            // ---- the step's length, the point it looks the medium up at, and that point's height
            dt = min(dt, max(0.01f, tEnd - t));
            // (precise: the lengths of the steps add up. Without it class 3's were a last bit off here and there, and the
            // fog behind a long march 3 parts in 10,000 off the translation's on an RTX 4070; with it, 1 in 10 million.)
            precise float tNext = dt + t;
            float tLook = mad(dt, jitter, t);
            float tp = min(tLook, tEnd);
            float3 p = mad(tp, ray, -C[12].xyz);
            float3 pc = C[12].xyz + p;
            float3 pr = float3(p.xy - planet, M[145].z + p.z);
            float radius = sqrt(dot3(pr, pr));
            float height = radius - M[145].z;
            float h01 = saturate((height - M[62].x) * M[62].z);
            float3 froxel = float3(uv, sqrt(M[128].w * tp));

            // ---- the sun's shadow: its taps are issued here, and added up after the arithmetic that does not need them.
            // sunShare: 1 / taps; -1: no answer, the lit share stands for it; -2: too far away (nothing in the clouds' way).
            float4 taps4 = 0.0f.xxxx;
            float3 mid = 0.0f.xxx;
            float2 range = float2(-FLOAT_MAX, FLOAT_MAX);
            float tinted = FLOAT_MAX, sunShare = -2.0f;
            [branch] if (!noShadow && M[160].z > tLook)
            {
                float taps = clamp(round(mad(mad(-across, M[178].y - 2.0f, -1.0f), saturate(0.071428575f * (t - 16.0f)), mad(across, M[178].y - 2.0f, 2.0f))), 1.0f, 4096.0f);
                sunShare = -1.0f;
                uint id;
                float edge;
                pickCascade(toShadow(pc), cascadeLimit, firstCascade, zEdge, id, mid, edge);
                bool usable = !(1.0f < mid.z) && !(0.0f > mid.z) && edge <= 0.5f;
                mid = atlas(id, mid);
                [branch] if (1.0f < taps)
                {
                    float rcpTaps = 1.0f / taps;
                    float3 from = toShadow(C[12].xyz + mad(t, ray, -C[12].xyz));
                    float3 along = toShadow(C[12].xyz + mad(tNext, ray, -C[12].xyz)) - from;
                    float3 q = mad(jitter * rcpTaps, along, from);
                    uint idA;
                    float3 a;
                    pickCascade(q, cascadeLimit, firstCascade, zEdge, idA, a, edge);
                    usable = !(1.0f < a.z) && !(0.0f > a.z) && edge <= 0.5f;
                    [branch] if (usable)
                    {
                        float inner = taps - 1.0f;
                        float3 b;
                        pickCascade(mad(((jitter - 1.0f) + taps) * rcpTaps, along, from), cascadeLimit, firstCascade, zEdge, id, b, edge);
                        a = atlas(idA, a);
                        b = atlas(id, b);
                        tinted = shadowDepth2.SampleLevel(sShadow, mid.xy, 0.0f).x;
                        taps4.x = tapShadow(a);
                        taps4.y = tapShadow(b);
                        sunShare = rcpTaps;
                        [branch] if (1.0f < inner)
                        {
                            float rcpInner = 1.0f / inner;
                            [branch] if (idA == id)
                            {
                                b -= a;
                                taps4.z = tapShadow(mad(rcpInner, b, a));
                                [branch] if (2.0f < inner)
                                {
                                    taps4.w = tapShadow(mad(2.0f * rcpInner, b, a));
                                    [loop] for (float k = 3.0f; k < inner; k += 2.0f)
                                    {
                                        float one = tapShadow(mad(k * rcpInner, b, a));
                                        float two = tapShadow(mad((k + 1.0f) * rcpInner, b, a));
                                        taps4.w += one + (k + 1.0f < inner ? two : 0.0f);
                                    }
                                }
                            }
                            else
                            {
                                along *= (inner * rcpTaps) * rcpInner;
                                [loop] for (float k = 1.0f; k < inner; k += 1.0f)
                                {
                                    pickCascade(mad(k, along, q), cascadeLimit, firstCascade, zEdge, id, a, edge);
                                    taps4.z += tapShadow(atlas(id, a));
                                }
                            }
                        }
                    }
                }
                else if (usable)
                {
                    range = shadowRange.SampleLevel(sShadow, mid.xy, 0.0f).xy;
                    tinted = shadowDepth2.SampleLevel(sShadow, mid.xy, 0.0f).x;
                    taps4.x = tapShadow(mid);
                    sunShare = 1.0f;
                }
            }
#if FOG_LIGHTS
            uint clusterRow = uint(32.0f * saturate((tp - clusterRange.x) * clusterScale)) * 6u;
            uint lightWords = clusters.Load(int4(lowPx, clusterRow + 5u, 0)).x;
#else
#include "fog_tiles_burst.hlsli"
#endif

            // ---- the atmosphere at the point: how thick it is, and whether the sun is up there
            float3 km = float3(0.001f * p.xy, mad(0.001f, p.z, A[2].x));
            float rk = sqrt(dot3(km, km));
            if (0.05f + A[2].x >= rk)
            {
                km *= (A[2].x + max(rk - A[2].x, groundLift)) * (1.0f / rk);
            }
            float mu = dot3(M[73].xyz, km);
            float3 off = mad(-mu, M[73].xyz, km);
            float sunUp = max(0.0f < mu ? 1.0f : 0.0f, saturate((1.0f - A[2].x) + sqrt(dot3(off, off))));
            float far = saturate(A[14].x * tp);
            float bend = A[11].w * (A[11].z - far);
            float eased = A[11].z > far ? ((A[11].z * far) * rcpFinite(bend + far)) : mad((1.0f - A[11].z) * (far - 1.0f), 1.0f / ((1.000001f - far) - bend), 1.0f);
            float density = (0.0001f * mad(A[11].y - 1.0f, saturate(eased), 1.0f)) * mad(A[12].y - A[12].x, saturate(mad(radius, A[14].y, A[14].z)), A[12].x);

            // ---- the shadow, added up
            float3 sun = (sunShare < -1.0f ? 1.0f : 0.0f).xxx;
            [branch] if (0.0f < sunShare)
            {
                float lit = (((taps4.x + taps4.z) + taps4.w) + taps4.y) * sunShare;
                lit = mid.z >= range.x ? lit : 1.0f;
                sun = (mid.z <= range.y ? lit : 0.0f).xxx;
                [branch] if (tinted < mid.z)
                {
                    sun *= shadowColour.SampleLevel(sLinear, mid.xy, 0.0f).xyz;
                }
            }

#if FOG_LIGHTS
            // ---- the lights of the point's cluster. kept: what they leave of the medium; add...: what they put in its place.
            float kept = 1.0f, masked = 0.0f;
            float3 addExt = 0.0f.xxx, addLoss = 0.0f.xxx;
            float addTotal = 0.0f, addLit = 0.0f, addForward = 0.0f, addScale = 0.0f;
            float2 addShare = 0.0f.xx, addDetail = 0.0f.xx;
            uint words = WaveActiveBitOr(lightWords);
            [branch] if (words != 0u)
            {
                uint word = firstbitlow(words), lastWord = firstbithigh(words);
                uint ahead = clusters.Load(int4(lowPx, clusterRow + word, 0)).x;
                [loop] for (; word <= lastWord; word++)
                {
                    uint bits = ahead;
                    [branch] if (word < lastWord)
                    {
                        ahead = clusters.Load(int4(lowPx, clusterRow + word + 1u, 0)).x;    // under way during this word's lights
                    }
                    bits = WaveActiveBitOr(bits);
                    [loop] while (bits != 0u)
                    {
                        uint light = firstbitlow(bits) + (word << 5u);
                        bits &= bits - 1u;
                        // The light's box: into its own axes, then the falloff along each of them (or by distance).
                        uint row = light * 9u;
                        float4 r7 = asfloat(frameRows[row + 7u]);
                        float4 r8 = asfloat(frameRows[row + 8u]);
                        float4 r9 = asfloat(frameRows[row + 9u]);
                        float4 r10 = asfloat(frameRows[row + 10u]);
                        uint4 r2 = frameRows[row + 2u];
                        uint4 r3 = frameRows[row + 3u];
                        uint level = frameRows[row + 6u].w;
#if FOG_CLOUDS
                        LIGHT_REST      // with clouds more registers are needed elsewhere, so there is room for it here
#endif
                        float3 own3 = pc - asfloat(r2.xyz);
                        own3 = float3(mad(r9.x, own3.z, mad(r8.x, own3.y, r7.x * own3.x)), mad(r9.y, own3.z, mad(r8.y, own3.y, r7.y * own3.x)),
                            mad(r9.z, own3.z, mad(r8.z, own3.y, r7.z * own3.x)));
#if !FOG_CLOUDS
                        LIGHT_REST      // under way while the falloff is worked out
#endif
                        float slant = abs(r10.z) > 0.0f ? r10.z : 0.0001f;
                        float half1 = mad(-r10.z, own3.y, mad(r10.y, own3.z, 1.0f));
                        own3.y = (sqrt(mad(slant, 4.0f * own3.y, half1 * half1)) - half1) * (1.0f / (slant + slant));
                        own3.z *= rcpFinite(mad(own3.y, r10.z, 1.0f));
                        own3.x *= rcpFinite(mad(r10.x, own3.z, mad(own3.y, r10.w, 1.0f)));
                        float3 away = (r3.w & 4u) == 0u ? sqrt(mad(own3.x, own3.x, mad(own3.z, own3.z, own3.y * own3.y))).xxx : abs(own3);
                        float3 power = f16tof32(uint3(r2.w >> 16u, r2.w, r3.w >> 16u));
                        float3 near3 = saturate(mad(float3(r7.w, r8.w, r9.w), -away, float3(r7.w, r8.w, r9.w)));
                        near3 = saturate(exp2(power * max(log2(near3), -FLOAT_MAX * 1e-8f)));
                        float amount = float(level & 255u) * mulAsIs(mulAsIs(0.003921569f * near3.x, near3.y), near3.z);
                        float2 rough = f16tof32(uint2(r3.y, r3.y >> 16u));
                        float grain = amount;
                        [branch] if (!(10000.0f <= rough.y || 0.0f == rough.x))
                        {
                            grain = cellNoise.SampleLevel(sNoise, float3(mad(f16tof32(r4.x >> 16u), own3.x, f16tof32(r4.x)),
                                mad(f16tof32(r4.w >> 16u), own3.y, f16tof32(r4.y >> 16u)), mad(f16tof32(r4.w), own3.z, f16tof32(r4.y))), 0.0f).x;
                            grain = saturate(mad(grain, rough.y, rough.x));
                            grain = saturate(min(1.0f / abs(grain), FLOAT_MAX) * ((amount - 1.0f) + grain));
                        }

                        // A record of a mode other than 0 takes the place of what was there by its amount, one of mode 0 adds.
                        bool replaces = (r3.w & 3u) != 0u;
                        float left = replaces ? 1.0f - amount : 1.0f;
                        colour *= grain;
                        float m = max3(colour);
                        float scale = replaces ? amount : 1.0f;
                        grain *= scale;
                        kept *= left;
                        addExt = mad(addExt, left, colour * scale);
                        addLoss = mad(addLoss, left, glow * grain);
                        m *= scale;
                        addTotal = mad(addTotal, left, m);
                        addLit = mad(addLit, left, f16tof32(r3.x) * m);
                        addForward = mad(addForward, left, f16tof32(r3.z >> 16u) * m);
                        addShare = mad(addShare, left, (0.003921569f * float2(r3.z & 255u, (r3.z >> 8u) & 255u)) * m);
                        addDetail = mad(addDetail, left, f16tof32(uint2(r5w >> 16u, r5w)) * m);
                        addScale = mad(addScale, left, f16tof32(r4.z) * m);
                        float to = 0.032258064f * float((r3.w >> 3u) & 31u);
                        masked = mad(mad(0.032258064f * float((r3.w >> 8u) & 31u), masked - to, to - masked), amount, masked);
                    }
                }
            }
#include "fog_tiles_burst.hlsli"
#endif

            // ---- what the air scatters out of the ray, and the sun's light it sends along it
            float3 haze = (M[162].xyz * mad(mad(vMie, phaseMie, vRay * phaseRay), sunUp, vMulti)) * density;
            float3 extAir = density * vExt;
            float3 loss = density * vScat;
            float airMax = max3(extAir);

            // ---- burst 2: what depends on burst 1
#if FOG_CLOUDS
            float2 n1 = 0.5f.xx, n2 = 0.5f.xx, n3 = 0.5f.xx;
            bool covered = 0.0f < cov.w || 0.0f < cov.z || 0.0f < cov.x || 0.0f < cov.y;
            cov *= saturate(32.0f * h01);
            [branch] if (covered)
            {
                float push = mad(M[163].z, cov.z, mad(M[163].w, cov.w, mad(M[163].x, cov.x, M[163].y * cov.y)));
                push = mulAsIs(mulAsIs(push, rcpFinite(addAsIs(addAsIs(cov.x, cov.y), addAsIs(cov.z, cov.w)))), warpNear);
                float3 q = p + ((warpC - 0.5f) * push).xyx;
                n2 = warpNoise.SampleLevel(sNoise, mad(M[150].y, q, M[124].xyz), 0.0f).xy;
                n1 = warpNoise.SampleLevel(sNoise, mad(M[150].x, q, M[123].xyz), 0.0f).xy;
                [branch] if (fromCam < abs(M[128].y))
                {
                    n3 = warpNoise.SampleLevel(sNoise, mad(M[150].z, q, M[125].xyz), 0.0f).xy;
                }
            }
#endif
            float3 floorAt = float3(0.0f, -FLOAT_MAX, 0.0f);
            float lifted = p.z;
            [branch] if (inRegion)
            {
                warpR = (warpR - 0.5f) * warpAmount;
                lifted = warpR.x + p.z;
                floorAt = heightMap.SampleLevel(sMap, float2(mad(M[33].x, warpR.x + p.x, M[34].x), mad(warpR.y + p.y, -M[33].y, 1.0f - M[34].y)), 0.0f).xyz;
            }

            // The light around the point, and what limits the next step.
            float3 skyAt3 = float3(mad(skyMap.z, pc.xy, skyMap.xy), 0.0f);
            float3 skyHigh = skyLightHigh.SampleLevel(sLinear, skyAt3, 0.0f).xyz;
            float3 skyLow = skyLightLow.SampleLevel(sLinear, skyAt3, 0.0f).xyz;
            float ambientAt = ambientDepth.x * log2(mad(ambientDepth.y, tLook, 1.0f));
            float3 volumeAmbient = 0.0f.xxx;
            [branch] if (1.0f > ambientAt)
            {
                volumeAmbient = ambientVolume.SampleLevel(sLinear, float3(uv, max(0.0f, ambientAt - ambientStep)), 0.0f).xyz;
            }
            float farNext = saturate(tNext * rcpStepEnd);
            float logNext = M[154].w * log2(mad(M[154].z, tNext, 1.0f));
            float3 grid = float3(asuint(M[155].xyz));
            float gridZ = min(grid.z - 1.0f, floor(grid.z * logNext));
            float stepHint = 0.0f, froxelEnd = 0.0f;
            [branch] if (1.0f > farNext)
            {
                stepHint = stepLimit.SampleLevel(sLinear, float3(uv, logNext), 0.0f).x;
                froxelEnd = froxelDepth.Load(int4(int2(min(grid.xy - 1.0f, floor(grid.xy * uv))), int(gridZ), 0)).x;
            }

            // ---- the light around the point: the sky's, and near the camera the volume's
            float3 around = mad(skyScale * (skyHigh - skyLow), saturate(M[134].w * p.z), skyScale * skyLow);
            float aroundLen = sqrt(dot3(around, around));
            if (1.0f > ambientAt)
            {
                volumeAmbient = max(0.0f.xxx, 0.88622755f * volumeAmbient);
                around = mad(mad(-exposure.x, volumeAmbient, around), saturate(19.999996f * (ambientAt - 0.95f)), exposure.x * volumeAmbient);
            }

            // ---- the next step's length as far as it does not depend on what the ray still lets pass:
            // short near the camera and where the medium is thick, never past the froxel
            float stepNext = dt, room = FLOAT_MAX;
            if (1.0f > farNext)
            {
                float grown = mad(saturate(M[154].y * (exp2(M[154].x * tNext) - 1.0f)), mad(mad(farNext, M[153].y - 1.0f, 1.0f), M[153].x, -0.1f), 0.1f);
                float used = saturate(mad(-saturate(1.0f - budget), farNext, stepHint));
                stepNext = mad(M[153].z - 1.0f, used, 1.0f) * grown;
                room = froxelEnd - max(0.0f, mad(exp2(M[155].w * mulAsIs(M[156].z, gridZ)) - 1.0f, -M[157].x, tNext));
                budget = max(0.0f, budget - used);
            }

            // ---- the kinds of medium at the point, summed: ext (what lights up), loss (what dims), and weights by density
            float3 ext = 0.0f.xxx;
            float3 share = 0.0f.xxx;            // of the phase table: amount, row; of the sun-facing table
            float2 detail = 0.0f.xx;
            float body = 0.0f;
            bool dry = true;
#if FOG_SHEET
            // The cloud map's sheet.
            float sheet = saturate(mad(-20.0f, h01 - addAsIs(-0.05f, M[131].w), 1.0f)) * mapHere;
            float sheetAmount = max(0.0f, mad(sheet, M[169].w, -saturate(4.0f * (mapNoise - 0.75f))));
            sheet = M[169].w * sheet;
            float2 sheetDetail = M[46].xy;
            float overTop = p.z - mapTop;
            if (0.0f < sheet && 0.0f < overTop)
            {
                float rise = saturate(rcpTop * (overTop - M[171].x));
                sheetAmount = mad(M[171].y, (mapRing * sheet) * rise, sheetAmount);
                sheetDetail *= mad(-0.25f * mapRing, rise, 1.25f);
            }
#endif
#if FOG_CLOUDS
            // The cloud layers.
            float cloud = 0.0f;
            [branch] if (covered)
            {
                n1 = mad(n1, 2.0f, -1.0f);
                n2 = mad(n2, 2.0f, -1.0f);
                n3 = mad(n3, 2.0f, -1.0f);
                CLOUD_LAYER(186, cov.x, cloud)
                CLOUD_LAYER(193, cov.y, cloud)
                CLOUD_LAYER(200, cov.z, cloud)
                CLOUD_LAYER(207, cov.w, cloud)
                cloud = saturate(cloud);
            }
            float cloudMax = cloud * max53;
            loss = mad(M[59].xyz, cloud, loss);
            share = M[41].xyz * cloudMax;
            float3 extCloud = M[53].xyz * cloud;
#endif
            [branch] if (inRegion)
            {
                dry = !(p.z < (floorAt.y - M[179].x));
                inWater = camWater < t && lifted < floorAt.y && 0.0f < floorAt.y;
                float fill = max(0.0f, saturate((floorAt.x - lifted) * rcpRegion) * floorAt.z);
                float m = max51 * fill;
                ext = M[51].xyz * fill;
                loss = mad(M[57].xyz, fill, loss);
                share = mad(M[39].xyz, m, share);
                detail = M[45].xy * m;
                body = m;
            }
#if FOG_RAMPS
            {
                float low = saturate(mad(M[66].x - height, M[66].y, 1.0f));
                float high = saturate(mad(M[67].x - height, M[67].y, 1.0f));
                float ramp = mad(M[67].z, (high * high) * high, M[66].z * mulAsIs(low * low, low));
                float m = max3(M[50].xyz * ramp);
                ext = mad(M[50].xyz, ramp, ext);
                loss = mad(M[56].xyz, ramp, loss);
                share = mad(M[38].xyz, m, share);
                detail = mad(M[44].xy, m, detail);
                body = m + body;
            }
#endif
#if FOG_SHEET
            {
                float m = max3(M[52].xyz * sheetAmount);
                ext = mad(M[52].xyz, sheetAmount, ext);
                loss = mad(M[58].xyz, sheetAmount, loss);
                share.yz = mad(M[40].yz, m, share.yz);
                share.x = mad(M[40].x, saturate(mad(tp, M[164].w, M[165].x)) * m, share.x);
                detail = mad(m, sheetDetail, detail);
                body = body + m;
            }
#endif
            float forward = mad(M[72].y, body, M[72].x * airMax);
            float detailScale = M[32].w * body;
#if FOG_CLOUDS
            float total = body + (cloudMax + airMax);
#else
            float total = body + airMax;
#endif
#if FOG_LIGHTS
            addLit = mad(total, kept, addLit);
            total = mad(total, kept, addTotal);
            ext = mad(ext, kept, addExt);
            loss = mad(loss, kept, addLoss);
            extAir *= kept;
#if FOG_CLOUDS
            extCloud *= kept;
#endif
            forward = mad(forward, kept, addForward);
            share = mad(share, kept, float3(addShare, 0.0f));
            detail = mad(detail, kept, addDetail);
            detailScale = mad(detailScale, kept, addScale);
#endif

            // ---- shares of the whole
            float rcpTotal = 0.0f < total ? 1.0f / total : 1.0f;
#if FOG_LIGHTS
            float litShare = 0.0f < total ? rcpTotal * addLit : 1.0f;
#else
            static const float litShare = 1.0f;
#endif
            share *= rcpTotal;
            detail *= rcpTotal;
            detailScale *= rcpTotal;
            forward *= rcpTotal;

            // ---- burst 3: the detail noise, and the rest of the light at the point
            float worn = saturate(mad(M[31].x, t, M[31].y));
            float noiseA = 0.0f, noiseB = 0.0f;
            bool detailed = 1.0f > worn && abs(detail.x) > 0.0f && abs(detail.y) > 0.0f;
            [branch] if (detailed)
            {
                float3 at3 = float3(M[30].z * p.xy, M[30].w * p.z);
                float3 wind = M[32].xyz * detailScale;
                noiseA = cellNoise.SampleLevel(sNoise, mad(detailA, detailScale, mad(at3, 4.0f, -(M[31].w * wind))), 0.0f).x;
                noiseB = cellNoise.SampleLevel(sNoise, mad(detailB, detailScale, mad(at3, 4.0f, -((M[31].w - 1.0f) * wind))), 0.0f).x;
            }
            float3 cs = float3(S[33].w + row3(S[33].xyz, pc), S[34].w + row3(S[34].xyz, pc), S[35].w + row3(S[35].xyz, pc));
            float csEdge = max(abs(mad(cs.x, 2.0f, -1.0f)), abs(mad(cs.y, 2.0f, -1.0f)));
            // Looked up only where the shadow's map has it, as the title does: with the look-up made everywhere and thrown away
            // behind it, NVIDIA's compiler makes dark blocks of sky, clouds and fog for an RTX 50.
            float3 cover = 0.0f.xxx;
            [branch] if (csEdge <= 1.0f)
            {
                cover = cloudShadow.SampleLevel(sLinear, cs.xy, 1.0f).xyz;
                csEdge = saturate(10.0f * (csEdge - 0.9f));
            }
            else
            {
                csEdge = 1.0f;
            }
#if !FOG_CLOUDS
            float fromCam = sqrt(dot3(pc, pc));
#endif
            float3 lut = phaseLut.SampleLevel(sLinear, float2(0.3125f * share.y, lutRow), 0.0f).xyz;
            float3 tint = sunTint.SampleLevel(sLinear, sqrt(sqrt(0.000125f * p.z)), 0.0f).xyz;
            float3 fogTint = fogColour.SampleLevel(sMap, mad(M[139].zw, p.xy, M[139].xy), max(0.0f, M[148].w + (1.0f + log2(p.z * rcpFogLod)))).xyz;
#if FOG_CLOUDS
            float3 cloudAround = 0.0f.xxx;
            [branch] if (0.0f < cloud)
            {
                cloudAround = cloudAmbient.SampleLevel(sCover, float3(mad(M[63].x, p.xy, 0.5f), h01), 0.0f).xyz;
            }
#endif
            // ---- the detail noise wears the medium down
            [branch] if (detailed)
            {
                float wear = saturate(mad(M[31].w, noiseB - noiseA, noiseA - detail.x) * (1.0f / detail.y));
                float slope = mad(-2.0f, wear, 3.0f);
                wear *= wear;
                wear = mad(mad(-wear, slope, 1.0f), worn, wear * slope);
                loss *= wear;
                ext *= wear;
            }

            // ---- the light at the point
            float shade = M[68].y + exp2(-1.442695f * min(cover.z, max(0.0f, mad(cover.y, cs.z, -cover.x))));
            float open = saturate(shade);
            float direct = mad(M[68].z - open, csEdge, open);
            float facing = saturate((direct - 0.5f) * 2.0f);

            // The clouds see the sun without the share of the lights' masks where it has no shadow map.
            float3 sunCloud = sunShare == -1.0f ? litShare.xxx : sun;
            float fallback = saturate(mad(t, M[185].z, M[185].w)) * litShare;
            float3 sunHere = mad(M[160].w, (sunShare < 0.0f ? (noShadow ? fallback : litShare).xxx : sun) - fallback, fallback);

            float under = dry ? 1.0f : 0.0f;
            float3 aroundLit = (around * litShare) * (M[161].z * under);

            float g = saturate(-2.0f * mad(M[148].z, max3(ext), -1.0f)) * forward;
            float lobe = rsqrt(mad(minus2Cos, g, mad(g, g, 1.0f)));
            lobe = 0.07957747f * (mad(-g, g, 1.0f) * ((lobe * lobe) * lobe));
            float3 phase = lut * max(0.0f, share.x);
            if (0.0f < share.z)
            {
                phase = mad(lutSun * share.z, saturate(1.25f * h01), phase);
            }

            float3 sunColour = M[69].xyz * tint;
            float3 skySun = sunLight.xyz * (((under * phaseSky) * sunHere) * (aroundLen * litShare));
#if FOG_LIGHTS
            float3 maskTint = mad(maskedSun, masked, 1.0f);
            sunColour *= maskTint;
            skySun *= maskTint;
#endif

            // The fog's own colour: by place, height and distance.
            float fogAmount = exp2(M[137].w * max(log2(saturate(1.0f - mad(M[137].z, p.z, M[137].y))), -FLOAT_MAX * 1e-8f));
            fogAmount *= mad(M[140].w - M[140].z, saturate(mad(fromCam, M[140].x, M[140].y)), M[140].z);
            if (M[141].z != -1.0f)
            {
                float2 ring = p.xy - M[141].xy;
                float in01 = saturate(mad(M[141].z, sqrt(mad(ring.x, ring.x, ring.y * ring.y)), -M[141].w) * rcpRing);
                fogAmount *= mad(in01 * in01, mad(-2.0f, in01, 3.0f), 0.0001f);
            }
            float3 fog = mad(M[136].xyz, fogTint, M[180].yzw) * fogAmount;
            if (noShadow)
            {
                fog *= litShare;
            }

            float3 lightHere = mad(sunFog * ((sunHere * direct) * sunColour), mad(facing, phase, lobe), fog);
            float3 hazeHere = min(max((haze * sunHere) * saturate(1.3333334f * (direct - 0.25f)), min(hazeLimit, 0.0f)), max(hazeLimit, 0.0f));
            if (noShadow)
            {
                hazeHere *= litShare;
            }
            float3 source = mad(mad(lightHere, under, aroundLit + skySun * mad(0.5f, 1.0f - direct, direct)), ext,
                mad(fog, under, M[162].w * aroundLit) * extAir);
            source = mad(hazeHere, under, source);
            float3 extAll = extAir;
#if FOG_CLOUDS
            // What the cloud sends on is lit * through + a rest: through is what the layers towards the sun let pass.
            float3 lit3 = 0.0f.xxx;
            {
                float dense = max3(extCloud);
                float3 lights = saturate(mad(dense, M[130].xyz, M[131].xyz));
                float clear = saturate(1.1111112f * ((open - 0.1f) + (saturate(1.0f - shade) * csEdge)));
                float3 around3 = lights.z * (exposure.z * cloudAround);
                skySun *= 0.5f;
                lit3 = mad((sunLight.w * sunColour) * (mad(0.31830987f, lights.y, lights.x * phaseCloud) + facing * phase), clear * sunCloud,
                    mad(0.25f * around3, mad(abs(M[69].w), mad(clear, sunCloud, -1.0f), 1.0f), skySun)) * extCloud;
                source = mad(mad(0.75f, around3, skySun), extCloud, source);
            }
            extAll += extCloud;
#endif
            extAll += ext;
            densest = tNext > nearLimit ? densest : max(densest, max3(extAll));

#if FOG_CLOUDS
            [branch] if (0.0f < cloud)
            {
                // Towards the sun: the light that reaches the point through the layers, two steps of it under way at a time.
                float3 through = 1.0f.xxx;
                int count = int(clamp((8.0f * saturate(mad(-0.0002f, tLook, 1.0f))) * sqrt(max3(T)), 4.0f, 4096.0f));
                float rcpCount = 1.0f / float(count);
                float before = 0.0f;
                [loop] for (int i = 0; i < count; i += 2)
                {
                    float2 way = (float2(i, i + 1) + 0.5f) * rcpCount;
                    way = 500.0f * (way * way);
                    float3 a = mad(M[74].xyz, way.x, p), b = mad(M[74].xyz, way.y, p);
                    float3 ar = float3(a.xy - planet, M[145].z + a.z), br = float3(b.xy - planet, M[145].z + b.z);
                    float2 lh = saturate(((sqrt(float2(dot3(ar, ar), dot3(br, br))) - M[145].z) - M[62].x) * M[62].z);
                    float4 covA = coverage.SampleLevel(sCover, float3(mad(M[63].x, a.xy, 0.5f), lh.x), 0.0f);
                    float2 a1 = warpNoise.SampleLevel(sNoise, mad(M[150].x, a, M[123].xyz), 2.0f).xy;
                    float2 a2 = warpNoise.SampleLevel(sNoise, mad(M[150].y, a, M[124].xyz), 2.0f).xy;
                    float4 covB = coverage.SampleLevel(sCover, float3(mad(M[63].x, b.xy, 0.5f), lh.y), 0.0f);
                    float2 b1n = warpNoise.SampleLevel(sNoise, mad(M[150].x, b, M[123].xyz), 2.0f).xy;
                    float2 b2n = warpNoise.SampleLevel(sNoise, mad(M[150].y, b, M[124].xyz), 2.0f).xy;
                    through *= exp2((-1.442695f * (way.x - before)) * (M[59].xyz * litDensity(lh.x, covA, a1, a2)));
                    if (0.0f == through.x || 0.0f == through.y || 0.0f == through.z || i + 1 >= count)
                    {
                        break;
                    }
                    through *= exp2((-1.442695f * (way.y - way.x)) * (M[59].xyz * litDensity(lh.y, covB, b1n, b2n)));
                    if (0.0f == through.x || 0.0f == through.y || 0.0f == through.z)
                    {
                        break;
                    }
                    before = way.y;
                }
                source = mad(lit3, saturate(1.010101f * (through - 0.01f)), source);
            }
#endif

            // ---- along the ray: first to the half-resolution pixel's depth when it lies in this step, then to the step's end
            float3 rcpLoss = 1.0f / max(1e-06f, loss);
            [branch] if (halfT < tNext && t < halfT)
            {
                float3 keep = exp2((-1.442695f * (halfT - t)) * loss);
                uint2 here = tileAt + uint2(steps & 7u, (steps >> 3u) & 3u);
                rwHalfL[here] = float4(exposure.y * mad(((1.0f - keep) * source) * rcpLoss, T, L), 0.0f);
                rwHalfT[here] = float4(max(0.05f, saturate(mad(halfT, M[161].x, M[161].y))) * saturate((keep * T - M[65].z) * rcpClear), 0.0f);
                halfT = asfloat(HALF_DONE);
            }
            float3 keep = exp2((-1.442695f * dt) * loss);
            source = ((1.0f - keep) * source) * rcpLoss;
            L = mad(source, T, L);
            T *= keep;
            float weight = max(1e-12f, max3(source));
            weightT = mad(weight, t, weightT);
            weightSum += weight;
#if FOG_CLOUDS
            drift += driftOn && 0.0f < cloudMax ? weight : 0.0f;
#endif
            steps += 32u;

            [branch] if (writesSlices)
            {
                uint slice = min(uint(int(sliceMul * log2(mad(saturate(tNext * sliceRcp), sliceScale.y, 1.0f)))), 255u);
                [loop] for (uint z = slices & 255u; z < slice; z++)
                {
                    sliceL[uint3((slices >> 8u) & 4095u, slices >> 20u, z)] = float4(L, 0.0f);
                    sliceT[uint3((slices >> 8u) & 4095u, slices >> 20u, z)] = float4(T, 1.0f);
                }
                slices = (slices & ~255u) | slice;
            }

            t = tNext;
            if (steps >= (10000u << 5u) || inWater || tNext > tEnd || (M[65].z >= T.z && M[65].z >= T.y && M[65].z >= T.x))
            {
                break;
            }
            if (steps >= (4096u << 5u))
            {
                return;
            }
            dt = max(0.1f, min(stepNext, mad(0.1f, 1.0f - max3(T), 1.0f) * room));
        }
    }

    // ---- after the march: the slices behind the last one, the water's colour, and what the pixel keeps
    [branch] if (writesSlices)
    {
        uint endSlice = uint(int(sliceMul * log2(mad(saturate(tEnd * sliceRcp), sliceScale.y, 1.0f))));
        [loop] for (uint z = slices & 255u; z < 68u; z++)
        {
            sliceL[uint3((slices >> 8u) & 4095u, slices >> 20u, z)] = float4(L, 0.0f);
            sliceT[uint3((slices >> 8u) & 4095u, slices >> 20u, z)] = float4(T, int(z) > int(endSlice) ? 0.0f : 1.0f);
        }
    }

    float3 left = saturate((T - M[65].z) * rcpClear);
    drift = 0.0f < weightSum ? drift * (1.0f / weightSum) : 0.0f;
    [branch] if (inWater)
    {
        float2 waterScale = sceneBuf.Load<float2>(sceneAt + 1760u);
        float2 waterBias = sceneBuf.Load<float2>(sceneAt + 1772u);
        float3 water = exposure.z * waterColour.SampleLevel(sLinear, mad(waterScale, mad(t, ray.xy, -C[12].xy), waterBias), 0.0f).xyz;
        L = mad(water * left, max(0.05f, saturate(mad(t, M[161].x, M[161].y))), L);
        left = 0.0f.xxx;
        float weight = max3(water);
        weightSum += weight;
        weightT = mad(weight, t, weightT);
    }

    px = tileAt + uint2(steps & 7u, (steps >> 3u) & 3u);
    float3 lightOut = exposure.y * L;
    [branch] if (asuint(halfT) != HALF_DONE)
    {
        // Without a depth of its own the half-resolution pixel is clear; with one the ray never reached, it is this one's.
        bool useHalf = asuint(halfT) != NO_HALF;
        rwHalfL[px] = float4(useHalf ? lightOut : 0.0f.xxx, 0.0f);
        rwHalfT[px] = float4((useHalf ? max(0.05f, saturate(mad(halfT, M[161].x, M[161].y))) : 0.05f)
            * (useHalf ? left : saturate((1.0f - M[65].z) * rcpClear).xxx), 0.0f);
    }
    if ((M[145].w + M[145].w) > depth)
    {
        left *= max(0.05f, saturate(mad(depth, M[161].x, M[161].y)));
    }

    // Where the light comes from on average, moved with the clouds, in the last frame's picture.
    bool weighed = 0.0f < weightSum;
    float mean = weighed ? weightT * (1.0f / weightSum) : weightT;
    float3 world = C[12].xyz + (mad(weighed ? mean : depth, ray, -C[12].xyz) - M[122].xyz * drift);
    float3 clip = C[29].xyw + mad(C[28].xyw, world.z, mad(C[27].xyw, world.y, C[26].xyw * world.x));
    clip.xy *= rcpFinite(clip.z);
    RWTexture2D<float4> rwL = ResourceDescriptorHeap[min(slotTables.Load(((ud[1].y >> 5u) << 2u) + 64u) & 0x0fffffffu, NULL_SLOT)];  // 1/16
    rwL[px] = float4(lightOut, 0.0f);
    rwT[px] = float4(left, 0.0f);
    rwMotion[px] = float4(mad(0.5f, clip.x, 0.5f - uv.x), mad(-0.5f, clip.y, 0.5f - uv.y), mean, weightSum * (1.0f / max(1.0f, float(steps >> 5u))));
    float4 before = rwDensity[px];
    rwDensity[px] = float4(max(1e-06f, densest), before.yzw);
    before = rwBloom[px];
    rwBloom[px] = float4(mad(before.x, max3(left), mad(0.0721f, lightOut.z, mad(0.2125f, lightOut.x, 0.7154f * lightOut.y))), before.yzw);
    RWTexture2D<float4> rwZero = ResourceDescriptorHeap[min(slotTables.Load(((ud[1].y >> 5u) << 2u) + 68u) & 0x0fffffffu, NULL_SLOT)];  // 1/17
    rwZero[px] = 0.0f.xxxx;
}
