// Marks the player's car for FSR 3.1 frame generation (crates/larp-gpu/src/fgcar).
//
// The stencil marks every vehicle alike (0x42 body, 0x41 person, 0x40 other),
// so the car is the still body pixel nearest to where the chase camera holds
// it (Anchor); bodies at about its depth seed the mark, which then spreads
// over vehicle pixels until the depth jumps. Around the car's box the field
// also marks a fading zone where its shadow can fall.
//
// Without a car the player on foot is looked for: the camera holds the
// character too while the ground goes by, so the shadow has the same trouble.
// A person has the vehicles' bit in the stencil. The player is the nearest
// person about where the camera holds the character that stays on the screen
// while the ground at both sides goes by. The mark is 2, does not spread, and
// the field gets the shadow's zone alone: arms and legs swing, so no pixel is
// held as a car's body is. (This and Followed are the Hustler AMD
// contributors', GPL-3.0-or-later.)
//
// PASS 0 NEAREST, 1 MARK, 2 ROWS, 3 COLUMNS, 4 FIELD, 5 LINES, 6 UNDER, 7 CLEAR,
// 8 FEET, 9 PERSON, 10 FIGURE, 11 LIMBS, run as CLEAR, NEAREST, MARK, then
// PERSON/FIGURE/LIMBS behind FEET, ROWS/COLUMNS/UNDER each behind a LINES, FIELD.
// Only CLEAR and FIELD go over the whole picture.
//
// The box around the mark is kept from MARK on. A row or column outside it has
// nothing to spread, so LINES asks for those inside it only: none without a car,
// and none once a pass has added nothing. FIELD looks for marks near the box.

Texture2D<uint2> Stencil : register(t0);
Texture2D<float2> Motion : register(t1);
Texture2D<float> Depth : register(t2);
Texture2D<uint> MarkBefore : register(t3);   // the previous frame's mark
RWTexture2D<uint> Mark : register(u0);       // this frame's mark, render size
RWTexture2D<float2> Field : register(u1);    // the distortion field, render size
RWTexture2D<uint> Nearest : register(u2);    // 1x1: the candidate nearest Anchor, packed, complemented
// 14x1: the mark's least x and y, most x and y; Left; the previous frame's four;
// Foot; the least x and y, most x and y of the player on foot.
RWTexture2D<uint> Box : register(u3);
// The groups of ROWS, of COLUMNS, of UNDER, and of PERSON, FIGURE and LIMBS.
RWByteAddressBuffer Lines : register(u4);

cbuffer Settings : register(b0)
{
    uint2 RenderSize;
    uint2 VectorsSize;    // the part of the motion vector texture in use
    float2 MotionScale;   // motion vectors to pixels of VectorsSize
    uint StencilBits;     // the stencil bits of anything a vehicle is made of
    uint SeedMask;        // (stencil & SeedMask) == SeedValue: a vehicle's body
    uint SeedValue;
    uint DepthInverted;   // 1: depth 1 is near
    uint BeforeValid;     // 0: no previous frame's mark (reset): the field's y is its x
    float Unit;           // the field's value for a marked pixel: under half a pixel
    float ZoneUnit;       // one pixel: the zone is 0.26 to 0.38 of it, for its weight
    uint ShadowZone;      // 1: mark the shadow's zone
    float Zoom;           // from the previous frame to this: the field of view's change (1 none)
    float FollowShare;    // what moves at most this share of the road's motion is held by the camera (0: not asked)
    float FootShare;      // the same for the player on foot (0: not looked for)
}

// The zoom, 16 bits in the field's row 0 (x, highest first, 0 or Unit), for
// the patched passes; it covers 1 +- ZoomRange.
static const uint ZoomBits = 16;
static const float ZoomRange = 0.1f;

uint ZoomCode()
{
    return uint(clamp(round((Zoom - 1.0f) * (32768.0f / ZoomRange)) + 32768.0f, 1.0f, 65534.0f));
}

// How far the zoom moves a pixel still against the camera (the car), in render pixels.
float ZoomPx(int2 p)
{
    return length(float2(p) + 0.5f - 0.5f * float2(RenderSize)) * abs(1.0f - 1.0f / max(Zoom, 0.5f));
}

