// postprocessing/fxaa.ssh `normal` (GraphicsCanvas::ApplyFXAA): FXAA from the UNORM
// frame copy, pixelSize = 1 / its size. Transcribed from the shader's DXBC (Lottes' FXAA, no edge threshold early
// out): luma = 1.963·r + g, sub-pixel blend sat(|avg4 − M| / range − ¼)·4/3 capped at ¾ towards the 3 × 3 mean, an
// edge search of up to 32 steps on each side ending where |luma − pair| >= ¼ gradient.
// The copy holds gamma bytes.
import anvil_bindless;
import gd_post_common;

[[vk::push_constant]] ConstantBuffer<PostPush> pc;

[shader("vertex")]
FullscreenOut vertex(uint i : SV_VulkanVertexID)
{
    return fullscreen_vertex(i);
}

float fxaa_luma(float3 c)
{
    return c.r * 1.9632107 + c.g;
}

float3 fxaa_tap(float2 uv)
{
    return g_tex2d[pc.src].SampleLevel(g_samplers[pc.smp], uv, 0.0).rgb;
}

#if defined(GD_AA_FXAA_FAST)
// The fast FXAA (the `aa-fxaa-fast` feature): the 3.11 structure over the luma the grade pass left in the source's
// alpha (`luma_of`, 0.299 r + 0.587 g + 0.114 b of the gamma values), so no tap recomputes it, and the 3.11 edge
// threshold exits flat pixels after the 5-tap cross. Past the early out it is the engine port's search and blend.
static const float EDGE_THRESHOLD = 0.125;
static const float EDGE_THRESHOLD_MIN = 0.0312;

float4 fxaa_tap4(float2 uv)
{
    return g_tex2d[pc.src].SampleLevel(g_samplers[pc.smp], uv, 0.0);
}

