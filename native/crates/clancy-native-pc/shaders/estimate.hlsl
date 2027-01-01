// Light in the place of what rays would find (src/render/estimate.rs), while nothing is built for them. From Clancy's ambient.rs, mirror.rs and
// light_records.rs (GPL-3.0-or-later), with what its own defaults leave of them.
//
//   dxc -HV 2018 -T cs_6_6 -E <entry> -Fo estimate_<entry>.dxil estimate.hlsl
//   (corner: vs_6_6, mirror: ps_6_6)
#define RS "RootConstants(num32BitConstants=24, b0), DescriptorTable(SRV(t0, flags=DESCRIPTORS_VOLATILE|DATA_VOLATILE))," \
           "DescriptorTable(UAV(u0, flags=DESCRIPTORS_VOLATILE)), UAV(u1), UAV(u2)," \
           "DescriptorTable(SRV(t1, flags=DESCRIPTORS_VOLATILE|DATA_VOLATILE))"
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 160
#define PY 90
cbuffer Set : register(b0) {
    // The share of the estimate.
    float level;
    // Reflections: the share of the sky's light that is kept. Air: the most it scatters, as a multiple of the light around.
    float other;
    // The depth's size.
    uint width; uint height;
    uint count;
    float decode;
    // 1: the engine's camera is known. 2: t1 has the rays of the reflections (`reflect_light`).
    uint has;
    uint unused;
    // The camera: its axes in the world (it looks along -back), its near plane, half the picture's width and height at a distance of one, where it is.
    float3 right; float near_plane;
    float3 up; float half_x;
    float3 back; float half_y;
    float3 eye; float unused_too;
};
// Of the shade in creases, and how far it reaches (metres).
static const float strength = 1.0;
static const float radius = 0.6;
// How much of a frame goes into the slow mean.
static const float follow = 0.04;
Texture2D<float> depth : register(t0);
// Cells: the light they send out (then, at CELLS, the slow mean), from
// CELLS + 1 on where they are.
// From WHERE on, one a cell: the light-weighted sums its place is made of. From
// DEPTHS on, 75 elements a cell: 1/z at 15x15 spots of it, three in an element, as
// `place` saw them in the frame whose light the next keep reads.
#define WHERE (2 * CELLS + 1)
#define DEPTHS (WHERE + CELLS)
// The slow mean of the light before `keep` held the lamps down (and, in w, the luminance of the
// last frame's own mean), then from WHOLE + 1 on that light, one a cell.
#define WHOLE (DEPTHS + 75 * CELLS)
// The camera as `place` was told it, for the passes that are not: right and the near plane, up and half the width, back and half the
// height, and where it is (w: 1 once it is known); then the place that what is around was last seen from (`MOVES`).
#define VIEW (WHOLE + 1 + CELLS)
#define WAS_AT (VIEW + 4)
// What is around, from every direction in the world, as the last seconds saw it: the light from each of SIDES x SIDES directions of an
// octahedron and how sure it is, then how far off what sent it was.
#define SIDES 32
#define SENT (VIEW + 5)
#define FAR_OFF (SENT + SIDES * SIDES)
// Both as the frame before had them, this much farther on.
#define OLDER (2 * SIDES * SIDES)
RWStructuredBuffer<float4> cells : register(u1);
// Three a point: red, green and blue, each a mean and a direction.
RWStructuredBuffer<float4> points : register(u2);
// The same as bytes, for the count of the list at MORE.
RWByteAddressBuffer raw_points : register(u2);
void put(uint at, float4 v) { raw_points.Store4(at * 16, asuint(v)); }
#define POINTS_READY (PX * PY * 3)
// From OTHERS on, three a point three times more: the light at the nearest, at the farthest
// and at a surface between them in the point's tile, where they are not the point's own; from
// OTHER_Z on, one a point: how far its own surface and those three are (0: none).
#define OTHERS (POINTS_READY + 1)
#define OTHER_Z (OTHERS + PX * PY * 9)
// The list of those surfaces, for `gather_more`: how many, then for each where it is and
// where its light goes.
#define MORE (OTHER_Z + PX * PY)
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);
// The keep's share of the new frame in a cell's light (the rest is the frame before).
static const float KEEP_NEW = 0.5;
// A texel counts for no more than this many times the room's slow mean. The title lights what is
// beside a lamp itself; the lamp's light from the cells, coarse as they are, moved over the ground
// and the trees beside it with the view. What this takes is given back evenly (`evenly`).
static const float LAMP_MOST = 3.0;
// The slow mean's share of a point's light, and the mean falls four times slower than it rises, so a lamp
// leaving the view does not darken the room at once.
static const float MEAN_SHARE = 0.5;

// The engine's near plane, and half the picture's width and height at a distance of one: a guess until its camera is known.
bool has_view() { return cells[VIEW + 3].w > 0.0; }
float near_of() { return has_view() ? cells[VIEW].w : 0.1; }
float2 half_of(float2 size) { return has_view() ? float2(cells[VIEW + 1].w, cells[VIEW + 2].w) : float2(0.45 * size.x / size.y, 0.45); }
// Between the camera's axes, as `seen` has them, and the world's.
float3 to_view(float3 v) { return float3(dot(v, cells[VIEW].xyz), dot(v, cells[VIEW + 1].xyz), -dot(v, cells[VIEW + 2].xyz)); }
float3 to_world(float3 v) { return v.x * cells[VIEW].xyz + v.y * cells[VIEW + 1].xyz - v.z * cells[VIEW + 2].xyz; }

// The point seen at a texel, in metres from the eye (x right, y up, z away).
float3 seen(int2 p, float2 size) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
    float z = min(near_of() / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc * float2(1.0, -1.0) * half_of(size) * z, z);
}

