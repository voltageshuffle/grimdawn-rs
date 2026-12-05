// The distort*.ssh mesh passes on the gfx layer:
// refract a copy of the finished frame through the mesh, One / InvSrcAlpha, alpha
// write off. The `*wiggle*` programs (GD_WIND) move the vertices by the foliage wind
// first (the object's world position as offset).
import anvil_bindless;
import anvil_view;
import anvil_mesh;

// `DistortMeshParams` host mirror: gfx::distort::MeshParams (six float4 rows).
struct MeshParams {
    // xy scrollRate, zw bumpScrollRate.
    float4 scroll;
    // x distortion, y tint, z blendedGlobalFadeFactor.
    float4 values;
    // x 1 = additive family, y 1 = colour scroll, z 1 = the mesh has tangents.
    uint4 flags;
    // x foliageSpeed, y foliageAmplitude, z 1 = add the object offset, w mode bits.
    float4 wind;
    float4 ripple_scale;
    float4 ripple_amplitude;
};

struct DistortMeshMaterial {
    MeshParams params;
    uint base;
    uint bump;
    uint base_smp;
    uint bump_smp;
};

struct DistortPush {
    View* view;
    Globals* globals;
    DrawData* draws;
    DistortMeshMaterial* material;
    // The frame copy this style group refracts (RenderPostObjects' UpdateFrameBufferCopy).
    uint frame;
    uint frame_smp;
};

[[vk::push_constant]] ConstantBuffer<DistortPush> pc;

struct Out {
    float4 clip : SV_Position;
    float4 world_position : TEXCOORD0;
    float3 world_normal : TEXCOORD1;
    float2 uv : TEXCOORD2;
    float4 world_tangent : TEXCOORD3;
};

// The wind ("wiggle") vertex program (GD_WIND_DISTORT):
// the object's world position as offset, no ripple amplitude beyond the material's.
float3 wind_offset(float3 p, float4 c, float3 origin)
{
    MeshParams m = pc.material->params;
    float3 q = p + origin * m.wind.z;
    float3 a = q * m.ripple_scale.xyz + float3(pc.globals->time * m.wind.x);
    float3 s = sin(a);
    float3 d = float3(s.y * s.z, s.z * s.x, s.x * s.y);
    if ((uint(m.wind.w) & 1u) != 0u) {
        float3 k = sin(a + float3(1.57));
        d = float3(s.y * k.z, s.z * k.x, s.x * k.y);
    }
    return d * c.rgb * (c.a * 0.1 * m.wind.y) * m.ripple_amplitude.xyz;
}

[shader("vertex")]
Out vertex(Vertex v, uint instance : SV_VulkanInstanceID)
{
    DrawData d = pc.draws[instance];
    float3 p = v.position;
#if GD_WIND
    p += wind_offset(p, v.color, col(d.world_from_local, 3).xyz);
#endif
    Out o;
#if SKINNED
    float4x4 world_from_local = skin_model(d, v.joint_indices, v.joint_weights);
    float4x4 first_bone = skin_first_bone(d, v.joint_indices);
    o.world_position = mul(world_from_local, float4(p, 1.0));
    o.world_normal = normalize(mul(first_bone, float4(v.normal, 0.0)).xyz);
    o.world_tangent = mesh_tangent_local_to_world(first_bone, v.tangent);
#else
    o.world_position = mul(d.world_from_local, float4(p, 1.0));
    o.world_normal = mesh_normal_local_to_world(d, v.normal);
    o.world_tangent = mesh_tangent_local_to_world(d.world_from_local, v.tangent);
#endif
    o.uv = v.uv;
    o.clip = position_world_to_clip(pc.view, o.world_position.xyz);
    return o;
}

[shader("fragment")]
float4 fragment(Out i)
{
    DistortMeshMaterial material = *pc.material;
    MeshParams m = material.params;
    float2 uv = i.uv;
    float t = pc.globals->time;
    // VS: v1.zw = uv + fract(scrollRate·t), v2.xy = uv + fract(bumpScrollRate·t).
    float2 uv_s = uv + frac(m.scroll.xy * t);
    float2 uv_b = uv + frac(m.scroll.zw * t);
    // View vector in the (T, −B, N) frame (B = sign·(N×T)).
    float3 Nv = normalize(i.world_normal);
    float3 T = float3(1.0, 0.0, 0.0);
    float3 Bn = float3(0.0, 0.0, 1.0);
#if GD_TANGENTS
    if (m.flags.z != 0u) {
        T = i.world_tangent.xyz;
        Bn = -i.world_tangent.w * cross(Nv, T);
    }
#endif
    float3 V = normalize(pc.view->world_position.xyz - i.world_position.xyz);
    float3 vts = normalize(float3(dot(V, T), dot(V, Bn), dot(V, Nv)));
    Texture2D bump_tex = g_tex2d[material.bump];
    SamplerState bump_smp = g_samplers[material.bump_smp];
    float3 n = (bump_tex.Sample(bump_smp, uv).rgb - float3(0.5)) * 2.0;
    float edge = 1.0 - saturate(dot(vts, n));
    float k = bump_tex.Sample(bump_smp, uv_b).a * m.values.x * edge + 1.0;
    float4 c = position_world_to_clip(pc.view, i.world_position.xyz);
    float w = c.w * k;
    float2 suv = float2(c.x / w, -c.y / w) * 0.5 + float2(0.5);
    float3 screen = g_tex2d[pc.frame].SampleLevel(g_samplers[pc.frame_smp], suv, 0.0).rgb;
    // Colour from uv and alpha from the scrolled uv; `*colorscroll*` swaps them.
    float2 col_uv = uv;
    float2 a_uv = uv_s;
    if (m.flags.y != 0u) {
        col_uv = uv_s;
        a_uv = uv;
    }
    Texture2D base_tex = g_tex2d[material.base];
    SamplerState base_smp = g_samplers[material.base_smp];
    float3 base = base_tex.Sample(base_smp, col_uv).rgb;
    float a = base_tex.Sample(base_smp, a_uv).a * m.values.z;
    if (m.flags.x != 0u) {
        // distortadditive*: screen·a + base, both × fade (One / InvSrcAlpha).
        return float4(screen * a + base * m.values.z, a);
    }
    // distort*: screen·sat(base + 1 − tint)·a.
    float3 tinted = saturate(base + float3(1.0 - m.values.y));
    return float4(screen * tinted * a, a);
}
