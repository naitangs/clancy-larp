// sound_rays.hlsli - put in front of a replacement that traces, for the form a Radeon takes (`Ours::sound`): a ray whose
// origin or direction has an infinity or a NaN in it, or that goes nowhere, meets nothing, and the card is given one that
// is sound in its place. The title traces some where it sorts its reflections' rays, and Radeon cards were lost there at
// times. No source includes this file. (Origin: NOTICE.md.)
//
// For builds whose floats are fast, where a compiler may take it that no number is none: there the ends are told by the bits
// too, which the sources ask by `<`.

// (-0 is 0. What is below 0, or no number, comes behind infinity.)
uint end_bits(float end)
{
    uint bits = asuint(end);
    return bits == 0x80000000u ? 0u : bits;
}

// (A ray that begins before its place begins at it, as in every translation: some sources hand on a near end out of the title's
// data as it is. -0 to -infinity.)
uint near_bits(float end)
{
    uint bits = asuint(end);
    return bits - 0x80000000u <= 0x7F800000u ? 0u : bits;
}

bool ends_are_sound(RayDesc ray)
{
    uint last = end_bits(ray.TMax);
    return near_bits(ray.TMin) <= last && last <= 0x7F800000u;
}

bool ray_is_sound(RayDesc ray)
{
    uint3 place = asuint(ray.Origin) & 0x7FFFFFFFu;
    uint3 way = asuint(ray.Direction) & 0x7FFFFFFFu;
    uint longest = max(max(way.x, way.y), way.z);
    uint largest = max(max(max(place.x, place.y), place.z), longest);
    return largest < 0x7F800000u && longest >= 0x00800000u && ends_are_sound(ray);
}

// (Ends that are sound stay: a program may read the far one of a ray that met nothing.)
RayDesc sound_ray(RayDesc ray)
{
    if (!ray_is_sound(ray))
    {
        ray.Origin = 0.0f;
        ray.Direction = float3(0.0f, 0.0f, 1.0f);
    }
    if (!ends_are_sound(ray))
    {
        ray.TMin = 0.0f;
        ray.TMax = 0.0f;
    }
    if (asuint(ray.TMin) - 0x80000000u <= 0x7F800000u) // (-0 and below)
        ray.TMin = 0.0f;
    return ray;
}

// (No instance is of mask 0. A macro is not taken again inside itself, so this is the query's own method.)
#define TraceRayInline(structure, flags, mask, ray) \
    TraceRayInline(structure, flags, ray_is_sound(ray) ? uint(mask) : 0u, sound_ray(ray))