// The engine's normals: 12 bits a number, an octahedron (as in guides.hlsl).
float3 unfold(float2 e) {
    float3 n = float3(e, 1.0 - abs(e.x) - abs(e.y));
    float t = saturate(-n.z);
    n.x -= n.x >= 0.0 ? t : -t;
    n.y -= n.y >= 0.0 ? t : -t;
    return normalize(n);
}
float3 oct24(uint p) { return unfold(float2(p & 0xfff, p >> 12 & 0xfff) / 2047.5 - 1.0); }

// A direction's place in the octahedron, from 0 to SIDES.
float2 folded(float3 d) {
    d /= abs(d.x) + abs(d.y) + abs(d.z);
    float2 e = d.z >= 0.0 ? d.xy : (1.0 - abs(d.yx)) * float2(d.x >= 0.0 ? 1.0 : -1.0, d.y >= 0.0 ? 1.0 : -1.0);
    return (e * 0.5 + 0.5) * SIDES;
}
// The element of a place that may lie one step over the edge, where the octahedron goes on mirrored.
uint element(int2 q) {
    if (q.x < 0 || q.x >= SIDES) { q.x = clamp(q.x, 0, SIDES - 1); q.y = SIDES - 1 - q.y; }
    if (q.y < 0 || q.y >= SIDES) { q.y = clamp(q.y, 0, SIDES - 1); q.x = SIDES - 1 - q.x; }
    return uint(q.y) * SIDES + uint(q.x);
}
// The light from a direction and how sure it is, and how far off. (`older`: OLDER for what was known in the frame before.)
static uint older = 0;
// Something hides what is this much farther off than it is; and what is nearer than `nearest` does not count beside what is not.
static const float HIDES = 1.12;
static float nearest = 0.0;
float4 sent_from(float3 d, out float distance) {
    float2 at = folded(d) - 0.5;
    int2 first = int2(floor(at));
    float2 f = at - float2(first);
    float4 sum = 0.0;
    float count = 0.0;
    distance = 0.0;
    for (int k = 0; k < 4; k++) {
        uint i = element(first + int2(k & 1, k >> 1));
        float w = (k & 1 ? f.x : 1.0 - f.x) * (k >> 1 ? f.y : 1.0 - f.y);
        float4 one = cells[SENT + older + i];
        if (cells[FAR_OFF + older + i].x < nearest) w *= 1e-3;
        // (Where nobody has looked: what is beside it.)
        sum += w * float4(one.rgb * (one.w + 1e-3), one.w);
        distance += w * cells[FAR_OFF + older + i].x;
        count += w;
    }
    distance /= count;
    return float4(sum.rgb / (sum.w + 1e-3 * count), sum.w / count);
}
// What was seen where a ray goes: along it until it is behind that as seen from the eye, then between the last two steps (`t`: how far that is).
// (What is remembered was seen from where the eye was, and by few directions: a surface may be behind it that is not hidden. Its rays go on until
// they are before it, and only then can they end.)
float4 along_ray(float3 from, float3 way, inout float t, out float away) {
    float before = 0.0;
    sent_from(from, away);
    bool out_of_it = length(from) <= away * 1.03 + 0.03, ends = false;
    for (uint i = 0; i < 20; i++) {
        float3 q = from + way * t;
        sent_from(q, away);
        bool behind = length(q) > away * 1.03 + 0.03;
        ends = behind && out_of_it;
        if (ends) break;
        out_of_it = out_of_it || !behind;
        before = t;
        t *= 1.4;
    }
    for (uint j = 0; j < 4 && ends; j++) {
        float middle = 0.5 * (before + t);
        float3 q = from + way * middle;
        sent_from(q, away);
        if (length(q) > away * 1.03 + 0.03) t = middle; else before = middle;
    }
    // (Between something near and what is far behind it the ray has not come to either, but goes behind the near one, as behind the wall beside a
    // door: into the room of the far one.)
    // (Nor does one know of a ray that never came out from behind: it is where it began.)
    float3 at = from + way * (out_of_it ? t : 0.0);
    if (ends || !out_of_it) nearest = length(at) / HIDES - 0.1;
    float4 sent = sent_from(at, away);
    nearest = 0.0;
    return sent;
}
// The light the lamps were held down by, the same everywhere.
float3 evenly() {
    return max(cells[WHOLE].rgb - cells[CELLS].rgb, 0.0);
}

