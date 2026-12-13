// The port's forward world surface: the engine's gamma-space lit pass, self-contained on
// the gfx view/mesh modules. Ambient hemisphere, directional and point lights come from
// the environment record; the doll light rig is view.rig.
//
// Everything arrives through `WorldPush`: the view / globals, the per-draw `DrawData` array (indexed by the draw's
// firstInstance), the env record, the shadow receiver record, the grass offsets and the material record (re-pushed
// when the material changes).
//
// Permutations beyond the pass states (gfx/world.rs `WorldVariant`): `GD_RARE` compiles in the snow, glacial, icey,
// detail and dissolve paths (only materials with one of those flags use it), `GD_DOLL` the doll view's lighting (only
// the offscreen drawers). Compiled out, the common lit path needs far fewer registers: more pixels in flight.
// `GD_DISCARD` compiles in every `discard` (alpha test, outline mask,
// vertex alpha, fades, dissolve): a material that cannot discard gets a pipeline without one, marked
// `[earlydepthstencil]`. `GD_DEPTH_ONLY` (feature `world-zprepass`) is the prepass variant: the discards, then
// nothing (colour writes are off).
import anvil_bindless;
import anvil_view;
import anvil_mesh;
import gd_shadow;
import gd_light_tiles;

// The engine's standard-material parameters (render::material::GdParams).
struct GdParams {
    float4 diffuse;
    float4 specular;
    float4 scroll;
    float4 snow;
    uint4 flags;
    float4 fade;
    float4 outline;
    float4 wind;
    float4 ripple_scale;
    float4 ripple_amplitude;
    float4 ice_inner;
    float4 ice_top;
    float4 ice_bottom;
    float4 ice;
    float4 dissolve;
};

// The material record: its params and the bindless indices of its textures and samplers (base, bump, glow, detail,
// snow base, snow normal).
struct WorldMaterial {
    GdParams params;
    uint tex[6];
    uint smp[6];
};

struct WorldPush {
    View* view;
    Globals* globals;
    DrawData* draws;
    // env: [0] sun dir+enabled, [1] sun colour, [2] sky, [3] ground + n_lights.w, [4] hdr limit,
    // [5+2i] point pos+radius, [6+2i] point colour.
    float4* env;
    // The shadow receiver record (gd_shadow.slang).
    float4* shadow;
    // Per-grass-point disturbance (xy) and disturbance plus wind (zw).
    float4* grass;
    WorldMaterial* material;
    // Per draw (indexed like `draws`): the env lights whose sphere meets the draw's bounds (gfx/world.rs).
    uint2* light_masks;
    uint shadow_sun;
    uint shadow_points;
    uint grass_count;
    uint _pad;
};

[[vk::push_constant]] ConstantBuffer<WorldPush> pc;

struct WorldVarying {
    float4 position : SV_Position;
    float4 world_position : TEXCOORD0;
    float3 world_normal : TEXCOORD1;
    float2 uv : TEXCOORD2;
    float2 uv_b : TEXCOORD3;
    float4 world_tangent : TEXCOORD4;
    float4 color : TEXCOORD5;
    // The draw's mesh tag and model origin height (the fragment stage's share of its DrawData).
    nointerpolation uint tag : TEXCOORD6;
    nointerpolation float origin_y : TEXCOORD7;
    // The draw's point-light mask (`WorldPush.light_masks`).
    nointerpolation uint2 lights : TEXCOORD8;
};

static const uint KIND_LIT = 0u;
// Material kinds: 0 lit, 1 emissive scroll (the non-lit, non-multiply branch), 2 multiply scroll.
static const uint KIND_MULTIPLY = 2u;
static const uint FLAG_GLOW = 1u;
static const uint FLAG_GLOW_SCROLL = 2u;
static const uint FLAG_DETAIL = 4u;
static const uint FLAG_SNOW = 8u;
static const uint FLAG_ALPHA_TEST = 16u;
static const uint FLAG_HAS_TANGENTS = 32u;
static const uint FLAG_GLOW_SCROLL_ALPHA = 64u;
static const uint FLAG_DISSOLVE = 128u;
static const uint FLAG_UNLIT = 256u;
static const uint FLAG_ICEY = 512u;
static const uint FLAG_VERTEX_COLOR = 1024u;
static const uint FLAG_GLACIAL = 2048u;
static const uint FLAG_VERTEX_ALPHA = 4096u;
static const uint FLAG_BONE_FADE = 8192u;
static const uint FLAG_BLENDED_FADE = 16384u;

