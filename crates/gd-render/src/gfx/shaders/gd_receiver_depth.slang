// The sun receiver body's far bound (gfx/receiver_depth.rs, feature `receiver-depth-compute`): the minimum non-zero
// depth (reverse Z: the farthest receiver) of each 16x16 block of the scene depth, 0 = nothing drawn there. One
// workgroup per block: its 256 threads take the minimum of their texel in a groupshared word (positive floats order
// like their bits), and the first thread stores the half-precision result as the low half of the block's output word
// (the layout of the Rg16Float texel the raster passes produce; the high half stays 0). Blocks are row-major,
// `pc.blocks_x` per row.
import anvil_bindless;

struct ReceiverDepthPush {
    uint* out;
    uint depth;
    uint blocks_x;
};

[[vk::push_constant]] ConstantBuffer<ReceiverDepthPush> pc;

static const uint NONE = 0xFFFFFFFFu;

groupshared uint block_min;

[shader("compute")]
[numthreads(16, 16, 1)]
void receiver_depth(uint3 block : SV_GroupID, uint3 local : SV_GroupThreadID, uint index : SV_GroupIndex)
{
    if (index == 0u) {
        block_min = NONE;
    }
    GroupMemoryBarrierWithGroupSync();
    uint2 p = block.xy * 16u + local.xy;
    uint2 size = dims2d(g_tex2d[pc.depth]);
    if (p.x < size.x && p.y < size.y) {
        float d = g_tex2d[pc.depth].Load(int3(int2(p), 0)).r;
        if (d > 0.0) {
            InterlockedMin(block_min, asuint(d));
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (index == 0u) {
        pc.out[block.y * pc.blocks_x + block.x] = block_min == NONE ? 0u : f32tof16(asfloat(block_min));
    }
}