RWTexture2D<float3> radiance : register(u0);
// One group a cell, one thread for each of its 25 places: a thread for the whole cell waited
// for some 900 texels one after the other.
groupshared float3 part_light[25];
groupshared float4 part_place[25];
groupshared float3 part_whole[25];
[RootSignature(RS)]
[numthreads(5, 5, 1)]
void keep(uint3 at : SV_GroupID, uint3 part : SV_GroupThreadID, uint one : SV_GroupIndex) {
    uint w, h;
    radiance.GetDimensions(w, h);
    uint cell = at.y * CX + at.x;
    float4 place_sum = 0;
    float2 spots = float2(CX, CY) * 15.0 / float2(w, h);
    uint x = part.x, y = part.y;
    // Every texel of the place, not one: a lamp of a texel or two, which the
    // frame's jitter moves by part of a texel, stays in the sum. A single
    // sample found it in one frame and missed it in the next, and at night
    // the cell's light, and the light the estimate gives the street around
    // it, jumped by ten times and more (`place_span`).
    uint2 a = (uint2(at.x * 5 + x, at.y * 5 + y) * uint2(w, h)) / uint2(CX * 5, CY * 5);
    uint2 b = max((uint2(at.x * 5 + x + 1, at.y * 5 + y + 1) * uint2(w, h)) / uint2(CX * 5, CY * 5), a + 1);
    float2 first = float2(at.x * 5 + x, at.y * 5 + y) * 3.0;
    uint from = DEPTHS + cell * 75 + (y * 5 + x) * 3;
    float3x3 away = float3x3(cells[from].xyz, cells[from + 1].xyz, cells[from + 2].xyz);
    float3 place = 0, whole = 0;
    // By the last frame's own mean where that is more: a dark picture that turns bright at once
    // is not held down until the slow mean has followed.
    float room = max(dot(cells[CELLS].rgb, LUMA), cells[WHOLE].w);
    float held = cells[CELLS].a > 0.0 ? clamp(LAMP_MOST * room, 1e-3, 20.0) : 20.0;
    for (uint ty = a.y; ty < b.y; ty++) {
        float down = (float(ty) + 0.5) * spots.y - first.y;
        float3 row = down < 1.0 ? away[0] : down < 2.0 ? away[1] : away[2];
        for (uint tx = a.x; tx < b.x; tx++) {
            float3 t = max(radiance[uint2(tx, ty)], 0.0);
            t = any(isnan(t)) || any(isinf(t)) ? 0.0 : t;
            // Lamps and glints count, but not for everything.
            t /= max(1.0, dot(t, LUMA) / 20.0);
            whole += t;
            t /= max(1.0, dot(t, LUMA) / held);
            place += t;
            // Where this light is: by the depth of its own texel and its own frame.
            // Each texel counts by its light, and by 1/z, so that the sky behind a
            // lamp does not pull it away. The small part is for a cell without light.
            float across = (float(tx) + 0.5) * spots.x - first.x;
            float lit = dot(t, LUMA) + 1e-6;
            place_sum += lit * float4(tx, ty, 1.0, across < 1.0 ? row.x : across < 2.0 ? row.y : row.z);
        }
    }
    float own = 1.0 / float((b.x - a.x) * (b.y - a.y));
    part_light[one] = place * own;
    part_whole[one] = whole * own;
    part_place[one] = place_sum;
    GroupMemoryBarrierWithGroupSync();
    if (one != 0) return;
    float3 sum = 0, whole_sum = 0;
    place_sum = 0;
    for (uint i = 0; i < 25; i++) {
        sum += part_light[i];
        whole_sum += part_whole[i];
        place_sum += part_place[i];
    }
    cells[WHOLE + 1 + cell] = float4(whole_sum / 25.0, 1.0);
    // Half of the frame before: a lamp so small that the jitter shows it in one
    // frame's radiance and not in the next still pumps a little otherwise.
    float4 was = cells[at.y * CX + at.x];
    float3 now = sum / 25.0;
    cells[at.y * CX + at.x] = float4(was.a > 0.0 && all(isfinite(was.rgb)) ? lerp(was.rgb, now, KEEP_NEW) : now, 1.0);
    // From the texels' sums to the directions'.
    float2 ndc = (place_sum.xy + 0.5 * place_sum.z) * 2.0 / float2(w, h) - place_sum.z;
    place_sum.xy = ndc * float2(1.0, -1.0) * half_of(float2(w, h));
    // The place follows at the same rate as the light.
    float4 before = cells[WHERE + cell];
    if (was.a > 0.0 && before.w > 0.0 && all(isfinite(before))) place_sum = lerp(before, place_sum, KEEP_NEW);
    cells[WHERE + cell] = place_sum;
    float3 p = place_sum.xyz / max(place_sum.w, 1e-12);
    cells[CELLS + 1 + cell] = float4(p, p.z * p.z);
}
// One thread a column of the cells: one thread for them all waited for each in turn.
groupshared float3 column[CX];
groupshared float3 column_whole[CX];
[RootSignature(RS)]
[numthreads(CX, 1, 1)]
void mean(uint one : SV_GroupIndex) {
    float3 sum = 0, whole = 0;
    for (uint i = one; i < CELLS; i += CX) {
        sum += cells[i].rgb;
        whole += cells[WHOLE + 1 + i].rgb;
    }
    column[one] = sum;
    column_whole[one] = whole;
    GroupMemoryBarrierWithGroupSync();
    if (one != 0) return;
    for (uint c = 1; c < CX; c++) {
        sum += column[c];
        whole += column_whole[c];
    }
    float4 was = cells[CELLS];
    float3 now = sum / CELLS;
    float rate = dot(now, LUMA) < dot(was.rgb, LUMA) ? follow * 0.25 : follow;
    cells[CELLS] = float4(was.a > 0.0 ? lerp(was.rgb, now, rate) : now, 1.0);
    // At the same rate, so that their difference is only what the lamps were held down by.
    cells[WHOLE] = float4(was.a > 0.0 ? lerp(cells[WHOLE].rgb, whole / CELLS, rate) : whole / CELLS, dot(now, LUMA));
}