bool has(GdParams material, uint flag)
{
    return (material.flags.y & flag) != 0u;
}

// Material texture `i` (the record's order) sampled with its sampler.
float4 tex_sample(uint i, float2 uv)
{
    return g_tex2d[pc.material->tex[i]].Sample(g_samplers[pc.material->smp[i]], uv);
}

float3 wind_offset(GdParams material, float3 p, float4 c, float3 origin)
{
    float3 q = p + origin * material.wind.z;
    float3 a = q * material.ripple_scale.xyz + float3(pc.globals->time * material.wind.x);
    float3 s = sin(a);
    float3 d = float3(s.y * s.z, s.z * s.x, s.x * s.y);
    if ((uint(material.wind.w) & 1u) != 0u) {
        float3 k = sin(a + float3(1.57));
        d = float3(s.y * k.z, s.z * k.x, s.x * k.y);
    }
    return d * c.rgb * (c.a * 0.1 * material.wind.y) * material.ripple_amplitude.xyz;
}

float3 grass_offset(GdParams material, uint tag, float3 p, float2 uv, float2 uv_b)
{
    float h = 1.0 - uv.y;
    float strength = asfloat(tag);
    float time = pc.globals->time;
    float2 ab = sin(float2(p.x + time, p.z + time + 0.5)) * (h * strength);
    // The offset index comes from the mesh file.
    float4 q = pc.grass[min(uint(uv_b.x), pc.grass_count - 1u)];
    float2 hd = h * ((uv_b.y > 0.5) ? q.zw : q.xy);
    float tall = material.ripple_scale.x;
    float drop = tall - sqrt(max(tall * tall - dot(hd, hd), 0.0));
    return float3(0.075 * ab.x + 0.025 * ab.y + hd.x, -drop,
        0.025 * ab.x + 0.075 * ab.y + hd.y);
}

[shader("vertex")]
WorldVarying vertex(Vertex v, uint instance : SV_VulkanInstanceID)
{
    WorldVarying o;
    DrawData d = pc.draws[instance];
    GdParams material = pc.material->params;
    uint mode = uint(material.wind.w);
    float3 origin = col(d.world_from_local, 3).xyz;
    float3 p = v.position;
    // Wind strength 0 moves nothing: skip the sines (the material is draw-uniform).
    bool windy = material.wind.y != 0.0;
#if SKINNED
    if ((mode & 2u) != 0u && windy) {
        p += wind_offset(material, p, v.color, origin);
    }
    float4x4 world_from_local = skin_model(d, v.joint_indices, v.joint_weights);
    float4x4 first_bone = skin_first_bone(d, v.joint_indices);
#else
    if (windy) {
        p += wind_offset(material, p, v.color, origin);
    }
    if ((mode & 4u) != 0u) {
        p += grass_offset(material, d.tag, p, v.uv, v.uv_b);
    }
    float4x4 world_from_local = d.world_from_local;
#endif
    o.world_position = mul(world_from_local, float4(p, 1.0));
#if SKINNED
    if ((mode & 2u) == 0u && windy) {
        // Mesh frames are uniformly scaled: transpose the basis and divide by scale².
        float4x4 frame = d.world_from_local;
        float3 relative = o.world_position.xyz - origin;
        float3 f0 = col(frame, 0).xyz;
        float scale_sq = dot(f0, f0);
        float3 local = float3(dot(relative, f0), dot(relative, col(frame, 1).xyz),
            dot(relative, col(frame, 2).xyz)) / scale_sq;
        float3 off = wind_offset(material, local, v.color, origin);
        o.world_position += mul(frame, float4(off, 0.0));
    }
#endif
    o.uv = v.uv;
    o.uv_b = v.uv_b;
#if SKINNED
    o.world_normal = normalize(mul(first_bone, float4(v.normal, 0.0)).xyz);
    o.world_tangent = mesh_tangent_local_to_world(first_bone, v.tangent);
#else
    o.world_normal = mesh_normal_local_to_world(d, v.normal);
    o.world_tangent = mesh_tangent_local_to_world(world_from_local, v.tangent);
#endif
    o.position = position_world_to_clip(pc.view, o.world_position.xyz);
    o.color = v.color;
    o.tag = d.tag;
    o.origin_y = origin.y;
    o.lights = pc.light_masks[instance];
    return o;
}

