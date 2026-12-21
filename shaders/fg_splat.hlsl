// Vesta SR's frame generation: each pixel of this frame's field moved back to where it is at t (render size). The splat
// (u0, R32_UINT, cleared to 0 first): of what lands on each pixel, the nearest kept - an atomic max of a key larger the
// nearer -, so a thin post or an edge is never lost however far it moves from what was around it. With
// FG_SPLAT_MOTION, a second pass: the field of each landing place's winner written there (u0, RGBA16F; u1 = the
// splat). t0 = this frame's field.
#include "fg_common.hlsli"

Texture2D<float4> Field : register(t0);
#ifdef FG_SPLAT_MOTION
RWTexture2D<float4> Mid : register(u0);
RWTexture2D<uint> Splat : register(u1);
#else
RWTexture2D<uint> Splat : register(u0);
#endif

[numthreads(8, 8, 1)]
void main(uint2 id : SV_DispatchThreadID) {
    if (any(id >= (uint2)size)) return;
    float4 f = Field.Load(int3(id, 0));
    int2 q = int2(floor(((float2(id) + 0.5) * sizeRcp - (1.0 - t) * f.xy) * size));
    if (any(q < 0) || any(q >= int2(size))) return;
    uint key = 0xffffffffu - asuint(f.z);  // (the distance positive: a key > 0, 0 for nothing)
#ifdef FG_SPLAT_MOTION
    if (Splat[q] == key) Mid[q] = f;
#else
    InterlockedMax(Splat[q], key);
#endif
}