// What the cells show now goes into what is around, each of its directions on the screen from the cells there. What is not on the screen
// stays as it was seen last, for as long as the camera has not gone far beside how far off it was.
static const float FOLLOWS = 0.15;
// How far the eye goes (metres) before what is around is looked at from its new place: each time it gets a little less sharp.
static const float MOVES = 0.2;
// Nearer than this (metres), and no wider than so many cells to either side, something may stand alone.
static const float ALONE = 8.0;
static const int ALONE_CELLS = 26;
// How far off the middle of a cell is, as 1/z.
float middle_of(int2 cell) { return cells[DEPTHS + (uint(cell.y) * CX + uint(cell.x)) * 75 + 37].y; }
// As much of one of the spots that `place` keeps, 15 x 15 to a cell.
float spot_of(int2 spot) {
    uint2 all_of = uint2(clamp(spot, int2(0, 0), int2(CX, CY) * 15 - 1)), c = all_of / 15, i = all_of % 15;
    return cells[DEPTHS + (c.y * CX + c.x) * 75 + (i.y / 3 * 5 + i.x / 3) * 3 + i.y % 3][i.x % 3];
}
// So many spots to either side the picture's own shaking may bring what was at a spot: half a texel, which is at most two spots.
static const int SHAKES = 2;
// Not farther apart than this (in powers of two) is as far off as before.
static const float ALIKE = 0.15;
[RootSignature(RS)]
[numthreads(32, 1, 1)]
void remember(uint3 at : SV_DispatchThreadID) {
    if (!has_view() || cells[CELLS].a == 0.0 || at.x >= SIDES * SIDES) return;
    float4 was = cells[SENT + at.x];
    float off = cells[FAR_OFF + at.x].x;
    float3 way = unfold((float2(at.x % SIDES, at.x / SIDES) + 0.5) / SIDES * 2.0 - 1.0);
    float3 from = cells[VIEW + 3].xyz - cells[WAS_AT].xyz;
    float moved = 0.0;
    if (cells[WAS_AT].w > 0.0 && length(from) > MOVES) {
        // The eye is elsewhere, and what is around stays where it is: what there is in this direction from here. (Else the road that was beside the
        // eye goes up with it, and stands before the sky.)
        moved = length(from);
        float t = 0.1, away;
        older = OLDER;
        was = along_ray(from, way, t, away);
        older = 0;
        off = away > 300.0 ? away : min(t, 1000.0);
    }
    float sure = was.w * exp2(-moved / clamp(0.5 * off, 1.0, 50.0));
    // (Another place altogether.)
    if (moved > 20.0 || !all(isfinite(was)) || !isfinite(off)) { sure = 0.0; was = 0.0; off = 0.0; }
    float3 v = to_view(way);
    float2 ndc = v.xy / max(v.z, 1e-3) / half_of(float2(16.0, 9.0));
    if (v.z > 0.05 && all(abs(ndc) < 0.97)) {
        float2 on = (ndc * float2(0.5, -0.5) + 0.5) * float2(CX, CY);
        int2 c = int2(on);
        // How far off: by the very spot of the cell, as 1/z.
        int2 spot = c * 15 + int2(min(uint2(frac(on) * 15.0), 14u));
        float near = spot_of(spot);
        // At the edge of a beam before the sky the spot is on the beam in one frame and beside it in the next, as the picture is moved a little for the
        // upscaler, and all light from there came and went with it: while what was there is still seen right beside the spot, it stays.
        if (sure > 0.5 && off > 0.0) {
            float last = 1.0 / (off * v.z), least = 1.0 / (1000.0 * v.z), apart = abs(log2(max(near, least) / last));
            if (apart > ALIKE) for (int sy = -SHAKES; sy <= SHAKES; sy++) for (int sx = -SHAKES; sx <= SHAKES; sx++) {
                float other_spot = spot_of(spot + int2(sx, sy)), so = abs(log2(max(other_spot, least) / last));
                if (so < min(apart, ALIKE)) { apart = so; near = other_spot; }
            }
        }
        // What stands alone before all else, as the player does, is not what is around: in its place what is beside it, the nearer of both.
        if (near > 1.0 / ALONE) {
            int2 sides = -1;
            for (int s = 0; s < 2; s++) for (int x = 1; x <= ALONE_CELLS && sides[s] < 0; x++) {
                int at_x = c.x + (s ? x : -x);
                if (at_x < 0 || at_x >= CX) break;
                if (middle_of(int2(at_x, c.y)) * 1.5 < near) sides[s] = at_x;
            }
            if (all(sides >= 0)) {
                c.x = middle_of(int2(sides.x, c.y)) > middle_of(int2(sides.y, c.y)) ? sides.x : sides.y;
                near = middle_of(c);
            }
        }
        float4 sum = 0.0;
        float count = 1e-3;
        for (int y = -2; y <= 2; y++) for (int x = -2; x <= 2; x++) {
            int2 q = c + int2(x, y);
            if (any(q < 0) || q.x >= CX || q.y >= CY) continue;
            uint i = uint(q.y) * CX + uint(q.x);
            // (Lamps as bright as they are: here they stay in their place, whatever the picture does. Little of what is not as far off.)
            float w = all(q == c) ? 1.0 : exp2(-4.0 * abs(log2(middle_of(q) / near)));
            sum += w * float4(cells[WHOLE + 1 + i].rgb, 0.0);
            count += w;
        }
        sum /= count;
        sum.w = min(1.0 / max(near * v.z, 1e-6), 1000.0);
        // (The less is known, the more the new counts.)
        float rate = lerp(1.0, FOLLOWS, sure);
        was.rgb = lerp(was.rgb, sum.rgb, rate);
        // (How far off it is is no matter of taste: with the old for long, all that is behind that would be dark.)
        off = lerp(off, sum.w, max(rate, smoothstep(0.03, 0.15, abs(log2(max(sum.w, 1e-3) / max(off, 1e-3))))));
        sure = 1.0;
    } else {
        sure *= 0.9995;
        if (sure < 0.01) {
            // Nobody has looked there: it goes on as what is beside it, and the farther from that the more like the whole.
            int2 q = int2(at.x % SIDES, at.x / SIDES);
            float4 beside = 0.0;
            float count = 0.0;
            for (int k = 0; k < 4; k++) {
                uint i = element(q + int2(k == 0 ? -1 : k == 1 ? 1 : 0, k == 2 ? -1 : k == 3 ? 1 : 0));
                float far = cells[FAR_OFF + i].x;
                if (far > 0.0) { beside += float4(cells[SENT + i].rgb, far); count += 1.0; }
            }
            if (count > 0.0) { beside /= count; was.rgb = lerp(beside.rgb, cells[WHOLE].rgb, 0.03); off = beside.w; }
            sure = 0.0;
        }
    }
    cells[SENT + at.x] = float4(was.rgb, sure);
    cells[FAR_OFF + at.x] = float4(off, 0.0, 0.0, 0.0);
}
// All that for the next frame, which may look at it from elsewhere.
[RootSignature(RS)]
[numthreads(32, 1, 1)]
void surround(uint3 at : SV_DispatchThreadID) {
    if (!has_view() || cells[CELLS].a == 0.0 || at.x >= SIDES * SIDES) return;
    if (at.x == 0 && (cells[WAS_AT].w == 0.0 || length(cells[VIEW + 3].xyz - cells[WAS_AT].xyz) > MOVES)) cells[WAS_AT] = float4(cells[VIEW + 3].xyz, 1.0);
    cells[SENT + OLDER + at.x] = cells[SENT + at.x];
    cells[FAR_OFF + OLDER + at.x] = cells[FAR_OFF + at.x];
}