float spec_term(float3 N, float3 L, float3 V, float power)
{
    float3 R = 2.0 * dot(N, L) * N - L;
    return exp2(log2(max(saturate(dot(V, R)), 1e-8)) * power);
}

// A doll (paper-doll / character portrait) view: only the offscreen drawers compile it in (`GD_DOLL`).
bool is_doll_view()
{
#if GD_DOLL
    return pc.view->rig.on > 0.5;
#else
    return false;
#endif
}

// The glow camera is marked by its exposure (ev100 0 → 0.83); the main view keeps 0.
bool is_glow_view()
{
    return pc.view->exposure > 0.1;
}

// Glow-view alpha (gd_standard's glow_view_alpha): blended passes keep their
// blend factor, opaque passes write 0.
float glow_view_alpha(float blend_alpha)
{
#if GD_BLENDED
    return blend_alpha;
#else
    return 0.0;
#endif
}

float3 shade_doll(float4 p, float3 N, float3 albedo, float ambient_add, float3 spec, float power)
{
    DollRig g = pc.view->rig;
    float3 hemi = lerp(g.ground.xyz, g.sky.xyz, dot(N, float3(0.0, 1.0, 0.0)) * 0.5 + 0.5);
    float3 c = min(albedo * (hemi + ambient_add), float3(1.0));
    float3 V = normalize(pc.view->world_position.xyz - p.xyz);
    float3 L = normalize(mul(pc.view->world_from_view, float4(g.dir.xyz, 0.0)).xyz);
    float d = dot(N, L);
    float s = spec_term(N, L, V, power);
    c += min((saturate(d) * albedo + s * spec) * g.light.xyz, float3(1.0));
    return c;
}

// The glow buffer's colour at `uv` (zero without a glow texture): the glow texture's rgb times its alpha, which
// scrolls with the colour only under `FLAG_GLOW_SCROLL_ALPHA`.
float3 glow_colour(GdParams material, float2 uv, float t)
{
    if (!has(material, FLAG_GLOW)) {
        return float3(0.0);
    }
    bool scroll = has(material, FLAG_GLOW_SCROLL);
    float2 guv = scroll ? uv + frac(material.scroll.xy * t) : uv;
    float4 g = tex_sample(2, guv);
    float ga = g.a;
    if (scroll && !has(material, FLAG_GLOW_SCROLL_ALPHA)) {
        ga = tex_sample(2, uv).a;
    }
    return g.rgb * ga;
}

float3 shade(GdParams material, float4 p, float3 N, float3 albedo, float ambient_add, float3 spec, float power)
{
    if (is_doll_view()) {
        if (has(material, FLAG_UNLIT)) {
            return albedo;
        }
        return shade_doll(p, N, albedo, ambient_add, spec, power);
    }
    float4* env = pc.env;
    float3 hemi = lerp(env[3].rgb, env[2].rgb, dot(N, float3(0.0, 1.0, 0.0)) * 0.5 + 0.5);
    float3 c = min(albedo * (hemi + ambient_add), float3(env[4].x));
    if (has(material, FLAG_UNLIT)) {
        return min(albedo, float3(env[4].x));
    }
    float3 V = normalize(pc.view->world_position.xyz - p.xyz);
    if (env[0].w > 0.5) {
        float3 L = env[0].xyz;
        float d = dot(N, L);
        float s = spec_term(N, L, V, power);
        float3 lit = saturate(d) * albedo + s * spec;
        // A facing away surface without specular is unlit whatever the shadow says: skip its taps.
        if (any(lit != float3(0.0))) {
            c += min(lit * env[1].rgb * sun_shadow(pc.shadow, pc.shadow_sun, p.xyz), float3(env[4].x));
        }
    }
    return c;
}