// The most a car pixel may move between real frames, in render pixels.
static const float StillPx = 4.0f;
// The most a pixel may that was the car's in the frame before, or that the
// camera follows: over a kerb or in a hard turn the whole car goes further
// than StillPx, more so the fewer frames there are, and without a seed that
// frame's picture has the ghost again.
static const float HeldPx = 24.0f;
// The road's motion is read here, at both sides of the car, in fractions of the screen.
static const float2 RoadAt[2] = { float2(0.1f, 0.95f), float2(0.9f, 0.95f) };
// Where the chase camera holds the car, in fractions of the screen.
static const float2 Anchor = float2(0.5f, 0.75f);
// No seed further from Anchor than this, in fractions of the screen's height.
static const float AnchorReach = 0.15f;
// Seeds: candidates within this ratio of distance from the camera of the nearest to Anchor.
static const float SeedDepthRatio = 1.25f;
// Neighbours further apart in distance than this ratio are not joined.
static const float JumpRatio = 1.04f;
// The field reaches this far past the mark, in render pixels (bilinear
// lookups, anti-aliased outline).
static const int Dilate = 2;
// A strip under the body, which the stencil leaves out (underside, contact
// shadow): BelowShare of the height plus half the road's motion, at most
// MostBelowShare. Its weight falls from 1 at the body to 0, stored as 0.41 to
// 0.43 of a pixel, or 0.44 to 0.46 in x where it is also the shadow's zone.
static const float BelowShare = 0.025f;
static const float MostBelowShare = 0.12f;

float StripLevel(float weight, bool zone)
{
    return Unit * ((zone ? 0.44f : 0.41f) + 0.02f * saturate(weight)) / 0.49f;
}

// The strip also fades out sideways past the body, by this share of its depth.
static const float SideShare = 0.5f;
static const int SideLeastPx = 4;
static const int SideMostPx = 32;
// UNDER: with the road moving at least this fast (render pixels per real
// frame), what under the car moves at most this share of it moves with the car.
static const float UnderLeastRoadPx = 12.0f;
static const float UnderStillShare = 0.2f;

// A pixel's motion between real frames, in render pixels.
float MotionPx(int2 p)
{
    const float2 toVectors = float2(VectorsSize) / float2(RenderSize);
    const uint2 v = min(uint2((float2(p) + 0.5f) * toVectors), VectorsSize - 1);
    return length(Motion.Load(int3(v, 0)) * MotionScale / toVectors);
}

bool NoBox(uint4 box) { return box.x > box.z || box.y > box.w; }

// The road's motion just under the car, in render pixels: 0 without a box.
float RoadMotionPx(uint4 box)
{
    if (NoBox(box))
        return 0.0f;
    const int2 under = int2((box.x + box.z) / 2, min(box.w + uint(BelowShare * float(RenderSize.y)) + 2, RenderSize.y - 1));
    return MotionPx(under);
}

// How far below the body the strip reaches at most, and how far it does, in render pixels.
int MostBelowPx() { return int(MostBelowShare * float(RenderSize.y) + 0.5f); }
int BelowPx(uint4 box)
{
    const float height = float(RenderSize.y);
    return int(min(BelowShare * height + 0.5f * RoadMotionPx(box), MostBelowShare * height) + 0.5f);
}

uint4 LoadBox() { return uint4(Box[uint2(0, 0)], Box[uint2(1, 0)], Box[uint2(2, 0)], Box[uint2(3, 0)]); }
uint4 LoadBoxBefore() { return uint4(Box[uint2(5, 0)], Box[uint2(6, 0)], Box[uint2(7, 0)], Box[uint2(8, 0)]); }

// How many of ROWS and COLUMNS still have to run, as far as is known. Either
// one is done with after one run until the other adds a mark, so 0 is the end;
// at first both have to.
static const uint2 Left = uint2(4, 0);
// How near the player on foot is, 0 for none.
static const uint2 Foot = uint2(9, 0);
uint4 LoadFootBox() { return uint4(Box[uint2(10, 0)], Box[uint2(11, 0)], Box[uint2(12, 0)], Box[uint2(13, 0)]); }

// Whether a mark can lie within Dilate of p. UNDER marks below the box, by BelowPx at most.
bool NearMark(int2 p, uint4 box)
{
    return !NoBox(box) && p.x >= int(box.x) - Dilate && p.x <= int(box.z) + Dilate && p.y >= int(box.y) - Dilate
        && p.y <= int(box.w) + MostBelowPx() + Dilate;
}

