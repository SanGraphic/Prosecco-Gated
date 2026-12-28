// Fork V7.0.1. Native experiment. Each dispatch binds a different u0.
cbuffer Frame : register(b0) {
    uint2 size;
    float2 sunUV;
    float3 sunTint; // linear, normalized by peak component
    float daylight; // includes weather and sun visibility
    float skyClear;
    float paperWhite;
    uint valid;     // projected in front, matching frame and viewport
    uint stride;    // 4: Performance, 2: Balanced, 1: Quality
    uint samples;   // 1..16, independent of stride
    uint3 pad;
};
Texture2D<float4> scene : register(t0);
Texture2D<float> depth : register(t1);
Texture2D<float> field : register(t2);
SamplerState linearClamp : register(s0);
RWTexture2D<float> result : register(u0);

float gate() {
    if (valid != 1 || !(stride == 1 || stride == 2 || stride == 4) ||
        samples < 1 || samples > 16 || any(size == 0) || !all(isfinite(sunUV)) || !isfinite(daylight) ||
        !all(isfinite(sunTint)) || !(paperWhite > 0 && paperWhite <= 65504) ||
        !(skyClear == 0 || skyClear == 1)) return 0;
    float2 edge = min(sunUV, 1 - sunUV);
    return smoothstep(0, 0.09, min(edge.x, edge.y)) * saturate(daylight);
}

uint2 fieldSize() {
    return (size - 1) / stride + 1;
}

float2 fieldUV(float2 uv) {
    return (uv * size) / (fieldSize() * stride);
}

[numthreads(8,8,1)]
void Mask(uint3 tid : SV_DispatchThreadID) {
    if (gate() <= 0 || any(tid.xy >= fieldSize())) return;
    uint2 p = tid.xy * stride;
    result[tid.xy] = 0;
    // Partial blocks and any foreground samples reject the whole footprint.
    if (any(size - p < stride)) return;
    for (uint y = 0; y < stride; ++y) {
        for (uint x = 0; x < stride; ++x) {
            if (depth[p + uint2(x, y)] != skyClear) return;
        }
    }
    float2 uv = (p + stride * .5) / size;
    float3 light = scene.SampleLevel(linearClamp, uv, 0).rgb;
    float y = dot(light, float3(.2126, .7152, .0722)) / paperWhite;
    if (isfinite(y)) result[tid.xy] = smoothstep(.35, 1.2, y);
}

[numthreads(8,8,1)]
void Trace(uint3 tid : SV_DispatchThreadID) {
    float fade = gate();
    if (fade <= 0 || any(tid.xy >= fieldSize())) return;
    float2 uv = (tid.xy * stride + stride * .5) / size;
    float2 ray = sunUV - uv;
    result[tid.xy] = 0;
    float radius = length(ray * size) / size.y;
    if (radius >= .42) return;
    // A short, stable ray. Near occluders carry more weight than distant gaps.
    float visibility = 0;
    float stepSize = .44 / samples;
    for (uint i = 0; i < samples; ++i) {
        float2 q = uv + ray * ((i + .5) * stepSize);
        visibility += (samples - i) * field.SampleLevel(linearClamp, fieldUV(q), 0);
    }
    float normalization = samples * (samples + 1) * .5;
    result[tid.xy] = fade * (1 - smoothstep(.04, .42, radius)) * visibility / normalization;
}

// Full-screen pixel shader. t2 now holds the filtered scalar field.
float4 Composite(float4 pos : SV_Position) : SV_Target {
    uint2 p = uint2(pos.xy);
    float4 base = scene[p];
    if (gate() <= 0 || depth[p] != skyClear) return base;
    float2 uv = pos.xy / size;
    float amount = saturate(field.SampleLevel(linearClamp, fieldUV(uv), 0));
    float3 lift = .025 * paperWhite * amount * saturate(sunTint);
    base.rgb += min(lift, max(0, 65504 - base.rgb));
    return base;
}
