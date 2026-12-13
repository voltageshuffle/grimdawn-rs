// Shared pieces of the gfx post chain (gfx/post.rs): the fullscreen triangle, the chain's settings record and the
// HDR tonemap curve. The pass modules (gd_post_bloom / gd_post_finish / gd_post_fxaa, and gd_tonemap) import this
// and declare their own entry points.

struct FullscreenOut {
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

// One oversized triangle, no vertex buffers: uv (0,0),(2,0),(0,2) clips to the screen.
FullscreenOut fullscreen_vertex(uint i)
{
    float2 uv = float2(float((i << 1u) & 2u), float(i & 2u));
    FullscreenOut o;
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    o.uv = uv;
    return o;
}

// The engine's tonemapPS curve (deferred.ssh `PerformTonemapping`). In log2 space, below log2 c = -2.161
// (c < 0.2236) unchanged, above a Hermite shoulder that reaches 1 only at infinity (c = 1 -> 0.64, 2 -> 0.82,
// 4 -> 0.93); c <= 0 -> 0.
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

// The chain's per-frame settings, the render-layer GammaOut fields packed as eight float4 rows
// (gfx::post::PostSettings, same order).
struct PostSettings {
    // bloom: 1 - a, 1/2 / a, saturation, 1 = on
    float4 bloom;
    // x: blur gain
    float4 bloom_gain;
    // brightness, contrast, shader saturation (-saturation), 1 = on
    float4 adjust;
    // rgb tint, w unused
    float4 tint;
    // dofDistance, dofRange, clip_from_view[3][2] (view depth = it / d), 1 = on
    float4 dof;
    // colour-blind remap rows; remap_r.w = 1 on
    float4 remap_r;
    float4 remap_g;
    float4 remap_b;
};

// Fog and SSAO inputs (gfx::post::SceneEffects, same order). Column-major world_from_clip.
struct SceneEffects {
    float4x4 world_from_clip;
    float4 fog_color;
    float4 depth_fog;
    float4 height_fog;
    float4 ao;
    float4 depth_scale;
};

// The push constants of every post-chain pass (gfx::post::PostPush). `settings` / `scene` are arena pointers, 0
// when the pass does not read them; `src` / `aux` / `depth` / `blur` are bindless 2D texture indices (unused ones
// are 0); `smp` is the sampler index; `tonemap`: 1 = a pass that reads the HDR frame applies the tonemap curve
// (the `post-merged` feature's passes), 0 = it only clamps.
struct PostPush {
    PostSettings* settings;
    SceneEffects* scene;
    uint src;
    uint aux;
    uint depth;
    uint blur;
    uint smp;
    uint tonemap;
};
