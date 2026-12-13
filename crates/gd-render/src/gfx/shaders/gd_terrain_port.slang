// The port's terrain surface all layers in one pass, gamma-space, on the gfx view/mesh
// modules. Layer compositing + hemisphere/sun/point lighting; sun + point shadows tap the
// shadow array (gd_shadow).
import anvil_bindless;
import anvil_view;
import anvil_mesh;
import gd_shadow;
import gd_light_tiles;

struct TerrainParams {
    float4 origin;
    float4 grid;
    float4 layers[16];
};

// The per-material record (persistent buffer): the layer params and the bindless indices of the three
// 2D-array textures (colors, normals, opacity) with their samplers.
struct TerrainMaterial {
    TerrainParams params;
    uint colors;
    uint normals;
    uint opacity;
    uint smp[3];
    uint _pad[2];
};

struct TerrainPush {
    View* view;
    Globals* globals;
    DrawData* draws;
    float4* env;
    float4* shadow;
    TerrainMaterial* material;
    // Per draw (indexed like `draws`): the env lights whose sphere meets the chunk's bounds (gfx/terrain.rs).
    uint2* light_masks;
    uint shadow_sun;
    uint shadow_points;
};
[[vk::push_constant]] ConstantBuffer<TerrainPush> pc;

struct TerrainOutput {
    VertexOutput v;
    // The draw's point-light mask (`TerrainPush.light_masks`).
    nointerpolation uint2 lights : TEXCOORD6;
};

static const float AMBIENT_INTENSITY = 0.65;
static const float SPECULAR_INTENSITY = 1.56;

[shader("vertex")]
TerrainOutput vertex(Vertex v, uint instance : SV_VulkanInstanceID)
{
    DrawData d = pc.draws[instance];
    TerrainOutput o = (TerrainOutput)0;
    o.v.world_position = mul(d.world_from_local, float4(v.position, 1.0));
    o.v.uv = v.uv;
    o.v.uv_b = v.uv_b;
    o.v.world_normal = mesh_normal_local_to_world(d, v.normal);
    o.v.world_tangent = mesh_tangent_local_to_world(d.world_from_local, v.tangent);
    o.v.position = position_world_to_clip(pc.view, o.v.world_position.xyz);
    o.v.color = v.color;
    o.lights = pc.light_masks[instance];
    return o;
}

