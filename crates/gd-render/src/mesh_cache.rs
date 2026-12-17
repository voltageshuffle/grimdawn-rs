//! The on-disk cache of the load-time mesh passes (`Mesh::prepare` / `Mesh::replay`, `anvil_scene::mesh`'s `cache`
//! module has the entry format): a model's meshes are optimised and their shadow lists simplified the first time
//! their exact input is seen; later loads replay the recorded result, bit-identical, for a fraction of the cost, so
//! what is drawn never depends on the cache's state. Terrain chunks are not cached (`render::terrain::build`
//! optimises them on every build).
//!
//! Layout: one file per batch (a model's parts) in `<`[`cache_dir`]`>/meshes/`, named by its key
//! as 32 hex digits + `.bin`. One file per batch rather than one pack: nothing to index, lock or compact, and
//! concurrent loaders (threads or game processes) never share a write; a batch file is one open and one read per
//! model load (tens of microseconds, against milliseconds of passes).
//!
//! Key: a 128-bit `KeyHasher` content hash of [`FILE_VERSION`], the mesh count and each mesh's `Mesh::prepare_key`,
//! which covers `ALGO_VERSION`, the passes' parameters (triangle order free, shadow bound or none) and the exact
//! vertex and index arrays the passes read. Never the path or a time: a mod or a game update that replaces a file
//! under the same path is a new key.
//!
//! File (native byte order): magic `GDMESHC\0`, [`FILE_VERSION`] (u32), mesh count (u32), the key (2 × u64), the
//! payload's length (u64) and its `KeyHasher` hash (2 × u64), then the payload: the meshes' entries in order.
//!
//! Reading is untrusted: a short file, another magic, version, count or key, a length or hash mismatch rejects the
//! file, and each entry's replay checks its counts against the mesh being loaded and every number's range. A
//! rejected file runs the passes and rewrites it; an entry rejected after the hash passed (only a key collision or a
//! writer bug) keeps the entries replayed so far and runs the passes for the rest.
//!
//! Writing goes to a sibling temp file named by the thread and the time, renamed over the entry: a crash mid-write
//! leaves the old file or none, and two writers of one entry each rename whole bytes (the same ones). Every error is
//! ignored: the cache is optional, and a missing or read-only folder only runs the passes on every load. Nothing
//! prunes the folder (entries of an updated game or a removed mod stay); deleting it is always safe
//! (`docs/running.md`).

use anvil_base::sync::LazyLock;
use anvil_platform::fmt::Hex;
use anvil_platform::string::String;
use anvil_platform::{fs, path};
use anvil_scene::mesh::{KeyHasher, Mesh, MeshScratch, Prepare};
use gd_game_core::session::cache_dir;

const MAGIC: [u8; 8] = *b"GDMESHC\0";
/// The file layout's version (part of the key); `ALGO_VERSION` covers the entries.
const FILE_VERSION: u32 = 1;
/// magic, version, count, key, payload length, payload hash.
const HEADER: usize = 8 + 4 + 4 + 16 + 8 + 16;

static DIR: LazyLock<String> = LazyLock::new(|| path::join(&cache_dir(), "meshes"));

