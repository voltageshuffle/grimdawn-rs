// The post chain's bloom (GraphicsCanvas::HotBlurFrameBuffer, render/post.rs
// section doc): filter.ssh extractHot from the tone-mapped frame into 256²,
// then GraphicsCanvas_Blur8Tap vertical into 256 × 128, horizontal into 128².
// The composite (One / One) lives in gd_post_finish's graded().
// PORT: the engine's 512² frame copy is skipped — the 4 extract taps sample the
// full-size frame at the same points with the same bilinear filter.
import anvil_bindless;
import gd_post_common;

[[vk::push_constant]] ConstantBuffer<PostPush> pc;

[shader("vertex")]
FullscreenOut vertex(uint i : SV_VulkanVertexID)
{
    return fullscreen_vertex(i);
}

float3 src_sample(float2 uv)
{
    return g_tex2d[pc.src].Sample(g_samplers[pc.smp], uv).rgb;
}

// filter.ssh psExtractHot: 4 taps at ±½ texel of the 512² frame copy.
[shader("fragment")]
float4 extract_hot(FullscreenOut i) : SV_Target0
{
    float2 o = float2(0.5 / 512.0);
    float3 avg = 0.25 * (src_sample(i.uv + float2(-o.x, -o.y))
        + src_sample(i.uv + float2(o.x, -o.y))
        + src_sample(i.uv + float2(-o.x, o.y))
        + src_sample(i.uv + float2(o.x, o.y)));
    float3 h = saturate(avg - float3(pc.settings->bloom.x)) * pc.settings->bloom.y;
    float3 r = h + h;
    float m = dot(r, float3(0.333333));
    return float4(m + pc.settings->bloom.z * (r - float3(m)), 1.0);
}

// `GraphicsCanvas_Blur8Tap`: gain · {.10,.11,.14,.15,.15,.14,.11,.10} at ±{0.5..3.5}
// source texels.
float4 blur(float2 uv, float2 step, float gain)
{
    static const float w[8] = { 0.10, 0.11, 0.14, 0.15, 0.15, 0.14, 0.11, 0.10 };
    float3 c = float3(0.0);
    for (int i = 0; i < 8; i++) {
        c += w[i] * src_sample(uv + step * (float(i) - 3.5));
    }
    return float4(c * gain, 1.0);
}

[shader("fragment")]
float4 blur_v(FullscreenOut i) : SV_Target0
{
    float2 step = float2(0.0, 1.0 / float(dims2d(g_tex2d[pc.src]).y));
    return blur(i.uv, step, pc.settings->bloom_gain.x);
}

[shader("fragment")]
float4 blur_h(FullscreenOut i) : SV_Target0
{
    float2 step = float2(1.0 / float(dims2d(g_tex2d[pc.src]).x), 0.0);
    return blur(i.uv, step, pc.settings->bloom_gain.x);
}

// Deferred fog and SSAO run in the HDR scene, before the tonemap: `pc.depth` is the scene depth, `pc.scene` the
// SceneEffects.
float depth_at(float2 uv)
{
    int2 size = int2(dims2d(g_tex2d[pc.depth]));
    return g_tex2d[pc.depth].Load(int3(clamp(int2(uv * float2(size)), int2(0), size - 1), 0)).r;
}

[shader("fragment")]
float4 fog(FullscreenOut i) : SV_Target0
{
    float d = depth_at(i.uv);
    if (d <= 0.0) { discard; }
    float4 w = mul(pc.scene->world_from_clip, float4(i.uv.x * 2.0 - 1.0, 1.0 - i.uv.y * 2.0, d, 1.0));
    float z = pc.scene->depth_scale.x / d;
    float df = saturate((z - pc.scene->depth_fog.x) * pc.scene->depth_fog.y) * pc.scene->depth_fog.z;
    float hf = saturate((w.y / w.w - pc.scene->height_fog.x) * pc.scene->height_fog.y) * pc.scene->height_fog.z;
    return float4(pc.scene->fog_color.rgb, max(df, hf));
}

