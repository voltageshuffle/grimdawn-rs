// WaterRipple.ssh: one instanced quad per live CPU-simulated ripple.
import anvil_bindless;
import anvil_view;

struct RipplePush {
    View* view;
    // Header vec4 (x = ripple count as u32 bits), then two vec4s per ripple: [centre], [dir.xy, alpha].
    float4* ripples;
    // x = shade strength.
    float4 params;
    uint tex;
    uint smp;
    uint _pad0;
    uint _pad1;
};
[[vk::push_constant]] ConstantBuffer<RipplePush> pc;

struct Out {
    float4 clip : SV_Position;
    float2 uv : TEXCOORD0;
    float alpha : TEXCOORD1;
};

static const float2 CORNERS[6] = {
    float2(0.0, 0.0), float2(1.0, 0.0), float2(1.0, 1.0),
    float2(0.0, 0.0), float2(1.0, 1.0), float2(0.0, 1.0),
};

[shader("vertex")]
Out vertex(uint vertex : SV_VulkanVertexID, uint instance : SV_VulkanInstanceID)
{
    float2 uv = CORNERS[vertex];
    float4 c = pc.ripples[1u + instance * 2u];
    float4 d = pc.ripples[2u + instance * 2u];
    float3 r = float3(d.x, 0.0, d.y);
    float3 q = float3(-d.y, 0.0, d.x);
    Out o;
    o.clip = mul(pc.view->clip_from_world, float4(c.xyz + r * (uv.x * 2.0 - 1.0) + q * (uv.y * 2.0 - 1.0), 1.0));
    o.uv = uv;
    o.alpha = d.z;
    return o;
}

[shader("fragment")]
float4 fragment(Out i)
    : SV_Target0
{
    float4 t = g_tex2d[pc.tex].Sample(g_samplers[pc.smp], i.uv);
    float shade = 0.5 + 0.5 * pc.params.x * (2.0 * t.g - 1.0);
    return float4(float3(shade), t.a * i.alpha);
}
