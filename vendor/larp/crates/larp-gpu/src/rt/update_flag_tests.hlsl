// The rays of update_flag_tests.rs: one straight down on each triangle, the first hit's
// triangle (all ones for a miss) and distance.
RaytracingAccelerationStructure scene : register(t0);
RWByteAddressBuffer hits : register(u0);

[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    RayDesc ray;
    ray.Origin = float3(float(id.x) + 0.15, 0.1, -10.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 1000.0;
    RayQuery<RAY_FLAG_FORCE_OPAQUE> query;
    query.TraceRayInline(scene, RAY_FLAG_NONE, 0xff, ray);
    query.Proceed();
    uint2 hit = uint2(0xffffffff, 0);
    if (query.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
        hit = uint2(query.CommittedPrimitiveIndex(), asuint(query.CommittedRayT()));
    hits.Store2(8 * id.x, hit);
}
