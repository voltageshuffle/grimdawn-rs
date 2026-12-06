// The gfx layer's shadow receivers: the engine's deferred.ssh directional / point taps over the maps rendered by
// gfx/shadow_cast.rs. The sun uses the port's LiSPSM matrix over its own single-layer texture; point maps are
// paraboloids in the mipped point array (full maps at mip 0, half maps at mip 1) matched to lights by the host.
//
// PORT: each of the four taps is one hardware comparison fetch (`g_shadow_sampler`: compare the four texels, filter
// the results) where the engine filters the stored depth and then compares; the edge is the same width, a touch
// smoother, and the receivers cost 16 loads and their clamps less per light.
//
// The shadow record (a float4 array, `shadow`):
//   [0] = (enabled, texel_size, unused, unused) - enabled 0 when no sun map this frame.
//   [1..4] = the sun's clip_from_world (four columns).
//   [17 + 2i] = point light i: (position.xyz, layer) - layer < 0: no map.
//   [18 + 2i] = point light i: (blur, mip level, 0, 0) - blur = 1.5 / map width, the tap spread in map UV.
// `sun_tex` / `points_tex` are the bindless indices of the sun map (one layer) and the point array (2D-array views).
import anvil_bindless;

// `Engine::GetDeferredDirectionalShadowBias` (Engine ctor).
static const float SUN_SHADOW_BIAS = -0.001;

// deferred.ssh directionalPS: project into the LiSPSM map, 4 plus-pattern taps at +-texel_size (1/2 shadowBluriness),
// 1/4 lit per tap when the stored depth <= the receiver's. Outside the map is lit. Scales the direct sun term only
// (ambient stays).
float sun_shadow(float4* shadow, uint sun_tex, float3 p)
{
    if (shadow[0].x < 0.5) {
        return 1.0;
    }
    float4x4 m = transpose(float4x4(shadow[1], shadow[2], shadow[3], shadow[4]));
    float4 c = mul(m, float4(p, 1.0));
    if (c.w <= 0.0) {
        return 1.0;
    }
    float3 ndc = c.xyz / c.w;
    float2 uv = ndc.xy * float2(0.5, -0.5) + float2(0.5);
    if (any(uv < float2(0.0)) || any(uv > float2(1.0))) {
        return 1.0;
    }
    // Receiver depth + shadowBias in the engine's depth (0 = sun side), back to the reverse-Z convention.
    float z = 1.0 - saturate(1.0 - ndc.z + SUN_SHADOW_BIAS);
    Texture2DArray tex = g_tex2d_array[sun_tex];
    float o = shadow[0].y;
    float lit = 0.0;
    // One comparison fetch per tap: the hardware compares the four texels and filters the results (shadowed when
    // stored depth < receiver depth; reverse Z: stored > z).
    lit += tex.SampleCmpLevelZero(g_shadow_sampler, float3(uv + float2(-o, 0.0), 0.0), z);
    lit += tex.SampleCmpLevelZero(g_shadow_sampler, float3(uv + float2(o, 0.0), 0.0), z);
    lit += tex.SampleCmpLevelZero(g_shadow_sampler, float3(uv + float2(0.0, -o), 0.0), z);
    lit += tex.SampleCmpLevelZero(g_shadow_sampler, float3(uv + float2(0.0, o), 0.0), z);
    return lit * 0.25;
}

// deferred.ssh pointPS: the engine's down-hemisphere paraboloid of light i (light frame rows (-1,0,0), (0,1,0),
// (0,0,-1)), 4 taps at +-1/2 blur, 1/4 lit per tap when 1 - stored depth >= the receiver's
// sat((d - 0.1)/29.9 - 0.0003). Scales the light's diffuse only.
float point_shadow(float4* shadow, uint points_tex, uint i, float3 p)
{
    float4 head = shadow[17u + 2u * i];
    int layer = int(head.w);
    float blur = shadow[18u + 2u * i].x;
    int level = int(shadow[18u + 2u * i].y);
    if (layer < 0 || blur <= 0.0) {
        return 1.0;
    }
    float3 v = p - head.xyz;
    float dist = length(v);
    float3 q = float3(-v.x, v.y, -v.z) / max(dist, 1e-6);
    // Above the light's horizon: the map's cleared border, lit.
    if (q.y >= 0.0) {
        return 1.0;
    }
    float2 st = float2(q.x, q.z) / min(q.y - 1.0, -1e-3);
    float2 uv = float2(0.5) + float2(0.5, -0.5) * st;
    float r = saturate((dist - 0.1) * 0.0334448 - 0.0003);
    float o = 0.5 * blur;
    Texture2DArray tex = g_tex2d_array[points_tex];
    // reverse Z holds 1 - the game's depth (cleared 0 = far): lit when 1 - stored >= r, i.e. r' = 1 - r >= stored.
    float ref = 1.0 - r;
    float fl = float(layer);
    float lv = float(level);
    float lit = 0.0;
    lit += tex.SampleCmpLevel(g_shadow_sampler, float3(uv + float2(-o, 0.0), fl), ref, lv);
    lit += tex.SampleCmpLevel(g_shadow_sampler, float3(uv + float2(o, 0.0), fl), ref, lv);
    lit += tex.SampleCmpLevel(g_shadow_sampler, float3(uv + float2(0.0, -o), fl), ref, lv);
    lit += tex.SampleCmpLevel(g_shadow_sampler, float3(uv + float2(0.0, o), fl), ref, lv);
    return lit * 0.25;
}
