// Shared pieces of the gfx post chain (gfx/post.rs): the fullscreen triangle and the chain's settings record.
// The pass modules (gd_post_bloom / gd_post_finish / gd_post_fxaa / gd_post_distort) import this and declare their
// own entry points.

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
// are 0); `smp` is the sampler index.
struct PostPush {
    PostSettings* settings;
    SceneEffects* scene;
    uint src;
    uint aux;
    uint depth;
    uint blur;
    uint smp;
    uint _pad;
};
