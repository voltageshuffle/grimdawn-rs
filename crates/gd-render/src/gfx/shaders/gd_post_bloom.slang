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

// The extract's source tap: the tone-mapped frame; with `post-merged` the HDR frame, tone-mapped per tap
// (`pc.tonemap` = 0 only clamps, as the tonemap pass does).
float3 extract_sample(float2 uv)
{
#if defined(GD_POST_MERGED)
    float3 c = src_sample(uv);
    return saturate(pc.tonemap != 0u ? tonemap(c) : c);
#else
    return src_sample(uv);
#endif
}

// filter.ssh psExtractHot: 4 taps at ±½ texel of the 512² frame copy.
[shader("fragment")]
float4 extract_hot(FullscreenOut i) : SV_Target0
{
    float2 o = float2(0.5 / 512.0);
    float3 avg = 0.25 * (extract_sample(i.uv + float2(-o.x, -o.y))
        + extract_sample(i.uv + float2(o.x, -o.y))
        + extract_sample(i.uv + float2(-o.x, o.y))
        + extract_sample(i.uv + float2(o.x, o.y)));
    float3 h = saturate(avg - float3(pc.settings->bloom.x)) * pc.settings->bloom.y;
    float3 r = h + h;
    float m = dot(r, float3(0.333333));
    return float4(m + pc.settings->bloom.z * (r - float3(m)), 1.0);
}

// `GraphicsCanvas_Blur8Tap`: gain · {.10,.11,.14,.15,.15,.14,.11,.10} at ±{0.5..3.5}
// source texels.
static const float BLUR_W[8] = { 0.10, 0.11, 0.14, 0.15, 0.15, 0.14, 0.11, 0.10 };

float4 blur(float2 uv, float2 step, float gain)
{
    float3 c = float3(0.0);
    for (int i = 0; i < 8; i++) {
        c += BLUR_W[i] * src_sample(uv + step * (float(i) - 3.5));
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

// The fog's opacity at depth `d` (reverse Z, > 0) at `uv`.
float fog_alpha(float2 uv, float d)
{
    float4 w = mul(pc.scene->world_from_clip, float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, d, 1.0));
    float z = pc.scene->depth_scale.x / d;
    float df = saturate((z - pc.scene->depth_fog.x) * pc.scene->depth_fog.y) * pc.scene->depth_fog.z;
    float hf = saturate((w.y / w.w - pc.scene->height_fog.x) * pc.scene->height_fog.y) * pc.scene->height_fog.z;
    return max(df, hf);
}

[shader("fragment")]
float4 fog(FullscreenOut i) : SV_Target0
{
    float d = depth_at(i.uv);
    if (d <= 0.0) { discard; }
    return float4(pc.scene->fog_color.rgb, fog_alpha(i.uv, d));
}

// `fog` and the scene glow's composite (gd_glow.slang) in one pass, blended One / OneMinusSrcAlpha: fog · a + glow
// over the scene · (1 − a), the same as the fog's SrcAlpha / OneMinusSrcAlpha blend followed by the glow's One / One.
// `pc.src` is the glow target (its alpha the outline mask: nothing is added over an outlined object's pixels),
// `pc.aux` the half-size blur. Where nothing is drawn (depth 0) the fog is off and only the glow is added.
[shader("fragment")]
float4 fog_glow(FullscreenOut i) : SV_Target0
{
    int2 size = int2(dims2d(g_tex2d[pc.src]));
    int2 at = clamp(int2(i.uv * float2(size)), int2(0, 0), size - int2(1, 1));
    float3 glow = float3(0.0);
    if (g_tex2d[pc.src].Load(int3(at, 0)).a <= 0.5) {
        glow = g_tex2d[pc.aux].SampleLevel(g_samplers[pc.smp], i.uv, 0.0).rgb;
    }
    float d = depth_at(i.uv);
    if (d <= 0.0) { return float4(glow, 0.0); }
    float a = fog_alpha(i.uv, d);
    return float4(pc.scene->fog_color.rgb * a + glow, a);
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

// The AO targets are R8: the grey value is the red channel. The same 8-tap blur as the bloom's.
float ao_blur(float2 uv, float2 step)
{
    float c = 0.0;
    for (int i = 0; i < 8; i++) {
        c += BLUR_W[i] * g_tex2d[pc.src].Sample(g_samplers[pc.smp], uv + step * (float(i) - 3.5)).r;
    }
    return c;
}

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
    return float4(ao_blur(i.uv, float2(0.0, 0.5 / float(dims2d(g_tex2d[pc.src]).y))), 0.0, 0.0, 1.0);
}

// The horizontal blur of the vertically blurred AO, multiplied into the HDR scene (blend DstColor / Zero).
[shader("fragment")]
float4 ao_apply(FullscreenOut i) : SV_Target0
{
    float c = ao_blur(i.uv, float2(0.5 / float(dims2d(g_tex2d[pc.src]).x), 0.0));
    return float4(float3(c), 1.0);
}

// The sun receiver body's far bound (gfx/receiver_depth.rs): the minimum non-zero depth (reverse Z: the farthest
// receiver) of each 16×16 block of the scene depth, 0 = nothing drawn there, in two 4×4 steps (one 16×16 loop
// per fragment left most of the GPU idle): `receiver_depth_4` reduces `pc.depth` into a quarter-size Rg16Float target,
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