// The shadow's zone: the car's box grown by these shares of its width to the
// sides, and of its height above and below.
static const float ZoneSides = 0.8f;
static const float ZoneAbove = 0.3f;
static const float ZoneBelow = 1.0f;

uint StencilAt(int2 p) { return Stencil.Load(int3(p, 0)).g; }
bool Vehicle(int2 p) { return (StencilAt(p) & StencilBits) != 0; }
bool Body(int2 p) { return (StencilAt(p) & SeedMask) == SeedValue; }

// Proportional to 1 / distance with either depth direction: only ratios are used.
float Nearness(int2 p)
{
    const float z = Depth.Load(int3(p, 0));
    return max(DepthInverted != 0 ? z : 1.0f - z, 1e-12f);
}

bool Joined(float a, float b) { return max(a, b) <= min(a, b) * JumpRatio; }

bool Still(int2 p) { return MotionPx(p) <= StillPx + ZoomPx(p); }

float FromAnchor(uint2 p) { return length(float2(p) + 0.5f - Anchor * float2(RenderSize)); }

// How far off this frame's box the previous frame's mark is looked for, in render pixels.
static const int Slack = 8;

bool MarkedAt(int2 q, bool previous)
{
    return previous ? MarkBefore.Load(int3(q, 0)) == 1 : Mark[q] == 1;
}

// The strip's weight at p (0 none), from the nearest marked pixel above in
// this column or up to `side` columns away (sampled, at most 17).
float StripWeight(int2 p, uint4 box, int below, int side, bool previous)
{
    const float span = float(max(below - Dilate, 1));
    const int step = max(1, side / 8);
    const int least = int(box.x) - Dilate - Slack;
    const int most = int(box.z) + Dilate + Slack;
    const int taps = side / step;
    float best = 0.0f;
    // From the middle out (0, 1, -1, 2, ...): the nearer columns weigh most and cut the search short.
    for (int j = 0; j <= 2 * taps; ++j)
    {
        const int k = ((j & 1) != 0 ? (j + 1) / 2 : -(j / 2)) * step;
        const int x = p.x + k;
        const float across = 1.0f - float(abs(k)) / float(side + 1);
        if (x < max(least, 0) || x > min(most, int(RenderSize.x) - 1) || across <= best)
            continue;
        for (int up = Dilate + 1; up <= below; ++up)
        {
            const float weight = (1.0f - float(up - Dilate - 1) / span) * across;
            if (weight <= best)
                break;
            if (MarkedAt(int2(x, max(p.y - up, 0)), previous))
            {
                best = weight;
                break;
            }
        }
    }
    return best;
}

// The slower of the two sides, and the nearer. A vehicle there says nothing; false if both have one.
bool RoadBeside(out float moved, out float nearness)
{
    moved = 1e9f;
    nearness = 0.0f;
    [unroll]
    for (uint k = 0; k < 2; ++k)
    {
        const int2 at = int2(RoadAt[k] * float2(RenderSize));
        if (!Vehicle(at))
        {
            moved = min(moved, MotionPx(at));
            nearness = max(nearness, Nearness(at));
        }
    }
    return moved < 1e9f;
}

// The car in motion on the screen. With a mark of the previous frame: what had
// it. Without one (the first frame after a break, a car that was lost once): at
// speed the road goes many times as far as the car the camera follows, while a
// car that is not followed goes about as far as the road.
bool Followed(int2 p)
{
    if (FollowShare <= 0.0f)
        return false;
    const float moved = MotionPx(p) - ZoomPx(p);
    if (moved > HeldPx)
        return false;
    if (BeforeValid != 0 && MarkBefore.Load(int3(p, 0)) == 1)
        return true;
    float road, ground;
    return RoadBeside(road, ground) && moved <= FollowShare * road;
}

bool Candidate(uint2 p)
{
    return FromAnchor(p) <= AnchorReach * float(RenderSize.y) && Body(int2(p)) && (Still(int2(p)) || Followed(int2(p)));
}

// NEAREST and MARK start here; `seed_groups` in mask.rs covers all candidates from here on.
uint2 FirstCandidate()
{
    return uint2(max(Anchor * float2(RenderSize) - AnchorReach * float(RenderSize.y) - 1.0f, 0.0f));
}

