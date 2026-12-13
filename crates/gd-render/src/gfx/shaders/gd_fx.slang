// The port's FX drawer: the engine's particle billboards (particleadditive / particlecombine) on
// the gfx view module, gamma-space, raw UNORM sampling. The beams / lightning / trails
// ribbons share the fragment path (trailadditive / trailcombine = texture x vertex colour).
//
// The vertex port of particle.wesl: the game builds the billboard in object space,
// C = camera direction (or +Y with orientVertically), A = D' x C (or +X), B = normalize(A x C),
//   U = B·sin θ − Â·cos θ,  V = (B·sin(θ+1.57) − Â·cos(θ+1.57))·(1 + stretch·speed)
//   pos = centre + (U·(u−½) + V·(v−½))·2·size
// with D' = D through the inverse object rotation (three dp3 of particle*.ssh's vertex D with
// the invObjectToWorldMatrix rows). Slots past the buffer header's count collapse to a point.
//
// PORT: soft edges — the soft fragment entry fades against the scene depth over params.w view metres (the engine's
// soft particles). The pass holds its depth attachment read-only, so the shader samples it in place.
//
// Everything constant over a draw (the uv scroll, the texture / sampler, the soft distance, the view's depth solve,
// the doll / glow view skip) is resolved per vertex and reaches the fragment flat: the fill-bound particle pass then
// does one texture tap (and the soft depth load) per pixel and no record loads (3.7 → 3.2 ms in a fire field).
import anvil_bindless;
import anvil_view;

struct FxRecord {
    float4x4 world_from_local;
    // x = orientVertically (bools[10]), y = uv scroll u/s, z = uv scroll v/s,
    // w = soft-edge fade distance in view metres.
    float4 params;
    // Header vec4 (x = particle count as u32 bits), then 4 vec4 per particle:
    // [centre, half-size], [dir, stretch], [rotation, speed, frame, 0], [colour]. Ribbons: null (the mesh entries never read it).
    float4* particles;
    uint tex;
    uint smp;
};

struct FxPush {
    View* view;
    Globals* globals;
    FxRecord* draws;
    // The scene depth (reverse Z: near->1, far->0), for the soft-edge fade.
    uint scene_depth;
    // `fx-instanced-quads`: the record a billboard strip draw reads (its instances are the particles).
    uint record;
};
[[vk::push_constant]] ConstantBuffer<FxPush> pc;

struct Vertex {
    [[vk::location(0)]] float3 position;
    // x = particle index, y = corner 0..3 (the mesh positions are all zero).
    [[vk::location(2)]] float2 slot;
};

struct Out {
    float4 clip : SV_Position;
    // The texture uv with the record's scroll applied (linear: the same per pixel as scrolling there).
    float2 uv : TEXCOORD0;
    float4 color : TEXCOORD1;
    nointerpolation uint layer : TEXCOORD2;
    float view_z : TEXCOORD3;
    // The draw's texture and sampler (bindless indices).
    nointerpolation uint2 tex : TEXCOORD4;
    // Soft: the fade distance (view metres) and the view's depth solve: scene_z = (z3 - d·w3) / (z2 - d·w2) as
    // (z2, w2, z3, w3) of clip_from_view's columns 2 and 3.
    nointerpolation float soft : TEXCOORD5;
    nointerpolation float4 solve : TEXCOORD6;
};

/// A vertex of no fragments: doll / glow views draw no particles (marked by exposure, as in gd_world), and the
/// capacity slots past the live count.
Out collapsed()
{
    Out o;
    o.clip = float4(0.0, 0.0, 0.0, 1.0);
    o.uv = float2(0.0);
    o.color = float4(0.0);
    o.layer = 0u;
    o.view_z = 0.0;
    o.tex = uint2(0u);
    o.soft = 0.0;
    o.solve = float4(0.0);
    return o;
}

// The billboard of particle `index` of record `d`, corner `uv` ((0,0) (1,0) (1,1) (0,1) of the quad).
Out billboard(FxRecord d, uint index, float2 uv)
{
    Out o;
    uint base = 1u + index * 4u;
    float4 p0 = d.particles[base];
    float4 p1 = d.particles[base + 1u];
    float4 p2 = d.particles[base + 2u];
    float4x4 m = d.world_from_local;
    float3x3 rot = float3x3(m);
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
    o.view_z = -mul(pc.view->view_from_world, world).z;
    o.uv = uv + d.params.yz * pc.globals->time;
    o.color = d.particles[base + 3u];
    o.layer = uint(p2.z);
    o.tex = uint2(d.tex, d.smp);
    o.soft = max(d.params.w, 1e-3);
    float4x4 proj = pc.view->clip_from_view;
    o.solve = float4(col(proj, 2).zw, col(proj, 3).zw);
    return o;
}

