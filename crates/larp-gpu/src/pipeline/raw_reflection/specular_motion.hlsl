// Beer / larp-more-better v0.8.0, GPL-3.0-or-later
#define RS "RootConstants(num32BitConstants=40, b0), DescriptorTable(SRV(t0, numDescriptors=5), UAV(u0))"
#define finite(x) ((asuint(x) & 0x7f800000u) != 0x7f800000u)
// LMB body
cbuffer Constants : register(b0) {
    uint2 size;
    float2 motion_scale;
    float2 jitter;
    float depth_bias;
    float depth_scale;
    float2 projection_scale;
    float2 rough_range;
    row_major float4x4 clip_to_previous;
    row_major float3x4 world_to_view;

};
Texture2D<float> depth_in : register(t0);
Texture2D<float2> motion_in : register(t1);
Texture2D<float> hit_distance_in : register(t2);
Texture2D<float4> normal_in : register(t3);
Texture2D<float> scene_depth_in : register(t4);
RWTexture2D<float2> motion_out : register(u0);
static const float2 ndc_to_uv = float2(0.5, -0.5);

float2 virtual_motion(uint2 texel, float hardware_depth, float distance, float2 primary) {
    float2 ndc = ((float2(texel) + 0.5) / size - 0.5) / ndc_to_uv + jitter;

    float4 clip = float4(ndc, -depth_bias, 1.0);
    if (distance != 65504.0 && distance != asfloat(0x7f7fffff)) {
        if (!finite(distance) || distance <= 0.0 || distance >= 65504.0
                || !finite(hardware_depth) || hardware_depth < 0.0 || hardware_depth > 1.0) {
            return primary;
        }
        float primary_z = depth_scale / (hardware_depth + depth_bias);
        if (!finite(primary_z) || primary_z <= 0.0) {
            return primary;
        }
        float ray_length = length(float3(ndc / projection_scale, 1.0));
        float virtual_z = primary_z + distance / ray_length;
        clip = float4(ndc * virtual_z, depth_scale - depth_bias * virtual_z, virtual_z);
    }
    float4 previous = mul(clip, clip_to_previous);
    if (!all(finite(previous)) || previous.w <= 1e-6) {
        return primary;
    }
    float2 delta = previous.xy / previous.w - ndc;
    float2 motion = delta * ndc_to_uv / motion_scale;
    return all(finite(motion)) && all(abs(motion * motion_scale) <= 1.0) ? motion : primary;
}

groupshared uint tile_has_specular;
groupshared float sm_d[144];
groupshared float sm_z[144];
groupshared float3 sm_n[144];

float neighbourhood_distance(uint2 texel, uint2 local, float hardware_depth, float3 n, float distance) {
    float z = depth_scale / (hardware_depth + depth_bias);
    float nn = dot(n, n);
    if (!finite(z) || z <= 0.0 || !finite(nn) || nn < 0.5) {
        return distance;
    }
    float3 view_n = mul(n, (float3x3)world_to_view);
    float2 ndc = ((float2(texel) + 0.5) / size - 0.5) / ndc_to_uv + jitter;
    float3 view_ray = normalize(float3(ndc * z / projection_scale, -z));
    float n_dot_v = abs(dot(view_n, view_ray)) * rsqrt(max(dot(view_n, view_n), 1e-6));
    float depth_tol = (0.02 / max(n_dot_v, 0.15)) * z;
    float sum = 0.0;
    uint count = 0;
    uint far = 0;
    for (int dy = -2; dy <= 2; ++dy) {
        for (int dx = -2; dx <= 2; ++dx) {
            uint lx = uint(int(local.x) + dx);
            uint ly = uint(int(local.y) + dy);
            float d = sm_d[ly * 12u + lx];
            if (!(d > 0.05)) {
                continue;
            }
            float zq = sm_z[ly * 12u + lx];
            float3 nq = sm_n[ly * 12u + lx];
            if (!finite(zq) || abs(zq - z) > depth_tol || dot(n, nq) < 0.9 * sqrt(nn * dot(nq, nq))) {
                continue;
            }
            if (d >= 65504.0) {
                ++far;
            } else {
                sum += d;
                ++count;
            }
        }
    }
    if (far > count) {
        return 65504.0;
    }
    return count > 0 ? sum / count : distance;
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint3 id : SV_DispatchThreadID) {
    uint flat = gtid.y * 8u + gtid.x;
    if (flat == 0u) {
        tile_has_specular = 0u;
    }
    GroupMemoryBarrierWithGroupSync();

    bool in_bounds = all(id.xy < size);
    float2 surface_mv = 0.0;
    float depth = 0.0;
    float4 normal = 0.0;
    float surface = 1.0;
    if (in_bounds) {
        float2 primary = motion_in.Load(int3(id.xy, 0));
        primary = all(finite(primary)) && all(abs(primary * motion_scale) <= 1.0) ? primary : 0.0;
        depth = depth_in.Load(int3(id.xy, 0));
        float scene_depth = scene_depth_in.Load(int3(id.xy, 0));
        bool is_glass = scene_depth != depth;

        surface_mv = is_glass ? virtual_motion(id.xy, depth, 1e-4, primary) : primary;
        normal = normal_in.Load(int3(id.xy, 0));

        surface = rough_range.y > rough_range.x
            ? saturate((normal.w - rough_range.x) / (rough_range.y - rough_range.x)) : (normal.w >= rough_range.x ? 1.0 : 0.0);
        if (surface < 1.0) {
            InterlockedOr(tile_has_specular, 1u);
        }
    }
    GroupMemoryBarrierWithGroupSync();

    if (tile_has_specular == 0u) {
        if (in_bounds) {
            motion_out[id.xy] = surface_mv;
        }
        return;
    }

    int2 tile_base = int2(gid.xy) * 8 - 2;
    for (uint idx = flat; idx < 144u; idx += 64u) {
        uint ty = idx / 12u;
        uint tx = idx - ty * 12u;
        int2 at = tile_base + int2(tx, ty);
        if (at.x >= 0 && at.y >= 0 && at.x < int(size.x) && at.y < int(size.y)) {
            float d = hit_distance_in.Load(int3(at, 0));
            sm_d[ty * 12u + tx] = d;
            if (d > 0.05) {
                sm_z[ty * 12u + tx] = depth_scale / (depth_in.Load(int3(at, 0)) + depth_bias);
                sm_n[ty * 12u + tx] = normal_in.Load(int3(at, 0)).xyz;
            } else {
                sm_z[ty * 12u + tx] = 0.0;
                sm_n[ty * 12u + tx] = 0.0;
            }
        } else {
            sm_d[ty * 12u + tx] = 0.0;
            sm_z[ty * 12u + tx] = 0.0;
            sm_n[ty * 12u + tx] = 0.0;
        }
    }
    GroupMemoryBarrierWithGroupSync();

    if (!in_bounds) {
        return;
    }
    if (!(surface < 1.0)) {
        motion_out[id.xy] = surface_mv;
        return;
    }
    float distance = sm_d[(gtid.y + 2u) * 12u + (gtid.x + 2u)];
    distance = neighbourhood_distance(id.xy, gtid.xy + uint2(2, 2), depth, normal.xyz, distance);
    motion_out[id.xy] = lerp(virtual_motion(id.xy, depth, distance, surface_mv), surface_mv, surface);
}