// The camera of the picture whose light is resolved, before all else, or that there is none to go by.
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void view() {
    cells[VIEW] = float4(right, near_plane);
    cells[VIEW + 1] = float4(up, half_x);
    cells[VIEW + 2] = float4(back, half_y);
    cells[VIEW + 3] = float4(eye, has & 1 ? 1.0 : 0.0);
}

[RootSignature(RS)]
[numthreads(8, 4, 1)]
void place(uint3 at : SV_DispatchThreadID) {
    // The gather that follows starts its list anew.
    if (all(at.xy == 0)) points[MORE] = 0;
    float2 size = float2(width, height);
    // The depth now, for the keep that comes later in the frame: it reads the light of
    // this frame, which the gather only uses in the next. Put at the next frame's depth,
    // a lamp's light was on the tree, the grass or the sky that had come to its texel
    // as the camera turned, and jumped between them.
    uint cell = at.y * CX + at.x;
    for (uint i = 0; i < 75; i++) {
        // Three spots in a row of one of the 5x5 places the keep goes through.
        uint2 first = uint2(i / 3 % 5 * 3, i / 15 * 3 + i % 3);
        float3 d;
        for (uint j = 0; j < 3; j++) {
            float2 in_cell = (float2(first.x + j, first.y) + 0.5) / 15.0;
            int2 q = int2((float2(at.xy) + in_cell) * size / float2(CX, CY));
            d[j] = depth.Load(int3(clamp(q, int2(0, 0), int2(size) - 1), 0));
        }
        // As 1/z, which is what the keep adds up.
        cells[DEPTHS + cell * 75 + i] = float4(max(max(d, 1e-7) / near_of(), 0.001), 0.0);
    }
}

// The cells' light at a place, put at `at0`.
void light_at(float3 p, uint at0) {
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    for (uint i = 0; i < CELLS; i++) {
        float4 c = cells[CELLS + 1 + i];
        float3 L = cells[i].rgb;
        float3 d = c.xyz - p;
        float dd = dot(d, d);
        float w = c.w / (dd + r2);
        float3 dir = d / sqrt(dd + 0.25 * r2);
        whole += w;
        toward += w * dir;
        light += w * L;
        red += w * L.r * dir;
        green += w * L.g * dir;
        blue += w * L.b * dir;
    }
    whole = max(whole, 1e-6);
    light /= whole;
    toward /= whole;
    put(at0, float4(red / whole - light.r * toward, light.r));
    put(at0 + 1, float4(green / whole - light.g * toward, light.g));
    put(at0 + 2, float4(blue / whole - light.b * toward, light.b));
}
[RootSignature(RS)]
[numthreads(32, 1, 1)]
void gather(uint3 at : SV_DispatchThreadID) {
    // The CPU can record a keep ahead of a gather that executes first.
    if (cells[CELLS].a == 0.0) return;
    float2 size = float2(width, height);
    uint point_at = at.y * PX + at.x;
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(PX, PY)), size);
    light_at(p, point_at * 3);
    // A point shows one surface, its tile may hold more: the bar of a door or a trunk and
    // what is behind. Seen by the point in one frame and missed in the next, a bar took the
    // light of the room behind it, beside the lamps, and flashed as the camera moved. The
    // nearest and the farthest surface of the tile get their light too.
    float3 nearest = p, farthest = p;
    float bend = 0.0;
    float before[18];
    float3 tile[36];
    for (uint i = 0; i < 36; i++) {
        float2 in_tile = (float2(i % 6, i / 6) + 0.5) / 6.0;
        float3 o = seen(int2((float2(at.xy) + in_tile) * size / float2(PX, PY)), size);
        tile[i] = o;
        if (o.z < nearest.z) nearest = o;
        if (o.z > farthest.z) farthest = o;
        // 1/z is even across a flat surface however it leans: two spots on opposite sides of
        // the point then make twice the point's. Where they do not, an edge runs through.
        float d = p.z / o.z;
        if (i < 18) before[i] = d;
        else bend = max(bend, abs(before[35 - i] + d - 2.0));
    }
    // With an edge in the tile, a desk close behind a door's bar is a surface of its own too.
    float apart = bend > 0.03 ? 1.02 : 1.1;
    float3 others = float3(nearest.z * apart < p.z ? nearest.z : 0.0, farthest.z > p.z * apart ? farthest.z : 0.0, 0.0);
    // Trunks one behind the other: one between the nearest and the farthest surface took their
    // light wherever no point showed it. Of the surfaces between, the one most apart from the
    // point's own, the nearest and the farthest.
    float3 between = p;
    float most_apart = apart;
    for (uint j = 0; j < 36; j++) {
        float z = tile[j].z;
        float off = min(max(z, p.z) / min(z, p.z), min(z / nearest.z, farthest.z / z));
        if (off > most_apart) {
            most_apart = off;
            between = tile[j];
            others.z = z;
        }
    }
    uint slot;
    if (others.x > 0.0) {
        raw_points.InterlockedAdd(MORE * 16, 1, slot);
        raw_points.Store4((MORE + 1 + slot) * 16, uint4(asuint(nearest), OTHERS + point_at * 3));
    }
    if (others.y > 0.0) {
        raw_points.InterlockedAdd(MORE * 16, 1, slot);
        raw_points.Store4((MORE + 1 + slot) * 16, uint4(asuint(farthest), OTHERS + (PX * PY + point_at) * 3));
    }
    if (others.z > 0.0) {
        raw_points.InterlockedAdd(MORE * 16, 1, slot);
        raw_points.Store4((MORE + 1 + slot) * 16, uint4(asuint(between), OTHERS + (2 * PX * PY + point_at) * 3));
    }
    put(OTHER_Z + point_at, float4(p.z, others));
    // The UAV barrier after this dispatch makes the points and flag visible together.
    if (point_at == 0) put(POINTS_READY, float4(1, 0, 0, 0));
}
// The listed surfaces' light, shared out evenly: done in the gather by the thread that found
// it, one bar made all the threads that run together wait for a second walk over the cells.
[RootSignature(RS)]
[numthreads(32, 1, 1)]
void gather_more(uint3 at : SV_DispatchThreadID) {
    uint count = raw_points.Load(MORE * 16);
    for (uint i = at.x; i < count; i += PX * PY) {
        uint4 one = raw_points.Load4((MORE + 1 + i) * 16);
        light_at(asfloat(one.xyz), one.w);
    }
}

