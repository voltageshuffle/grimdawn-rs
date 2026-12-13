// The gfx layer's shadow caster (gfx/shadow_cast.rs): depth-only, the engine's `shadow`
// technique (plain caster depth, the base-alpha test) — sun LiSPSM or point paraboloid.
// Sun: view.clip_from_world is the squeezed reverse-Z LiSPSM matrix (render/shadow.rs
// to_shadow_clip). Point: the `pLightShadowVS` paraboloid of the hemisphere below the light
// (view.world_position) over the whole W×W target (the engine's 1-texel viewport border
// inside it); W rides in view.viewport.x. The stored depth is 1 − the engine's (d − 0.1)/29.9
// (cleared 0 = far); gd_shadow.slang point_shadow reads 1 − stored. Skinning uses the same bone
// palette contract as gd_world.
// The fragment stage exists only for the point maps (horizon test) and the alpha-test /
// dissolve cuts; the material record is read only by those cuts and the wind.
// Unskinned windless variants fetch only position + uv0 (20 B per vertex); skinned and wind ones the full vertex.
// WIND: the foliage wind of gd_world.slang (`wind_offset`, the same pre- / post-skin modes) moves the caster.
//
// One `CastDraw` per dynamic caster sits in the frame arena, one per static caster in a persistent buffer. A draw is
// one instanced batch: instance i reads its caster index at `indices[i]`, the top bit selecting the static records.
import anvil_bindless;
import anvil_view;
import anvil_mesh;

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

// One caster's record: the model matrix and its bone palette (`bone_count` matrices; unused unskinned).
struct CastDraw {
    float4x4 world_from_local;
    BonePtr bones;
    uint bone_count;
    uint _pad;
};

// A material's record: its params, the base texture (alpha test) and the detail texture (the
// dissolve cut's, the detail slot of gd_standard `dissolved`), each with its sampler index.
struct CastMaterial {
    GdParams params;
    uint base;
    uint detail;
    uint base_smp;
    uint detail_smp;
};

struct CastPush {
    View* view;
    CastDraw* draws;
    CastMaterial* material;
    Globals* globals;
    CastDraw* statics;
    uint* indices;
};

[[vk::push_constant]] ConstantBuffer<CastPush> pc;

struct CasterOutput {
    float4 position : SV_Position;
    float3 world_position : TEXCOORD0;
    float2 uv : TEXCOORD1;
};
#if !SKINNED && !WIND
// The unskinned windless variants read the mesh's compact position+uv0 stream (anvil_gfx::mesh::shadow_vertex_layout).
struct ShadowVertex {
    [[vk::location(0)]] float3 position;
    [[vk::location(2)]] float2 uv;
};
#endif

#if WIND
// gd_world.slang wind_offset.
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
#endif

[shader("vertex")]
#if SKINNED || WIND
CasterOutput vertex(Vertex vin, uint instance : SV_VulkanInstanceID)
#else
CasterOutput vertex(ShadowVertex vin, uint instance : SV_VulkanInstanceID)
#endif
{
    CasterOutput o;
    uint caster = pc.indices[instance];
    CastDraw draw = (caster & 0x80000000u) != 0u ? pc.statics[caster & 0x7fffffffu] : pc.draws[caster];
    float3 p = vin.position;
#if WIND
    GdParams material = pc.material->params;
    uint mode = uint(material.wind.w);
    float3 origin = col(draw.world_from_local, 3).xyz;
#if SKINNED
    if ((mode & 2u) != 0u) {
        p += wind_offset(material, p, vin.color, origin);
    }
#else
    p += wind_offset(material, p, vin.color, origin);
#endif
#endif
#if SKINNED
    DrawData dd = { draw.world_from_local, draw.bones, 0u, draw.bone_count };
    float4x4 world_from_local = skin_model(dd, vin.joint_indices, vin.joint_weights);
#else
    float4x4 world_from_local = draw.world_from_local;
#endif
    float4 world = mul(world_from_local, float4(p, 1.0));
#if WIND && SKINNED
    if ((mode & 2u) == 0u) {
        // The "wiggle" programs move the skinned position in object space (gd_world.slang): mesh frames are
        // uniformly scaled, so transpose the basis and divide by scale².
        float4x4 frame = draw.world_from_local;
        float3 relative = world.xyz - origin;
        float3 f0 = col(frame, 0).xyz;
        float scale_sq = dot(f0, f0);
        float3 local = float3(dot(relative, f0), dot(relative, col(frame, 1).xyz),
            dot(relative, col(frame, 2).xyz)) / scale_sq;
        world.xyz += mul(frame, float4(wind_offset(material, local, vin.color, origin), 0.0)).xyz;
    }
#endif
    o.world_position = world.xyz;
    o.uv = vin.uv;
#if !POINT
    o.position = position_world_to_clip(pc.view, world.xyz);
#else
    // pLightShadowVS: light frame rows
    // (−1,0,0), (0,1,0), (0,0,−1); clip xy = (q.x, q.z)/(q.y − 1), depth 1 − (d − 0.1)/29.9.
    float3 v = world.xyz - pc.view->world_position.xyz;
    float d = max(length(v), 1e-6);
    float3 q = float3(-v.x, v.y, -v.z) / d;
    float2 st = float2(q.x, q.z) / min(q.y - 1.0, -1e-3);
    float w = pc.view->viewport.x;
    // The engine's viewport (1, 1, W − 2, W − 2): a 1-texel cleared border.
    float2 px = float2(1.0) + (float2(0.5, 0.5) + float2(0.5, -0.5) * st) * (w - 2.0);
    float2 ndc = float2(2.0 * px.x / w - 1.0, 1.0 - 2.0 * px.y / w);
    float z = 1.0 - (d - 0.1) * 0.0334448;
    if (q.y > 0.0)
    {
        z = -1.0;
    }
    o.position = float4(ndc, z, 1.0);
#endif
    return o;
}

[shader("fragment")]
void fragment(CasterOutput i)
{
    float a = 1.0;
#if ALPHA_TEST
    a = g_tex2d[pc.material->base].Sample(g_samplers[pc.material->base_smp], i.uv).a;
    if (a < pc.material->params.fade.y)
    {
        discard;
    }
#endif
#if DISSOLVE
#if !ALPHA_TEST
    a = g_tex2d[pc.material->base].Sample(g_samplers[pc.material->base_smp], i.uv).a;
#endif
    // standarddissolve* lightShadowPS: d = detail.r − dissolveValue + 0.5, drop a·d < 0.5.
    float dv = g_tex2d[pc.material->detail].Sample(g_samplers[pc.material->detail_smp], i.uv).r
        - pc.material->params.fade.z + 0.5;
    if (a * dv < 0.5)
    {
        discard;
    }
#endif
#if POINT
    // The engine's lightShadowPS horizon test: a·(0.5 − q.y) ≥ 0.5, q the light→pixel
    // direction (the interpolated world position; a = 1 without the alpha test).
    float qy = normalize(i.world_position - pc.view->world_position.xyz).y;
#if ALPHA_TEST
    float av = a;
#else
    float av = 1.0;
#endif
    if (av * (0.5 - qy) < 0.5)
    {
        discard;
    }
#endif
}
