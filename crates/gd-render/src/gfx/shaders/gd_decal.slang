// The port's ground decals (gfx layer): projected geometry from decal.rs, UVs are the raw
// decal-space coordinates (u = 0.5 - dot(p-c,U)/width, v = dot(p-c,V)/height + 0.5); outside
// [0,1] is discarded, u is remapped into the texture variant strip. Gamma-space, raw UNORM
// sampling, hemisphere + sun + point lighting like gd_terrain_port (no shadow taps); the point lights are the draw's
// mask (`DecalPush.light_masks`, gfx/decal.rs), the env lights whose sphere meets its bounds.
// The layer's opacity (record's, faded, ring alpha) rides in the mesh tag (decal.rs alpha_tag):
// fade = 1 - asfloat(tag). glow > 0: the additive decal_glow layer (bump texture rgb x
// alpha x gain, premultiplied); unlit: decal_selfillum (additive, premultiplied); else the lit
// base, alpha-blended over the lit ground.
import anvil_bindless;
import anvil_view;
import anvil_mesh;
import gd_light_tiles;

struct DecalParams {
    float variant_offset;
    float variant_scale;
    // > 0: the additive decal_glow layer (bump texture rgb x alpha x gain).
    float glow;
    // 1: decal_bump (bump texture: normal rgb, specular a).
    float bump;
    // 1: decal_selfillum (unlit).
    float unlit;
    float _pad0;
    float _pad1;
    float _pad2;
};

struct DecalMaterial {
    DecalParams params;
    uint base;
    uint bump;
    uint base_smp;
    uint bump_smp;
};

struct DecalPush {
    View* view;
    Globals* globals;
    DrawData* draws;
    float4* env;
    DecalMaterial* material;
    uint2* light_masks;
};
[[vk::push_constant]] ConstantBuffer<DecalPush> pc;

static const float BUMP_POWER = 5.0;

struct DecalOutput {
    VertexOutput v;
    nointerpolation uint tag : TEXCOORD6;
    nointerpolation uint2 lights : TEXCOORD7;
};

[shader("vertex")]
DecalOutput vertex(Vertex v, uint instance : SV_VulkanInstanceID)
{
    DrawData d = pc.draws[instance];
    DecalOutput o = (DecalOutput)0;
    o.v.world_position = mul(d.world_from_local, float4(v.position, 1.0));
    o.v.uv = v.uv;
    o.v.uv_b = v.uv_b;
    o.v.world_normal = mesh_normal_local_to_world(d, v.normal);
    o.v.position = position_world_to_clip(pc.view, o.v.world_position.xyz);
    o.v.color = v.color;
    o.tag = d.tag;
    o.lights = pc.light_masks[instance];
    return o;
}

[shader("fragment")]
float4 fragment(DecalOutput i) : SV_Target0
{
    DecalMaterial* mat = pc.material;
    float4* env = pc.env;
    View* view = pc.view;
    DecalParams decal = mat->params;
    float2 uv = i.v.uv;
    float2 tuv = float2(uv.x * decal.variant_scale + decal.variant_offset, uv.y);
    // Both textures sampled before the discard: implicit derivatives need uniform control flow.
    float4 texel = g_tex2d[mat->base].Sample(g_samplers[mat->base_smp], tuv);
    float4 nrm = g_tex2d[mat->bump].Sample(g_samplers[mat->bump_smp], tuv);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        discard;
    }
    float fade = 1.0 - asfloat(i.tag);
    float a = texel.a * fade;
    if (decal.glow > 0.0) {
        // decal_glow deferredPS: glow rgb x its alpha x the base alpha x opacity x gain,
        // additive (premultiplied, alpha 0). Drawn in the main and the glow view.
        return float4(nrm.rgb * nrm.a * texel.a * decal.glow * fade, 0.0);
    }
    float3 albedo = texel.rgb;
    if (decal.unlit > 0.5) {
        // decal_selfillum emissiveStyle: SrcAlpha / One, premultiplied. Not in the glow view.
        if (view->exposure > 0.1) {
            return float4(0.0);
        }
        return float4(albedo * a, 0.0);
    }
    if (view->exposure > 0.1) {
        // The glow view's lit base writes no colour (only its alpha mask).
        return float4(0.0, 0.0, 0.0, a);
    }
    float3 n0 = normalize(i.v.world_normal);
    float3 N = n0;
    float spec = 0.0;
    if (decal.bump > 0.5) {
        // decal_bump: the world-fixed terrain frame (T = (N.y,-N.x,0), B = (0,N.z,N.y)),
        // not the decal's U/V.
        float3 n = nrm.xyz * 2.0 - float3(1.0);
        float3 T = float3(n0.y, -n0.x, 0.0);
        float3 B = float3(0.0, n0.z, n0.y);
        N = normalize(n.x * T + n.y * B + n.z * n0);
        spec = nrm.a;
    }
    float3 wpos = i.v.world_position.xyz;
    // decal_standard / glow G-buffer material: ambient x1 (no terrain 0.65).
    float3 hemi = lerp(env[3].rgb, env[2].rgb, dot(N, float3(0.0, 1.0, 0.0)) * 0.5 + 0.5);
    float3 outc = min(albedo * hemi, float3(env[4].x));
    if (env[0].w > 0.5) {
        float3 L = env[0].xyz;
        float d = dot(N, L);
        float3 V = normalize(view->world_position.xyz - wpos);
        float3 R = 2.0 * d * N - L;
        float s = exp2(log2(max(saturate(dot(V, R)), 1e-8)) * BUMP_POWER);
        outc += min((saturate(d) * albedo + s * spec) * env[1].rgb, float3(env[4].x));
    }
    // The lights of the draw's mask: the rest cannot reach it (their attenuation is 0). The host keeps
    // n_lights <= MAX_LIGHTS (render/env.rs); a mask without bounds has every bit set.
    uint n_lights = uint(env[3].w);
    uint2 lights = i.lights;
#if defined(GD_LIGHTS_TILED)
    // ANDed with the screen tile's mask (gd_light_tiles.slang).
    lights = tile_lights(env, i.v.position, lights);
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
                float4 extra = env[5u + 2u * n_lights + k];
                float3 L = lv / dist;
                float3 t = saturate(dot(N, L)) * albedo;
                // pointSpecularPS: per light (lightingQuality, simple mode).
                if (extra.y > 0.5) {
                    float3 V = normalize(view->world_position.xyz - wpos);
                    float3 R = 2.0 * dot(N, L) * N - L;
                    t += exp2(log2(max(saturate(dot(V, R)), 1e-8)) * BUMP_POWER) * spec;
                }
                outc += min(t * lc.rgb * att, float3(env[4].x));
            }
        }
    }
    return float4(clamp(outc, float3(0.0), float3(env[4].x)), a);
}