static const float3 AO_KERNEL[8] = {
    float3(0.527837, -0.085868, 0.527837), float3(-0.040088, 0.536087, -0.040088),
    float3(-0.670445, -0.179949, -0.670445), float3(-0.419418, -0.616039, -0.419418),
    float3(0.440453, -0.639399, 0.440453), float3(-0.757088, 0.349334, -0.757088),
    float3(0.574619, 0.685879, 0.574619), float3(0.038510, -0.939059, 0.038510),
};
static const float3 AO_ROTATION[16] = {
    float3(-0.850980, 0.105882, -0.521569), float3(0.960784, 0.262745, -0.066667),
    float3(-0.286275, 0.741176, 0.600000), float3(0.450980, -0.600000, 0.654902),
    float3(0.725490, 0.043137, -0.686275), float3(-0.749020, -0.631373, -0.215686),
    float3(-0.513725, -0.490196, 0.701961), float3(-0.090196, -0.607843, -0.796078),
    float3(-0.968627, -0.247059, 0.058824), float3(0.427451, 0.615686, 0.647059),
    float3(-0.898039, 0.427451, -0.137255), float3(-0.309804, -0.929412, 0.223529),
    float3(0.678431, 0.725490, 0.043137), float3(-0.411765, 0.780392, 0.466667),
    float3(0.725490, 0.678431, 0.058824), float3(-0.803922, -0.090196, -0.600000),
};

float ao_depth(float2 uv)
{
    Texture2D t = g_tex2d[pc.depth];
    int2 size = int2(dims2d(t));
    float depth = t.Load(int3(clamp(int2(uv * float2(size)), int2(0), size - int2(1)), 0)).r;
    if (depth <= 0.0) { return 1.0; }
    return min(pc.scene->depth_scale.x / depth, pc.scene->ao.w) / pc.scene->ao.w;
}

[shader("fragment")]
float4 ao_create(FullscreenOut i) : SV_Target0
{
    uint2 px = uint2(i.pos.xy) % uint2(4u);
    float3 r = AO_ROTATION[px.y * 4u + px.x];
    float c = ao_depth(i.uv);
    float sum = 0.0;
    for (int n = 0; n < 8; n++) {
        float3 k = AO_KERNEL[n];
        float2 o = k.xy - r.xy * (2.0 * dot(k, r));
        float s = ao_depth(o * pc.scene->ao.z + i.uv);
        if (c < s) { sum += 1.0 - min(abs(s - c) * 12.0, 1.0); }
    }
    float occ = min(sum * 0.25, 1.0);
    return float4(float3(occ * (1.0 - pc.scene->ao.y) + pc.scene->ao.y), 1.0);
}

[shader("fragment")]
float4 ao_blur_v(FullscreenOut i) : SV_Target0
{
    return blur(i.uv, float2(0.0, 0.5 / float(dims2d(g_tex2d[pc.src]).y)), 1.0);
}

[shader("fragment")]
float4 ao_blur_h(FullscreenOut i) : SV_Target0
{
    return blur(i.uv, float2(0.5 / float(dims2d(g_tex2d[pc.src]).x), 0.0), 1.0);
}

[shader("fragment")]
float4 ao_apply(FullscreenOut i) : SV_Target0
{
    return float4(src_sample(i.uv), 1.0);
}

// The sun receiver body's far bound (gfx/receiver_depth.rs): the minimum non-zero depth (reverse Z: the farthest
// receiver) of each 16×16 block of the scene depth, 0 = nothing drawn there, in two 4×4 steps (one 16×16 loop
// per fragment left most of the GPU idle): `receiver_depth_4` reduces `pc.depth` into a quarter-size R32F target,
// `receiver_depth` reduces that (`pc.src`) once more. min over non-zero is associative: the same result.
float receiver_min_4x4(uint tex, int2 origin)
{
    int2 size = int2(dims2d(g_tex2d[tex]));
    float dmin = 0.0;
    for (int y = 0; y < 4; y++) {
        for (int x = 0; x < 4; x++) {
            int2 p = origin + int2(x, y);
            if (p.x < size.x && p.y < size.y) {
                float d = g_tex2d[tex].Load(int3(p, 0)).r;
                if (d > 0.0 && (dmin == 0.0 || d < dmin)) {
                    dmin = d;
                }
            }
        }
    }
    return dmin;
}

[shader("fragment")]
float4 receiver_depth_4(FullscreenOut i) : SV_Target0
{
    return float4(receiver_min_4x4(pc.depth, int2(i.pos.xy) * 4), 0.0, 0.0, 1.0);
}

[shader("fragment")]
float4 receiver_depth(FullscreenOut i) : SV_Target0
{
    return float4(receiver_min_4x4(pc.src, int2(i.pos.xy) * 4), 0.0, 0.0, 1.0);
}
