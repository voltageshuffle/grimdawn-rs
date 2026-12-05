// The glow composite on the gfx layer (ApplyGlow):
// adds the half-size blur of the scene glow and the outline mask onto the view,
// bilinearly upsampled, One / One. Nothing is added over an outlined object's own
// pixels (glow.ssh's stencil test): the glow target's unblurred mask (alpha) at
// the pixel.
//
// The composite triangle covers its whole target, so uv comes from the fullscreen vertex.
import anvil_bindless;
import gd_post_common;

struct CompositePush {
    uint glow;
    uint blur;
    uint smp;
    uint _pad;
};
[[vk::push_constant]] ConstantBuffer<CompositePush> pc;

[shader("vertex")]
FullscreenOut vertex(uint i : SV_VulkanVertexID)
{
    return fullscreen_vertex(i);
}

[shader("fragment")]
float4 fragment(FullscreenOut i) : SV_Target0
{
    int2 size = int2(dims2d(g_tex2d[pc.glow]));
    int2 at = clamp(int2(i.uv * float2(size)), int2(0, 0), size - int2(1, 1));
    float4 centre = g_tex2d[pc.glow].Load(int3(at, 0));
    // Stencil 255 (the outlined object's visible pixels): nothing added.
    if (centre.a > 0.5)
        return float4(0.0, 0.0, 0.0, 0.0);
    return float4(g_tex2d[pc.blur].SampleLevel(g_samplers[pc.smp], i.uv, 0.0).rgb, 0.0);
}
