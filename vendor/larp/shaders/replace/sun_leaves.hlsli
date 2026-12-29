// Leaves in the sun's ray traced shadows: the shape of a leaf is in the alpha of its texture, and the
// triangle that carries it is a larger card.
//
// A caster that is not opaque is decided by a program's candidate body (siteN_commits). Where bit 5 of a
// record's word +4 is clear, the title's body asks for the record's type alone and takes type 3 as solid,
// so a tree throws the shadow of its cards. The lamps' pass has the same records and does ask the texture
// (trace_shadow_rays.hlsli, alpha test 1). leaf_covers is that question for the sun's rays. This differs
// from the console's sun on purpose.
//
// Whatever the lamps' first test does not decide stays the solid hit it was: a record without a cutoff or
// with one of the flags the lamps turn away, indices in a typed view, a stream that is not there, a view that
// ends before what is read of it, corners that all have the same place in the texture (bytes not filled in yet).
//
// It binds nothing: records, streams and textures come from the view heap, the sampler is the body's.
//
// The idea and where the test belongs: CarpetHead (Darner, GPL-3.0-or-later). The code is ours.
//
// Include it after the program's view_shifts and view_heap_layout.hlsli.

// Of the candidate at hand and of the pass, set before a body is asked: the bodies keep their arguments.
static uint leaf_primitive = 0u;
static float2 leaf_bary = 0.0f.xx;
static float leaf_radius = 0.0f; // of the sun, a unit away from the pixel

void leaf_candidate(uint primitive, float2 bary)
{
    leaf_primitive = primitive;
    leaf_bary = bary;
}

// A 16-bit index at an even byte offset.
uint leaf_index(ByteAddressBuffer indices, uint at)
{
    uint pair = indices.Load(at & ~3u);
    return (at & 2u) != 0u ? pair >> 16u : pair & 0xffffu;
}

// A vertex's texture coordinates: two floats, or two 16-bit fractions of `scale`.
float2 leaf_vertex(ByteAddressBuffer vertices, uint at, bool floats, float scale)
{
    if (floats)
    {
        return asfloat(vertices.Load2(at));
    }
    uint both = vertices.Load(at);
    return scale * max(float2(int2(both << 16u, both) >> 16) / 32767.0f, -1.0f);
}

