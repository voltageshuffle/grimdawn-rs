//! World geometry a projectile collides with.
//!
//! Game.dll: a projectile is a physics entity; contact with level objects (their physics
//! meshes) or terrain (`Terrain::GetIntersection`) reaches
//! `ProjectileFireballLike::CollisionCallback`. Contact with anything but another projectile
//! is a "miss": `ProjectileStop` (state 3), no damage; the next update explodes only with
//! `explodeOnMiss`, then deletes it.
//!
//! Which level objects get a body: `Actor::InitialUpdate` simulates static, in-world, part-of-
//! level actors; only `Decoration` records with `!allowPathing` and an empty `description`
//! qualify (`gd_world` picks them). `Actor::PhysicsSetup` mode 1 builds the body from the
//! mesh's physics mesh (`.msh` chunk 2), else from every hit box not named `Visibility` /
//! `Transparency` (so `BlockLOS` boxes are solid too), scaled by the entity scale.
//! Destructibles, fixed items and doors only get nav obstacles.
//!
//! PORT: the game's physics world is Bullet; here a projectile's swept segment is tested against
//! those triangles / boxes and the terrain heightfield. Closed doors' hit boxes also stop
//! projectiles, though Game.dll shows no physics body behind it.
//!
//! PORT: each distinct physics mesh is baked once, when its first object registers ([`BakedMesh`]): its faces
//! de-indexed and a bounding-box tree over them, so a segment tests the few faces near it instead of all.
use crate::prelude::*;
use anvil_scene::assets::{Assets, Handle};
use anvil_scene::math::Affine3A;
use core::ops::ControlFlow;
use gd_formats::msh::{Mesh as Msh, PhysicsMesh};
use gd_game_core::character::mesh_of;
use gd_sim::nav::Obstacle;
use gd_sim::surface::{Ground, NO_SURFACE};

/// The most faces in a leaf of a [`BakedMesh`]'s tree.
const LEAF: usize = 16;
/// What a tree node's box is grown by on every side (m): `seg_tri` may accept a point a rounding error outside its
/// face's box.
const PAD: f32 = 1e-3;

/// A node of a [`BakedMesh`]'s tree, 32 bytes.
#[repr(C)]
struct Node {
    min: Vec3,
    /// A leaf's first entry in [`BakedMesh::leaves`]; an inner node's second child (the first is the next node).
    at: u32,
    max: Vec3,
    /// A leaf's face count; 0: an inner node.
    len: u32,
}

/// A physics mesh (`.msh` chunk 2) laid out for segment tests.
struct BakedMesh {
    /// The bounds of the vertices.
    min: Vec3,
    max: Vec3,
    /// The faces' corners, in file order.
    tris: Vec<[Vec3; 3]>,
    /// Each face's `PhysicsSurface`.
    surfaces: Vec<u32>,
    /// The tree in depth-first order, the root first: every split halves the face count, so it is at most 32 deep.
    nodes: Vec<Node>,
    /// The face indices, grouped by leaf.
    leaves: Vec<u32>,
}

impl BakedMesh {
    fn new(m: &PhysicsMesh) -> Self {
        let tris: Vec<[Vec3; 3]> = m
            .tris
            .iter()
            .map(|t| t.map(|i| Vec3::from(m.verts[i as usize])))
            .collect();
        let mut leaves: Vec<u32> = (0..tris.len() as u32).collect();
        let mut nodes = Vec::with_capacity(2 * tris.len() / LEAF + 1);
        Self::split(&mut nodes, &mut leaves, 0, &tris);
        Self {
            min: m.min.into(),
            max: m.max.into(),
            tris,
            surfaces: m.surfaces.clone(),
            nodes,
            leaves,
        }
    }

    /// Appends the subtree over `faces` (which start at `first` in [`Self::leaves`]): split at the median centre
    /// along the longest axis of the faces' box.
    fn split(nodes: &mut Vec<Node>, faces: &mut [u32], first: u32, tris: &[[Vec3; 3]]) {
        let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for &f in faces.iter() {
            for p in tris[f as usize] {
                (min, max) = (min.min(p), max.max(p));
            }
        }
        let at = nodes.len();
        nodes.push(Node {
            min: min - PAD,
            at: first,
            max: max + PAD,
            len: faces.len() as u32,
        });
        if faces.len() <= LEAF {
            return;
        }
        let size = max - min;
        let axis = if size.x >= size.y && size.x >= size.z {
            0
        } else if size.y >= size.z {
            1
        } else {
            2
        };
        let centre = |f: u32| {
            let t = &tris[f as usize];
            t[0][axis] + t[1][axis] + t[2][axis]
        };
        let mid = faces.len() / 2;
        faces.select_nth_by(mid, |&a, &b| centre(a).total_cmp(&centre(b)));
        let (near, far) = faces.split_at_mut(mid);
        Self::split(nodes, near, first, tris);
        let second = nodes.len() as u32;
        Self::split(nodes, far, first + mid as u32, tris);
        (nodes[at].at, nodes[at].len) = (second, 0);
    }

    /// The first face the mesh-space segment `a → a + d` meets: the segment parameter and the face. Of faces met
    /// at the same parameter the first in file order, as a scan of all faces finds.
    fn seg_hit(&self, a: Vec3, d: Vec3) -> Option<(f32, u32)> {
        self.seg_hit_by(a, d, |_| true)
    }

