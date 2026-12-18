// The gfx layer's shadow receivers: the engine's deferred.ssh directional / point taps over the maps rendered by
// gfx/shadow_cast.rs. The sun uses the port's LiSPSM matrix over its own single-layer texture; point maps are
// paraboloids in the mipped point array (full maps at mip 0, half maps at mip 1) matched to lights by the host.
//
// PORT: each of the four taps is one hardware comparison fetch (`g_shadow_sampler`: compare the four texels, filter
// the results) where the engine filters the stored depth and then compares; the edge is the same width, a touch
// smoother, and the receivers cost 16 loads and their clamps less per light.
//
// Filter alternatives (build-wide defines from the Cargo features, at most one; the default is the plus pattern):
//   GD_SHADOW_PCF1        one comparison fetch at the centre: the cheapest, a narrower and harder edge.
//   GD_SHADOW_PCF3X3      nine fetches one texel apart (a 4x4-texel footprint). A gather would do the sun in four, but
//                         it reads only the base level, which the half-size point maps are not on.
//   GD_SHADOW_PCF_VOGEL   eight fetches on a Vogel disk of the plus pattern's radius, rotated per pixel by
//                         interleaved-gradient noise of gl_FragCoord: the banding becomes noise.
// GD_SHADOW_SLOPE_BIAS: the casters carry a rasteriser slope-scaled bias (shadow_cast.rs), so the receivers' constant
// bias is smaller.
// GD_SHADOW_CSM: the sun map is a stack of cascades (layers of the sun texture, each its own orthographic map). The
// receiver takes the first cascade whose end lies beyond its view depth; the world, terrain and decal shaders call
// `sun_shadow` either way, the view depth comes from the record. A cascade with a zero matrix has no map and reads lit.
//
// The shadow record (a float4 array, `shadow`):
//   [0] = (enabled, texel_size, unused, unused) - enabled 0 when no sun map this frame.
//   [1 + 4c .. 4 + 4c] = sun map (cascade) c's clip_from_world (four columns), c < 4 (one map without GD_SHADOW_CSM).
//   GD_SHADOW_CSM: [17] = the view-depth row (depth = dot(xyz, p) + w), [18] = the end of cascades 0..2 in view depth
//   (+inf for the ones the host does not use).
//   [POINT_BASE + 2i] = point light i: (position.xyz, layer) - layer < 0: no map.
//   [POINT_BASE + 1 + 2i] = point light i: (blur, mip level, 0, 0) - blur = 1.5 / map width, the tap spread in map UV.
// `sun_tex` / `points_tex` are the bindless indices of the sun map (one layer per cascade) and the point array
// (2D-array views).
import anvil_bindless;
#if defined(GD_SHADOW_PCF_VOGEL)
import glsl;
#endif

#if defined(GD_SHADOW_CSM)
static const uint POINT_BASE = 19u;
#else
static const uint POINT_BASE = 17u;
#endif

#if defined(GD_SHADOW_SLOPE_BIAS)
static const float SUN_SHADOW_BIAS = -0.0002;
static const float POINT_SHADOW_BIAS = -0.0001;
#else
// `Engine::GetDeferredDirectionalShadowBias` / `GetDeferredPointShadowBias` (Engine ctor).
static const float SUN_SHADOW_BIAS = -0.001;
static const float POINT_SHADOW_BIAS = -0.0003;
#endif