[shader("fragment")]
float4 fragment(TerrainOutput input) : SV_Target0
{
    VertexOutput i = input.v;
    TerrainMaterial* mat = pc.material;
    float4* env = pc.env;
    View* view = pc.view;
    float4 origin = mat->params.origin;
    float4 grid = mat->params.grid;
    Texture2DArray colors = g_tex2d_array[mat->colors];
    Texture2DArray normals = g_tex2d_array[mat->normals];
    Texture2DArray opacity = g_tex2d_array[mat->opacity];
    SamplerState colors_smp = g_samplers[mat->smp[0]];
    SamplerState normals_smp = g_samplers[mat->smp[1]];
    SamplerState opacity_smp = g_samplers[mat->smp[2]];

    float3 local = i.world_position.xyz - origin.xyz;
    float3 wpos = i.world_position.xyz;
    float2 tuv = wpos.xz * 0.1;
    float2 gx = ddx(tuv);
    float2 gy = ddy(tuv);
    bool is_patch = grid.w > 0.5;
    float2 ouv = float2(local.x / grid.x, local.z / grid.y);
    int2 cell = clamp(int2(floor(local.xz)), int2(0), int2(grid.xy) - 1);
    float3 n0 = i.world_normal;
    float3 Tt = float3(n0.y, -n0.x, 0.0);
    float3 Bt = float3(0.0, n0.z, n0.y);
#if VERTEX_TANGENTS
    Tt = i.world_tangent.xyz;
    Bt = i.world_tangent.w * cross(n0, i.world_tangent.xyz);
#endif
    float3 V = normalize(view->world_position.xyz - wpos);
    float T = 1.0;
    float3 albedo = float3(0.0);
    float3 nenc = float3(0.0);
    float matx = 0.0;
    float logp = 0.0;
    float spec = 0.0;
    int count = int(origin.w);
    for (int l = count - 1; l >= 0; l--) {
        float4 layer = mat->params.layers[l];
        if (is_patch) {
            if (layer.z < 0.5) {
                continue;
            }
        } else if (opacity.Load(int4(cell, l, 0)).g < 0.5) {
            continue;
        }
        float op = opacity.SampleLevel(opacity_smp, float3(ouv, float(l)), 0.0).r;
        float4 base = colors.SampleGrad(colors_smp, float3(tuv, float(l)), gx, gy);
        float4 nrm = normals.SampleGrad(normals_smp, float3(tuv, float(l)), gx, gy);
        float a = saturate(4.0 * (base.a - op));
        float cover = 1.0 - a;
        float w = T * cover;
        T *= 1.0 - cover;
        float3 n = nrm.xyz * 2.0 - float3(1.0);
        float3 N = normalize(n.x * Tt + n.y * Bt + n.z * n0);
        float3 c = base.rgb;
        if (layer.x > 0.5) {
            c = c + (float3(1.0) - c) * 0.1;
        }
        albedo += w * min(c, float3(1.0));
        nenc += w * (N * 0.5 + float3(0.5));
        matx += w * AMBIENT_INTENSITY;
        logp += w * log2(layer.y) / 10.5;
        spec += w * nrm.a * SPECULAR_INTENSITY;
        if (T <= 0.0) {
            break;
        }
    }
    float alpha = 1.0;
    if (is_patch) {
        alpha = 1.0 - T;
        if (alpha <= 0.0) {
            discard;
        }
        float k = 1.0 / alpha;
        albedo *= k;
        nenc *= k;
        matx *= k;
        logp *= k;
        spec *= k;
    }
    albedo = min(albedo, float3(1.0));
    float3 N = nenc * 2.0 - float3(1.0);
    // Match the reflected world pass: only hemisphere and sunlight, without
    // point lights, shadow maps, or specular highlights.
    if (view->exposure > 2.0) {
        float3 lit = lerp(env[3].rgb, env[2].rgb, N.y * 0.5 + 0.5);
        if (env[0].w > 0.5) {
            lit += saturate(dot(N, env[0].xyz)) * env[1].rgb;
        }
        return float4(min(albedo * lit, float3(env[4].x)), alpha);
    }
    float power = exp2(10.5 * logp);
    float3 hemi = lerp(env[3].rgb, env[2].rgb, dot(N, float3(0.0, 1.0, 0.0)) * 0.5 + 0.5);
    float3 outc = min(albedo * matx * hemi, float3(env[4].x));
    if (env[0].w > 0.5) {
        float3 L = env[0].xyz;
        float d = dot(N, L);
        float3 R = 2.0 * d * N - L;
        float s = exp2(log2(max(saturate(dot(V, R)), 1e-8)) * power);
        float3 lit = saturate(d) * albedo + s * min(spec, 1.0);
        // A facing away surface without specular is unlit whatever the shadow says: skip its taps.
        if (any(lit != float3(0.0))) {
            outc += min(lit * env[1].rgb * sun_shadow(pc.shadow, pc.shadow_sun, wpos), float3(env[4].x));
        }
    }
    // The lights of the chunk's mask: the rest cannot reach it (their attenuation is 0). The host keeps
    // n_lights <= MAX_LIGHTS (render/env.rs); a mask without bounds has every bit set.
    uint n_lights = uint(env[3].w);
    uint2 lights = input.lights;
#if defined(GD_LIGHTS_TILED)
    // ANDed with the screen tile's mask (gd_light_tiles.slang).
    lights = tile_lights(env, i.position, lights);
#endif
    for (uint w = 0u; w < 2u; w++) {
        uint bits = lights[w];
        while (bits != 0u) {
            uint k = firstbitlow(bits) + 32u * w;
            bits &= bits - 1u;
            if (k >= n_lights) {
                break;
            }
            float4 lp = env[5u + 2u * k];
            float4 lc = env[6u + 2u * k];
            float3 lv = lp.xyz - wpos;
            float dist = length(lv);
            float att = max(1.0 - (dist / lp.w) * (dist / lp.w), 0.0);
            if (att > 0.0) {
                float3 L = lv / dist;
                float nl = saturate(dot(N, L));
                if (nl > 0.0) {
                    float3 t = nl * albedo * point_shadow(pc.shadow, pc.shadow_points, k, wpos);
                    outc += min(t * lc.rgb * att, float3(env[4].x));
                }
            }
        }
    }
    return float4(clamp(outc, float3(0.0), float3(env[4].x)), alpha);
}