RWTexture3D<float3> scattered : register(u0);
// No more than a multiple of the light around: of the room as the last
// seconds showed it, and of the surface seen in this direction (towards a
// window the air outside may be as bright as the sky is).
[RootSignature(RS)]
[numthreads(8, 8, 2)]
void clear_air(uint3 at : SV_DispatchThreadID) {
    uint w, h, d;
    scattered.GetDimensions(w, h, d);
    if (at.x >= w || at.y >= h || at.z >= d) return;
    float4 room = cells[CELLS];
    if (room.a == 0.0) return;
    uint2 q = min(uint2((float2(at.xy) + 0.5) / float2(w, h) * float2(PX, PY)), uint2(PX - 1, PY - 1));
    uint at0 = (q.y * PX + q.x) * 3;
    float3 seen_there = room.rgb;
    if (points[POINTS_READY].x > 0.0) {
        seen_there = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
    }
    float far = float(at.z) / float(d);
    float cap = other * lerp(dot(room.rgb, LUMA), dot(seen_there, LUMA), far);
    float3 c = scattered[at];
    float has = dot(c, LUMA);
    if (has > cap) scattered[at] = c * (cap / has);
}

RWTexture2D<float3> reflected : register(u0);
// One word a ray: the normal it is mirrored at in the lower 24 bits; 1 in the upper two: it found something, whose light the image has.
Texture2D<uint> rays : register(t1);
// Each texel of the reflections' image (half the picture's size): the light
// the points around send along the reflected direction, as `raise` takes it
// along the normal; `level` is the share, `other` the share of the
// title's sky kept, made no brighter than that.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void reflect_light(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    reflected.GetDimensions(w, h);
    if (at.x >= w || at.y >= h) return;
    if (cells[CELLS].a == 0.0 || points[POINTS_READY].x == 0.0) return;
    float2 size = float2(width, height);
    int2 p = int2((float2(at.xy) + 0.5) * size / float2(w, h));
    float3 c = seen(p, size);
    // Nothing is reflected by the sky.
    if (c.z >= 999.0) return;
    uint word = has & 2 ? rays.Load(int3(at.xy, 0)) : 0;
    if ((has & 2) && has_view() && word >> 30 == 1) return;
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    float3 v = normalize(c);
    if ((has & 2) && has_view() && (word & 0xffffff) != 0) {
        float3 own = to_view(oct24(word));
        if (dot(own, v) < 0.0) n = own;
    }
    float3 ray = v - 2.0 * dot(v, n) * n;
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float wgt = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += wgt * points[at0];
        sg += wgt * points[at0 + 1];
        sb += wgt * points[at0 + 2];
        sum += wgt;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    // Radiance from the first moments: three times the direction's share
    // for an even spread of directions, a little less for a smooth image.
    float3 found = all + 2.0 * float3(dot(sr.xyz, ray), dot(sg.xyz, ray), dot(sb.xyz, ray)) / sum;
    found = clamp(found, 0.1 * all, 3.0 * all);
    found = lerp(found, cells[CELLS].rgb, MEAN_SHARE);
    float sky = 0.0;
    if (has_view() && cells[WAS_AT].w > 0.0) {
        float t = 0.15 + 0.05 * c.z, away;
        float4 sent = along_ray(to_world(c), to_world(ray), t, away);
        found = lerp(found, sent.rgb, saturate(sent.w));
        // (Past all that was seen there is the sky, and the program has that as it is.)
        sky = smoothstep(300.0, 900.0, away);
    }
    found *= level;
    found = any(isnan(found)) || any(isinf(found)) ? 0.0 : max(found, 0.0);
    float3 was = reflected[at.xy];
    was = any(isnan(was)) || any(isinf(was)) ? 0.0 : max(was, 0.0);
    float has = dot(was, LUMA);
    float3 open = was;
    was *= min(1.0, dot(found, LUMA) / max(has, 1e-6));
    reflected[at.xy] = lerp(lerp(found, was, other), open, sky);
}

