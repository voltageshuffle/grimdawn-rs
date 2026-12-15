// The glow blur on the gfx layer (`GraphicsCanvas_Blur8Tap`): vertical over the glow target into two w × h/2
// temporaries (`blur_v`, `blur_v_occluded`: scene glow rgb + decoded outline rgb),
// horizontal into the composite's half-size target (`blur_h`, both gains summed).
// Scene glow taps `gains.y` texels apart; the outline mask (the glow target's alpha,
// class 1/2/3) is decoded to its palette colour before blending, taps half a texel
// apart (the engine's 1 screen px at the half-size scene view).
import anvil_bindless;
import gd_post_common;

struct BlurParams {
    // x: scene glow gain (0.75²), y: tap spacing in source texels (2 at the half-size
    // scene view = 4 screen px), z: outline gain (1.25²), w unused.
    float4 gains;
    // Class 1's colour (rgb; w 1 = something is outlined), classes 2 and 3.
    float4 outline;
    float4 outline2;
    float4 outline3;
};

struct BlurPush {
    BlurParams params;
    // blur_v: the glow target (both); blur_h: the vertical scene glow and outline.
    uint src_a;
    uint src_b;
    // blur_v_occluded only: the glow view's depth and the scene's (reverse Z).
    uint glow_depth;
    uint scene_depth;
    uint smp;
    uint _pad0;
    uint _pad1;
    uint _pad2;
};
[[vk::push_constant]] ConstantBuffer<BlurPush> pc;

static const float W[8] = { 0.10, 0.11, 0.14, 0.15, 0.15, 0.14, 0.11, 0.10 };

[shader("vertex")]
FullscreenOut vertex(uint i : SV_VulkanVertexID)
{
    return fullscreen_vertex(i);
}

float3 class_colour(float a)
{
    if (a > 2.5)
        return pc.params.outline3.rgb;
    if (a > 1.5)
        return pc.params.outline2.rgb;
    if (a > 0.5)
        return pc.params.outline.rgb;
    return float3(0.0);
}

// A scene surface hides a glowing one more than 0.1 % of its view distance behind it.
static const float HIDDEN = 1.001;

// The glow at texel `p` the scene shows: none where a nearer scene surface covers the
// glowing one. A texel the glow view has no depth at (only blended glow there, a
// decal's glow layer) keeps its glow.
float3 shown_glow(int2 p)
{
    float3 g = g_tex2d[pc.src_a].Load(int3(p, 0)).rgb;
    float d = g_tex2d[pc.glow_depth].Load(int3(p, 0)).r;
    // The scene depth is the main view's size: scale the glow texel into it (the scene
    // glow view is half size; a portrait's is full size — the ratio covers both).
    int2 sdim = int2(dims2d(g_tex2d[pc.scene_depth]));
    int2 s = clamp(int2(float2(p) * float2(sdim) / float2(dims2d(g_tex2d[pc.src_a]))),
        int2(0, 0), sdim - int2(1, 1));
    if (d > 0.0 && g_tex2d[pc.scene_depth].Load(int3(s, 0)).r > d * HIDDEN)
        return float3(0.0);
    return g;
}

// The outline's vertical pass: taps half a source texel apart, centred on the output
// texel's centre, source row 2y + ½. Each tap lands between two texel centres: the
// two classes are decoded then mixed, so they do not blend before decoding. Tap i lies at row 2y − 1.25 + i / 2,
// between rows 2y − 2 + (i + 1) / 2 and the next: the six rows 2y − 2 .. 2y + 3 are loaded and decoded once.
float3 outline_v(float4 position, int2 size)
{
    float3 o = float3(0.0);
    if (pc.params.outline.w > 0.5) {
        int x = int(position.x);
        int row = int(position.y) * 2;
        float y = float(row) + 0.5;
        float3 c[6];
        [unroll]
        for (int k = 0; k < 6; k++) {
            c[k] = class_colour(g_tex2d[pc.src_a].Load(int3(x, clamp(row - 2 + k, 0, size.y - 1), 0)).a);
        }
        [unroll]
        for (int i = 0; i < 8; i++) {
            float t = y + 0.5 * (float(i) - 3.5);
            int k = (i + 1) >> 1;
            o += W[i] * lerp(c[k], c[k + 1], t - floor(t));
        }
    }
    return o;
}

