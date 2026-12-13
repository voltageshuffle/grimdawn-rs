// The HDR frame -> swapchain finish: apply the engine's tonemapPS curve (deferred.ssh
// `PerformTonemapping`) only with hdrLighting; otherwise copy into the UNORM range.
import anvil_bindless;
import gd_post_common;

struct TonemapPush {
    uint hdr;
    uint smp;
    uint enabled;
};
[[vk::push_constant]] ConstantBuffer<TonemapPush> pc;

[shader("vertex")]
FullscreenOut vertex(uint i : SV_VulkanVertexID)
{
    return fullscreen_vertex(i);
}

// `tonemap` (the curve) is in gd_post_common.
[shader("fragment")]
float4 fragment(FullscreenOut i) : SV_Target0
{
    float3 c = g_tex2d[pc.hdr].Sample(g_samplers[pc.smp], i.uv).rgb;
    float3 g = saturate(pc.enabled != 0 ? tonemap(c) : c);
    return float4(g, 1.0);
}

#if defined(GD_AA_FXAA_FAST)
// `fragment` into the FXAA source: the frame's FXAA luma in alpha (`gd_post_finish.slang`'s `luma_of`).
[shader("fragment")]
float4 fragment_luma(FullscreenOut i) : SV_Target0
{
    float3 c = g_tex2d[pc.hdr].Sample(g_samplers[pc.smp], i.uv).rgb;
    float3 g = saturate(pc.enabled != 0 ? tonemap(c) : c);
    return float4(g, dot(g, float3(0.299, 0.587, 0.114)));
}
#endif