#if defined(GD_FX_INSTANCED)
// `fx-instanced-quads`: one instanced 4-vertex triangle strip per emitter, no vertex or index buffer. The instance is
// the particle, the vertex id the corner (0,0) (1,0) (0,1) (1,1), and the draw's record comes from `pc.record`. Only
// live particles are instanced; the view test is the doll / glow skip.
[shader("vertex")]
Out vertex(uint corner : SV_VulkanVertexID, uint index : SV_VulkanInstanceID)
{
    if (pc.view->rig.on > 0.5) {
        return collapsed();
    }
    return billboard(pc.draws[pc.record], index, float2(float(corner & 1u), float(corner >> 1u)));
}
#else
[shader("vertex")]
Out vertex(Vertex v, uint instance : SV_VulkanInstanceID)
{
    FxRecord d = pc.draws[instance];
    uint index = uint(v.slot.x);
    // Particles are forward-drawn after the opaque passes and are not part of the G-buffer glow:
    // the port's doll/glow views skip them.
    if (index >= asuint(d.particles[0].x) || pc.view->rig.on > 0.5) {
        return collapsed();
    }
    uint corner = uint(v.slot.y);
    return billboard(d, index, float2(float(corner == 1u || corner == 2u), float(corner >= 2u)));
}
#endif

// PS: texture (emissive scroll) x particle colour, blended on the gamma-space target.
[shader("fragment")]
float4 fragment(Out i)
    : SV_Target0
{
    float4 c = g_tex2d_array[i.tex.x].Sample(g_samplers[i.tex.y], float3(i.uv, float(i.layer))) * i.color;
    // Both blends weigh the colour by its alpha (SrcAlpha/One, SrcAlpha/InvSrcAlpha): a fragment
    // below 1/1024 changes no 8-bit channel, so it is dropped before the blend.
    if (c.a < 1.0 / 1024.0) {
        discard;
    }
    return c;
}

// The soft-edge fragment: like `fragment`, fading over the scene depth behind the pixel.
[shader("fragment")]
float4 fragment_soft(Out i)
    : SV_Target0
{
    float4 c = g_tex2d_array[i.tex.x].Sample(g_samplers[i.tex.y], float3(i.uv, float(i.layer))) * i.color;
    Texture2D depth = g_tex2d[pc.scene_depth];
    int2 size = int2(dims2d(depth));
    int2 px = int2(clamp(i.clip.xy, float2(0.0), float2(size) - float2(1.0)));
    // Solve for forward view-space distance. Infinite-far clear depth has no finite
    // solution and leaves the particle unfaded.
    float sd = depth.Load(int3(px, 0)).r;
    float denominator = i.solve.x - sd * i.solve.y;
    if (abs(denominator) > 1e-8) {
        float scene_z = (i.solve.z - sd * i.solve.w) / denominator;
        c.a *= saturate((scene_z - i.view_z) / i.soft);
    }
    if (c.a < 1.0 / 1024.0) {
        discard;
    }
    return c;
}

struct MeshVertex {
    [[vk::location(0)]] float3 position;
    [[vk::location(2)]] float2 uv;
    [[vk::location(5)]] float4 color;
};

struct MeshOut {
    float4 clip : SV_Position;
    float2 uv : TEXCOORD0;
    float4 color : TEXCOORD1;
    nointerpolation uint draw : TEXCOORD2;
};

// The ribbon path (beams / lightning / trails): the CPU mesh carries the ribbon's uv (the scroll
// baked into v) and colour (endAlpha at the ends); texture x colour, additive or alpha blended.
[shader("vertex")]
MeshOut mesh_vertex(MeshVertex v, uint instance : SV_VulkanInstanceID)
{
    float4 world = mul(pc.draws[instance].world_from_local, float4(v.position, 1.0));
    MeshOut o;
    o.clip = position_world_to_clip(pc.view, world.xyz);
    o.uv = v.uv;
    o.color = v.color;
    o.draw = instance;
    return o;
}

[shader("fragment")]
float4 mesh_fragment(MeshOut i)
    : SV_Target0
{
    if (pc.view->rig.on > 0.5) {
        discard;
    }
    FxRecord d = pc.draws[i.draw];
    float2 uv = i.uv + d.params.yz * pc.globals->time;
    float4 c = g_tex2d_array[d.tex].Sample(g_samplers[d.smp], float3(uv, 0.0)) * i.color;
    if (c.a < 1.0 / 1024.0) {
        discard;
    }
    return c;
}
