#ifndef LARP_SOUND_RAYS_HLSLI
#define LARP_SOUND_RAYS_HLSLI

// Rays the title's code can make and TraceRayInline has no answer for: an origin or a direction with an
// infinite number or none, a direction of zero, or an invalid interval. Such a ray meets nothing. Every
// trace of a replacement goes through the two functions below:
//
//     q.TraceRayInline(scene, flags, sound_mask(mask, ray), sound_ray(ray));
//
// The query is begun either way, so the code behind it reads a miss as it always does.
// Compare bits so fast math cannot hide NaNs or flush denormals. Nonnegative floats up to
// +infinity sort as unsigned integers once both zeros compare equal. Negative numbers and
// NaNs sort above +infinity. Only the comparison treats -0 as +0.
uint ray_endpoint(float t)
{
    uint bits = asuint(t);
    return bits == 0x80000000u ? 0u : bits;
}

// A direction of denormal numbers alone counts as zero, since a card may take it for that.
bool ray_is_sound(RayDesc ray)
{
    uint3 o = asuint(ray.Origin) & 0x7fffffffu;
    uint3 d = asuint(ray.Direction) & 0x7fffffffu;
    uint far = max(max(o.x, o.y), o.z);
    uint longest = max(max(d.x, d.y), d.z);
    uint lo = ray_endpoint(ray.TMin);
    uint hi = ray_endpoint(ray.TMax);
    return max(far, longest) < 0x7f800000u && longest >= 0x00800000u
        && lo <= hi && hi <= 0x7f800000u;
}

// The instances the ray may meet: those of `mask`, none for a ray that is not sound.
uint sound_mask(uint mask, RayDesc ray)
{
    return ray_is_sound(ray) ? mask : 0u;
}

// The ray itself, or a unit segment along z with the empty mask above.
RayDesc sound_ray(RayDesc ray)
{
    bool sound = ray_is_sound(ray);
    ray.Origin = sound ? ray.Origin : float3(0.0f, 0.0f, 0.0f);
    ray.Direction = sound ? ray.Direction : float3(0.0f, 0.0f, 1.0f);
    ray.TMin = sound ? ray.TMin : 0.0f;
    ray.TMax = sound ? ray.TMax : 1.0f;
    return ray;
}

#endif
