//! `shadow-lod`: a coarser triangle list for the opaque shadow casters, made once per mesh at load.
//!
//! The `.msh` files carry one level of detail, so the shadow geometry (`anvil_scene::mesh::ShadowGeometry`: a list
//! welded by position + uv0 for the alpha-tested / dissolving casters, then the list welded by position alone for the
//! opaque ones) gets its coarser level here: the opaque list is replaced by a vertex-clustering simplification of
//! itself. The vertices are not touched: the positions fall into a grid of [`CELLS`] cells along the mesh's longest
//! side, each cell's vertices collapse onto the one nearest their centroid, and the triangles that keep three distinct
//! corners stay, in their order and with their winding. The cut list is left whole (its triangles carry the alpha
//! test's uv0), so a part is only simplified when it is opaque; the depth passes' pipelines read the lists by range
//! (`GpuMesh::shadow_solid`), so nothing downstream changes.
//!
//! Caveats: a feature thinner than a cell (a one-sided wall, a rail) can lose all its triangles and cast no
//! shadow; a part below [`MIN_TRIANGLES`] or one the clustering barely shrinks ([`KEEP_NUM`] / [`KEEP_DEN`] of the
//! triangles remain) keeps its list.

use alloc::vec::Vec;
use anvil_scene::mesh::{Indices, ShadowGeometry};

/// Grid cells along the longest side of the mesh's box.
const CELLS: u32 = 32;
/// A list shorter than this many triangles is already cheap.
const MIN_TRIANGLES: usize = 64;
/// The simplified list replaces the original only when it keeps at most `KEEP_NUM / KEEP_DEN` of its triangles.
const KEEP_NUM: usize = 3;
const KEEP_DEN: usize = 4;

/// Working memory of [`simplify_solid`]; keep one per loader.
#[derive(Default)]
pub struct Scratch {
    /// (cell, vertex) per vertex the list uses, sorted by cell.
    keyed: Vec<(u32, u32)>,
    /// Per vertex, the vertex it collapses onto (`u32::MAX`: unused).
    rep: Vec<u32>,
    out: Vec<u32>,
}

/// Replaces the position-welded list of `shadow` (the indices after `cut_len`, or the cut list itself when
/// `cut_len` is the whole length) by its clustering when that drops enough triangles; the simplified list is
/// stored after `cut_len` either way.
pub fn simplify_solid(shadow: &mut ShadowGeometry, s: &mut Scratch) {
    let cut = shadow.cut_len as usize;
    let len = shadow.indices.len();
    let start = if cut == len { 0 } else { cut };
    let nv = shadow.vertices.len();
    let solid = |i: usize| -> u32 {
        match &shadow.indices {
            Indices::U16(v) => u32::from(v[start + i]),
            Indices::U32(v) => v[start + i],
        }
    };
    let n = len - start;
    if n < MIN_TRIANGLES * 3 {
        return;
    }
    s.rep.clear();
    s.rep.resize(nv, u32::MAX);
    let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for i in 0..n {
        let v = solid(i) as usize;
        let p = &shadow.vertices[v];
        for a in 0..3 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a]);
        }
    }
    let longest = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max);
    if longest <= 0.0 || !longest.is_finite() {
        return;
    }
    let scale = CELLS as f32 / longest;
    s.keyed.clear();
    for i in 0..n {
        let v = solid(i);
        if s.rep[v as usize] != u32::MAX {
            continue;
        }
        s.rep[v as usize] = v;
        let p = &shadow.vertices[v as usize];
        let cell = |a: usize| (((p[a] - lo[a]) * scale) as u32).min(CELLS - 1);
        s.keyed
            .push(((cell(0) * CELLS + cell(1)) * CELLS + cell(2), v));
    }
    s.keyed.sort_unstable();
    let mut start = 0;
    while start < s.keyed.len() {
        let cell = s.keyed[start].0;
        let end = start + s.keyed[start..].partition_point(|k| k.0 == cell);
        let run = &s.keyed[start..end];
        let mut sum = [0.0f32; 3];
        for &(_, v) in run {
            for (a, sum) in sum.iter_mut().enumerate() {
                *sum += shadow.vertices[v as usize][a];
            }
        }
        let inv = 1.0 / run.len() as f32;
        let d2 = |v: u32| {
            let p = &shadow.vertices[v as usize];
            (0..3)
                .map(|a| {
                    let d = p[a] - sum[a] * inv;
                    d * d
                })
                .sum::<f32>()
        };
        let best = run
            .iter()
            .map(|&(_, v)| v)
            .min_by(|&a, &b| d2(a).total_cmp(&d2(b)))
            .unwrap_or(0);
        for &(_, v) in run {
            s.rep[v as usize] = best;
        }
        start = end;
    }
    s.out.clear();
    for t in 0..n / 3 {
        let a = s.rep[solid(3 * t) as usize];
        let b = s.rep[solid(3 * t + 1) as usize];
        let c = s.rep[solid(3 * t + 2) as usize];
        if a != b && b != c && c != a {
            s.out.extend_from_slice(&[a, b, c]);
        }
    }
    // An empty list would read as "the solid list is the cut list": keep the original instead.
    if s.out.is_empty() || s.out.len() * KEEP_DEN > n * KEEP_NUM {
        return;
    }
    match &mut shadow.indices {
        Indices::U16(v) => {
            v.truncate(cut);
            v.extend(s.out.iter().map(|&i| i as u16));
        }
        Indices::U32(v) => {
            v.truncate(cut);
            v.extend_from_slice(&s.out);
        }
    }
}