/// Runs `Mesh::prepare` with `passes[i]` on each of `meshes` (one batch: a model's parts), from
/// the cache when it holds them (module doc).
pub fn prepare(meshes: &mut [Mesh], passes: &[Prepare], scratch: &mut MeshScratch) {
    debug_assert!(meshes.len() == passes.len());
    if meshes.is_empty() {
        return;
    }
    let mut h = KeyHasher::default();
    h.write_u64(u64::from(FILE_VERSION) << 32 | meshes.len() as u64);
    for (mesh, &p) in meshes.iter().zip(passes) {
        let [a, b] = mesh.prepare_key(p);
        h.write_u64(a);
        h.write_u64(b);
    }
    let key = h.finish();
    let dir: &str = &DIR;
    let file = entry_path(dir, key);
    // The file's bytes: the header is filled in by `write`, the entries follow it.
    let mut bytes = anvil_platform::vec![0; HEADER];
    let mut done = 0;
    if let Ok(old) = fs::read(&file) {
        match check(&old, key, meshes.len()) {
            Some(body) => {
                let mut at = 0;
                for (mesh, &p) in meshes.iter_mut().zip(passes) {
                    let Some(len) = mesh.replay(p, &body[at..], scratch) else {
                        break;
                    };
                    at += len;
                    done += 1;
                }
                if done == meshes.len() && at == body.len() {
                    return;
                }
                anvil_platform::debug!(
                    "mesh cache ",
                    file,
                    ": entry ",
                    done,
                    " does not fit, rebuilding"
                );
                bytes.extend_from_slice(&body[..at]);
            }
            None => anvil_platform::debug!("mesh cache ", file, ": stale or damaged, rebuilding"),
        }
    }
    for (mesh, &p) in meshes[done..].iter_mut().zip(&passes[done..]) {
        mesh.prepare(p, scratch, &mut bytes);
    }
    write(dir, &file, key, meshes.len(), &mut bytes);
}

/// `<dir>/<key as 32 hex digits>.bin`.
fn entry_path(dir: &str, key: [u64; 2]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut name = *b"00000000000000000000000000000000.bin";
    for (i, d) in name[..32].iter_mut().enumerate() {
        let word = key[i / 16];
        *d = HEX[(word >> (60 - 4 * (i % 16))) as usize & 15];
    }
    // SAFETY: hex digits and ".bin" are ASCII.
    path::join(dir, unsafe { core::str::from_utf8_unchecked(&name) })
}

/// The payload of a cache file when its header is intact and names `key` with `count` meshes (module doc).
fn check(bytes: &[u8], key: [u64; 2], count: usize) -> Option<&[u8]> {
    let (head, body) = bytes.split_first_chunk::<HEADER>()?;
    let u32_at = |o: usize| u32::from_ne_bytes([head[o], head[o + 1], head[o + 2], head[o + 3]]);
    let u64_at = |o: usize| u64::from_ne_bytes(core::array::from_fn(|i| head[o + i]));
    let ok = head[..8] == MAGIC
        && u32_at(8) == FILE_VERSION
        && u32_at(12) as usize == count
        && [u64_at(16), u64_at(24)] == key
        && u64_at(32) == body.len() as u64
        && [u64_at(40), u64_at(48)] == payload_hash(body);
    ok.then_some(body)
}

fn payload_hash(payload: &[u8]) -> [u64; 2] {
    let mut h = KeyHasher::default();
    h.write(payload);
    h.finish()
}

/// Fills the header of `bytes` (`HEADER` reserved bytes, then the payload) and writes the file (module doc); failures
/// are ignored.
fn write(dir: &str, file: &str, key: [u64; 2], count: usize, bytes: &mut [u8]) {
    let (head, payload) = bytes.split_first_chunk_mut::<HEADER>().unwrap();
    head[..8].copy_from_slice(&MAGIC);
    head[8..12].copy_from_slice(&FILE_VERSION.to_ne_bytes());
    head[12..16].copy_from_slice(&(count as u32).to_ne_bytes());
    let [h0, h1] = payload_hash(payload);
    for (i, w) in [key[0], key[1], payload.len() as u64, h0, h1]
        .into_iter()
        .enumerate()
    {
        head[16 + 8 * i..24 + 8 * i].copy_from_slice(&w.to_ne_bytes());
    }
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = anvil_platform::format!(
        file,
        ".",
        Hex(anvil_platform::thread::index()),
        "-",
        Hex(anvil_platform::time::unix_now().as_nanos() as u64),
        ".tmp"
    );
    if fs::write(&tmp, &*bytes)
        .and_then(|()| fs::rename(&tmp, file))
        .is_err()
    {
        fs::remove_file(&tmp).unwrap_or_default();
    }
}