[shader("fragment")]
float4 fxaa(FullscreenOut i) : SV_Target0
{
    float2 uv = i.uv;
    float2 px = 1.0 / float2(dims2d(g_tex2d[pc.src]));
    float4 t_m = fxaa_tap4(uv);
    float l_m = t_m.a;
    float4 t_n = fxaa_tap4(uv + float2(0.0, -px.y));
    float4 t_w = fxaa_tap4(uv + float2(-px.x, 0.0));
    float4 t_e = fxaa_tap4(uv + float2(px.x, 0.0));
    float4 t_s = fxaa_tap4(uv + float2(0.0, px.y));
    float l_n = t_n.a;
    float l_w = t_w.a;
    float l_e = t_e.a;
    float l_s = t_s.a;
    float l_max = max(max(max(l_n, l_s), max(l_w, l_e)), l_m);
    float range = l_max - min(min(min(l_n, l_s), min(l_w, l_e)), l_m);
    if (range < max(EDGE_THRESHOLD_MIN, l_max * EDGE_THRESHOLD)) {
        return float4(t_m.rgb, 1.0);
    }
    float3 rgb_m = t_m.rgb;
    float3 rgb_n = t_n.rgb;
    float3 rgb_w = t_w.rgb;
    float3 rgb_e = t_e.rgb;
    float3 rgb_s = t_s.rgb;
    float luma_l = (l_n + l_w + l_e + l_s) * 0.25 - l_m;
    float blend_l = min(max(abs(luma_l) / range - 0.25, 0.0) * 1.3333334, 0.75);
    float4 t_nw = fxaa_tap4(uv + float2(-px.x, -px.y));
    float4 t_ne = fxaa_tap4(uv + float2(px.x, -px.y));
    float4 t_sw = fxaa_tap4(uv + float2(-px.x, px.y));
    float4 t_se = fxaa_tap4(uv + float2(px.x, px.y));
    float3 rgb_l = rgb_n + rgb_w + rgb_m + rgb_e + rgb_s + t_nw.rgb + t_ne.rgb + t_sw.rgb + t_se.rgb;
    float l_nw = t_nw.a;
    float l_ne = t_ne.a;
    float l_sw = t_sw.a;
    float l_se = t_se.a;
    float edge_vert = abs(0.25 * l_nw - 0.5 * l_n + 0.25 * l_ne) + abs(0.5 * l_w - l_m + 0.5 * l_e)
        + abs(0.25 * l_sw - 0.5 * l_s + 0.25 * l_se);
    float edge_horz = abs(0.25 * l_nw - 0.5 * l_w + 0.25 * l_sw) + abs(0.5 * l_n - l_m + 0.5 * l_s)
        + abs(0.25 * l_ne - 0.5 * l_e + 0.25 * l_se);
    bool horz = edge_horz >= edge_vert;
    float length_sign = select(horz, -px.y, -px.x);
    float luma_a = select(horz, l_n, l_w);
    float luma_b = select(horz, l_s, l_e);
    float grad_a = abs(luma_a - l_m);
    float grad_b = abs(luma_b - l_m);
    float pair = (luma_a + l_m) * 0.5;
    float gradient = grad_a;
    if (grad_a < grad_b) {
        pair = (luma_b + l_m) * 0.5;
        length_sign = -length_sign;
        gradient = grad_b;
    }
    float half_step = length_sign * 0.5;
    float threshold = gradient * 0.25;
    float2 pos = uv + select(horz, float2(0.0, half_step), float2(half_step, 0.0));
    float2 off = select(horz, float2(px.x, 0.0), float2(0.0, px.y));
    float2 pos_n = pos - off;
    float2 pos_p = pos + off;
    float end_n = pair;
    float end_p = pair;
    bool done_n = false;
    bool done_p = false;
    for (int n = 0; n < 32; n++) {
        if (!done_n) {
            end_n = fxaa_tap4(pos_n).a;
        }
        if (!done_p) {
            end_p = fxaa_tap4(pos_p).a;
        }
        done_n = done_n || abs(end_n - pair) >= threshold;
        done_p = done_p || abs(end_p - pair) >= threshold;
        if (done_n && done_p) {
            break;
        }
        if (!done_n) {
            pos_n -= off;
        }
        if (!done_p) {
            pos_p += off;
        }
    }
    float dst_n = select(horz, uv.x - pos_n.x, uv.y - pos_n.y);
    float dst_p = select(horz, pos_p.x - uv.x, pos_p.y - uv.y);
    float luma_end = select(dst_n < dst_p, end_n, end_p);
    if ((l_m - pair < 0.0) == (luma_end - pair < 0.0)) {
        length_sign = 0.0;
    }
    float sub = (0.5 - min(dst_n, dst_p) / (dst_n + dst_p)) * length_sign;
    float3 rgb_f = fxaa_tap(uv + select(horz, float2(0.0, sub), float2(sub, 0.0)));
    float3 c = lerp(rgb_f, rgb_l * (1.0 / 9.0), blend_l);
    return float4(c, 1.0);
}
#else
[shader("fragment")]
float4 fxaa(FullscreenOut i) : SV_Target0
{
    float2 uv = i.uv;
    float2 px = 1.0 / float2(dims2d(g_tex2d[pc.src]));
    float3 rgb_n = fxaa_tap(uv + float2(0.0, -px.y));
    float3 rgb_w = fxaa_tap(uv + float2(-px.x, 0.0));
    float3 rgb_m = fxaa_tap(uv);
    float3 rgb_e = fxaa_tap(uv + float2(px.x, 0.0));
    float3 rgb_s = fxaa_tap(uv + float2(0.0, px.y));
    float l_n = fxaa_luma(rgb_n);
    float l_w = fxaa_luma(rgb_w);
    float l_m = fxaa_luma(rgb_m);
    float l_e = fxaa_luma(rgb_e);
    float l_s = fxaa_luma(rgb_s);
    float range = max(max(max(l_n, l_s), max(l_w, l_e)), l_m) - min(min(min(l_n, l_s), min(l_w, l_e)), l_m);
    float luma_l = (l_n + l_w + l_e + l_s) * 0.25 - l_m;
    float blend_l = 0.0;
    if (range != 0.0) {
        blend_l = min(max(abs(luma_l) / range - 0.25, 0.0) * 1.3333334, 0.75);
    }
    float3 rgb_nw = fxaa_tap(uv + float2(-px.x, -px.y));
    float3 rgb_ne = fxaa_tap(uv + float2(px.x, -px.y));
    float3 rgb_sw = fxaa_tap(uv + float2(-px.x, px.y));
    float3 rgb_se = fxaa_tap(uv + float2(px.x, px.y));
    float3 rgb_l = rgb_n + rgb_w + rgb_m + rgb_e + rgb_s + rgb_nw + rgb_ne + rgb_sw + rgb_se;
    float l_nw = fxaa_luma(rgb_nw);
    float l_ne = fxaa_luma(rgb_ne);
    float l_sw = fxaa_luma(rgb_sw);
    float l_se = fxaa_luma(rgb_se);
    float edge_vert = abs(0.25 * l_nw - 0.5 * l_n + 0.25 * l_ne) + abs(0.5 * l_w - l_m + 0.5 * l_e)
        + abs(0.25 * l_sw - 0.5 * l_s + 0.25 * l_se);
    float edge_horz = abs(0.25 * l_nw - 0.5 * l_w + 0.25 * l_sw) + abs(0.5 * l_n - l_m + 0.5 * l_s)
        + abs(0.25 * l_ne - 0.5 * l_e + 0.25 * l_se);
    bool horz = edge_horz >= edge_vert;
    float length_sign = select(horz, -px.y, -px.x);
    float luma_a = select(horz, l_n, l_w);
    float luma_b = select(horz, l_s, l_e);
    float grad_a = abs(luma_a - l_m);
    float grad_b = abs(luma_b - l_m);
    float pair = (luma_a + l_m) * 0.5;
    float gradient = grad_a;
    if (grad_a < grad_b) {
        pair = (luma_b + l_m) * 0.5;
        length_sign = -length_sign;
        gradient = grad_b;
    }
    float half_step = length_sign * 0.5;
    float threshold = gradient * 0.25;
    float2 pos = uv + select(horz, float2(0.0, half_step), float2(half_step, 0.0));
    float2 off = select(horz, float2(px.x, 0.0), float2(0.0, px.y));
    float2 pos_n = pos - off;
    float2 pos_p = pos + off;
    float end_n = pair;
    float end_p = pair;
    bool done_n = false;
    bool done_p = false;
    for (int n = 0; n < 32; n++) {
        if (!done_n) {
            end_n = fxaa_luma(fxaa_tap(pos_n));
        }
        if (!done_p) {
            end_p = fxaa_luma(fxaa_tap(pos_p));
        }
        done_n = done_n || abs(end_n - pair) >= threshold;
        done_p = done_p || abs(end_p - pair) >= threshold;
        if (done_n && done_p) {
            break;
        }
        if (!done_n) {
            pos_n -= off;
        }
        if (!done_p) {
            pos_p += off;
        }
    }
    float dst_n = select(horz, uv.x - pos_n.x, uv.y - pos_n.y);
    float dst_p = select(horz, pos_p.x - uv.x, pos_p.y - uv.y);
    float luma_end = select(dst_n < dst_p, end_n, end_p);
    if ((l_m - pair < 0.0) == (luma_end - pair < 0.0)) {
        length_sign = 0.0;
    }
    float sub = (0.5 - min(dst_n, dst_p) / (dst_n + dst_p)) * length_sign;
    float3 rgb_f = fxaa_tap(uv + select(horz, float2(0.0, sub), float2(sub, 0.0)));
    float3 c = lerp(rgb_f, rgb_l * (1.0 / 9.0), blend_l);
    return float4(c, 1.0);
}
#endif
