// The gfx layer's shadow receivers: the engine's deferred.ssh directional / point taps over the maps rendered by
// gfx/shadow_cast.rs. The sun uses the port's LiSPSM matrix over its own single-layer texture; point maps are
// paraboloids in the mipped point array (full maps at mip 0, half maps at mip 1) matched to lights by the host.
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

// The stored depth at `uv` filtered like the engine's shadowTexture sampler: bilinear by hand (depth textures are not
// filterable here), clamped - gd_standard.wesl shadow_depth_bilinear.
float shadow_depth_bilinear(Texture2DArray tex, float2 uv, int2 size)
{
    float2 p = uv * float2(size) - float2(0.5);
    float2 b = floor(p);
    float2 f = p - b;
    int2 i0 = int2(b);
    int2 hi = size - int2(1);
    float t00 = tex.Load(int4(clamp(i0, int2(0), hi), 0, 0)).r;
    float t10 = tex.Load(int4(clamp(i0 + int2(1, 0), int2(0), hi), 0, 0)).r;
    float t01 = tex.Load(int4(clamp(i0 + int2(0, 1), int2(0), hi), 0, 0)).r;
    float t11 = tex.Load(int4(clamp(i0 + int2(1, 1), int2(0), hi), 0, 0)).r;
    return lerp(lerp(t00, t10, f.x), lerp(t01, t11, f.x), f.y);
}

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
    int2 size = int2(dims2d_array(tex));
    float o = shadow[0].y;
    float2 taps[4] = { float2(-o, 0.0), float2(o, 0.0), float2(0.0, -o), float2(0.0, o) };
    float lit = 0.0;
    for (int i = 0; i < 4; i++) {
        // Engine: shadowed when stored depth < receiver depth (reverse Z: >).
        if (shadow_depth_bilinear(tex, uv + taps[i], size) <= z) {
            lit += 0.25;
        }
    }
    return lit;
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
    float w = round(1.5 / blur);
    float2 st = float2(q.x, q.z) / min(q.y - 1.0, -1e-3);
    float2 uv = float2(0.5) + float2(0.5, -0.5) * st;
    float r = saturate((dist - 0.1) * 0.0334448 - 0.0003);
    float o = 0.5 * blur;
    float2 taps[4] = { float2(-o, 0.0), float2(o, 0.0), float2(0.0, -o), float2(0.0, o) };
    int2 hi = int2(int(w) - 1);
    Texture2DArray tex = g_tex2d_array[points_tex];
    float lit = 0.0;
    for (int k = 0; k < 4; k++) {
        // Bilinear depth of the clamped W map (texels at uv*W - 1/2) at its mip level.
        float2 t = (uv + taps[k]) * w - float2(0.5);
        float2 b = floor(t);
        float2 f = t - b;
        int2 i0 = int2(b);
        float t00 = tex.Load(int4(clamp(i0, int2(0), hi), layer, level)).r;
        float t10 = tex.Load(int4(clamp(i0 + int2(1, 0), int2(0), hi), layer, level)).r;
        float t01 = tex.Load(int4(clamp(i0 + int2(0, 1), int2(0), hi), layer, level)).r;
        float t11 = tex.Load(int4(clamp(i0 + int2(1, 1), int2(0), hi), layer, level)).r;
        // reverse Z holds 1 - the game's depth (cleared 0 = far).
        float s2 = 1.0 - lerp(lerp(t00, t10, f.x), lerp(t01, t11, f.x), f.y);
        if (s2 >= r) {
            lit += 0.25;
        }
    }
    return lit;
}
