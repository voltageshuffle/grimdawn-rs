// Weather billboards and CPU-built beam, lightning and trail ribbons. Textures are sampled
// in gamma space; the weather buffer stores a count followed by three vec4s per particle.
import anvil_bindless;
import anvil_view;

// One draw's record in the frame arena (its index is the draw's firstInstance).
struct WeatherDraw {
    float4x4 world_from_local;
    // x: directional weather
    float4 flags;
    float4 tint;
    // Weather: a count header (x = count as u32 bits) then three vec4s per particle; ribbons: null (never read).
    float4* particles;
    // The image's layer-0 2D view.
    uint image;
    uint smp;
};

struct WeatherPush {
    View* view;
    WeatherDraw* draws;
    // The opaque scene-depth copy, for the soft fragment entry.
    uint scene_depth;
    uint _pad;
};
[[vk::push_constant]] ConstantBuffer<WeatherPush> pc;

struct Input {
    [[vk::location(0)]] float3 position;
    [[vk::location(2)]] float2 uv;
    [[vk::location(5)]] float4 color;
};

struct Output {
    float4 clip : SV_Position;
    float2 uv : TEXCOORD0;
    float4 color : TEXCOORD1;
    float view_z : TEXCOORD2;
    nointerpolation uint draw : TEXCOORD3;
};

float3 safe_unit(float3 v, float3 fallback)
{
    if (dot(v, v) < 1e-10) {
        return fallback;
    }
    return normalize(v);
}

[shader("vertex")]
Output weather_vertex(Input i, uint instance : SV_VulkanInstanceID)
{
    WeatherDraw d = pc.draws[instance];
    uint index = uint(i.uv.x);
    Output o;
    o.draw = instance;
    if (index >= asuint(d.particles[0].x)) {
        o.clip = float4(0.0, 0.0, 0.0, 1.0);
        o.uv = float2(0.0);
        o.color = float4(0.0);
        o.view_z = 0.0;
        return o;
    }
    uint base = 1u + index * 3u;
    float4 centre = d.particles[base];
    float4 velocity_spin = d.particles[base + 1u];
    uint corner = uint(i.uv.y);
    float2 uv = float2(select(corner == 1u || corner == 2u, 1.0, 0.0), select(corner >= 2u, 1.0, 0.0));
    float3 camera_dir = safe_unit(pc.view->world_position.xyz - centre.xyz, float3(0.0, 1.0, 0.0));
    float3 up = float3(0.0, 1.0, 0.0);
    float3 side = safe_unit(cross(up, camera_dir), float3(1.0, 0.0, 0.0));
    if (d.flags.x > 0.5) {
        up = safe_unit(velocity_spin.xyz, up);
        side = safe_unit(cross(up, camera_dir), side);
    } else {
        float c = cos(velocity_spin.w);
        float s = sin(velocity_spin.w);
        float3 original_side = side;
        side = original_side * c + up * s;
        up = up * c - original_side * s;
    }
    float3 world = centre.xyz + (side * (uv.x - 0.5) + up * (uv.y - 0.5)) * centre.w;
    o.clip = position_world_to_clip(pc.view, world);
    o.view_z = -mul(pc.view->view_from_world, float4(world, 1.0)).z;
    o.uv = uv;
    o.color = d.particles[base + 2u];
    return o;
}

[shader("vertex")]
Output ribbon_vertex(Input i, uint instance : SV_VulkanInstanceID)
{
    WeatherDraw d = pc.draws[instance];
    float4 world = mul(d.world_from_local, float4(i.position, 1.0));
    Output o;
    o.clip = position_world_to_clip(pc.view, world.xyz);
    o.view_z = -mul(pc.view->view_from_world, world).z;
    o.uv = i.uv;
    o.color = i.color * d.tint;
    o.draw = instance;
    return o;
}

[shader("fragment")]
float4 fragment(Output i)
    : SV_Target0
{
    WeatherDraw d = pc.draws[i.draw];
    float4 color = g_tex2d[d.image].Sample(g_samplers[d.smp], i.uv) * i.color;
    if (color.a < 1.0 / 1024.0) {
        discard;
    }
    return color;
}

[shader("fragment")]
float4 fragment_soft(Output i)
    : SV_Target0
{
    WeatherDraw d = pc.draws[i.draw];
    float4 color = g_tex2d[d.image].Sample(g_samplers[d.smp], i.uv) * i.color;
    Texture2D depth = g_tex2d[pc.scene_depth];
    int2 size = int2(dims2d(depth));
    int2 pixel = int2(clamp(i.clip.xy, float2(0.0), float2(size - int2(1))));
    float sd = depth.Load(int3(pixel, 0)).r;
    float4x4 p = pc.view->clip_from_view;
    float4 p2 = col(p, 2);
    float4 p3 = col(p, 3);
    float denominator = p2.z - sd * p2.w;
    if (abs(denominator) > 1e-8) {
        float scene_z = (p3.z - sd * p3.w) / denominator;
        color.a *= saturate((scene_z - i.view_z) / 0.5);
    }
    if (color.a < 1.0 / 1024.0) {
        discard;
    }
    return color;
}