    /// [`Self::seg_hit`] over the faces `take` passes.
    #[inline]
    fn seg_hit_by(&self, a: Vec3, d: Vec3, take: impl Fn(u32) -> bool) -> Option<(f32, u32)> {
        // An axis the segment runs along: a point outside the slab gives two same-signed huge bounds (a miss),
        // one inside it no bound, without the 0 · ∞ of the true reciprocal.
        let inv = Vec3::select(
            d.abs().cmplt(Vec3::splat(1e-9)),
            Vec3::splat(1e30),
            Vec3::ONE / d,
        );
        // Where the segment enters a node's box, if it does before `best`.
        let enter = |n: &Node, best: f32| {
            let (x, y) = ((n.min - a) * inv, (n.max - a) * inv);
            let t0 = x.min(y).max_element().max(0.0);
            let t1 = x.max(y).min_element().min(best);
            (t0 <= t1).then_some(t0)
        };
        let nodes = &self.nodes[..];
        let mut best = (1.0f32, u32::MAX);
        enter(&nodes[0], best.0)?;
        let mut stack = [0u32; 32];
        let (mut top, mut i) = (0, 0u32);
        loop {
            let n = &nodes[i as usize];
            if n.len != 0 {
                for &f in &self.leaves[n.at as usize..(n.at + n.len) as usize] {
                    if take(f)
                        && let Some(s) = seg_tri(a, d, self.tris[f as usize])
                        && (s < best.0 || (s == best.0 && f < best.1))
                    {
                        best = (s, f);
                    }
                }
            } else {
                // The nearer child first: its hit may rule the other out.
                let (l, r) = (i + 1, n.at);
                match (
                    enter(&nodes[l as usize], best.0),
                    enter(&nodes[r as usize], best.0),
                ) {
                    (Some(x), Some(y)) => {
                        let (near, far) = if x <= y { (l, r) } else { (r, l) };
                        stack[top] = far;
                        top += 1;
                        i = near;
                        continue;
                    }
                    (Some(_), None) => {
                        i = l;
                        continue;
                    }
                    (None, Some(_)) => {
                        i = r;
                        continue;
                    }
                    (None, None) => {}
                }
            }
            loop {
                if top == 0 {
                    return (best.1 != u32::MAX).then_some(best);
                }
                top -= 1;
                i = stack[top];
                if enter(&nodes[i as usize], best.0).is_some() {
                    break;
                }
            }
        }
    }
}

enum Shape {
    Mesh {
        /// Index into [`WorldCollision::physics`].
        mesh: u32,
        inv: Affine3A,
    },
    Boxes(Vec<Obstacle>),
}

struct Instance {
    shape: Shape,
    min: Vec3,
    max: Vec3,
}

impl Instance {
    /// The segment parameter where `a → b` first meets a face of the physics mesh that is not Unwalkable
    /// ([`WorldCollision::ray_hit`]); an object of hit boxes has none.
    fn walkable_hit(&self, physics: &[BakedMesh], a: Vec3, b: Vec3) -> Option<f32> {
        let Shape::Mesh { mesh, inv } = &self.shape else {
            return None;
        };
        let d = b - a;
        if !seg_aabb(a, d, self.min, self.max) {
            return None;
        }
        let m = &physics[*mesh as usize];
        m.seg_hit_by(inv.transform_point3(a), inv.transform_vector3(d), |f| {
            m.surfaces[f as usize] != 0
        })
        .map(|h| h.0)
    }

    /// First contact of the segment `a → b`: the segment parameter, the `PhysicsSurface` and
    /// what was hit. No normal: the callers that only need the hit (`surface_below`, `segment_hit`)
    /// skip the per-face inverse-transpose.
    fn first_hit(
        &self,
        physics: &[BakedMesh],
        a: Vec3,
        b: Vec3,
    ) -> Option<(f32, u32, &'static str)> {
        let d = b - a;
        if !seg_aabb(a, d, self.min, self.max) {
            return None;
        }
        match &self.shape {
            Shape::Mesh { mesh, inv } => {
                let mesh = &physics[*mesh as usize];
                let (la, ld) = (inv.transform_point3(a), inv.transform_vector3(d));
                mesh.seg_hit(la, ld)
                    .map(|(s, f)| (s, mesh.surfaces[f as usize], "object"))
            }
            Shape::Boxes(boxes) => {
                let mut best: Option<f32> = None;
                for o in boxes {
                    if let Some(s) = segment_obstacle(a, b, o)
                        && best.is_none_or(|x| s < x)
                    {
                        best = Some(s);
                    }
                }
                best.map(|s| (s, NO_SURFACE, "object hit box"))
            }
        }
    }

