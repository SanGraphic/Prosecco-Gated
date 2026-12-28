// V7.0.9. Use native half-resolution tile depths and view rays. Coordinates
// are camera-relative until the final noise lookup. No independent Z buffer,
// light list, temporal history, CPU readback or game-memory queries.
float3 streetPoint(int2 pixel, float4 a, float4 b, float4 c)
{
    float2 tile = tileDepth.Load(int3(pixel, 0)).xy;
    uint kind = uint(tile.x);
    float2 full = 2.0f * float2(pixel) + float2(kind == 1u || kind == 2u, kind == 2u || kind == 3u);
    float2 q = (full + 0.5f) * M[27].xy * float2(2,-2) + float2(-1,1);
    return (float3(a.z,b.y,c.x) + q.x * float3(a.x,a.w,b.z) + q.y * float3(a.y,b.x,b.w)) * tile.y;
}

float bankHash709(float2 q)
{
    float3 a = frac(q.xyx * float3(.1031f,.1030f,.0973f));
    a += dot(a,a.yzx + 33.33f);
    return frac((a.x+a.y)*a.z);
}

float bankNoise709(float2 q)
{
    float2 b=floor(q), f=frac(q);
    f=f*f*(3.0f-2.0f*f);
    return lerp(lerp(bankHash709(b),bankHash709(b+float2(1,0)),f.x),
                lerp(bankHash709(b+float2(0,1)),bankHash709(b+1),f.x),f.y);
}

// Return extinction, entry distance and reciprocal length of the bank.
// Reject walls, depth discontinuities, cars and narrow ledges conservatively.
// A wide flat roof or water surface may resemble a road. This is an estimate.
float3 streetBank(uint2 px, float z, float3 ray, float4 a, float4 b, float4 c, uint control)
{
    float3 at = z * ray;
    if (!(z > 2.0f && z < 46.0f && at.z < -0.80f && at.z > -7.0f)) return 0;
    uint width, rows;
    tileDepth.GetDimensions(width,rows);
    int2 size = int2(width,rows);
    int2 q = int2(px);
    float dx = max(0.001f, 4.0f * M[27].x * z * length(float3(a.x,a.w,b.z)));
    int r = int(clamp(round(1.32f / dx), 2.0f, 112.0f));
    int v = int(clamp(round(0.68f * float(r) * abs(ray.z)), 2.0f, 30.0f));
    if (any(q < int2(r,v)) || any(q + int2(r,v) >= size)) return 0;
    float3 l = streetPoint(q-int2(r,0),a,b,c) - at;
    float3 h = streetPoint(q+int2(r,0),a,b,c) - at;
    float3 f = streetPoint(q-int2(0,v),a,b,c) - at;
    float3 n = streetPoint(q+int2(0,v),a,b,c) - at;
    float3 normal = cross(h-l,f-n);
    if (!(abs(normal.z) > 0.15f && dot(normal.xy,normal.xy) < 0.12f*normal.z*normal.z)) return 0;
    normal /= normal.z;
    float spread = max(max(abs(dot(l,normal)),abs(dot(h,normal))),max(abs(dot(f,normal)),abs(dot(n,normal))));
    float slope = -dot(ray,normal);
    if (!(spread < 0.19f && slope > 0.028f && slope < 1.4f)) return 0;
    // An opening beyond the nearby road is required, suppressing enclosed rooms.
    int top = max(0, q.y - int(rows*0.55f));
    float opening = max(tileDepth.Load(int3(q.x,top,0)).y, tileDepth.Load(int3(q.x, max(0,top-int(rows/8)),0)).y);
    // Keep walls and closed spaces out without requiring a 95 m skyline
    // above a street before a full patch can appear.
    if (!(opening > 22.0f)) return 0;
    float2 world = at.xy - C[12].xy;
    if (!all(isfinite(world))) return 0;
    float cycle = float(control >> 12u) * (6.283185307f / 1048576.0f);
    float2 drift = float2(sin(cycle),cos(cycle)) * 12.0f;
    float field = 0.72f * bankNoise709((world-drift)/18.0f) + 0.28f * bankNoise709((world-1.23f*drift+11.0f)/6.0f);
    float bank = smoothstep(0.27f,0.69f,field);
    float density = float(control & 255u) * (0.195f/255.0f) * bank;
    density *= smoothstep(2.0f,5.0f,z) * (1.0f-smoothstep(28.0f,46.0f,z));
    density *= (1.0f-smoothstep(0.055f,0.19f,spread)) * smoothstep(22.0f,48.0f,opening);
    float span = min(4.0f, (0.12f+0.32f*bank)/slope);
    // Sparse suspended dust, including in otherwise clear air. Advect its lattice with
    // the wind. A depth-tested view ray intersects a small lit sphere, so
    // specks follow world motion rather than the screen.
    [branch] if ((control & 1024u) != 0u && z > 3.0f && z < 23.0f) {
        float2 sampleWorld = world - 0.5f * span * ray.xy;
        float2 cell = floor((sampleWorld - 1.7f * drift) / 1.15f);
        float seed = bankHash709(cell);
        if (seed < 0.32f) {
            float2 center = (cell + 0.22f + 0.56f * float2(
                bankHash709(cell + 31.0f), bankHash709(cell - 17.0f))) * 1.15f + 1.7f * drift;
            float2 delta = center - world;
            float height = 0.07f + 0.22f * bankHash709(cell + 5.0f);
            float3 mote = at + float3(delta, height - dot(delta, normal.xy));
            float tm = dot(mote, ray) / max(1e-5f, dot(ray, ray));
            float3 error = mote - tm * ray;
            float radius = 0.012f + 0.0012f * z;
            float coverage = 1.0f - smoothstep(0.1f, 1.0f, dot(error,error) / (radius*radius));
            if (tm > z-span && tm < z)
                density += 0.16f * coverage * smoothstep(22.0f, 48.0f, opening)
                    * smoothstep(3.0f, 5.0f, z) * (1.0f - smoothstep(15.0f, 23.0f, z));
        }
    }
    return float3(density, max(0.0f,z-span), rcp(span));
}

float sunStrength(uint control, float3 toward, float facing, float brightness, bool noShadow)
{
    uint level = (control >> 8u) & 3u;
    if (level == 0u || noShadow || !(brightness > 0.0f && toward.z > 0.012f && facing > 0.54f)) return 0;
    float direction = smoothstep(0.54f,0.98f,facing);
    float elevation = smoothstep(0.012f,0.09f,toward.z) * (1.0f-0.68f*smoothstep(0.35f,0.91f,toward.z));
    return (level == 1u ? 0.00062f : 0.00148f) * direction * elevation;
}