// The filtered lit fraction of one map at `uv`: `o` is half the tap spread in map UV (0.75 texel), `lv` the mip
// level. The hardware compares the four texels of a fetch and filters the results (lit when `ref` >= stored; reverse
// Z: shadowed when stored > ref).
float shadow_filter(Texture2DArray tex, float layer, float2 uv, float ref, float o, float lv)
{
#if defined(GD_SHADOW_PCF1)
    return tex.SampleCmpLevel(g_shadow_sampler, float3(uv, layer), ref, lv);
#elif defined(GD_SHADOW_PCF3X3)
    // One texel apart: the plus pattern's spread is 1.5 texels, so a texel is 2o / 1.5.
    float t = o * (4.0 / 3.0);
    float lit = 0.0;
    [unroll]
    for (int j = -1; j <= 1; j++) {
        [unroll]
        for (int i = -1; i <= 1; i++) {
            lit += tex.SampleCmpLevel(g_shadow_sampler, float3(uv + float2(float(i), float(j)) * t, layer), ref, lv);
        }
    }
    return lit * (1.0 / 9.0);
#elif defined(GD_SHADOW_PCF_VOGEL)
    // Interleaved-gradient noise of the pixel (Jimenez), as the disk's rotation.
    float angle = 6.2831853 * frac(52.9829189 * frac(dot(gl_FragCoord.xy, float2(0.06711056, 0.00583715))));
    float cs = cos(angle);
    float sn = sin(angle);
    // Vogel disk: radius sqrt((k + 0.5) / 8), angle k * golden angle.
    static const float2 disk[8] = {
        float2(0.250000, 0.000000),
        float2(-0.319290, 0.292496),
        float2(0.048872, -0.556877),
        float2(0.402444, 0.524918),
        float2(-0.738535, -0.130636),
        float2(0.699605, -0.445031),
        float2(-0.234004, 0.870484),
        float2(-0.446271, -0.859268),
    };
    float lit = 0.0;
    [unroll]
    for (int k = 0; k < 8; k++) {
        float2 d = disk[k];
        float2 r = float2(cs * d.x - sn * d.y, sn * d.x + cs * d.y) * o;
        lit += tex.SampleCmpLevel(g_shadow_sampler, float3(uv + r, layer), ref, lv);
    }
    return lit * 0.125;
#else
    // Four taps in a plus, a quarter lit each.
    float lit = 0.0;
    lit += tex.SampleCmpLevel(g_shadow_sampler, float3(uv + float2(-o, 0.0), layer), ref, lv);
    lit += tex.SampleCmpLevel(g_shadow_sampler, float3(uv + float2(o, 0.0), layer), ref, lv);
    lit += tex.SampleCmpLevel(g_shadow_sampler, float3(uv + float2(0.0, -o), layer), ref, lv);
    lit += tex.SampleCmpLevel(g_shadow_sampler, float3(uv + float2(0.0, o), layer), ref, lv);
    return lit * 0.25;
#endif
}

// deferred.ssh directionalPS: project into the LiSPSM map, 4 plus-pattern taps at +-texel_size (1/2 shadowBluriness),
// 1/4 lit per tap when the stored depth <= the receiver's. Outside the map is lit. Scales the direct sun term only
// (ambient stays).
float sun_shadow(float4* shadow, uint sun_tex, float3 p)
{
    if (shadow[0].x < 0.5) {
        return 1.0;
    }
#if defined(GD_SHADOW_CSM)
    // The cascade: the number of boundaries the view depth is past (the unused ones are +inf).
    float4 row = shadow[17];
    float depth = dot(row.xyz, p) + row.w;
    float4 ends = shadow[18];
    uint cascade = uint(depth > ends.x) + uint(depth > ends.y) + uint(depth > ends.z);
    float4* m = shadow + 1u + 4u * cascade;
    float layer = float(cascade);
#else
    float4* m = shadow + 1;
    float layer = 0.0;
#endif
    // The record holds the matrix's columns: clip = sum of column * coordinate.
    float4 c = m[0] * p.x + m[1] * p.y + m[2] * p.z + m[3];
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
    return shadow_filter(g_tex2d_array[sun_tex], layer, uv, z, shadow[0].y, 0.0);
}

// deferred.ssh pointPS: the engine's down-hemisphere paraboloid of light i (light frame rows (-1,0,0), (0,1,0),
// (0,0,-1)), 4 taps at +-1/2 blur, 1/4 lit per tap when 1 - stored depth >= the receiver's
// sat((d - 0.1)/29.9 - 0.0003). Scales the light's diffuse only.
float point_shadow(float4* shadow, uint points_tex, uint i, float3 p)
{
    float4 head = shadow[POINT_BASE + 2u * i];
    float4 tail = shadow[POINT_BASE + 1u + 2u * i];
    int layer = int(head.w);
    if (layer < 0 || tail.x <= 0.0) {
        return 1.0;
    }
    float3 v = p - head.xyz;
    // Above the light's horizon: the map's cleared border, lit (the sign of q.y is the sign of v.y).
    if (v.y >= 0.0) {
        return 1.0;
    }
    float dist = length(v);
    float3 q = float3(-v.x, v.y, -v.z) / max(dist, 1e-6);
    float2 st = float2(q.x, q.z) / min(q.y - 1.0, -1e-3);
    float2 uv = float2(0.5) + float2(0.5, -0.5) * st;
    float r = saturate((dist - 0.1) * 0.0334448 + POINT_SHADOW_BIAS);
    // reverse Z holds 1 - the game's depth (cleared 0 = far): lit when 1 - stored >= r, i.e. r' = 1 - r >= stored.
    return shadow_filter(g_tex2d_array[points_tex], float(layer), uv, 1.0 - r, 0.5 * tail.x, tail.y);
}
