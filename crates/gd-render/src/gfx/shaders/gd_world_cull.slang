// The world pass's GPU culling (feature `world-gpu-driven`, gfx/world.rs): one thread per draw record, in draw order.
//
// A record that belongs to an indirect batch (`CullRecord.batch`, the opaque draws) is tested against the main
// view's frustum; a visible one claims the next instance of its batch's draw command (`instance_count`, zeroed by
// the host each frame) and its `DrawData` and light mask are copied to that instance's slot, which starts at the
// batch's `first_instance`. The vertex shader then reads `draws[instance]` exactly as without culling, the compacted
// slots being the instances. Every other record is copied to its own slot unchanged.
//
// The instance order inside a batch follows the threads' atomic order: it is not stable from frame to frame.
import anvil_view;
import anvil_mesh;

// One record's culling input (gfx/world.rs `CullRecord`): its local box grown like the CPU test, and its batch.
struct CullRecord {
    float3 center;
    // The record's batch (its command index), or `NO_BATCH`: copied to its own slot untested.
    uint batch;
    // The box's half extents; a negative x is a draw without bounds (always visible).
    float3 half_extents;
    // The batch's first slot (`first_instance`).
    uint first;
};

// `VkDrawIndexedIndirectCommand`; the host fills all but `instance_count`.
struct DrawCommand {
    uint index_count;
    uint instance_count;
    uint first_index;
    int vertex_offset;
    uint first_instance;
};

struct CullPush {
    View* view;
    DrawData* draws_in;
    uint2* masks_in;
    CullRecord* records;
    DrawData* draws_out;
    uint2* masks_out;
    DrawCommand* commands;
    uint count;
    uint _pad;
};

[[vk::push_constant]] ConstantBuffer<CullPush> pc;

static const uint NO_BATCH = 0xffffffffu;

// Whether the oriented box (`center` ± `half_extents` placed by `world_from_local`) touches the frustum: the
// projected radius of the box on each plane normal (`Σ |n · axis| · half`), as `Frustum::intersects_obb`.
bool in_frustum(float4x4 world_from_local, CullRecord r)
{
    float3 a0 = col(world_from_local, 0).xyz;
    float3 a1 = col(world_from_local, 1).xyz;
    float3 a2 = col(world_from_local, 2).xyz;
    float3 c = a0 * r.center.x + a1 * r.center.y + a2 * r.center.z + col(world_from_local, 3).xyz;
    for (uint i = 0u; i < 6u; i = i + 1u) {
        float4 plane = pc.view->frustum[i];
        float reach = abs(dot(plane.xyz, a0)) * r.half_extents.x
            + abs(dot(plane.xyz, a1)) * r.half_extents.y
            + abs(dot(plane.xyz, a2)) * r.half_extents.z;
        if (dot(plane.xyz, c) + plane.w + reach < 0.0) {
            return false;
        }
    }
    return true;
}

[shader("compute")]
[numthreads(64, 1, 1)]
void cull(uint3 id : SV_DispatchThreadID)
{
    uint i = id.x;
    if (i >= pc.count) {
        return;
    }
    CullRecord r = pc.records[i];
    if (r.batch == NO_BATCH) {
        pc.draws_out[i] = pc.draws_in[i];
        pc.masks_out[i] = pc.masks_in[i];
        return;
    }
    DrawData d = pc.draws_in[i];
    if (r.half_extents.x >= 0.0 && !in_frustum(d.world_from_local, r)) {
        return;
    }
    uint k;
    InterlockedAdd(pc.commands[r.batch].instance_count, 1u, k);
    pc.draws_out[r.first + k] = d;
    pc.masks_out[r.first + k] = pc.masks_in[i];
}