// The player on foot: where the camera holds the character, in fractions of
// the screen, and how far from there it is looked for, in fractions of the
// screen's height.
static const float2 FootAnchor = float2(0.5f, 0.62f);
static const float2 FootReach = float2(0.35f, 0.4f);
// Slower ground than this per real frame leaves no shadow behind, as a share of the screen's height.
static const float FootLeastRoad = 0.004f;
// What was marked in the frame before may go this share of the ground's way: a
// body that runs sways. (The ground has another stencil, so this may be much.)
static const float FootHeldShare = 0.5f;
// How near it may be, as a share of the ground low at the screen's sides:
// nearer are a first person's hands, farther is the background.
static const float FootNearest = 3.0f;
static const float FootFarthest = 0.2f;
// What is so much nearer or farther than the character is not part of it.
static const float FootDepthRatio = 1.6f;
// The shadow's zone, from the lowest mark, in heights of the mark.
static const float FootSides = 2.2f;
static const float FootAbove = 1.2f;
static const float FootBelow = 1.2f;

// PERSON, FIGURE and LIMBS start here and go over so many pixels.
uint2 FirstFoot() { return uint2(max(FootAnchor * float2(RenderSize) - FootReach * float(RenderSize.y) - 1.0f, 0.0f)); }
uint2 FootSize()
{
    const float2 end = (FootAnchor * float2(RenderSize) + FootReach * float(RenderSize.y)) + 1.0f;
    return uint2(min(end, float2(RenderSize))) - FirstFoot();
}

bool Person(int2 p) { return (StencilAt(p) & 0x43u) == 0x41u; }

bool AsNear(float a, float b) { return max(a, b) <= min(a, b) * FootDepthRatio; }

bool OnFoot(int2 p)
{
    if (any(abs(float2(p) + 0.5f - FootAnchor * float2(RenderSize)) > FootReach * float(RenderSize.y)) || !Person(p))
        return false;
    float road, ground;
    if (!RoadBeside(road, ground) || road < FootLeastRoad * float(RenderSize.y))
        return false;
    const float near = Nearness(p);
    const bool held = BeforeValid != 0 && MarkBefore.Load(int3(p, 0)) == 2;
    return near <= ground * FootNearest && near >= ground * FootFarthest
        && MotionPx(p) <= (held ? FootHeldShare : FootShare) * road + 2.0f + ZoomPx(p);
}

// UNDER starts here, in the middle of the box.
uint2 FirstUnder(uint4 box) { return uint2(box.x, (box.y + box.w) / 2); }

// Distance from Anchor in the high 12 bits, nearness in the low 20.
uint Pack(uint2 p)
{
    const uint distance = min(uint(round(FromAnchor(p))), 4095u);
    return (distance << 20) | (asuint(Nearness(int2(p))) >> 11);
}

float PackedNearness(uint packed) { return asfloat((packed & 0xfffffu) << 11); }

#if PASS == 0

groupshared uint GroupNearest;

[numthreads(8, 8, 1)]
void main(uint2 thread : SV_DispatchThreadID, uint t : SV_GroupIndex)
{
    const uint2 p = thread + FirstCandidate();
    if (t == 0)
        GroupNearest = 0;
    // This frame's box starts from none.
    if (all(thread == 0))
    {
        const uint4 before = LoadBox();
        Box[uint2(5, 0)] = before.x;
        Box[uint2(6, 0)] = before.y;
        Box[uint2(7, 0)] = before.z;
        Box[uint2(8, 0)] = before.w;
        Box[Left] = 2u;
        Box[uint2(0, 0)] = 0xffffffffu;
        Box[uint2(1, 0)] = 0xffffffffu;
        Box[uint2(2, 0)] = 0u;
        Box[uint2(3, 0)] = 0u;
    }
    GroupMemoryBarrierWithGroupSync();
    if (all(p < RenderSize) && Candidate(p))
    {
        uint ignored;
        InterlockedMax(GroupNearest, ~Pack(p), ignored);
    }
    GroupMemoryBarrierWithGroupSync();
    if (t == 0 && GroupNearest != 0)
    {
        uint ignored;
        InterlockedMax(Nearest[uint2(0, 0)], GroupNearest, ignored);
    }
}

#elif PASS == 1

