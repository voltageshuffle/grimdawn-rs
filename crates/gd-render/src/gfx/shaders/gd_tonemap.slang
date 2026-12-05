// The HDR frame -> swapchain finish: the engine's tonemapPS curve (deferred.ssh `PerformTonemapping`,
// hdrLighting) on the float scene, written as gamma bytes into the UNORM swapchain (the game's back-buffer bytes).
import anvil_bindless;
import gd_post_common;

struct TonemapPush {
    uint hdr;
    uint smp;
};
[[vk::push_constant]] ConstantBuffer<TonemapPush> pc;

[shader("vertex")]
FullscreenOut vertex(uint i : SV_VulkanVertexID)
{
    return fullscreen_vertex(i);
}

// In log2 space, below log2 c = -2.161 (c < 0.2236) unchanged, above a Hermite shoulder that
// reaches 1 only at infinity (c = 1 -> 0.64, 2 -> 0.82, 4 -> 0.93); c <= 0 -> 0.
float3 tonemap(float3 c)
{
    float3 l = log2(max(c, float3(1e-30)));
    float3 x = l * 0.231378213 + float3(0.5);
    float3 t = x * 0.666666687;
    float3 t2 = t * t;
    float3 t3 = t2 * t;
    float3 h00 = 2.0 * t3 - 3.0 * t2 + float3(1.0);
    float3 h10 = t3 - 2.0 * t2 + t;
    float3 y = select(l < float3(-2.16096401), l * 0.231378213, 1.5 * h10 - 0.5 * h00);
    float3 o = exp2(min(y * 4.32192802, float3(0.0)));
    return select(c <= float3(0.0), float3(0.0), o);
}

[shader("fragment")]
float4 fragment(FullscreenOut i) : SV_Target0
{
    float3 c = g_tex2d[pc.hdr].Sample(g_samplers[pc.smp], i.uv).rgb;
    float3 g = saturate(tonemap(c));
    return float4(g, 1.0);
}
