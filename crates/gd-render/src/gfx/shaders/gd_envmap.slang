// Portal environment map: reflected eye ray samples the cube, tinted by the base texture.
import anvil_bindless;
import anvil_view;
import anvil_mesh;

struct EnvmapMaterial {
    uint base;
    uint env;
    uint base_smp;
    uint env_smp;
};

struct EnvmapPush {
    View* view;
    DrawData* draws;
    EnvmapMaterial* material;
};
[[vk::push_constant]] ConstantBuffer<EnvmapPush> pc;

[shader("vertex")]
VertexOutput vertex(Vertex v, uint instance : SV_VulkanInstanceID)
{
    DrawData d = pc.draws[instance];
    VertexOutput o = (VertexOutput)0;
    o.world_position = mul(d.world_from_local, float4(v.position, 1.0));
    o.world_normal = mesh_normal_local_to_world(d, v.normal);
    o.position = position_world_to_clip(pc.view, o.world_position.xyz);
    o.uv = v.uv;
    return o;
}

[shader("fragment")]
float4 fragment(VertexOutput i) : SV_Target0
{
    EnvmapMaterial* mat = pc.material;
    float3 eye_ray = normalize(i.world_position.xyz - pc.view->world_position.xyz);
    float3 normal = normalize(i.world_normal);
    float3 reflected = eye_ray - 2.0 * dot(eye_ray, normal) * normal;
    float3 env = g_tex_cube[mat->env].Sample(g_samplers[mat->env_smp], normalize(reflected)).rgb;
    float4 base = g_tex2d[mat->base].Sample(g_samplers[mat->base_smp], i.uv);
    return float4(env * base.rgb, base.a);
}
