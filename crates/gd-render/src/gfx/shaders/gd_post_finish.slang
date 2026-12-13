// The post chain's grading + finish (`graded` /
// `finish` / `downsample` / `depth_of_field`): the tone-mapped UNORM frame plus
// the bloom composite (composite.ssh lighten: One / One), the enhancement
// (postprocessing/enhance.ssh), the colour-blind remap, then the depth of field
// (downsample.ssh normal, depthoffield.ssh) — or straight out when DoF is off.
// The source frame and the bloom result are gamma bytes (the engine's convention).
// Textures: `pc.src` the frame, `pc.aux` the bloom blur result (128²), `pc.depth` the scene depth,
// `pc.blur` the depth of field's half-size blur.
import anvil_bindless;
import gd_post_common;

[[vk::push_constant]] ConstantBuffer<PostPush> pc;

[shader("vertex")]
FullscreenOut vertex(uint i : SV_VulkanVertexID)
{
    return fullscreen_vertex(i);
}

// Hardware depth at uv (reverse Z: 0 = nothing drawn / infinitely far).
float depth_at(float2 uv)
{
    Texture2D t = g_tex2d[pc.depth];
    float2 size = float2(dims2d(t));
    int2 p = clamp(int2(uv * size), int2(0), int2(size) - int2(1));
    return t.Load(int3(p, 0)).r;
}

// Linear view depth: the infinite reverse-Z perspective stores near / z
// (settings.dof.z = clip_from_view[3][2] = the near plane).
float view_depth(float d)
{
    return pc.settings->dof.z / d;
}

// Bloom composite and enhancement, in gamma space on the tone-mapped frame.
float3 graded(float2 uv)
{
    PostSettings* s = pc.settings;
    float3 c = g_tex2d[pc.src].Sample(g_samplers[pc.smp], uv).rgb;
#if defined(GD_POST_MERGED)
    // `pc.src` is the HDR frame here: the tonemap pass's curve, per tap.
    c = saturate(pc.tonemap != 0u ? tonemap(c) : c);
#endif
    if (s->bloom.w > 0.5) {
        // composite.ssh lighten: One / One onto the UNORM frame.
        c = saturate(c + g_tex2d[pc.aux].Sample(g_samplers[pc.smp], uv).rgb);
    }
    if (s->adjust.w > 0.5) {
        float lum = dot(c, float3(0.3, 0.59, 0.11));
        c = s->adjust.z * (float3(lum) - c) + c;
        c = (c - float3(0.5)) * s->adjust.y + c;
        c = saturate(c + float3(s->adjust.x)) * s->tint.rgb;
    }
    if (s->remap_r.w > 0.5) {
        c = saturate(float3(dot(s->remap_r.xyz, c), dot(s->remap_g.xyz, c), dot(s->remap_b.xyz, c)));
    }
    return c;
}

// The finish: into the frame (gamma values, the UI is drawn over them) or the
// UNORM frame copy that FXAA reads.
[shader("fragment")]
float4 finish(FullscreenOut i) : SV_Target0
{
    float3 c = graded(i.uv);
    return float4(c, 1.0);
}

#if defined(GD_AA_FXAA_FAST)
// The frame's luma for the fast FXAA (`gd_post_fxaa.slang`), written to the alpha of the frame it reads.
float luma_of(float3 c)
{
    return dot(c, float3(0.299, 0.587, 0.114));
}

// `finish` into the FXAA source: luma in alpha.
[shader("fragment")]
float4 finish_luma(FullscreenOut i) : SV_Target0
{
    float3 c = graded(i.uv);
    return float4(c, luma_of(c));
}
#endif

// downsample.ssh `normal` over the graded frame: one bilinear tap per half-size texel (its centre
// lies between 2 × 2 source texels: their mean). The graded frame is not stored, so the 4 texels
// are graded here (taps at their centres) and averaged. Always into a raw UNORM temporary.
[shader("fragment")]
float4 downsample(FullscreenOut i) : SV_Target0
{
    float2 o = float2(0.5) / float2(dims2d(g_tex2d[pc.src]));
    float3 c = graded(i.uv + float2(-o.x, -o.y)) + graded(i.uv + float2(o.x, -o.y))
        + graded(i.uv + float2(-o.x, o.y)) + graded(i.uv + float2(o.x, o.y));
    return float4(c * 0.25, 1.0);
}

// depthoffield.ssh: f = sat((1.27·z − dofDistance) / dofRange), out =
// lerp(frame, half-size blur, f), the frame graded here.
[shader("fragment")]
float4 depth_of_field(FullscreenOut i) : SV_Target0
{
    float3 base = graded(i.uv);
    float3 blur = g_tex2d[pc.blur].Sample(g_samplers[pc.smp], i.uv).rgb;
    float d = depth_at(i.uv);
    // Nothing drawn: the cleared depth is the far plane (blurred).
    float f = 1.0;
    if (d > 0.0) {
        f = saturate((view_depth(d) * 1.27 - pc.settings->dof.x) / pc.settings->dof.y);
    }
    float3 c = lerp(base, blur, f);
    return float4(c, 1.0);
}

#if defined(GD_AA_FXAA_FAST)
// `depth_of_field` into the FXAA source: luma in alpha.
[shader("fragment")]
float4 depth_of_field_luma(FullscreenOut i) : SV_Target0
{
    float4 c = depth_of_field(i);
    return float4(c.rgb, luma_of(c.rgb));
}
#endif