// The point lights of the draw's mask (`lights`, bit i = env light i): the rest cannot reach it (their `a` is 0).
float3 shade_points(float4 p, float3 N, float3 albedo, float3 spec, float power, uint2 lights)
{
    float3 c = float3(0.0);
    if (is_doll_view()) {
        return c;
    }
    float4* env = pc.env;
    float3 V = normalize(pc.view->world_position.xyz - p.xyz);
    // The host keeps n_lights <= MAX_LIGHTS (render/env.rs); a mask without bounds has every bit set.
    uint n_lights = uint(env[3].w);
    for (uint w = 0u; w < 2u; w++) {
        uint bits = lights[w];
        while (bits != 0u) {
            uint i = firstbitlow(bits) + 32u * w;
            bits &= bits - 1u;
            if (i >= n_lights) {
                break;
            }
            float4 lp = env[5u + 2u * i];
            float4 lc = env[6u + 2u * i];
            float3 lv = lp.xyz - p.xyz;
            float dist = length(lv);
            float a = max(1.0 - (dist / lp.w) * (dist / lp.w), 0.0);
            if (a > 0.0) {
                float3 L = lv / dist;
                float4 extra = env[5u + 2u * n_lights + i];
                float3 t = saturate(dot(N, L)) * albedo;
                if (extra.y > 0.5) {
                    t += spec_term(N, L, V, power) * spec;
                }
                // Nothing to shadow when the light adds nothing (facing away, no specular).
                if (any(t != float3(0.0))) {
                    c += min(t * lc.rgb * a * point_shadow(pc.shadow, pc.shadow_points, i, p.xyz), float3(env[4].x));
                }
            }
        }
    }
    return c;
}