struct Vertical {
    float4 glow : SV_Target0;
    float4 outline : SV_Target1;
};

// Taps at ±{0.5..3.5}·`gains.y` source texels from the output texel's centre, which
// lies on the edge between source rows 2y and 2y + 1.
float3 glow_v(FullscreenOut i, int2 size)
{
    float2 step = float2(0.0, pc.params.gains.y / float(size.y));
    float3 g = float3(0.0);
    for (int k = 0; k < 8; k++)
        g += W[k] * g_tex2d[pc.src_a].SampleLevel(g_samplers[pc.smp], i.uv + step * (float(k) - 3.5), 0.0).rgb;
    return g;
}

// `glow_v` for the scene glow, without the texels the scene hides (`shown_glow`):
// each tap's two rows (its bilinear filter by hand) are tested alone.
float3 glow_v_occluded(FullscreenOut i, int2 size)
{
    int x = int(i.pos.x);
    float3 g = float3(0.0);
    for (int k = 0; k < 8; k++) {
        float t = i.uv.y * float(size.y) + pc.params.gains.y * (float(k) - 3.5) - 0.5;
        int r = int(floor(t));
        float3 a = shown_glow(int2(x, clamp(r, 0, size.y - 1)));
        float3 b = shown_glow(int2(x, clamp(r + 1, 0, size.y - 1)));
        g += W[k] * lerp(a, b, t - floor(t));
    }
    return g;
}

[shader("fragment")]
Vertical blur_v(FullscreenOut i)
{
    int2 size = int2(dims2d(g_tex2d[pc.src_a]));
    Vertical o;
    o.glow = float4(glow_v(i, size), 0.0);
    o.outline = float4(outline_v(i.pos, size), 0.0);
    return o;
}

[shader("fragment")]
Vertical blur_v_occluded(FullscreenOut i)
{
    int2 size = int2(dims2d(g_tex2d[pc.src_a]));
    Vertical o;
    o.glow = float4(glow_v_occluded(i, size), 0.0);
    o.outline = float4(outline_v(i.pos, size), 0.0);
    return o;
}

// The two above without the outline target, for a frame with nothing outlined (`outline.w` < ½): it would be zero.
[shader("fragment")]
float4 blur_v_glow(FullscreenOut i) : SV_Target0
{
    return float4(glow_v(i, int2(dims2d(g_tex2d[pc.src_a]))), 0.0);
}

[shader("fragment")]
float4 blur_v_occluded_glow(FullscreenOut i) : SV_Target0
{
    return float4(glow_v_occluded(i, int2(dims2d(g_tex2d[pc.src_a]))), 0.0);
}

// The outline's horizontal pass over the vertically blurred, already decoded colours (`pc.src_b`): half a texel
// apart, so the bilinear filter blends the colours.
float3 outline_h(float2 uv, float texel)
{
    float3 o = float3(0.0);
    for (int k = 0; k < 8; k++) {
        float2 p = uv + float2(0.5 * texel * (float(k) - 3.5), 0.0);
        o += W[k] * g_tex2d[pc.src_b].SampleLevel(g_samplers[pc.smp], p, 0.0).rgb;
    }
    return o;
}

// The second axis and both gains: scene glow and outline summed into one target.
[shader("fragment")]
float4 blur_h(FullscreenOut i) : SV_Target0
{
    float texel = 1.0 / float(dims2d(g_tex2d[pc.src_a]).x);
    float2 step = float2(pc.params.gains.y * texel, 0.0);
    float3 g = float3(0.0);
    for (int k = 0; k < 8; k++)
        g += W[k] * g_tex2d[pc.src_a].SampleLevel(g_samplers[pc.smp], i.uv + step * (float(k) - 3.5), 0.0).rgb;
    float3 c = g * pc.params.gains.x;
    if (pc.params.outline.w > 0.5) {
        c += outline_h(i.uv, texel) * pc.params.gains.z;
    }
    return float4(c, 0.0);
}

