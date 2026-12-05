// The particledistort* emitters on the gfx layer (GD_DISTORT):
// drawn after the scene over a copy of the finished frame, blend One / Zero, alpha
// write off. The billboard vertex is gd_fx's (particle*.ssh); psDistort:
//   t = tex(uv), a = t.a·c.a, discard a < 0.01; k = 1 + a·(2·c.b² − ½);
//   p = (corner − centre)/k + centre (clip xyw);
//   suv = (p.x/p.w, −p.y/p.w)·½ + ½ + (2·c.rg − 1)·a·screenTextureScale·16;
//   rgb = lerp(1, t.rgb, a)·screen(suv) (particledistortadditive: t.rgb + screen).
import anvil_bindless;
import anvil_view;

struct DistortParticleDraw {
    float4x4 world_from_local;
    // x = orientVertically (bools[10]), y = screenTextureScale (1/512),
    // z 1 = particledistortadditive, w unused.
    float4 params;
    // Header float4 (x = particle count as uint bits), then 4 float4 per particle.
    float4* particles;
    uint tex;
    uint smp;
};

struct DistortPush {
    View* view;
    Globals* globals;
    DistortParticleDraw* draws;
    uint* material;
    // The frame copy (RenderPostObjects' UpdateFrameBufferCopy).
    uint frame;
    uint frame_smp;
};

[[vk::push_constant]] ConstantBuffer<DistortPush> pc;

struct Vertex {
    [[vk::location(0)]] float3 position;
    // x = particle index, y = corner 0..3 (the mesh positions are all zero).
    [[vk::location(2)]] float2 slot;
};

struct Out {
    float4 clip : SV_Position;
    float2 uv : TEXCOORD0;
    float4 color : TEXCOORD1;
    nointerpolation uint layer : TEXCOORD2;
    // The draw's record index (the fragment stage reads params and texture from it).
    nointerpolation uint draw : TEXCOORD3;
    float4 centre : TEXCOORD4;
    float4 corner : TEXCOORD5;
};

[shader("vertex")]
Out vertex(Vertex v, uint instance : SV_VulkanInstanceID)
{
    DistortParticleDraw d = pc.draws[instance];
    float4* particles = d.particles;
    uint index = uint(v.slot.x);
    Out o = (Out)0;
    o.centre = float4(0.0, 0.0, 0.0, 1.0);
    o.corner = float4(0.0, 0.0, 0.0, 1.0);
    o.clip = float4(0.0, 0.0, 0.0, 1.0);
    o.draw = instance;
    if (index >= asuint(particles[0].x)) {
        // Unused slot of the capacity-sized mesh: collapse to a point.
        return o;
    }
    uint base = 1u + index * 4u;
    float4 p0 = particles[base];
    float4 p1 = particles[base + 1u];
    float4 p2 = particles[base + 2u];
    uint corner = uint(v.slot.y);
    float2 uv = float2(float(corner == 1u || corner == 2u), float(corner >= 2u));
    float4x4 m = d.world_from_local;
    float3x3 rot = transpose(float3x3(col(m, 0).xyz, col(m, 1).xyz, col(m, 2).xyz));
    // Camera forward in object space (invObjectToWorldMatrix · cameraDirection).
    float3 fwd = -col(pc.view->world_from_view, 2).xyz;
    float3 c0 = normalize(mul(transpose(rot), fwd));
    float ov = d.params.x;
    float ow = 1.0 - ov;
    float3 c = c0 * ow + float3(0.0, 1.0, 0.0) * ov;
    float3 dd = mul(transpose(rot), p1.xyz);
    float3 a = cross(dd, c) * ow + float3(1.0, 0.0, 0.0) * ov;
    float3 b = normalize(cross(a, c));
    float3 an = normalize(a);
    float th = p2.x;
    float3 vax = (b * sin(th + 1.57) - an * cos(th + 1.57)) * (p1.w * p2.y + 1.0) * (uv.y - 0.5);
    float3 uax = (b * sin(th) - an * cos(th)) * (uv.x - 0.5);
    float s2 = p0.w + p0.w;
    float3 p = p0.xyz + uax * s2 + vax * s2;
    float4 world = mul(m, float4(p, 1.0));
    o.clip = position_world_to_clip(pc.view, world.xyz);
    o.corner = o.clip;
    o.centre = position_world_to_clip(pc.view, mul(m, float4(p0.xyz, 1.0)).xyz);
    o.uv = uv;
    o.color = particles[base + 3u];
    o.layer = uint(p2.z);
    return o;
}

[shader("fragment")]
float4 fragment(Out i)
{
    DistortParticleDraw d = pc.draws[i.draw];
    float4 t = g_tex2d_array[d.tex].Sample(g_samplers[d.smp], float3(i.uv, float(i.layer)));
    float a = t.a * i.color.a;
    if (a < 0.01) {
        discard;
    }
    float k = a * (2.0 * i.color.b * i.color.b - 0.5) + 1.0;
    float3 p = (i.corner.xyw - i.centre.xyw) / k + i.centre.xyw;
    float2 off = (i.color.rg * 2.0 - float2(1.0)) * a * d.params.y * 16.0;
    float2 suv = float2(p.x / p.z, -p.y / p.z) * 0.5 + float2(0.5) + off;
    float3 screen = g_tex2d[pc.frame].SampleLevel(g_samplers[pc.frame_smp], suv, 0.0).rgb;
    if (d.params.z > 0.5) {
        return float4(t.rgb + screen, a);
    }
    return float4(lerp(float3(1.0), t.rgb, a) * screen, a);
}
