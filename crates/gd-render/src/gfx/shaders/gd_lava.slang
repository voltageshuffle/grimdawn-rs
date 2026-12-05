// lavabasic.ssh basePS: animated noise melts the ash crust into emissive lava.
import anvil_bindless;
import anvil_view;
import anvil_mesh;

struct LavaParams {
    float4 surface;
    float4 water_color;
    float4 tex_scale_dir;
    float4 scroll_time;
};

// Per lava material (persistent buffer): texture indices and sampler indices (noise, lava, lava_normal, ash, ash_normal).
struct LavaMaterial {
    LavaParams params;
    uint noise;
    uint lava;
    uint lava_normal;
    uint ash;
    uint ash_normal;
    uint smp[5];
    uint _pad[2];
};

struct LavaPush {
    View* view;
    Globals* globals;
    DrawData* draws;
    float4* env;
    LavaMaterial* material;
};

[[vk::push_constant]] ConstantBuffer<LavaPush> pc;

[shader("vertex")]
VertexOutput vertex(Vertex v, uint instance : SV_VulkanInstanceID)
{
    VertexOutput o;
    o.world_position = mul(pc.draws[instance].world_from_local, float4(v.position, 1.0));
    o.uv = v.uv;
    o.uv_b = v.uv_b;
    o.world_normal = float3(0.0, 1.0, 0.0);
    o.world_tangent = float4(1.0, 0.0, 0.0, 1.0);
    o.position = position_world_to_clip(pc.view, o.world_position.xyz);
    o.color = v.color;
    return o;
}

[shader("fragment")]
float4 fragment(VertexOutput i)
    : SV_Target
{
    View* view = pc.view;
    LavaMaterial* m = pc.material;
    LavaParams water = m->params;
    float4* env = pc.env;
    if (view->color_grading.exposure > 0.5 || view->exposure > 0.1) {
        return float4(0.0);
    }
    float time = pc.globals->time;
    float2 uv = i.world_position.xz * water.tex_scale_dir.xy;
    float2 scroll = water.tex_scale_dir.zw * water.scroll_time.x * time;
    float3 tangent = normalize(float3(water.tex_scale_dir.z, 0.0, water.tex_scale_dir.w));
    if (water.scroll_time.y > 0.5) {
        uv = i.uv;
        scroll = float2(0.0, water.scroll_time.x * time);
        tangent = float3(i.uv_b.x, 0.0, i.uv_b.y);
    }
    float h = g_tex2d[m->noise].Sample(g_samplers[m->smp[0]], uv + time * float2(0.0025, 0.00125)).r;
    float melt = h * (water.surface.y - 10.0) * i.color.r * 0.0020202;
    float wa = time * 0.5 + h * 30.0;
    float wb = time * 0.125 + h * 30.0;
    float2 ash_uv = uv + scroll + float2(sin(wb), cos(wb)) * 0.0006;
    float2 lava_uv = uv + scroll * 1.2 + float2(sin(wa), cos(wa)) * 0.003;
    float4 ash = g_tex2d[m->ash].Sample(g_samplers[m->smp[3]], ash_uv);
    float3 ash_n = g_tex2d[m->ash_normal].Sample(g_samplers[m->smp[4]], ash_uv).xyz;
    float3 lava = g_tex2d[m->lava].Sample(g_samplers[m->smp[1]], lava_uv).rgb;
    float3 lava_n = g_tex2d[m->lava_normal].Sample(g_samplers[m->smp[2]], lava_uv).xyz;
    float k = (melt - ash.a) * 10.0;
    float rim = saturate(ash.a - h) * ash.a * 0.15;
    float3 albedo = ash.rgb;
    float3 nmap = ash_n;
    float q = melt / max(ash.a, 1e-6);
    float heat = q * q * q + rim;
    float shade = 1.0;
    if (melt > ash.a + 0.1) {
        albedo = lava;
        nmap = lava_n;
        heat = 0.0;
        shade = 0.0;
    } else if (melt > ash.a) {
        albedo = lerp(ash.rgb, lava, k);
        nmap = lerp(ash_n, lava_n, k);
        heat = 1.0 - k * k * k + rim;
        shade = 1.0 - k;
    }
    shade = shade + 0.2;
    float3 b = nmap * 2.0 - 1.0;
    float3 bitangent = float3(-tangent.z, 0.0, tangent.x);
    float3 n = normalize(b.x * tangent + b.y * bitangent + b.z * water.surface.x * float3(0.0, 1.0, 0.0));
    float ndl = max(dot(n, env[0].xyz), 0.0);
    float3 sun = select(env[0].w > 0.5, env[1].rgb, float3(0.0));
    float3 light = sun * ndl + max(env[3].rgb, float3(0.5, 0.4, 0.4));
    float3 rgb = albedo * (1.0 + shade * (light - 1.0)) + float3(heat * 0.35, 0.0, 0.0);
    return float4(saturate(rgb), i.color.a);
}