#if defined(GD_GLOW_KAWASE)
// The `glow-blur-kawase` blur of the scene glow: `kawase_down` takes the glow target (w × h) to the composite's
// half-size target in one pass of five bilinear taps (the centre, which averages a 2 × 2 block, and the four
// diagonal blocks `gains.y` source texels out), `kawase_final` blurs that with four diagonal taps 0.75 · `gains.y`
// half-size texels out, plus the unchanged outline blur. A tap's visibility under `kawase_down_occluded` is tested
// once at its nearest texel instead of per texel.
float3 kawase_tap(float2 uv, bool occluded)
{
    float3 g = g_tex2d[pc.src_a].SampleLevel(g_samplers[pc.smp], uv, 0.0).rgb;
    if (occluded) {
        int2 gdim = int2(dims2d(g_tex2d[pc.src_a]));
        int2 p = clamp(int2(uv * float2(gdim)), int2(0, 0), gdim - int2(1, 1));
        float d = g_tex2d[pc.glow_depth].Load(int3(p, 0)).r;
        int2 sdim = int2(dims2d(g_tex2d[pc.scene_depth]));
        int2 s = clamp(int2(uv * float2(sdim)), int2(0, 0), sdim - int2(1, 1));
        if (d > 0.0 && g_tex2d[pc.scene_depth].Load(int3(s, 0)).r > d * HIDDEN)
            return float3(0.0);
    }
    return g;
}

float3 kawase_down_blur(float2 uv, bool occluded)
{
    float2 texel = 1.0 / float2(dims2d(g_tex2d[pc.src_a]));
    float2 o = texel * pc.params.gains.y;
    return 0.5 * kawase_tap(uv, occluded)
        + 0.125 * (kawase_tap(uv + float2(-o.x, -o.y), occluded) + kawase_tap(uv + float2(o.x, -o.y), occluded)
                   + kawase_tap(uv + float2(-o.x, o.y), occluded) + kawase_tap(uv + float2(o.x, o.y), occluded));
}

[shader("fragment")]
float4 kawase_down(FullscreenOut i) : SV_Target0
{
    return float4(kawase_down_blur(i.uv, false), 0.0);
}

[shader("fragment")]
float4 kawase_down_occluded(FullscreenOut i) : SV_Target0
{
    return float4(kawase_down_blur(i.uv, true), 0.0);
}

// The outline's vertical pass alone (into the w × h/2 target `blur_h` reads), for a frame with an outline.
[shader("fragment")]
float4 outline_v_only(FullscreenOut i) : SV_Target0
{
    return float4(outline_v(i.pos, int2(dims2d(g_tex2d[pc.src_a]))), 0.0);
}

// `pc.src_a` the `kawase_down` result, `pc.src_b` the vertical outline (read only when an outline is shown).
[shader("fragment")]
float4 kawase_final(FullscreenOut i) : SV_Target0
{
    float2 texel = 1.0 / float2(dims2d(g_tex2d[pc.src_a]));
    float2 o = texel * (0.75 * pc.params.gains.y);
    float3 g = 0.25 * (g_tex2d[pc.src_a].SampleLevel(g_samplers[pc.smp], i.uv + float2(-o.x, -o.y), 0.0).rgb
        + g_tex2d[pc.src_a].SampleLevel(g_samplers[pc.smp], i.uv + float2(o.x, -o.y), 0.0).rgb
        + g_tex2d[pc.src_a].SampleLevel(g_samplers[pc.smp], i.uv + float2(-o.x, o.y), 0.0).rgb
        + g_tex2d[pc.src_a].SampleLevel(g_samplers[pc.smp], i.uv + float2(o.x, o.y), 0.0).rgb);
    float3 c = g * pc.params.gains.x;
    if (pc.params.outline.w > 0.5) {
        c += outline_h(i.uv, 1.0 / float(dims2d(g_tex2d[pc.src_b]).x)) * pc.params.gains.z;
    }
    return float4(c, 0.0);
}
#endif
