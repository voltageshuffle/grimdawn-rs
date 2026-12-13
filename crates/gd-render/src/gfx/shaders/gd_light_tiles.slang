// Feature `lights-tiled` (GD_LIGHTS_TILED): the main view's point lights per screen tile (gfx/light_tiles.rs builds
// them on the host). A draw's light mask (the env lights whose sphere meets its bounds) is ANDed with its fragment's
// tile mask before the light loop, so a big draw walks only the lights that reach the tile.
//
// The tile masks are a uint2 array (bit i of the 64-bit pair = env light i), row-major, y down like SV_Position.
// Their address and grid shape ride in env[4] = (limit, address low, address high, shape), the integers' bits stored
// in the floats; shape = log2 of the tile edge in pixels << 24 | tiles per row. Address 0: no light this frame, the
// masks do not exist. Only the main view's fragment shaders call this: the offscreen (GD_DOLL), reflected and glow
// views have no point lights or return before them.
#if defined(GD_LIGHTS_TILED)
uint2 tile_lights(float4* env, float4 frag, uint2 lights)
{
    // Both tests are uniform per draw (the mask is flat, the header is shared): nothing is fetched for a draw no
    // light reaches.
    if (all(lights == 0u)) {
        return lights;
    }
    uint4 head = asuint(env[4]);
    if ((head.y | head.z) == 0u) {
        return lights;
    }
    uint2* tiles = (uint2*)(uint64_t(head.y) | (uint64_t(head.z) << 32));
    uint2 tile = uint2(frag.xy) >> (head.w >> 24);
    return lights & tiles[tile.y * (head.w & 0xFFFFFFu) + tile.x];
}
#endif
