// A frame's depth as the camera of the frame before saw it, for AMD's frame
// generation (crates/larp-gpu/src/fsrfg/earlier.rs).
//
// Of a place that stands still in the world the two cameras say where it was
// in the picture before and how far away. Where the title's motion vector
// says the same, the place stands still and gets that earlier depth. What
// moves by itself (the player's car above all) keeps the frame's own depth.

Texture2D<float> Depth : register(t0);
Texture2D<float2> Motion : register(t1);
RWTexture2D<float> Before : register(u0);

cbuffer Settings : register(b0)
{
    row_major float4x4 ToBefore;  // this frame's clip space to the one before's, without jitter
    uint2 RenderSize;
    uint2 VectorsSize;            // the part of the motion vector texture in use
    float2 MotionScale;           // motion vectors to pixels of VectorsSize
}

// How far, in render pixels, vector and cameras may differ: the picture's
// jitter, and a sixteenth of the way for the vector's few digits.
static const float Slack = 1.0f;
static const float SlackOfWay = 1.0f / 16.0f;

[numthreads(8, 8, 1)]
void main(uint2 p : SV_DispatchThreadID)
{
    if (any(p >= RenderSize))
        return;
    const float own = Depth[p];
    const float2 middle = 0.5f * float2(RenderSize);
    const float2 place = float2(p) + 0.5f;
    const float2 offset = place - middle;
    const float4 there = mul(float4(offset.x / middle.x, -offset.y / middle.y, own, 1.0f), ToBefore);
    float depth = own;
    if (there.w > 0.0f)
    {
        const float3 seen = there.xyz / there.w;
        const float2 stands = float2(seen.x, -seen.y) * middle - offset;
        const float2 perRender = float2(VectorsSize) / float2(RenderSize);
        const uint2 at = min(uint2(place * perRender), VectorsSize - 1);
        const float2 told = Motion[at] * MotionScale / perRender;
        const float way = length(stands);
        // Where a still place moves by less than a pixel, near the point the
        // camera drives to, a car that keeps its distance looks the same: the
        // own depth stays, and the earlier one comes in over the next pixel.
        if (distance(told, stands) <= Slack + SlackOfWay * way)
            depth = lerp(own, saturate(seen.z), saturate(way - 1.0f));
    }
    Before[p] = depth;
}