// Whether the candidate's texture covers the ray `t` along it. `record`: the byte offset of the
// candidate's record in `records`, with the view's own shift in it.
bool leaf_covers(ByteAddressBuffer records, uint record, float t, SamplerState samp)
{
    uint4 head = records.Load4(record);
    uint3 streams = records.Load3(record + 16u);
    float cutoff = asfloat(records.Load(record + 84u));
    if (!(cutoff > 0.0f) || (head.x & 0x3c000u) != 0u || (streams.y != 0u && (streams.z >> 31u) == 0u))
    {
        return true;
    }
    uint index_slot = head.w & 0x07ffffffu;
    uint vertex_slot = streams.x & 0x07ffffffu;
    uint texture_slot = records.Load(record + 52u) & 0x07ffffffu;
    if (max(index_slot, max(vertex_slot, texture_slot)) >= TITLE_LIMIT)
    {
        return true;
    }
    // A raw view begins 0, 4, 8 or 12 bytes late; anything else is the mark of another kind of view.
    uint index_shift = view_shifts.Load(index_slot * 4u);
    uint vertex_shift = view_shifts.Load(vertex_slot * 4u);
    if (((index_shift | vertex_shift) & ~12u) != 0u)
    {
        return true;
    }

    // The triangle: its corners count from the first vertex of its block.
    // What lies past a view's end reads as zeros, and zeros are a place in the texture too: every read below is
    // of bytes the view has. The sizes are compared by what is left of a view, so that no sum can wrap.
    ByteAddressBuffer indices = ResourceDescriptorHeap[NonUniformResourceIndex(index_slot)];
    uint index_bytes;
    indices.GetDimensions(index_bytes);
    if (index_bytes < index_shift + 12u)
    {
        return true;
    }
    uint2 counts = indices.Load2(index_shift);
    uint blocks = counts.x & 0x1ffffu;
    uint blocks_at = index_shift + 12u;
    uint triangles_at = blocks_at + (blocks << 4u);
    if (leaf_primitive >= counts.y || triangles_at > index_bytes || counts.y > (index_bytes - triangles_at) >> 2u)
    {
        return true;
    }
    uint packed = indices.Load(triangles_at + leaf_primitive * 4u);
    if ((packed >> 21u) >= blocks)
    {
        return true;
    }
    uint2 block = indices.Load2(blocks_at + ((packed >> 21u) << 4u));
    uint first = ((block.x << 2u) & 0x10000u) | (block.y & 0xffffu);
    uint indices_at = triangles_at + counts.y * 4u;
    uint3 corner = uint3(packed, packed >> 7u, packed >> 14u) & 127u;
    // (an index is read with the whole dword it lies in)
    uint last_index = (first + max(corner.x, max(corner.y, corner.z))) * 2u;
    if ((last_index & ~3u) + 4u > index_bytes - indices_at)
    {
        return true;
    }
    indices_at += first * 2u;
    uint3 ids = uint3(leaf_index(indices, indices_at + corner.x * 2u),
                      leaf_index(indices, indices_at + corner.y * 2u),
                      leaf_index(indices, indices_at + corner.z * 2u));
    ids = (head.y & 64u) != 0u ? ids.zyx : ids;

    // Its texture coordinates at the hit.
    ByteAddressBuffer vertices = ResourceDescriptorHeap[NonUniformResourceIndex(vertex_slot)];
    uint vertex_bytes;
    vertices.GetDimensions(vertex_bytes);
    if (vertex_bytes < vertex_shift + 16u)
    {
        return true;
    }
    uint format = vertices.Load(vertex_shift + 12u);
    uint stride = (format >> 3u) & 60u;
    if (stride == 0u)
    {
        return true;
    }
    bool floats = (format & 15u) == 2u;
    if (!floats && vertex_bytes < vertex_shift + 128u)
    {
        return true;
    }
    float scale = floats ? 1.0f : asfloat(vertices.Load(vertex_shift + 124u));
    uint3 at = vertex_shift + ((format >> 7u) & 0x01fffffcu) + ids * stride;
    // (at most 12 + 0x01fffffc + 0xffff * 60)
    if (max(at.x, max(at.y, at.z)) + (floats ? 8u : 4u) > vertex_bytes)
    {
        return true;
    }
    float2 uv0 = leaf_vertex(vertices, at.x, floats, scale);
    float2 uv1 = leaf_vertex(vertices, at.y, floats, scale);
    float2 uv2 = leaf_vertex(vertices, at.z, floats, scale);
    if (all(uv0 == uv1) && all(uv0 == uv2))
    {
        return true;
    }
    float2 uv = (1.0f - leaf_bary.x - leaf_bary.y) * uv0 + leaf_bary.x * uv1 + leaf_bary.y * uv2;
    float4 place = asfloat(records.Load4(record + 68u));
    uv = uv * place.xy + place.zw;

    // The level goes by the size of the sun's disc at the hit as the lamps' does by a lamp's, and never
    // to fewer than 64 texels.
    Texture2D<float4> leaf = ResourceDescriptorHeap[NonUniformResourceIndex(texture_slot)];
    float2 size;
    leaf.GetDimensions(size.x, size.y);
    float shortest = min(size.x, size.y);
    if (shortest == 0.0f)
    {
        return true;
    }
    float level = floor(log2(clamp(256.0f * leaf_radius * t, 1.0f, max(shortest / 64.0f, 1.0f))));
    // The sun's sampler does not repeat a texture, and the cards of many trees lie outside 0 to 1. It must
    // not blend with what it has beyond the edge either: half a texel stays between.
    float2 edge = 0.5f * exp2(level) / size;
    return leaf.SampleLevel(samp, clamp(frac(uv), edge, 1.0f - edge), level).w >= cutoff;
}