groupshared uint GroupBox[4];

[numthreads(8, 8, 1)]
void main(uint2 thread : SV_DispatchThreadID, uint t : SV_GroupIndex)
{
    const uint2 p = thread + FirstCandidate();
    if (t == 0)
    {
        GroupBox[0] = 0xffffffffu;
        GroupBox[1] = 0xffffffffu;
        GroupBox[2] = 0u;
        GroupBox[3] = 0u;
    }
    GroupMemoryBarrierWithGroupSync();
    if (all(p < RenderSize))
    {
        const uint nearest = Nearest[uint2(0, 0)];
        bool seed = false;
        if (nearest != 0 && Candidate(p))
        {
            const float a = Nearness(int2(p));
            const float b = PackedNearness(~nearest);
            seed = max(a, b) <= min(a, b) * SeedDepthRatio;
        }
        if (seed)
        {
            Mark[p] = 1u;
            uint ignored;
            InterlockedMin(GroupBox[0], p.x, ignored);
            InterlockedMin(GroupBox[1], p.y, ignored);
            InterlockedMax(GroupBox[2], p.x, ignored);
            InterlockedMax(GroupBox[3], p.y, ignored);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (t == 0 && GroupBox[0] <= GroupBox[2])
    {
        uint ignored;
        InterlockedMin(Box[uint2(0, 0)], GroupBox[0], ignored);
        InterlockedMin(Box[uint2(1, 0)], GroupBox[1], ignored);
        InterlockedMax(Box[uint2(2, 0)], GroupBox[2], ignored);
        InterlockedMax(Box[uint2(3, 0)], GroupBox[3], ignored);
    }
}

#elif PASS == 2 || PASS == 3

// One line per group, 16 pixels a thread, a bit each. A run's start is the prefix
// maximum of run starts; a marked pixel flags its run, and the whole run is marked.
static const uint LineThreads = 256;
static const uint PerThread = 16;
groupshared int Carry[LineThreads];
groupshared uint Runs[LineThreads * PerThread / 32];
groupshared uint Least;   // the marked pixels of the line, first and last
groupshared uint Most;
groupshared uint Added;   // whether the line got a new mark

// ROWS grows the box in x and COLUMNS in y; neither changes which lines there are for itself.
#if PASS == 2
static const uint Along = 0;
#else
static const uint Along = 1;
#endif

int2 LinePixel(uint lineIndex, uint i)
{
#if PASS == 2
    return int2(i, lineIndex);
#else
    return int2(lineIndex, i);
#endif
}

[numthreads(256, 1, 1)]
void main(uint3 group : SV_GroupID, uint t : SV_GroupIndex)
{
    const uint lineIndex = group.x + Box[uint2(1 - Along, 0)];
#if PASS == 2
    const uint length = min(RenderSize.x, LineThreads * PerThread);
#else
    const uint length = min(RenderSize.y, LineThreads * PerThread);
#endif
    const uint first = t * PerThread;
    const uint count = first < length ? min(length - first, PerThread) : 0;
    uint vehicles = 0;
    uint starts = 0;
    bool before = first > 0 && count > 0 && Vehicle(LinePixel(lineIndex, first - 1));
    float beforeNear = before ? Nearness(LinePixel(lineIndex, first - 1)) : 0.0f;
    [loop]
    for (uint k = 0; k < count; ++k)
    {
        const int2 p = LinePixel(lineIndex, first + k);
        const bool vehicle = Vehicle(p);
        float near = 0.0f;
        [branch]
        if (vehicle)
        {
            near = Nearness(p);
            vehicles |= 1u << k;
            if (!before || !Joined(near, beforeNear))
                starts |= 1u << k;
        }
        before = vehicle;
        beforeNear = near;
    }
    if (t < LineThreads * PerThread / 32)
        Runs[t] = 0;
    if (t == 0)
    {
        Least = 0xffffffffu;
        Most = 0u;
        Added = 0u;
    }
    Carry[t] = starts != 0 ? int(first + firstbithigh(starts)) : -1;
    GroupMemoryBarrierWithGroupSync();
    for (uint offset = 1; offset < LineThreads; offset <<= 1)
    {
        const int earlier = t >= offset ? Carry[t - offset] : -1;
        GroupMemoryBarrierWithGroupSync();
        Carry[t] = max(Carry[t], earlier);
        GroupMemoryBarrierWithGroupSync();
    }
    const int carried = t > 0 ? Carry[t - 1] : -1;
    uint marked = 0;
    uint left = vehicles;
    [loop]
    while (left != 0)
    {
        const uint k = firstbitlow(left);
        left &= left - 1;
        if (Mark[LinePixel(lineIndex, first + k)] != 0)
        {
            marked |= 1u << k;
            const uint own = starts & ((2u << k) - 1);
            const uint run = own != 0 ? first + firstbithigh(own) : uint(carried);
            uint ignored;
            InterlockedOr(Runs[run >> 5], 1u << (run & 31), ignored);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    uint all = 0;
    left = vehicles;
    [loop]
    while (left != 0)
    {
        const uint k = firstbitlow(left);
        left &= left - 1;
        const uint own = starts & ((2u << k) - 1);
        const uint run = own != 0 ? first + firstbithigh(own) : uint(carried);
        if (((Runs[run >> 5] >> (run & 31)) & 1) != 0)
        {
            all |= 1u << k;
            if (((marked >> k) & 1) == 0)
                Mark[LinePixel(lineIndex, first + k)] = 1u;
        }
    }
    if (all != 0)
    {
        uint ignored;
        InterlockedMin(Least, first + firstbitlow(all), ignored);
        InterlockedMax(Most, first + firstbithigh(all), ignored);
        if (all != marked)
            InterlockedOr(Added, 1u, ignored);
    }
    GroupMemoryBarrierWithGroupSync();
    if (t == 0 && Least <= Most)
    {
        uint ignored;
        InterlockedMin(Box[uint2(Along, 0)], Least, ignored);
        InterlockedMax(Box[uint2(Along + 2, 0)], Most, ignored);
        if (Added != 0)
            InterlockedMax(Box[Left], 1u, ignored);
    }
}

#elif PASS == 4

[numthreads(8, 8, 1)]
void main(uint2 p : SV_DispatchThreadID)
{
    // The next frame's NEAREST starts from none.
    if (all(p == 0))
        Nearest[uint2(0, 0)] = 0;
    if (any(p >= RenderSize))
        return;
    bool now = false;
    bool before = false;
    const int2 last = int2(RenderSize) - 1;
    const uint4 box = LoadBox();
    [branch]
    if (NearMark(int2(p), box))
    {
        for (int y = -Dilate; y <= Dilate; ++y)
        {
            for (int x = -Dilate; x <= Dilate; ++x)
                now = now || Mark[clamp(int2(p) + int2(x, y), int2(0, 0), last)] == 1;
        }
    }
    [branch]
    if (BeforeValid != 0 && NearMark(int2(p), LoadBoxBefore()))
    {
        for (int v = -Dilate; v <= Dilate; ++v)
        {
            for (int u = -Dilate; u <= Dilate; ++u)
                before = before || MarkBefore.Load(int3(clamp(int2(p) + int2(u, v), int2(0, 0), last), 0)) == 1;
        }
    }
    const bool body = now;
    const bool bodyBefore = before;
    float weightNow = 0.0f;
    float weightBefore = 0.0f;
    // Near the box only (the previous frame's mark may lie a little off it).
    [branch]
    if (!NoBox(box) && int(p.y) > int(box.y) && int(p.y) <= int(box.w) + MostBelowPx() + Slack
        && int(p.x) >= int(box.x) - SideMostPx - Slack && int(p.x) <= int(box.z) + SideMostPx + Slack)
    {
        const int below = BelowPx(box);
        const int side = clamp(int(SideShare * float(below)), SideLeastPx, SideMostPx);
        const bool reached = int(p.y) <= int(box.w) + below + Slack && int(p.x) >= int(box.x) - side - Slack
            && int(p.x) <= int(box.z) + side + Slack;
        if (reached && !body)
            weightNow = StripWeight(int2(p), box, below, side, false);
        if (reached && !bodyBefore && BeforeValid != 0)
            weightBefore = StripWeight(int2(p), box, below, side, true);
    }
    now = body || weightNow > 0.0f;
    before = bodyBefore || weightBefore > 0.0f;
    float zone = 0.0f;
    if (!now && ShadowZone != 0)
    {
        if (box.x <= box.z && box.y <= box.w)
        {
            const float2 size = float2(box.zw - box.xy) + 1.0f;
            const float2 at = float2(p) + 0.5f;
            // How far past the box, as a share of the growth on that side.
            const float2 lead = max(float2(box.xy) - at, 0.0f) / (size * float2(ZoneSides, ZoneAbove));
            const float2 trail = max(at - (float2(box.zw) + 1.0f), 0.0f) / (size * float2(ZoneSides, ZoneBelow));
            const float past = max(max(lead.x, lead.y), max(trail.x, trail.y));
            zone = saturate(2.0f * (1.0f - past));
            // Not over traffic, which moves on its own.
            if (zone > 0.0f && Vehicle(int2(p)))
                zone = 0.0f;
        }
    }
    const uint foot = FootShare > 0.0f ? Box[Foot] : 0u;
    const uint4 figure = LoadFootBox();
    [branch]
    if (foot != 0 && !NoBox(figure) && !now && !before)
    {
        const float height = float(figure.w - figure.y) + 1.0f;
        const float2 off = float2(p) + 0.5f - float2(0.5f * float(figure.x + figure.z) + 0.5f, float(figure.w) + 1.0f);
        const float past = max(abs(off.x) / (FootSides * height), off.y > 0.0f ? off.y / (FootBelow * height) : -off.y / (FootAbove * height));
        zone = saturate(3.0f * (1.0f - past));
        [branch]
        if (zone > 0.0f)
        {
            // The ground about the character, and nothing far behind it.
            zone *= smoothstep(0.25f, 0.4f, Nearness(int2(p)) / asfloat(foot));
            bool person = false;
            for (int j = -Dilate; j <= Dilate && !person; ++j)
            {
                for (int i = -Dilate; i <= Dilate; ++i)
                {
                    const int2 q = clamp(int2(p) + int2(i, j), int2(0, 0), last);
                    person = person || Vehicle(q) || (BeforeValid != 0 && MarkBefore.Load(int3(q, 0)) == 2);
                }
            }
            if (person)
                zone = 0.0f;
        }
    }
    float2 field;
    field.x = body ? Unit : (now ? StripLevel(weightNow, ShadowZone != 0) : (zone > 0.0f ? ZoneUnit * (0.26f + 0.12f * zone) : 0.0f));
    if (BeforeValid == 0)
        field.y = body || now ? (body ? Unit : StripLevel(weightNow, false)) : 0.0f;
    else
        field.y = bodyBefore ? Unit : (before ? StripLevel(weightBefore, false) : 0.0f);
    if (p.y == 0 && p.x < ZoomBits)
        field = float2(((ZoomCode() >> (ZoomBits - 1 - p.x)) & 1u) != 0 ? Unit : 0.0f, 0.0f);
    Field[p] = field;
}

#elif PASS == 5

[numthreads(1, 1, 1)]
void main()
{
    const uint4 box = LoadBox();
    const uint left = Box[Left];
    const bool none = NoBox(box) || left == 0;
    Box[Left] = left - min(left, 1u);
    Lines.Store3(0, uint3(none ? 0u : box.w - box.y + 1, 1, 1));
    Lines.Store3(12, uint3(none ? 0u : box.z - box.x + 1, 1, 1));
    const uint2 last = uint2(box.z, min(box.w + uint(BelowPx(box)), RenderSize.y - 1));
    Lines.Store3(24, NoBox(box) ? uint3(0, 0, 0) : uint3((last - FirstUnder(box)) / 8 + 1, 1));
}

#elif PASS == 6

// Below the car's middle: vehicle pixels at the car's depth (exhaust, hitch),
// and at speed whatever stays with the car, join the mark.
[numthreads(8, 8, 1)]
void main(uint2 thread : SV_DispatchThreadID)
{
    const uint4 box = LoadBox();
    const uint2 p = thread + FirstUnder(box);
    if (any(p >= RenderSize) || p.x > box.z || int(p.y) > int(box.w) + BelowPx(box))
        return;
    if (Mark[p] != 0)
        return;
    // Whatever its motion vectors say: the title may give them none.
    const uint nearest = Nearest[uint2(0, 0)];
    if (nearest != 0 && Vehicle(int2(p)))
    {
        const float a = Nearness(int2(p));
        const float b = PackedNearness(~nearest);
        if (max(a, b) <= min(a, b) * SeedDepthRatio)
        {
            Mark[p] = 1u;
            return;
        }
    }
    const float road = RoadMotionPx(box);
    if (road >= UnderLeastRoadPx && MotionPx(int2(p)) <= max(StillPx, UnderStillShare * road) + ZoomPx(int2(p)))
        Mark[p] = 1u;
}

#elif PASS == 7

[numthreads(8, 8, 1)]
void main(uint2 p : SV_DispatchThreadID)
{
    Mark[p] = 0u;
}

#elif PASS == 8

// The player on foot is looked for only without a car.
[numthreads(1, 1, 1)]
void main()
{
    Box[Foot] = 0u;
    Box[uint2(10, 0)] = 0xffffffffu;
    Box[uint2(11, 0)] = 0xffffffffu;
    Box[uint2(12, 0)] = 0u;
    Box[uint2(13, 0)] = 0u;
    const bool car = Nearest[uint2(0, 0)] != 0;
    Lines.Store3(36, car ? uint3(0, 0, 0) : uint3((FootSize() + 7) / 8, 1));
}

#elif PASS == 9

groupshared uint GroupFoot;

[numthreads(8, 8, 1)]
void main(uint2 thread : SV_DispatchThreadID, uint t : SV_GroupIndex)
{
    const uint2 p = thread + FirstFoot();
    if (t == 0)
        GroupFoot = 0;
    GroupMemoryBarrierWithGroupSync();
    if (all(p < RenderSize) && OnFoot(int2(p)))
    {
        uint ignored;
        InterlockedMax(GroupFoot, asuint(Nearness(int2(p))), ignored);
    }
    GroupMemoryBarrierWithGroupSync();
    if (t == 0 && GroupFoot != 0)
    {
        uint ignored;
        InterlockedMax(Box[Foot], GroupFoot, ignored);
    }
}

#elif PASS == 10

groupshared uint GroupFigure[4];

[numthreads(8, 8, 1)]
void main(uint2 thread : SV_DispatchThreadID, uint t : SV_GroupIndex)
{
    const uint2 p = thread + FirstFoot();
    if (t == 0)
    {
        GroupFigure[0] = 0xffffffffu;
        GroupFigure[1] = 0xffffffffu;
        GroupFigure[2] = 0u;
        GroupFigure[3] = 0u;
    }
    GroupMemoryBarrierWithGroupSync();
    const uint foot = Box[Foot];
    if (foot != 0 && all(p < RenderSize) && OnFoot(int2(p)) && AsNear(Nearness(int2(p)), asfloat(foot)))
    {
        Mark[p] = 2u;
        uint ignored;
        InterlockedMin(GroupFigure[0], p.x, ignored);
        InterlockedMin(GroupFigure[1], p.y, ignored);
        InterlockedMax(GroupFigure[2], p.x, ignored);
        InterlockedMax(GroupFigure[3], p.y, ignored);
    }
    GroupMemoryBarrierWithGroupSync();
    if (t == 0 && GroupFigure[0] <= GroupFigure[2])
    {
        uint ignored;
        InterlockedMin(Box[uint2(10, 0)], GroupFigure[0], ignored);
        InterlockedMin(Box[uint2(11, 0)], GroupFigure[1], ignored);
        InterlockedMax(Box[uint2(12, 0)], GroupFigure[2], ignored);
        InterlockedMax(Box[uint2(13, 0)], GroupFigure[3], ignored);
    }
}

#elif PASS == 11

// Arms and legs that swing, however fast.
[numthreads(8, 8, 1)]
void main(uint2 thread : SV_DispatchThreadID)
{
    const uint2 p = thread + FirstFoot();
    const uint4 box = LoadFootBox();
    if (any(p >= RenderSize) || NoBox(box))
        return;
    const float2 size = float2(box.zw - box.xy) + 1.0f;
    const float2 at = float2(p) + 0.5f;
    if (at.x >= float(box.x) - 0.3f * size.x && at.x <= float(box.z) + 1.0f + 0.3f * size.x && at.y >= float(box.y) - 0.1f * size.y
        && at.y <= float(box.w) + 1.0f + 0.3f * size.y && Person(int2(p)) && AsNear(Nearness(int2(p)), asfloat(Box[Foot])))
        Mark[p] = 2u;
}

#endif
