// The port's water surface (gfx layer): a port of waterbasic.ssh basePS's surface/fresnel half
// on the gfx view/mesh modules, gamma-space. The type's animated NoiseTexture target
// scrolls with its direction.
// Vertex colour: r = depth opacity, a = painted block / path alpha (crate::water's mesh builder).
import anvil_bindless;
import anvil_view;
import anvil_mesh;

struct WaterParams {
    float4 surface;        // x bump-vs-up weight, y spec power, z lighting blend
    float4 water_color;
    float4 tex_scale_dir;  // xy textureScale, zw textureDirection (cos, sin)
    float4 scroll_time;    // x textureScroll, y 1 = a path, z unused, w 1 = normalMap
};

// Per water material (persistent buffer). `noise` is the type's NoiseTexture target (repeat, bilinear): normalMap = 1
// the converted bump (rg), normalMap = 0 the raw composite height (r). `sky` is a cube view.
struct WaterMaterial {
    WaterParams params;
    uint noise;
    uint sky;
    uint noise_smp;
    uint sky_smp;
};

struct WaterPush {
    View* view;
    Globals* globals;
    DrawData* draws;
    float4* env;
    WaterMaterial* material;
    uint reflection;
    uint reflection_smp;
};

[[vk::push_constant]] ConstantBuffer<WaterPush> pc;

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

float2 sample_bump(float2 uv)
{
    WaterMaterial* m = pc.material;
    float2 b = g_tex2d[m->noise].Sample(g_samplers[m->noise_smp], uv).rg;
    if (m->params.scroll_time.w < 0.5) {
        b = float2(b.r * 2.0 - 1.0);
    }
    return b;
}

[shader("fragment")]
float4 fragment(VertexOutput i)
    : SV_Target
{
    View* view = pc.view;
    WaterParams water = pc.material->params;
    float4* env = pc.env;
    // No glow for water: neither the doll views (grading exposure) nor the glow camera
    // (view.exposure, ev100 0 -> 0.83) draw it.
    if (view->color_grading.exposure > 0.5 || view->exposure > 0.1) {
        return float4(0.0);
    }
    float time = pc.globals->time;
    float3 p = i.world_position.xyz;
    float2 dir = water.tex_scale_dir.zw;
    float2 uv = p.xz * water.tex_scale_dir.xy + dir * water.scroll_time.x * time;
    if (water.scroll_time.y > 0.5) {
        dir = i.uv_b;
        uv = i.uv + float2(0.0, water.scroll_time.x * time);
    }
    float2 b = sample_bump(uv);
    float3 tangent = float3(dir.x, 0.0, dir.y);
    float3 bitangent = float3(-dir.y, 0.0, dir.x);
    float3 n = normalize(b.x * tangent + b.y * bitangent + water.surface.x * float3(0.0, 1.0, 0.0));
    float3 v = normalize(view->world_position.xyz - p);
    float f = 1.0 - dot(n, v);
    // Depth-based edge fade: the vertex's depth opacity (the CPU's depthParams lerp over the
    // water depth) -- shallow water turns transparent, fresnel keeps the grazing-angle sheen.
    float alpha = f * f + (1.0 - f * f) * i.color.r;
    float3 r = reflect(-v, n);
    float3 light_dir = env[0].xyz;
    float spec = exp2(log2(max(saturate(dot(r, light_dir)), 1e-8)) * water.surface.y);
    alpha = alpha + spec;
    // Reflection target is transparent where the mirrored scene drew nothing.
    float3 sky = g_tex_cube[pc.material->sky].Sample(g_samplers[pc.material->sky_smp], r).rgb;
    float2 screen_uv = (i.position.xy - view->viewport.xy) / view->viewport.zw;
    float2 bump01 = b * 0.5 + float2(0.5);
    float4 scene = g_tex2d[pc.reflection].Sample(
        g_samplers[pc.reflection_smp], screen_uv + (bump01 - float2(0.5, 0.55)) * 0.25 / water.surface.x);
    float3 c_refl = lerp(sky * water.water_color.rgb + float3(spec), scene.rgb, min(scene.a * 1.5, 0.75));
    // AddSceneLight skips a near-black sun (gd_world's env[0].w gate).
    float3 sun = select(env[0].w > 0.5, env[1].rgb, float3(0.0));
    float3 lit = sun * light_dir.y + env[2].rgb;
    float3 rgb = lerp(water.water_color.rgb, c_refl * lit, water.surface.z);
    return float4(saturate(rgb), clamp(alpha * i.color.a, 0.0, 1.0));
}
