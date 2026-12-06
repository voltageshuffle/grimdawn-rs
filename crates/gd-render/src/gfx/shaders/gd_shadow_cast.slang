// The gfx layer's shadow caster (gfx/shadow_cast.rs): depth-only, the engine's `shadow`
// technique (plain caster depth, the base-alpha test) — sun LiSPSM or point paraboloid.
// Sun: view.clip_from_world is the squeezed reverse-Z LiSPSM matrix (render/shadow.rs
// to_shadow_clip). Point: the `pLightShadowVS` paraboloid of the hemisphere below the light
// (view.world_position) over the whole W×W target (the engine's 1-texel viewport border
// inside it); W rides in view.viewport.x. The stored depth is 1 − the engine's (d − 0.1)/29.9
// (cleared 0 = far); gd_shadow.slang point_shadow reads 1 − stored. Skinning uses the same bone
// palette contract as gd_world.
// The fragment stage exists only for the point maps (horizon test) and the alpha-test /
// dissolve cuts; the material record is read only by those cuts.
// Unskinned variants fetch only position + uv0 (20 B per vertex); skinned ones the full vertex.
//
// One `CastDraw` per caster sits in the frame arena; a draw's `firstInstance` is its caster index.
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
    float4x4* bones;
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
};

[[vk::push_constant]] ConstantBuffer<CastPush> pc;

struct CasterOutput {
    float4 position : SV_Position;
    float3 world_position : TEXCOORD0;
    float2 uv : TEXCOORD1;
};
#if !SKINNED
// The unskinned variants read the mesh's compact position+uv0 stream (anvil_gfx::mesh::shadow_vertex_layout).
struct ShadowVertex {
    [[vk::location(0)]] float3 position;
    [[vk::location(2)]] float2 uv;
};
#endif

[shader("vertex")]
#if SKINNED
CasterOutput vertex(Vertex vin, uint instance : SV_VulkanInstanceID)
#else
CasterOutput vertex(ShadowVertex vin, uint instance : SV_VulkanInstanceID)
#endif
{
    CasterOutput o;
    CastDraw draw = pc.draws[instance];
#if SKINNED
    DrawData dd = { draw.world_from_local, draw.bones, 0u, draw.bone_count };
    float4x4 world_from_local = skin_model(dd, vin.joint_indices, vin.joint_weights);
#else
    float4x4 world_from_local = draw.world_from_local;
#endif
    float4 world = mul(world_from_local, float4(vin.position, 1.0));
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