#if !GD_DISCARD
[earlydepthstencil]
#endif
[shader("fragment")]
float4 fragment(WorldVarying v) : SV_Target0
{
    GdParams material = pc.material->params;
    float2 uv = v.uv;
    float t = pc.globals->time;
    if (material.flags.x != KIND_LIT) {
        float4 c = tex_sample(0, uv + material.scroll.xy * t);
        float a = c.a;
        if (any(material.scroll.xy != material.scroll.zw)) {
            a = tex_sample(0, uv + material.scroll.zw * t).a;
        }
        float4 color;
        if (material.flags.x == KIND_MULTIPLY) {
            color = float4(c.rgb * a, 1.0);
        } else {
            color = float4(c.rgb * (material.diffuse.rgb + material.diffuse.w), a);
        }
        // The glow view keeps only the glow buffer: the emissive scroll passes are not it.
        if (is_glow_view()) {
            color = float4(0.0);
        }
        return color;
    }
    float4 base = tex_sample(0, uv);
    float texel_alpha = base.a;
    float3 vcol = float3(1.0);
    if (has(material, FLAG_VERTEX_COLOR)) {
        base.a *= v.color.a;
        vcol = v.color.rgb;
    }
    if (has(material, FLAG_VERTEX_ALPHA)) {
        base.a *= v.color.r;
    }
    if (material.outline.w > 0.5) {
#if GD_DISCARD
        if (base.a < 0.01) { discard; }
#endif
        return float4(0.0, 0.0, 0.0, material.outline.w);
    }
#if GD_DISCARD
    if (has(material, FLAG_ALPHA_TEST) && base.a < material.fade.y) {
        discard;
    }
#endif
    float alpha = base.a * material.fade.x;
#if GD_FADE_DEPTH
    if (texel_alpha < 0.5) { discard; }
    return float4(0.0);
#else
#if GD_FADE_COLOUR
    if (texel_alpha < 0.5 || material.fade.x <= 0.0) { discard; }
    alpha = material.fade.x;
#endif
#if GD_DISCARD
    if (has(material, FLAG_BONE_FADE)) {
        if (alpha < 0.01) { discard; }
    } else if (has(material, FLAG_BLENDED_FADE) || has(material, FLAG_VERTEX_ALPHA)) {
        if (alpha < 0.1) { discard; }
    }
#endif
#if GD_RARE && GD_DISCARD
    if (has(material, FLAG_DISSOLVE) && base.a * (tex_sample(3, uv).r - material.fade.z + 0.5) < 0.5) {
        discard;
    }
#endif
#if GD_DEPTH_ONLY
    return float4(0.0);
#else
    // The glow view renders only the glow buffer for the blur (the engine's glow target
    // is UNORM format 2: at most 1). Alpha is the outline-mask channel: opaque passes
    // leave 0 (the masks come from the outline passes), blended passes return their
    // colour blend factor (the engine's glow_view_alpha under GD_BLENDED). The reflected
    // view (exposure > 2) is no glow view.
    if (is_glow_view() && pc.view->exposure <= 2.0) {
        return float4(clamp(glow_colour(material, uv, t), float3(0.0), float3(1.0)), glow_view_alpha(alpha));
    }
    // A material without a bump texture has its bump slot on the base texture: the fetch repeats.
    float4 nrm = float4(base.rgb, texel_alpha);
    if (pc.material->tex[1] != pc.material->tex[0] || pc.material->smp[1] != pc.material->smp[0]) {
        nrm = tex_sample(1, uv);
    }
#if GD_RARE
    if (has(material, FLAG_ICEY)) {
        base = float4(lerp(base.rgb, tex_sample(3, uv).rgb, material.fade.w), base.a);
    }
#endif
#if GD_RARE
    if (has(material, FLAG_DETAIL)) {
        base = float4(min(base.rgb * tex_sample(3, v.uv_b).rgb * 2.0, float3(1.0)), base.a);
    }
#endif
    float power = material.specular.w;
    float3 Nv = normalize(v.world_normal);
    float3 T = float3(1.0, 0.0, 0.0);
    float3 Bn = float3(0.0, 0.0, 1.0);
    if (has(material, FLAG_HAS_TANGENTS)) {
        T = v.world_tangent.xyz;
        Bn = -v.world_tangent.w * cross(Nv, T);
    }
    float snow_s = 0.0;
#if GD_RARE
    if (has(material, FLAG_SNOW)) {
        float s = saturate((Nv.y - material.snow.y) / (1.0 - material.snow.y));
        snow_s = s;
        float k = min(pow(max(s, 1e-6), 0.4), 1.0);
        float2 suv = v.world_position.xz * 0.1;
        float4 sb = tex_sample(4, suv);
        float a6 = sb.a * sb.a * sb.a * sb.a * sb.a * sb.a;
        float cov = min(k * min(a6 * 6.0, 1.0) + k * 0.25, 1.0);
        cov = min(max(cov - 0.1, 0.0) * 8.0, 1.0);
        float4 base_nrm = nrm;
        nrm = lerp(base_nrm, tex_sample(5, suv), cov * material.snow.z);
        float3 V = normalize(pc.view->world_position.xyz - v.world_position.xyz);
        float3 vts = normalize(float3(dot(V, T), dot(V, Bn), dot(V, Nv)));
        float d = max(dot(base_nrm.xyz, vts), 0.0);
        float3 r4 = material.specular.rgb * (nrm.a * 0.5) + float3(0.02);
        float rz = min(d * d * 0.25, 1.0);
        float3 r5 = (1.0 - d) * (1.0 - d) * float3(2.125, 2.25, 2.5);
        float ry = max((1.0 - pow(max(d, 1e-6), 1.15)) * 0.35, 0.0);
        float3 r6 = sb.rgb + (float3(1.0) - sb.rgb) * 0.1;
        float3 r8 = r6 * 0.7;
        float3 r7 = ry * (float3(0.52, 0.81, 0.95) - r6 * 0.7) + r8;
        float3 sc = rz * (float3(0.74, 0.9, 1.0) - r7) + r7;
        sc = r5 * r4 + sc;
        sc = (sc - sb.rgb) * 0.6 + sb.rgb;
        if (!has(material, FLAG_GLACIAL)) {
            sc = material.snow.w * (sc - r6 * 0.7) + r8;
        }
        base = float4(lerp(base.rgb, sc, cov), base.a);
        power = lerp(power, 20.0, cov);
    }
#endif
    float3 n = 2.0 * (nrm.rgb - float3(0.5));
    float3 N = normalize(n.x * T + n.y * Bn + n.z * Nv);
    if (!has(material, FLAG_HAS_TANGENTS)) {
        N = Nv;
    }
    float3 dc2 = material.diffuse.rgb * 2.0;
    float3 spec = nrm.a * material.specular.rgb;
    base = float4(base.rgb * vcol, base.a);
    float3 albedo = min(base.rgb * dc2 * dc2, float3(1.0));
#if GD_RARE
    if (has(material, FLAG_GLACIAL)) {
        float3 g = float3(1.0);
#if GD_TAGGED
        float h = v.world_position.y - v.origin_y;
        float mh = material.ice_bottom.w;
        float height = (h > 0.0) ? 1.0 : 0.0;
        if (mh != 0.0) { height = saturate(h / mh); }
        g = lerp(material.ice_bottom.rgb, float3(1.0), height);
#endif
        float3 V = normalize(pc.view->world_position.xyz - v.world_position.xyz);
        float3 vv = normalize(float3(dot(V, T), dot(V, Bn), dot(V, Nv)));
        float d = max(dot(n, vv), 0.0);
        float k = 1.0 - min(exp2(log2(max(1.0 - d, 1e-8)) * material.ice.x), 1.0);
        float fr = material.snow.w;
        float3 top = material.ice_top.rgb;
        float3 lit = base.rgb * dc2 * dc2;
        float3 a = lit * g;
        float3 b = lerp(a, lerp(top, a, k), k * fr);
        float ia = 1.0 - base.a;
        float3 dd = ia * lerp(lerp(top, material.ice_inner.rgb, ia), a, 1.0 - d * d);
        float m = tex_sample(3, uv + float2(vv.x * material.ice.y, 0.0)).a;
        float3 ice = lerp(b, lerp(dd * m, b, base.a), d * d * fr);
        if (has(material, FLAG_SNOW)) { ice = lerp(ice, lit, snow_s); }
        albedo = clamp(ice, float3(0.0), float3(1.0));
        spec += min(fr, 0.25) * k * top;
    }
#endif
    if (has(material, FLAG_UNLIT)) {
        albedo = base.rgb;
        N = float3(-1.0);
        spec = float3(0.0);
    }
    float4* env = pc.env;
    if (pc.view->exposure > 2.0) {
        float3 hemi = lerp(env[3].rgb, env[2].rgb, N.y * 0.5 + 0.5);
        float3 lit = hemi;
        if (env[0].w > 0.5) {
            lit += saturate(dot(N, env[0].xyz)) * env[1].rgb;
        }
        return float4(min(albedo * lit, float3(env[4].x)), alpha);
    }
    float3 glow = glow_colour(material, uv, t);
    float highlight = 0.0;
#if GD_TAGGED
    highlight = float((v.tag >> 16u) & 0x7FFFu) * 0.001;
    if ((v.tag >> 31u) != 0u && !is_doll_view()) {
        highlight += 0.25;
    }
#endif
    float3 c = shade(material, v.world_position, N, albedo, material.diffuse.w + highlight, spec, power);
    uint2 lights = v.lights;
#if defined(GD_LIGHTS_TILED) && !GD_DOLL
    // The main view's tile mask (gd_light_tiles.slang): the doll views have no point lights.
    lights = tile_lights(pc.env, v.position, lights);
#endif
#if GD_FADE_COLOUR
    if (material.fade.x >= 0.5) {
        c += shade_points(v.world_position, N, albedo, spec, power, lights) / material.fade.x;
    }
#else
    c += shade_points(v.world_position, N, albedo, spec, power, lights);
#endif
#if GD_RARE
    if (has(material, FLAG_DISSOLVE)) {
        float x = saturate(tex_sample(3, uv).r - material.fade.z);
        float3 n2 = tex_sample(3, uv * 2.0 + float2(cos(t * 0.5), sin(t * 0.5))).rgb;
        c = max(c + ((x > 0.0) ? (0.25 - x) * material.dissolve.rgb * n2 * 4.0 : float3(0.0)), float3(0.0));
    }
#endif
    return float4(min(c + glow, float3(env[4].x)), alpha);
#endif
#endif
}
