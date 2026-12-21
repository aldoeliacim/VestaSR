// Vesta SR's frame generation: this frame's motion field (fg_common.hlsli), at the render size, from the game's depth
// and motion vectors, and of each pixel's 3 x 3 the farthest's vector, the nearest distance and the farthest - run with
// the FG prepare dispatch, on the game's command list. t0 = depth, t1 = motion vectors, u0 = the field, u1 = the 3 x 3
// (RGBA16F both).
#include "fg_common.hlsli"

Texture2D<float> Depth : register(t0);
Texture2D<float2> Motion : register(t1);
RWTexture2D<float4> Field : register(u0);
RWTexture2D<float4> Around : register(u1);

// the distance from the depth buffer's value (any of the four conventions: only ratios of it are used)
float linearDepth(float d) {
    if (depthInv > 0.5) return depthInf > 0.5 ? nearZ / max(d, 1e-7) : nearZ * farZ / max(nearZ + d * (farZ - nearZ), 1e-7);
    return depthInf > 0.5 ? nearZ / max(1.0 - d, 1e-7) : nearZ * farZ / max(farZ - d * (farZ - nearZ), 1e-7);
}

// pixel p's vector, in uv: this frame's position - the previous frame's
float2 vectorAt(int2 p) {
    int2 ms = int2(mvRes);
    float2 mv = Motion.Load(int3(clamp(int2((float2(p) + 0.5) * sizeRcp * mvRes), int2(0, 0), ms - 1), 0));
    // (FSR's: the previous uv = uv + mv x scale; the field's: uv - the previous uv)
    return -(mv * mvToUv) + jitCancel;
}

[numthreads(8, 8, 1)]
void main(uint2 id : SV_DispatchThreadID) {
    if (any(id >= (uint2)size)) return;
    int2 p = int2(id), fs = int2(size) - 1;
    // (the depth is monotonic in the distance: the 3 x 3's extremes found on it, as a "farness" - larger farther -, and
    // converted once; only the farthest's vector read)
    float sgn = depthInv > 0.5 ? -1.0 : 1.0, dn = 1e30, df = -1e30;
    int2 farAt = p;
    [unroll] for (int y = -1; y <= 1; y++)
        [unroll] for (int x = -1; x <= 1; x++) {
            int2 n = clamp(p + int2(x, y), int2(0, 0), fs);
            float d = sgn * Depth.Load(int3(n, 0));
            dn = min(dn, d);
            if (d > df) { df = d; farAt = n; }
        }
    float l = linearDepth(Depth.Load(int3(p, 0)));
    Field[id] = float4(vectorAt(p), max(l, 1e-4), 1.0);
    Around[id] = float4(vectorAt(farAt), max(linearDepth(sgn * dn), 1e-4), max(linearDepth(sgn * df), 1e-4));
}
