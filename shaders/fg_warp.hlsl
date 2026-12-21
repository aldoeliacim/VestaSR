// Vesta SR's frame generation: the in-between image at t, from the previous frame's image (t0) and this one's (t1),
// moved along the motion field (letsgo-recomp's flow_warp.frag). Output size. t2 = this frame's field, t3 = its 3 x 3
// (fg_common.hlsli), t4, t5 = the previous frame's (hasPrev), t6 = the splat's winners' fields (fg_splat.hlsl), u0 = the
// generated image, u1 = the splat (read only).
//   Each pixel q: the point of this frame that is at q at t is the splat's winner there - the nearest of what landed.
// Where nothing landed (a hole the motion stretched open): q + (1 - t) v(p) = p, three steps from two starts (the
// background's vector round q, then q's own), each checked with its own vector (within 1.5 of the field's pixels:
// found). Found: this frame's image there, mixed by t with the previous frame's where the point was (p - v) - unless the
// previous field shows something nearer there than the point (it was covered: this frame's alone); and where one of the
// two samples has something nearer in its 3 x 3 and the other has not, the clear one alone (a sample's filter reaches
// a pixel round it: next to a nearer edge it takes some of the edge in, a halo dragged along). Not found (uncovered
// between t and now): the previous image along the farthest vector the splat put round q, on rings 1, 2 and 4 pixels
// out (what is behind), else the background's round it. Both images Catmull-Rom (bilinear softens a moved image).
#include "fg_common.hlsli"

Texture2D<float4> Prev : register(t0);
Texture2D<float4> Cur : register(t1);
Texture2D<float4> Field : register(t2);
Texture2D<float4> Around : register(t3);
Texture2D<float4> PrevField : register(t4);
Texture2D<float4> PrevAround : register(t5);
Texture2D<float4> Mid : register(t6);
RWTexture2D<float4> Output : register(u0);
RWTexture2D<uint> Splat : register(u1);

float3 cr(Texture2D<float4> h, float2 uv) {
    float2 sz;
    h.GetDimensions(sz.x, sz.y);
    float2 p = uv * sz, c1 = floor(p - 0.5) + 0.5, f = p - c1;
    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f)), w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f)), w3 = f * f * (-0.5 + 0.5 * f), w12 = w1 + w2;
    float2 t0 = (c1 - 1.0) / sz, t3 = (c1 + 2.0) / sz, t12 = (c1 + w2 / w12) / sz;
    float3 r = h.SampleLevel(linearClamp, float2(t12.x, t0.y), 0.0).rgb * (w12.x * w0.y) +
               h.SampleLevel(linearClamp, float2(t0.x, t12.y), 0.0).rgb * (w0.x * w12.y) +
               h.SampleLevel(linearClamp, t12, 0.0).rgb * (w12.x * w12.y) +
               h.SampleLevel(linearClamp, float2(t3.x, t12.y), 0.0).rgb * (w3.x * w12.y) +
               h.SampleLevel(linearClamp, float2(t12.x, t3.y), 0.0).rgb * (w12.x * w3.y);
    float ws = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return max(r / ws, 0.0);
}

float4 at(Texture2D<float4> s, float2 uv) {
    float2 z;
    s.GetDimensions(z.x, z.y);
    return s.Load(int3(clamp(int2(uv * z), int2(0, 0), int2(z) - 1), 0));
}

[numthreads(8, 8, 1)]
void main(uint2 id : SV_DispatchThreadID) {
    if (any(id >= (uint2)size)) return;
    float2 q = (float2(id) + 0.5) * sizeRcp, fs;
    Field.GetDimensions(fs.x, fs.y);
    float s = 1.0 - t;
    int2 fmax = int2(fs) - 1, qi = clamp(int2(q * fs), int2(0, 0), fmax);
    float2 p = q;
    float4 f = 0.0;
    bool found = false;
    float4 d0 = Around.Load(int3(qi, 0));
    if (Splat[qi] != 0) {
        f = Mid.Load(int3(qi, 0));
        p = q + s * f.xy;
        found = inside(p);
    }
    [unroll] for (int k = 0; k < 2; k++) {
        if (found) continue;
        float2 c = q + s * (k == 0 ? d0.xy : at(Field, q).xy);
        [unroll] for (int i = 0; i < 2; i++) c = q + s * (k == 0 ? at(Around, c).xy : at(Field, c).xy);
        float4 g = at(Field, c);
        float2 e = (q + s * g.xy - c) * fs;
        if (dot(e, e) < 2.25 && inside(c)) { found = true; p = c; f = g; }
    }
    float3 col;
    if (found) {
        float2 r = p - f.xy;
        bool ok0 = inside(r);
        if (ok0 && hasPrev > 0.5 && at(PrevField, r).z < f.z * f.w * 0.94) ok0 = false;
        col = cr(Cur, p);
        if (ok0) {
            bool near1 = at(Around, p).z < f.z * 0.94, near0 = hasPrev > 0.5 && at(PrevAround, r).z < f.z * 0.94;
            float w1 = near1 == near0 ? t : near1 ? 0.0 : 1.0;
            if (w1 < 1.0) col = lerp(cr(Prev, r), col, w1);
        }
    } else {
        float2 vb = at(Around, q + s * d0.xy).xy;
        float zb = -1.0;
        [unroll] for (int rad = 1; rad <= 4; rad *= 2)
            [unroll] for (int y = -1; y <= 1; y++)
                [unroll] for (int x = -1; x <= 1; x++) {
                    int2 n = clamp(qi + int2(x, y) * rad, int2(0, 0), fmax);
                    if ((x != 0 || y != 0) && Splat[n] != 0) {
                        float4 m = Mid.Load(int3(n, 0));
                        if (m.z > zb) { zb = m.z; vb = m.xy; }
                    }
                }
        float2 r = q - t * vb;
        if (inside(r)) col = cr(Prev, r);
        else col = cr(Cur, q + s * vb);
    }
    Output[id] = float4(col, 1.0);
}