// The same image where the scene's depth was not among the program's tables
// (no point, no normal, so no reflected direction): each texel takes the
// light the points around the surface seen there hold, whatever its
// direction, and the room's slow mean before any point was gathered.
// `level` and `other` as above.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void bound_light(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    reflected.GetDimensions(w, h);
    if (at.x >= w || at.y >= h) return;
    float4 room = cells[CELLS];
    if (room.a == 0.0) return;
    float3 found = room.rgb;
    if (points[POINTS_READY].x > 0.0) {
        uint2 q = min(uint2((float2(at.xy) + 0.5) / float2(w, h) * float2(PX, PY)), uint2(PX - 1, PY - 1));
        uint at0 = (q.y * PX + q.x) * 3;
        float3 seen_there = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
        found = lerp(seen_there, found, 0.2);
    }
    found *= level;
    found = any(isnan(found)) || any(isinf(found)) ? 0.0 : max(found, 0.0);
    float3 was = reflected[at.xy];
    was = any(isnan(was)) || any(isinf(was)) ? 0.0 : max(was, 0.0);
    float has = dot(was, LUMA);
    was *= min(1.0, dot(found, LUMA) / max(has, 1e-6));
    reflected[at.xy] = lerp(found, was, other);
}

RWTexture2D<uint> light : register(u0);
uint pack(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
// How much a surface counts for a texel by how far off in depth it is: a tenth of the way off
// half of what it would by 1 / off, farther off next to nothing. A thin bar beside a lamp took
// some of the light of the room behind it, and changed as it moved among the points.
float at_depth(float z, float at) {
    float off = abs(z - at) / at;
    return 1.0 / ((0.02 + off) * (1.0 + 100.0 * off * off));
}
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void raise(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float3 c = seen(p, size);
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    // How open it is.
    float open = 1.0;
    float px = min(radius * size.y / (2.0 * half_of(size).y * c.z), 128.0);
    float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
    if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
        float sum = 0.0;
        const int N = 12;
        for (int i = 0; i < N; i++) {
            float a = i * 2.399963 + noise * 6.2831853;
            float2 o = float2(cos(a), sin(a)) * (sqrt((i + 0.5) / N) * px);
            float3 v = seen(p + int2(round(o)), size) - c;
            float vv = dot(v, v);
            float over = dot(v, n) - 0.004 * c.z - 0.005;
            sum += max(over, 0.0) / sqrt(vv + 1e-6) * saturate(1.0 - vv / (radius * radius));
        }
        open = saturate(1.0 - strength * 2.0 * sum / N);
    }
    float3 found;
    // Preserve the title's light until a keep and gather have executed.
    if (cells[CELLS].a == 0.0 || points[POINTS_READY].x == 0.0) return;
    // Between the four points around, those at its own depth first; which
    // four is dithered a little.
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float4 zs = points[OTHER_Z + q.y * PX + q.x];
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float w = (b.x * b.y + 1e-3) * at_depth(zs.x, c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += w * points[at0];
        sg += w * points[at0 + 1];
        sb += w * points[at0 + 2];
        sum += w;
        // The other surfaces of the point's tile, where it has them.
        float3 others = zs.yzw;
        for (uint j = 0; j < 3; j++) {
            if (others[j] <= 0.0) continue;
            uint at1 = OTHERS + j * PX * PY * 3 + at0;
            w = (b.x * b.y + 1e-3) * at_depth(others[j], c.z);
            sr += w * points[at1];
            sg += w * points[at1 + 1];
            sb += w * points[at1 + 2];
            sum += w;
        }
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    found = all + 1.2 * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n)) / sum;
    found = clamp(found, 0.2 * all, 2.5 * all);
    found = (lerp(found, cells[CELLS].rgb, MEAN_SHARE) + evenly()) * level * open;
    found = (isnan(found) || isinf(found)) ? 0.0 : max(found, 0.0);
    // Nothing of what the program left: it is the sky's light where it is true, and else blocks of what its memory held.
    light[p] = pack(found);
}

// The same light everywhere, whatever there is.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void neutral(uint3 at : SV_DispatchThreadID) {
    light[at.xy] = pack(float3(1.0, 0.98, 0.94) * level);
}

// Rays that found nothing reflect nothing: what is in the image is of another frame, or of another picture.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void nothing(uint3 at : SV_DispatchThreadID) {
    reflected[at.xy] = 0.0;
}

// The light the engine measures at places of its choosing, by which it lights a phone's screen among others: 56 bytes each, nine
// coefficients of three colours as halves, the first three the mean. The mean is no less than the light around.
RWByteAddressBuffer records : register(u2);
[RootSignature(RS)]
[numthreads(32, 1, 1)]
void measured(uint3 id : SV_DispatchThreadID) {
    if (id.x >= count) return;
    float3 room = cells[WHOLE].rgb;
    if (cells[CELLS].a == 0.0 || any(isnan(room)) || any(isinf(room))) return;
    // The first coefficient of light that is the same from everywhere: the light over
    // the first harmonic, 1 / (2 * sqrt(pi)).
    float3 least = min(max(room, 0.0) * level * 3.5449077, 65000.0);
    uint2 was = records.Load2(id.x * 56);
    float3 mean = float3(f16tof32(was.x), f16tof32(was.x >> 16), f16tof32(was.y));
    mean = float3(isnan(mean.x) ? 0.0 : mean.x, isnan(mean.y) ? 0.0 : mean.y, isnan(mean.z) ? 0.0 : mean.z);
    uint3 now = f32tof16(max(mean, least));
    records.Store2(id.x * 56, uint2(now.x | now.y << 16, now.z | (was.y & 0xffff0000)));
}

