// The distortion sample side (render/distort.rs, GraphicsMTRenderer::RenderPostObjects):
// the finished frame is copied, the postObjectRenderStyle / postRenderStyle passes
// refract the copy and land on the frame (One / InvSrcAlpha), then the post chain runs.
// gfx::distort produces the resolved frame (the two style groups over frame copies);
// this pass takes that fully-resolved refracted frame (same format as the HDR target,
// the complete image the distort passes left) and replaces the frame with it — the
// engine's result once every pixel has been drawn over. None = skipped entirely on
// the CPU side (gfx::post::PostChain::record_distort).
import anvil_bindless;
import gd_post_common;

[[vk::push_constant]] ConstantBuffer<PostPush> pc;

[shader("vertex")]
FullscreenOut vertex(uint i : SV_VulkanVertexID)
{
    return fullscreen_vertex(i);
}

[shader("fragment")]
float4 fragment(FullscreenOut i) : SV_Target0
{
    return g_tex2d[pc.src].Sample(g_samplers[pc.smp], i.uv);
}