    /// [`Self::first_hit`] with the face's world normal, turned towards `a` (a hit box gives
    /// −(b − a)). The normal is computed once, for the nearest face only.
    fn first_hit_normal(
        &self,
        physics: &[BakedMesh],
        a: Vec3,
        b: Vec3,
    ) -> Option<(f32, u32, &'static str, Vec3)> {
        let d = b - a;
        if !seg_aabb(a, d, self.min, self.max) {
            return None;
        }
        let back = -d.normalize_or(Vec3::NEG_Y);
        match &self.shape {
            Shape::Mesh { mesh, inv } => {
                let mesh = &physics[*mesh as usize];
                let (la, ld) = (inv.transform_point3(a), inv.transform_vector3(d));
                mesh.seg_hit(la, ld).map(|(s, f)| {
                    let (surface, v) = (mesh.surfaces[f as usize], mesh.tris[f as usize]);
                    // Local → world normal: the inverse transpose.
                    let local = (v[1] - v[0]).cross(v[2] - v[0]);
                    let n = Mat3::from(inv.matrix3)
                        .transpose()
                        .mul_vec3(local)
                        .normalize_or(back);
                    let n = if n.dot(back) < 0.0 { -n } else { n };
                    (s, surface, "object", n)
                })
            }
            Shape::Boxes(boxes) => {
                let mut best: Option<f32> = None;
                for o in boxes {
                    if let Some(s) = segment_obstacle(a, b, o)
                        && best.is_none_or(|x| s < x)
                    {
                        best = Some(s);
                    }
                }
                best.map(|s| (s, NO_SURFACE, "object hit box", back))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum MeshKind {
    /// Index into [`WorldCollision::physics`].
    Physics(u32),
    HitBoxes,
    None,
}

/// The bin side (m) of a level's object index.
const BIN: f32 = 8.0;
/// Objects spanning more bins than this per axis go to [`Bins::wide`], always tested.
const MAX_SPAN: i64 = 16;
/// A query covering more bins than this tests every object (in index order) instead.
const MAX_QUERY: i64 = 64;

/// A level's objects with a uniform XZ grid over their world boxes. Candidates are visited in
/// ascending index order, so first-hit ties resolve exactly as a full scan would.
///
/// Filled once per level registration: [`Self::push`] stages objects, [`Self::build`] lays out the grid; queries
/// only read it. The grid is dense over the bins of the non-wide objects, in CSR form: bin `c` (row-major,
/// `c = (z - z0) * w + (x - x0)`) holds `members[starts[c] .. starts[c + 1]]`, ascending. A bin outside it is empty.
#[derive(Default)]
struct Bins {
    items: Vec<Instance>,
    /// Each item's bin range `[x0, x1, z0, z1]` (inclusive), parallel to [`Self::items`].
    spans: Vec<[i64; 4]>,
    /// The grid's first bin (x, z) and its size in bins.
    x0: i64,
    z0: i64,
    w: u32,
    h: u32,
    /// `w * h + 1` offsets into [`Self::members`] (empty while no object is gridded).
    starts: Vec<u32>,
    members: Vec<u32>,
    wide: Vec<u32>,
    /// The world box of the binned objects (meaningless while none is binned).
    lo: Vec3,
    hi: Vec3,
}

fn bin_range(lo: f32, hi: f32) -> (i64, i64) {
    ((lo / BIN).floor() as i64, (hi / BIN).floor() as i64)
}

impl Bins {
    fn new(items: Vec<Instance>) -> Self {
        let mut b = Self::default();
        for ins in items {
            b.push(ins);
        }
        b.build();
        b
    }

    /// Stages an object; it is not found by queries until [`Self::build`].
    fn push(&mut self, ins: Instance) {
        let (x0, x1) = bin_range(ins.min.x, ins.max.x);
        let (z0, z1) = bin_range(ins.min.z, ins.max.z);
        self.spans.push([x0, x1, z0, z1]);
        self.items.push(ins);
    }

    /// Lays out the grid, [`Self::wide`] and the bounds over every pushed object.
    fn build(&mut self) {
        self.wide.clear();
        self.members.clear();
        self.starts.clear();
        let (mut gx0, mut gx1, mut gz0, mut gz1) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
        let mut any = false;
        for (i, (ins, &[x0, x1, z0, z1])) in self.items.iter().zip(&self.spans).enumerate() {
            // An empty box (no solid hit box) is never hit: not binned.
            if !ins.min.cmple(ins.max).all() {
                continue;
            }
            if any {
                (self.lo, self.hi) = (self.lo.min(ins.min), self.hi.max(ins.max));
            } else {
                (self.lo, self.hi) = (ins.min, ins.max);
                any = true;
            }
            if x1 - x0 >= MAX_SPAN || z1 - z0 >= MAX_SPAN {
                self.wide.push(i as u32);
            } else {
                (gx0, gx1) = (gx0.min(x0), gx1.max(x1));
                (gz0, gz1) = (gz0.min(z0), gz1.max(z1));
            }
        }
        if gx0 > gx1 {
            (self.x0, self.z0, self.w, self.h) = (0, 0, 0, 0);
            return;
        }
        let (w, h) = ((gx1 - gx0 + 1) as usize, (gz1 - gz0 + 1) as usize);
        (self.x0, self.z0, self.w, self.h) = (gx0, gz0, w as u32, h as u32);
        let gridded = |ins: &Instance, s: &[i64; 4]| {
            ins.min.cmple(ins.max).all() && s[1] - s[0] < MAX_SPAN && s[3] - s[2] < MAX_SPAN
        };
        // Counts per bin, shifted by one so the prefix sum turns them into each bin's start.
        self.starts.resize(w * h + 1, 0);
        for (ins, s) in self.items.iter().zip(&self.spans) {
            if gridded(ins, s) {
                for z in s[2]..=s[3] {
                    let row = (z - gz0) as usize * w;
                    for x in s[0]..=s[1] {
                        self.starts[row + (x - gx0) as usize + 1] += 1;
                    }
                }
            }
        }
        for c in 1..self.starts.len() {
            self.starts[c] += self.starts[c - 1];
        }
        self.members.resize(self.starts[w * h] as usize, 0);
        // Fill in index order, so every bin's list is ascending; `starts[c]` advances to bin `c`'s end, then is
        // shifted back below.
        for (i, (ins, s)) in self.items.iter().zip(&self.spans).enumerate() {
            if gridded(ins, s) {
                for z in s[2]..=s[3] {
                    let row = (z - gz0) as usize * w;
                    for x in s[0]..=s[1] {
                        let c = row + (x - gx0) as usize;
                        self.members[self.starts[c] as usize] = i as u32;
                        self.starts[c] += 1;
                    }
                }
            }
        }
        self.starts.copy_within(0..w * h, 1);
        self.starts[0] = 0;
    }

    /// The objects in bin (x, z), ascending.
    #[inline]
    fn cell(&self, x: i64, z: i64) -> &[u32] {
        // `wrapping_sub` then unsigned: a bin left of / below the grid compares as past its end.
        let (cx, cz) = (
            x.wrapping_sub(self.x0) as u64,
            z.wrapping_sub(self.z0) as u64,
        );
        if cx >= u64::from(self.w) || cz >= u64::from(self.h) {
            return &[];
        }
        let c = cz as usize * self.w as usize + cx as usize;
        debug_assert!(c + 1 < self.starts.len());
        // SAFETY: `c < w * h` and `starts` has `w * h + 1` entries, each `<= members.len()`, non-decreasing.
        let s = unsafe { *self.starts.get_unchecked(c) } as usize;
        // SAFETY: as above.
        let e = unsafe { *self.starts.get_unchecked(c + 1) } as usize;
        // SAFETY: as above, `s <= e <= members.len()`.
        unsafe { self.members.get_unchecked(s..e) }
    }

    /// Visits (index ascending) every object whose world box may meet the box `min ..= max`.
    fn near(
        &self,
        min: Vec3,
        max: Vec3,
        mut f: impl FnMut(usize, &Instance) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let (x0, x1) = bin_range(min.x, max.x);
        let (z0, z1) = bin_range(min.z, max.z);
        let mut visit = |i: u32| f(i as usize, &self.items[i as usize]);
        if (x1 - x0 + 1).saturating_mul(z1 - z0 + 1) > MAX_QUERY {
            for i in 0..self.items.len() as u32 {
                visit(i)?;
            }
            return ControlFlow::Continue(());
        }
        if x0 == x1 && z0 == z1 {
            // One bin: merge its sorted list with `wide`.
            let cell = self.cell(x0, z0);
            let (mut a, mut b) = (cell.iter().peekable(), self.wide.iter().peekable());
            loop {
                let i = match (a.peek(), b.peek()) {
                    (Some(&&x), Some(&&y)) if x < y => a.next(),
                    (Some(_), None) => a.next(),
                    (_, Some(_)) => b.next(),
                    (None, None) => break,
                };
                visit(*i.unwrap())?;
            }
            return ControlFlow::Continue(());
        }
        // Several bins: their lists and `wide`, sorted. On the stack up to `STACK_IDS` entries; a query over
        // more (dense scenery under a long segment) spills to the heap.
        const STACK_IDS: usize = 256;
        let mut stack = [0u32; STACK_IDS];
        let mut n = 0;
        let mut heap: Vec<u32> = Vec::new();
        let mut add = |list: &[u32]| {
            if heap.is_empty() && n + list.len() <= STACK_IDS {
                stack[n..n + list.len()].copy_from_slice(list);
                n += list.len();
            } else {
                if heap.is_empty() {
                    heap.extend_from_slice(&stack[..n]);
                }
                heap.extend_from_slice(list);
            }
        };
        add(&self.wide);
        for z in z0..=z1 {
            for x in x0..=x1 {
                add(self.cell(x, z));
            }
        }
        let ids = if heap.is_empty() {
            &mut stack[..n]
        } else {
            &mut heap[..]
        };
        ids.unstable_sort();
        let mut last = u32::MAX;
        for &i in ids.iter() {
            // An object in several of the bins is listed once per bin.
            if i != last {
                visit(i)?;
                last = i;
            }
        }
        ControlFlow::Continue(())
    }

    /// The nearest hit of the segment `a → b`: `hit` gives an object's segment parameter, `best` is the nearest
    /// so far (1: none). Walks the bins the segment crosses, nearest first, up to the first that begins past the
    /// nearest hit, without allocating (the cursor's ray runs every frame). An object in several bins is tested in
    /// the first one the segment crosses (the bins of a box that a line crosses are consecutive), the
    /// [`Self::wide`] ones once.
    fn nearest(
        &self,
        a: Vec3,
        b: Vec3,
        mut best: f32,
        mut hit: impl FnMut(&Instance) -> Option<f32>,
    ) -> f32 {
        let d = b - a;
        if (self.members.is_empty() && self.wide.is_empty()) || !seg_aabb(a, d, self.lo, self.hi) {
            return best;
        }
        let mut test = |i: u32, best: &mut f32| {
            if let Some(s) = hit(&self.items[i as usize])
                && s < *best
            {
                *best = s;
            }
        };
        for &i in &self.wide {
            test(i, &mut best);
        }
        let bin = |v: f32| (v / BIN).floor() as i64;
        let (mut x, mut z) = (bin(a.x), bin(a.z));
        let (sx, sz) = (
            if d.x < 0.0 { -1 } else { 1 },
            if d.z < 0.0 { -1 } else { 1 },
        );
        // The segment parameter at which it leaves the current bin along each axis (infinite: never), and one
        // bin's worth of it.
        let leave = |v: f32, d: f32, c: i64, s: i64| {
            if d == 0.0 {
                f32::INFINITY
            } else {
                ((c + i64::from(s > 0)) as f32 * BIN - v) / d
            }
        };
        let (mut tx, mut tz) = (leave(a.x, d.x, x, sx), leave(a.z, d.z, z, sz));
        let (dtx, dtz) = (BIN / d.x.abs(), BIN / d.z.abs());
        let mut prev = (i64::MAX, i64::MAX);
        loop {
            for &i in self.cell(x, z) {
                // SAFETY: every member indexes `items` / `spans`.
                let [x0, x1, z0, z1] = unsafe { *self.spans.get_unchecked(i as usize) };
                if !((x0..=x1).contains(&prev.0) && (z0..=z1).contains(&prev.1)) {
                    test(i, &mut best);
                }
            }
            if tx.min(tz) >= best {
                return best;
            }
            prev = (x, z);
            if tx < tz {
                x += sx;
                tx += dtx;
            } else {
                z += sz;
                tz += dtz;
            }
        }
    }

    /// [`Self::near`] for the segment `a → b`.
    fn along(
        &self,
        a: Vec3,
        b: Vec3,
        f: impl FnMut(usize, &Instance) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        self.near(a.min(b), a.max(b), f)
    }
}

/// The side (cells) of the heightfield blocks of [`LevelCollision::tops`].
const BLOCK: u32 = 8;

/// The highest vertex of each [`BLOCK`]-cell block of a heightfield, its border vertices included, and the blocks
/// across.
fn block_tops(width: u32, height: u32, heights: &[f32]) -> (u32, Vec<f32>) {
    if width < 2 || height < 2 {
        return (0, Vec::new());
    }
    let (bw, bh) = ((width - 1).div_ceil(BLOCK), (height - 1).div_ceil(BLOCK));
    let mut tops = vec![f32::MIN; (bw * bh) as usize];
    for z in 0..height {
        for x in 0..width {
            let h = heights[(z * width + x) as usize];
            // A vertex on a block's border is also the block's before it.
            for bz in z.saturating_sub(1) / BLOCK..=(z / BLOCK).min(bh - 1) {
                for bx in x.saturating_sub(1) / BLOCK..=(x / BLOCK).min(bw - 1) {
                    let top = &mut tops[(bz * bw + bx) as usize];
                    *top = top.max(h);
                }
            }
        }
    }
    (bw, tops)
}

struct LevelCollision {
    origin: Vec3,
    width: u32,
    height: u32,
    heights: Vec<f32>,
    /// [`block_tops`] of the heightfield: what a ray above skips.
    blocks: u32,
    tops: Vec<f32>,
    instances: Bins,
    /// The other scenery objects: only the ground a character stands on.
    floors: Bins,
    /// The `BlockLOS` hit boxes of the level's objects.
    los: Bins,
    /// What its terrain and water are made of.
    ground: Option<Ground>,
}

#[derive(Default)]
pub struct WorldCollision {
    /// Ordered by level index: overlapping levels resolve deterministically.
    levels: Vec<(usize, LevelCollision)>,
    meshes: SymMap<MeshKind>,
    /// The distinct physics meshes of the loaded levels, by [`MeshKind::Physics`] / [`Shape::Mesh`] index.
    physics: Vec<BakedMesh>,
}
anvil_ecs::resources!(WorldCollision);

/// Segment (a → a + d) against an AABB: whether it may touch it.
fn seg_aabb(a: Vec3, d: Vec3, min: Vec3, max: Vec3) -> bool {
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for i in 0..3 {
        if d[i].abs() < 1e-9 {
            if a[i] < min[i] || a[i] > max[i] {
                return false;
            }
        } else {
            let (x, y) = ((min[i] - a[i]) / d[i], (max[i] - a[i]) / d[i]);
            t0 = t0.max(x.min(y));
            t1 = t1.min(x.max(y));
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

/// Möller–Trumbore, double sided; the segment parameter in 0..=1.
fn seg_tri(a: Vec3, d: Vec3, p: [Vec3; 3]) -> Option<f32> {
    let (e1, e2) = (p[1] - p[0], p[2] - p[0]);
    let h = d.cross(e2);
    let det = e1.dot(h);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = a - p[0];
    let u = s.dot(h) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (0.0..=1.0).contains(&t).then_some(t)
}

impl LevelCollision {
    /// The heightfield's normal at (x, z): central differences of the bilinear height over ±1 m.
    fn normal(&self, p: Vec3) -> Option<Vec3> {
        let y = self.ground(p)?;
        let h = |dx: f32, dz: f32| self.ground(p + Vec3::new(dx, 0.0, dz)).unwrap_or(y);
        Some(Vec3::new(h(-1.0, 0.0) - h(1.0, 0.0), 2.0, h(0.0, -1.0) - h(0.0, 1.0)).normalize())
    }

    /// None off the heightfield, and for a level without terrain (no vertices).
    fn ground(&self, p: Vec3) -> Option<f32> {
        let (x, z) = (p.x - self.origin.x, p.z - self.origin.z);
        let (Some(mx), Some(mz)) = (self.width.checked_sub(1), self.height.checked_sub(1)) else {
            return None;
        };
        let (mx, mz) = (mx as f32, mz as f32);
        if x < 0.0 || z < 0.0 || x > mx || z > mz {
            return None;
        }
        let (x0, z0) = (x.floor() as u32, z.floor() as u32);
        let (x1, z1) = ((x0 + 1).min(self.width - 1), (z0 + 1).min(self.height - 1));
        let (fx, fz) = (x - x0 as f32, z - z0 as f32);
        let h = |a: u32, b: u32| self.heights[(b * self.width + a) as usize];
        let top = h(x0, z0) * (1.0 - fx) + h(x1, z0) * fx;
        let bot = h(x0, z1) * (1.0 - fx) + h(x1, z1) * fx;
        Some(self.origin.y + top * (1.0 - fz) + bot * fz)
    }

    /// Where the ray `o + t d` (unit `d`, `t` up to `max`) first passes from above to below the heightfield.
    /// PORT: the bilinear height sampled every 0.5 m (the vertices are 1 m apart), then bisected. A sample above
    /// its block's highest vertex ([`Self::tops`]) is not looked up, nor are the next ones until the ray leaves
    /// the block or comes down to that height.
    fn ray_terrain(&self, o: Vec3, d: Vec3, max: f32) -> Option<f32> {
        const STEP: f32 = 0.5;
        if self.width < 2 || self.height < 2 {
            return None;
        }
        // The ray's span over the heightfield's rectangle.
        let (mut t0, mut t1) = (0.0f32, max);
        for (o, d, lo, n) in [
            (o.x, d.x, self.origin.x, self.width),
            (o.z, d.z, self.origin.z, self.height),
        ] {
            let hi = lo + (n - 1) as f32;
            if d.abs() < 1e-6 {
                if o < lo || o > hi {
                    return None;
                }
            } else {
                let (a, b) = ((lo - o) / d, (hi - o) / d);
                t0 = t0.max(a.min(b));
                t1 = t1.min(a.max(b));
            }
        }
        let below = |t: f32| {
            let p = o + d * t;
            self.ground(p).is_some_and(|g| p.y <= g)
        };
        // Entering the rectangle already under it, the ray meets no face from above.
        if t0 >= t1 || below(t0) {
            return None;
        }
        // Sample `k` is at `t0 + STEP k`, the last one at `t1`.
        let at = |k: u32| (t0 + STEP * k as f32).min(t1);
        let last = ((t1 - t0) / STEP).ceil() as u32;
        let (bw, bh) = (self.blocks, self.tops.len() as u32 / self.blocks);
        let side = BLOCK as f32;
        // How far along the ray a block's side is, from a point `v` into the level in block `b`.
        let leave = |v: f32, d: f32, b: u32| {
            if d > 0.0 {
                ((b + 1) as f32 * side - v) / d
            } else if d < 0.0 {
                (b as f32 * side - v) / d
            } else {
                f32::INFINITY
            }
        };
        let mut k = 1;
        while k <= last {
            let t = at(k);
            let p = o + d * t;
            let (x, z) = (p.x - self.origin.x, p.z - self.origin.z);
            let (bx, bz) = (
                ((x / side) as u32).min(bw - 1),
                ((z / side) as u32).min(bh - 1),
            );
            let top = self.origin.y + self.tops[(bz * bw + bx) as usize];
            if p.y > top {
                let mut clear = leave(x, d.x, bx).min(leave(z, d.z, bz));
                if d.y < 0.0 {
                    clear = clear.min((top - p.y) / d.y);
                }
                // Rounded down: one sample inside the clear stretch is still looked at, whatever the rounding of
                // its end.
                k = k.saturating_add(((clear / STEP) as u32).max(1));
                continue;
            }
            if below(t) {
                let (mut a, mut b) = (at(k - 1), t);
                for _ in 0..8 {
                    let m = (a + b) * 0.5;
                    if below(m) {
                        b = m;
                    } else {
                        a = m;
                    }
                }
                return Some(b);
            }
            k += 1;
        }
        None
    }
}

impl WorldCollision {
    fn iter_levels(&self) -> impl Iterator<Item = &LevelCollision> {
        self.levels.iter().map(|l| &l.1)
    }

    fn level_mut(&mut self, index: usize) -> Option<&mut LevelCollision> {
        let i = self.levels.search_by_key(&index, |l| l.0).ok()?;
        Some(&mut self.levels[i].1)
    }

    pub fn add_level(
        &mut self,
        index: usize,
        origin: Vec3,
        terrain: Option<(u32, u32, Vec<f32>)>,
        meshes: &Assets<Msh>,
        objects: impl Iterator<Item = (&'static str, Handle<Msh>, Affine3A)>,
    ) {
        let (width, height, heights) = terrain.unwrap_or((0, 0, Vec::new()));
        let (blocks, tops) = block_tops(width, height, &heights);
        let mut bind = Vec::new();
        let instances = Bins::new(
            objects
                .filter_map(|(path, msh, tf)| {
                    self.instance(path, mesh_of(meshes, &msh), tf, &mut bind)
                })
                .collect(),
        );
        debug!(
            "collision level ",
            index,
            ": ",
            instances.items.len(),
            " physics objects, terrain ",
            width,
            "x",
            height
        );
        let level = LevelCollision {
            origin,
            width,
            height,
            heights,
            blocks,
            tops,
            instances,
            floors: Bins::default(),
            los: Bins::default(),
            ground: None,
        };
        match self.levels.search_by_key(&index, |l| l.0) {
            Ok(i) => self.levels[i].1 = level,
            Err(i) => self.levels.insert(i, (index, level)),
        }
    }

    /// Registers a level's scenery objects without a physics body (after [`Self::add_level`]):
    /// `World::IntersectObjectsBelow` stands on every visible actor's mesh (physics mesh, else hit
    /// boxes, else bounding box: surface 100), body or not (a `TerrainDecoration` bridge, an
    /// `allowPathing` floor tile). PORT: built like the solid objects (no bounding-box fallback,
    /// `Visibility` / `Transparency` boxes left out).
    pub fn add_surfaces(
        &mut self,
        index: usize,
        meshes: &Assets<Msh>,
        objects: impl Iterator<Item = (&'static str, Handle<Msh>, Affine3A)>,
    ) {
        let mut bind = Vec::new();
        let floors = Bins::new(
            objects
                .filter_map(|(path, msh, tf)| {
                    self.instance(path, mesh_of(meshes, &msh), tf, &mut bind)
                })
                .collect(),
        );
        if let Some(lv) = self.level_mut(index) {
            lv.floors = floors;
        }
    }

    /// One placed object's shape: its physics mesh, else its solid hit boxes (none: neither). `bind` is scratch.
    fn instance(
        &mut self,
        path: &str,
        msh: &Msh,
        tf: Affine3A,
        bind: &mut Vec<gd_formats::msh::Coords>,
    ) -> Option<Instance> {
        let kind = *self.meshes.entry(Sym::new(path)).or_insert_with(|| {
            match msh.physics.as_ref().filter(|m| !m.tris.is_empty()) {
                Some(m) => {
                    self.physics.push(BakedMesh::new(m));
                    MeshKind::Physics(self.physics.len() as u32 - 1)
                }
                None if solid_hit_boxes(msh).next().is_some() => MeshKind::HitBoxes,
                None => MeshKind::None,
            }
        });
        let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        let shape = match kind {
            MeshKind::None => return None,
            MeshKind::Physics(mesh) => {
                let bounds = &self.physics[mesh as usize];
                for i in 0..8 {
                    let c = Vec3::select(
                        BVec3::new(i & 1 != 0, i & 2 != 0, i & 4 != 0),
                        bounds.max,
                        bounds.min,
                    );
                    let w = tf.transform_point3(c);
                    min = min.min(w);
                    max = max.max(w);
                }
                Shape::Mesh {
                    mesh,
                    inv: tf.inverse(),
                }
            }
            MeshKind::HitBoxes => {
                bind.clear();
                bind.extend(msh.bones.iter().map(|b| b.abs));
                let boxes = crate::obstacles::placed_hit_boxes(msh, &Mat4::from(tf), bind, |h| {
                    is_solid_box(&h.name)
                });
                (min, max) = boxes_bounds(&boxes);
                Shape::Boxes(boxes)
            }
        };
        Some(Instance { shape, min, max })
    }

    /// Registers a level's sight blockers: the `BlockLOS` hit boxes of its objects.
    pub fn add_los_boxes(
        &mut self,
        index: usize,
        meshes: &Assets<Msh>,
        objects: impl Iterator<Item = (Handle<Msh>, Affine3A)>,
    ) {
        let Some(lv) = self.level_mut(index) else {
            return;
        };
        let mut bind = Vec::new();
        for (msh, tf) in objects {
            let msh = mesh_of(meshes, &msh);
            if !msh
                .hit_boxes
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("BlockLOS"))
            {
                continue;
            }
            bind.clear();
            bind.extend(msh.bones.iter().map(|b| b.abs));
            let boxes = crate::obstacles::placed_hit_boxes(msh, &Mat4::from(tf), &bind, |h| {
                h.name.eq_ignore_ascii_case("BlockLOS")
            });
            let (min, max) = boxes_bounds(&boxes);
            lv.los.push(Instance {
                shape: Shape::Boxes(boxes),
                min,
                max,
            });
        }
        lv.los.build();
    }

    /// `World::CheckLOS`: the segment `a → b` is clear unless it meets a `BlockLOS` hit box of a
    /// level object (`GraphicsMeshInstance::CheckLOS`). The terrain is not tested.
    pub fn los_clear(&self, a: Vec3, b: Vec3) -> bool {
        let d = b - a;
        self.iter_levels().all(|lv| {
            lv.los
                .along(a, b, |_, ins| {
                    if seg_aabb(a, d, ins.min, ins.max)
                        && let Shape::Boxes(boxes) = &ins.shape
                        && boxes.iter().any(|o| segment_obstacle(a, b, o).is_some())
                    {
                        return ControlFlow::Break(());
                    }
                    ControlFlow::Continue(())
                })
                .is_continue()
        })
    }

    /// The terrain heightfield under (x, z) of `p`: its origin, width, height (vertices) and
    /// level-local vertex heights.
    pub fn terrain_at(&self, p: Vec3) -> Option<(Vec3, u32, u32, &[f32])> {
        self.iter_levels()
            .find(|l| l.ground(p).is_some())
            .map(|l| (l.origin, l.width, l.height, l.heights.as_slice()))
    }

    /// The terrain's normal under (x, z) of `p` (`Terrain::GetNormalInterpolated`).
    pub fn terrain_normal(&self, p: Vec3) -> Option<Vec3> {
        self.iter_levels().find_map(|l| l.normal(p))
    }

    /// The first physics surface straight below `top` within `depth`: the contact point and the
    /// surface normal, what a falling rigid body lands on. An object `top` is already inside is no
    /// floor (it would lift the body every frame). PORT: Bullet would push such a body out.
    pub fn floor_below(&self, top: Vec3, depth: f32) -> Option<(Vec3, Vec3)> {
        let (a, b) = (top, top - Vec3::Y * depth);
        let mut best: Option<(f32, Vec3)> = None;
        for lv in self.iter_levels() {
            if lv.width > 1
                && let (Some(ga), Some(gb)) = (lv.ground(a), lv.ground(b))
                && b.y < gb
            {
                let (da, db) = (a.y - ga, b.y - gb);
                let t = if da > 0.0 { da / (da - db) } else { 0.0 };
                let t = t.clamp(0.0, 1.0);
                if best.is_none_or(|x| t < x.0) {
                    let n = lv.normal(a + (b - a) * t).unwrap_or(Vec3::Y);
                    best = Some((t, n));
                }
            }
            let _flow = lv.instances.along(a, b, |_, ins| {
                if let Some((t, _, _, n)) = ins.first_hit_normal(&self.physics, a, b)
                    && t > 0.0
                    && best.is_none_or(|x| t < x.0)
                {
                    best = Some((t, n));
                }
                ControlFlow::Continue(())
            });
        }
        best.map(|(t, n)| (a + (b - a) * t, n))
    }

    pub fn terrain_ground(&self, p: Vec3) -> Option<f32> {
        self.iter_levels().find_map(|l| l.ground(p))
    }

    /// Registers what a level's terrain and water are made of (after [`Self::add_level`]).
    pub fn add_ground(&mut self, index: usize, ground: Ground) {
        if let Some(l) = self.level_mut(index) {
            l.ground = Some(ground);
        }
    }

    /// The `PhysicsSurface` under a character at `p`, [`NO_SURFACE`] if nothing is in reach.
    /// `World::GetSurfaceTypeBelow`: a 2 m ray down from 1 m above; per level the nearest of
    /// terrain ([`Ground::terrain_surface`]), objects (the physics-mesh face's surface, or
    /// [`NO_SURFACE`] for hit boxes) and water (always 7).
    ///
    /// PORT: the terrain is the bilinear height, not the cell's two triangles; only static scenery
    /// counts (no characters, moving actors or bounding-box fallback). A level without [`Ground`]
    /// (the test arena) is dirt.
    pub fn surface_below(&self, p: Vec3) -> u32 {
        const REACH: f32 = 2.0;
        let (a, b) = (p + Vec3::Y, p - Vec3::Y);
        let mut best = (f32::INFINITY, NO_SURFACE);
        for lv in self.iter_levels() {
            let (mut near, mut surface) = (f32::INFINITY, NO_SURFACE);
            if lv.width > 1
                && let Some(g) = lv.ground(p)
                && (0.0..REACH).contains(&(a.y - g))
            {
                near = (a.y - g) / REACH;
                surface =
                    lv.ground
                        .as_ref()
                        .map_or(gd_sim::surface::Surface::Dirt as u32, |ground| {
                            let cell = |v: f32, size: u32| {
                                (v.floor().max(0.0) as u32).min(size.saturating_sub(2))
                            };
                            ground.terrain_surface(
                                cell(p.x - lv.origin.x, lv.width),
                                cell(p.z - lv.origin.z, lv.height),
                            )
                        });
            }
            for bins in [&lv.instances, &lv.floors] {
                let _flow = bins.along(a, b, |_, ins| {
                    if let Some((t, s, _)) = ins.first_hit(&self.physics, a, b)
                        && t < near
                    {
                        (near, surface) = (t, s);
                    }
                    ControlFlow::Continue(())
                });
            }
            if let Some(d) = lv.ground.as_ref().and_then(|g| {
                g.water_below(
                    p.x - lv.origin.x,
                    p.z - lv.origin.z,
                    a.y - lv.origin.y,
                    REACH,
                )
            }) && d / REACH < near
            {
                (near, surface) = (d / REACH, gd_sim::surface::Surface::Water as u32);
            }
            if near < best.0 {
                best = (near, surface);
            }
        }
        best.1
    }

    pub fn remove_level(&mut self, index: usize) {
        if let Ok(i) = self.levels.search_by_key(&index, |l| l.0) {
            self.levels.remove(i);
        }
    }

    /// First contact of the segment `a → b` with the terrain or a scenery physics mesh: the point
    /// and what it was.
    pub fn segment_hit(&self, a: Vec3, b: Vec3) -> Option<(Vec3, &'static str)> {
        let d = b - a;
        let mut best: Option<(f32, &'static str)> = None;
        for lv in self.iter_levels() {
            if lv.width > 1
                && let (Some(ga), Some(gb)) = (lv.ground(a), lv.ground(b))
                && b.y < gb
            {
                let (da, db) = (a.y - ga, b.y - gb);
                let t = if da > 0.0 { da / (da - db) } else { 0.0 };
                if best.is_none_or(|x| t < x.0) {
                    best = Some((t.clamp(0.0, 1.0), "terrain"));
                }
            }
            let _flow = lv.instances.along(a, b, |_, ins| {
                if let Some((t, _, kind)) = ins.first_hit(&self.physics, a, b)
                    && best.is_none_or(|x| t < x.0)
                {
                    best = Some((t, kind));
                }
                ControlFlow::Continue(())
            });
        }
        best.map(|(t, k)| (a + d * t, k))
    }

    /// `World::GetIntersection` as the cursor's ground pick calls it (`InGameUI::PickGroundUnderCursor`, surface
    /// filter 0): the first point the ray from `origin` along the unit `dir` meets within `reach`, per level the
    /// terrain (`Level::GetIntersection`) and the level objects' physics meshes, solid or not
    /// (`World::IntersectObjectsBelow` → `Actor::GetIntersection`). The filter is the surface left out
    /// (`PhysicsMesh::GetIntersection`): the faces marked Unwalkable (0) let the ray through, and with it an
    /// object without physics mesh is not tested at all, neither its hit boxes nor its bounding box
    /// (`GraphicsMeshInstance::GetIntersection`). So the point is on a floor, a deck or a stair, never on a wall's
    /// hit box. PORT: only static scenery counts, and the water surfaces (`Water::GetIntersection`) are left out.
    pub fn ray_hit(&self, origin: Vec3, dir: Vec3, reach: f32) -> Option<Vec3> {
        let (mut reach, mut hit) = (reach, false);
        for lv in self.iter_levels() {
            if let Some(t) = lv.ray_terrain(origin, dir, reach) {
                (reach, hit) = (t, true);
            }
        }
        let (a, b) = (origin, origin + dir * reach);
        let mut best = 1.0f32;
        for lv in self.iter_levels() {
            for bins in [&lv.instances, &lv.floors] {
                best = bins.nearest(a, b, best, |ins| ins.walkable_hit(&self.physics, a, b));
            }
        }
        (hit || best < 1.0).then(|| a + (b - a) * best)
    }

    /// The terrain and solid scenery triangles that may touch `min ..= max`, appended to `out`:
    /// what a rigid body collides with. The terrain is two triangles per 1 m cell, split along the
    /// (x + 1, z) – (x, z + 1) diagonal (Bullet's `btHeightfieldTerrainShape`). Each triangle
    /// carries its object, as Bullet keeps contacts per object pair; they come in ascending object order (levels by
    /// index, the terrain first, then the objects by index).
    pub fn triangles_near(&self, min: Vec3, max: Vec3, out: &mut Vec<gd_sim::drop_body::Tri>) {
        let overlaps = |lo: Vec3, hi: Vec3| lo.cmple(max).all() && hi.cmpge(min).all();
        let tri = |v, owner| gd_sim::drop_body::Tri { v, owner };
        for (index, lv) in &self.levels {
            let level = (*index as u64) << 32;
            if lv.width > 1 && lv.height > 1 {
                let cells = |lo: f32, hi: f32, o: f32, n: u32| {
                    let a = ((lo - o).floor().max(0.0) as u32).min(n - 1);
                    let b = ((hi - o).ceil().max(0.0) as u32).min(n - 1);
                    a..b
                };
                let xs = cells(min.x, max.x, lv.origin.x, lv.width);
                let zs = cells(min.z, max.z, lv.origin.z, lv.height);
                let p = |x: u32, z: u32| {
                    [
                        lv.origin.x + x as f32,
                        lv.origin.y + lv.heights[(z * lv.width + x) as usize],
                        lv.origin.z + z as f32,
                    ]
                };
                for z in zs {
                    for x in xs.clone() {
                        out.push(tri([p(x, z), p(x, z + 1), p(x + 1, z)], level));
                        out.push(tri([p(x + 1, z), p(x, z + 1), p(x + 1, z + 1)], level));
                    }
                }
            }
            let _flow = lv.instances.near(min, max, |i, ins| {
                if !overlaps(ins.min, ins.max) {
                    return ControlFlow::Continue(());
                }
                let owner = level | (i as u64 + 1);
                match &ins.shape {
                    Shape::Mesh { mesh, inv } => {
                        let mesh = &self.physics[*mesh as usize];
                        let fwd = inv.inverse();
                        for t in &mesh.tris {
                            let v = t.map(|p| fwd.transform_point3(p));
                            if overlaps(v[0].min(v[1]).min(v[2]), v[0].max(v[1]).max(v[2])) {
                                out.push(tri(v.map(|p| p.to_array()), owner));
                            }
                        }
                    }
                    Shape::Boxes(boxes) => {
                        for o in boxes {
                            let Obstacle::Box { center, axes, half } = o else {
                                continue;
                            };
                            let v = |i: usize| {
                                (0..3)
                                    .fold(Vec3::from(*center), |p, a| {
                                        let s = if i & (1 << a) != 0 { half[a] } else { -half[a] };
                                        p + Vec3::from(axes[a]) * s
                                    })
                                    .to_array()
                            };
                            for q in [
                                [0, 1, 3, 2],
                                [4, 5, 7, 6],
                                [0, 1, 5, 4],
                                [2, 3, 7, 6],
                                [0, 2, 6, 4],
                                [1, 3, 7, 5],
                            ] {
                                out.push(tri([v(q[0]), v(q[1]), v(q[2])], owner));
                                out.push(tri([v(q[0]), v(q[2]), v(q[3])], owner));
                            }
                        }
                    }
                }
                ControlFlow::Continue(())
            });
        }
    }
}

/// The world box around placed hit boxes (an empty, inverted box for none).
fn boxes_bounds(boxes: &[Obstacle]) -> (Vec3, Vec3) {
    let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for b in boxes {
        if let Obstacle::Box { center, axes, half } = b {
            let c = Vec3::from(*center);
            let e = (0..3)
                .map(|i| Vec3::from(axes[i]).abs() * half[i])
                .sum::<Vec3>();
            min = min.min(c - e);
            max = max.max(c + e);
        }
    }
    (min, max)
}

/// `Actor::PhysicsSetup`: every hit box but `Visibility` and `Transparency` is part of the body.
fn is_solid_box(name: &str) -> bool {
    !name.eq_ignore_ascii_case("Visibility") && !name.eq_ignore_ascii_case("Transparency")
}

fn solid_hit_boxes(msh: &Msh) -> impl Iterator<Item = &gd_formats::msh::HitBox> {
    msh.hit_boxes.iter().filter(|h| is_solid_box(&h.name))
}

/// The segment against a closed door's hit boxes.
pub fn segment_obstacle(a: Vec3, b: Vec3, o: &gd_sim::nav::Obstacle) -> Option<f32> {
    use gd_sim::nav::Obstacle;
    let d = b - a;
    match o {
        Obstacle::Box { center, axes, half } => {
            let c = Vec3::from(*center);
            let ax = axes.map(Vec3::from);
            let (la, ld) = (
                Vec3::new((a - c).dot(ax[0]), (a - c).dot(ax[1]), (a - c).dot(ax[2])),
                Vec3::new(d.dot(ax[0]), d.dot(ax[1]), d.dot(ax[2])),
            );
            let h = Vec3::from(*half);
            let (mut t0, mut t1) = (0.0f32, 1.0f32);
            for i in 0..3 {
                if ld[i].abs() < 1e-9 {
                    if la[i].abs() > h[i] {
                        return None;
                    }
                } else {
                    let (x, y) = ((-h[i] - la[i]) / ld[i], (h[i] - la[i]) / ld[i]);
                    t0 = t0.max(x.min(y));
                    t1 = t1.min(x.max(y));
                    if t0 > t1 {
                        return None;
                    }
                }
            }
            Some(t0)
        }
        Obstacle::Cylinder {
            base,
            radius,
            height,
        } => {
            let base = Vec3::from(*base);
            // Sampled: the cylinder only matters as a coarse blocker.
            let n = (d.length() / (radius * 0.5).max(0.05)).ceil().max(1.0) as usize;
            (0..=n).map(|k| k as f32 / n as f32).find(|t| {
                let p = a + d * *t - base;
                p.y >= 0.0 && p.y <= *height && p.with_y(0.0).length() <= *radius
            })
        }
    }
}