// What a mirror shows is drawn as a view of its own; its surfaces' colours get the light around.
Texture2D<float4> colour : register(t0);
struct Corner {
    float4 at : SV_Position;
    nointerpolation float3 around : AROUND;
};
// The light around, once for the triangle: the mean of one
// point in a hundred with a fifth of the picture's slow mean (as the
// resolve's stand-in mixes them for a texel).
[RootSignature(RS)]
Corner corner(uint i : SV_VertexID) {
    Corner c;
    c.at = float4(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0, 0.0, 1.0);
    float4 room = cells[CELLS];
    if (room.a == 0.0) {
        c.around = 0.0;
        return c;
    }
    float3 mean = room.rgb;
    mean = any(isnan(mean)) || any(isinf(mean)) ? 0.0 : max(mean, 0.0);
    if (points[POINTS_READY].x == 0.0) {
        c.around = mean * level;
        return c;
    }
    float3 sum = 0.0;
    for (uint y = 0; y < 9; y++) for (uint x = 0; x < 16; x++) {
        uint at0 = ((y * 10 + 5) * PX + x * 10 + 5) * 3;
        float3 l = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
        sum += any(isnan(l)) || any(isinf(l)) ? 0.0 : max(l, 0.0);
    }
    c.around = lerp(sum / 144.0, mean, 0.2) * level;
    return c;
}
[RootSignature(RS)]
float4 mirror(Corner at) : SV_Target {
    float3 c = max(colour.Load(int3(int2(at.at.xy), 0)).rgb, 0.0);
    if (decode > 0.0) c = pow(c, 2.2);
    return float4(c * at.around, 0.0);
}

// The engine's own probes. Its program for rays that found nothing gives each the sky's light; here they get the light of what was seen where
// they go, and the engine makes of it what it makes of rays that found something. Everything by address: which list of rays (`count` is its
// number), how many are in it, where it begins, the list, a word for each ray, twelve bytes for each probe, and the light of each ray.
float3 unpack(uint v) { return float3(v & 511, v >> 9 & 511, v >> 18 & 511) * exp2(float(v >> 27) - 24.0); }
#define RAYS_RS "RootConstants(num32BitConstants=24, b0), UAV(u1), SRV(t3), SRV(t4), SRV(t5), SRV(t6), SRV(t7), SRV(t8), UAV(u3)"
ByteAddressBuffer lists : register(t3);
ByteAddressBuffer in_list : register(t4);
ByteAddressBuffer begins : register(t5);
ByteAddressBuffer listed : register(t6);
ByteAddressBuffer ray_words : register(t7);
ByteAddressBuffer probes : register(t8);
RWByteAddressBuffer ray_light : register(u3);
// A direction of an octahedron whose parts are all alike in size, 13 bits a number.
float3 even_way(uint word) {
    float2 e = float2(word & 8191, word >> 13 & 8191) * (2.0 / 8191.0) - 1.0;
    float d = 1.0 - abs(e.x) - abs(e.y), r = 1.0 - abs(d);
    float turn = r > 0.0 ? ((abs(e.y) - abs(e.x)) / r + 1.0) * 0.785398163 : 0.0;
    float2 flat = float2(cos(turn), sin(turn)) * r * sqrt(max(2.0 - r * r, 0.0));
    return float3(e.x < 0.0 ? -flat.x : flat.x, e.y < 0.0 ? -flat.y : flat.y, d < 0.0 ? r * r - 1.0 : 1.0 - r * r);
}
[RootSignature(RAYS_RS)]
[numthreads(32, 1, 1)]
void answer(uint3 at : SV_DispatchThreadID) {
    uint list = lists.Load(count / 2 * 4) >> (count % 2 * 16) & 0xffff;
    if (at.x >= in_list.Load(list * 4) || cells[CELLS].a == 0.0 || cells[WAS_AT].w == 0.0) return;
    uint which = listed.Load((begins.Load(list * 4) + at.x) * 4);
    uint probe = which & 0xffff, ray = probe * 128 + (which >> 16);
    uint2 of = probes.Load2(probe * 12);
    float2 ndc = (float2(of.x & 8191, of.x >> 13 & 8191) + 0.5) / float2(width, height) * 2.0 - 1.0;
    // (What is remembered is around where the eye was in the frame before.)
    float3 from = (ndc.x * half_x * right - ndc.y * half_y * up - back) * asfloat(of.y) + eye - cells[VIEW + 3].xyz;
    float t = 0.05 + 0.02 * asfloat(of.y), away;
    float4 sent = along_ray(from, even_way(ray_words.Load(ray * 4)), t, away);
    // Where nobody has looked it is as beside that, but no window or lamp: half of it, and no more than of the light around.
    float3 guess = 0.5 * min(sent.rgb, cells[CELLS].rgb);
    float known = saturate(sent.w * 4.0);
    float3 found = lerp(guess, sent.rgb, known) * level;
    if (!all(isfinite(found))) return;
    // (Past all that was seen there is the sky, which the engine's program has. Where nobody has looked, if there is some of it beside that.)
    float sky = smoothstep(lerp(50.0, 300.0, known), lerp(300.0, 900.0, known), away);
    ray_light.Store(ray * 4, pack(lerp(found, unpack(ray_light.Load(ray * 4)), sky)));
}
