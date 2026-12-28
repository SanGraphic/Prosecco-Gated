// V7.0.3 offline study. Accept only the isolated, premultiplied falling
// rain contribution, before composition. No scene-colour or wet-road input.
// Never bind this to a mixed particle, transmission or prepass target.
// Preserve tint and alpha consistency. No extra drops or scene-wide veil.
float4 DropResponse(float4 drop, float exposure, float strength, float coverage)
{
    if (!all(isfinite(drop)) || !isfinite(exposure) || !isfinite(strength) ||
        !isfinite(coverage) || drop.a <= 0 || drop.a >= 1 || coverage <= 0 ||
        exposure <= 0 || strength <= 0) return drop;
    float amount = saturate(strength) * saturate(coverage) * saturate(exposure);
    float gain = 1 + (0.45 * amount) * (1 - drop.a);
    return drop * gain;
}
// Offline compilation harness. Caller must prove the draw's identity,
// source-alpha convention and shelter/visibility before any integration.
float4 Preview(float4 drop : COLOR0, float3 mask : TEXCOORD0) : SV_Target0
{
    return DropResponse(drop, mask.x, mask.y, mask.z);
}
