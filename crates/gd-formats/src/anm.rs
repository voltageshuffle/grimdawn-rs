//! `.anm` skeletal animations. Layout from `GraphicsAnim::LoadANMData` and the
//! per-bone reader `GraphicsAnim::ReadBoneKeys`; sampling follows
//! `GraphicsAnim::SampleBone`.
//!
//! Each frame is a full TRS key per bone ("AffineParts"). Rotations here are in
//! the engine's in-memory convention: the file stores the conjugate, and the
//! loader negates x,y,z of both quaternions. Quaternions are (x, y, z, w).
//!
//! Floating-point sampling uses `anvil_platform::math::Float` (libm).
use crate::msh::{Coords, Mesh, MifBlock, parse_mif};
use crate::sym::Sym;
use crate::util::{Reader, latin1_cow};
use alloc::{boxed::Box, string::String, vec::Vec};
#[cfg_attr(test, allow(unused_imports))]
use anvil_platform::math::Float as _;
use anyhow::{Context, Result, bail};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Key {
    pub translation: [f32; 3],
    /// Engine convention (already conjugated relative to the file).
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    /// Stretch rotation (identity in version 1 files).
    pub scale_rotation: [f32; 4],
}

pub const IDENTITY_KEY: Key = Key {
    translation: [0.0; 3],
    rotation: [0.0, 0.0, 0.0, 1.0],
    scale: [1.0; 3],
    scale_rotation: [0.0, 0.0, 0.0, 1.0],
};

/// Row-major 3x3 rotation of a unit quaternion (engine `Quaternion::ToMatrix3`, the
/// standard column-vector rotation matrix).
pub fn quat_to_mat3(q: [f32; 4]) -> [[f32; 3]; 3] {
    let [x, y, z, w] = q;
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - w * z),
            2.0 * (x * z + w * y),
        ],
        [
            2.0 * (x * y + w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - w * x),
        ],
        [
            2.0 * (x * z - w * y),
            2.0 * (y * z + w * x),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ]
}

impl Key {
    /// `T * R(rotation) * R(scale_rotation) * S` exactly as
    /// `SkeletalPose::CacheCoords` builds it: the scale scales SR's columns
    /// (post-multiplied), not its rows.
    pub fn to_coords(&self) -> Coords {
        // Unit scale and no stretch rotation: `T*R*SR*S` reduces exactly to `T*R`.
        if self.scale == [1.0, 1.0, 1.0] && self.scale_rotation == [0.0, 0.0, 0.0, 1.0] {
            let m = quat_to_mat3(self.rotation);
            return Coords {
                x: [m[0][0], m[1][0], m[2][0]],
                y: [m[0][1], m[1][1], m[2][1]],
                z: [m[0][2], m[1][2], m[2][2]],
                origin: self.translation,
            };
        }
        let r = quat_to_mat3(self.rotation);
        let mut sr = quat_to_mat3(self.scale_rotation);
        for (j, s) in self.scale.iter().enumerate() {
            for row in sr.iter_mut() {
                row[j] *= s;
            }
        }
        let mut m = [[0.0f32; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] = r[i][0] * sr[0][j] + r[i][1] * sr[1][j] + r[i][2] * sr[2][j];
            }
        }
        let col = |j: usize| [m[0][j], m[1][j], m[2][j]];
        Coords {
            x: col(0),
            y: col(1),
            z: col(2),
            origin: self.translation,
        }
    }
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Shortest-path slerp from `a` to `b`, linear when nearly parallel (engine `Quaternion::Slerp`), with
/// everything that depends on the two quaternions alone evaluated once: a segment between fixed keys
/// is sampled many times at different `t`.
#[derive(Debug, Clone, Copy)]
pub struct Slerp {
    a: [f32; 4],
    /// `b`, negated when the dot product is negative (the short way round).
    b: [f32; 4],
    /// The angle between `a` and `b`; exactly `0.0` for the linear case (nearly parallel).
    theta: f32,
    /// `1 / theta.sin()`.
    inv_sin: f32,
    /// `cos(theta) / theta.sin()`.
    cot: f32,
}

impl Slerp {
    pub fn new(a: [f32; 4], b: [f32; 4]) -> Self {
        let mut d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
        let mut b = b;
        if d < 0.0 {
            d = -d;
            b = b.map(|v| -v);
        }
        let (theta, inv_sin, cot) = if d >= 0.9999 {
            (0.0, 0.0, 0.0)
        } else {
            let theta = d.acos();
            let inv_sin = 1.0 / theta.sin();
            (theta, inv_sin, d * inv_sin)
        };
        Self {
            a,
            b,
            theta,
            inv_sin,
            cot,
        }
    }

    /// The quaternion at `t` (0: `a`, 1: `b`). The weights are `sin((1 − t)·θ) / sin θ` and
    /// `sin(t·θ) / sin θ`, the first as `cos(t·θ) − cot θ · sin(t·θ)`: one sine and one cosine.
    #[inline]
    pub fn at(&self, t: f32) -> [f32; 4] {
        let (wa, wb) = if self.theta == 0.0 {
            (1.0 - t, t)
        } else {
            let (s, c) = (self.theta * t).sin_cos();
            (c - self.cot * s, s * self.inv_sin)
        };
        let (a, b) = (&self.a, &self.b);
        [
            a[0] * wa + b[0] * wb,
            a[1] * wa + b[1] * wb,
            a[2] * wa + b[2] * wb,
            a[3] * wa + b[3] * wb,
        ]
    }
}

pub fn slerp(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    Slerp::new(a, b).at(t)
}

/// One bone's keys. The columns are the same data as [`Self::keys`], split per component for
/// sampling (two adjacent frames of a component share a cache line instead of striding 56-byte
/// keys); the rotation slerps between keys are built once.
#[derive(Debug, Clone)]
pub struct Track {
    pub bone: String,
    pub keys: Vec<Key>,
    columns: KeyColumns,
}

#[derive(Debug, Clone, Default)]
struct KeyColumns {
    t: Vec<[f32; 3]>,
    /// `t[last] - t[0]`: the translation a looped clip adds per cycle (zero for one key).
    cycle: [f32; 3],
    /// Rotation segments: `i` → `min(i + 1, n - 1)` for each key `i`, then the loop wrap
    /// `last - 1` → `0` at index `n`.
    rot: Vec<Slerp>,
    /// Scale and stretch rotation, absent when every key has unit scale and no stretch rotation
    /// (every stock clip without sheared bones): the sample is then exactly the identity.
    stretch: Option<Stretch>,
    /// The key every sample returns, when the track holds one key or the same key throughout (the
    /// other columns are then empty).
    constant: Option<Key>,
}

#[derive(Debug, Clone)]
struct Stretch {
    s: Vec<[f32; 3]>,
    /// Segments as [`KeyColumns::rot`].
    sr: Vec<Slerp>,
}

fn segments(q: &[[f32; 4]]) -> Vec<Slerp> {
    let n = q.len();
    if n == 0 {
        return Vec::new();
    }
    let last = (n - 1).max(1);
    let mut out: Vec<Slerp> = (0..n)
        .map(|i| Slerp::new(q[i], q[(i + 1).min(n - 1)]))
        .collect();
    out.push(Slerp::new(q[last - 1], q[0]));
    out
}

impl Track {
    pub fn new(bone: String, keys: Vec<Key>) -> Self {
        let n = keys.len();
        if keys.windows(2).all(|w| w[0] == w[1]) {
            // One key, or the same key throughout: every sample is that key.
            let constant = keys.first().copied();
            return Self {
                bone,
                keys,
                columns: KeyColumns {
                    constant,
                    ..KeyColumns::default()
                },
            };
        }
        let t: Vec<[f32; 3]> = keys.iter().map(|k| k.translation).collect();
        let cycle = if n > 1 {
            let (a, b) = (t[n - 1], t[0]);
            [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
        } else {
            [0.0; 3]
        };
        let r: Vec<[f32; 4]> = keys.iter().map(|k| k.rotation).collect();
        let sheared = |k: &Key| {
            k.scale != IDENTITY_KEY.scale || k.scale_rotation != IDENTITY_KEY.scale_rotation
        };
        let stretch = keys.iter().any(sheared).then(|| {
            let sr: Vec<[f32; 4]> = keys.iter().map(|k| k.scale_rotation).collect();
            Stretch {
                s: keys.iter().map(|k| k.scale).collect(),
                sr: segments(&sr),
            }
        });
        let columns = KeyColumns {
            t,
            cycle,
            rot: segments(&r),
            stretch,
            constant: None,
        };
        Self {
            bone,
            keys,
            columns,
        }
    }

    /// Sample at fractional `frame`. `looped` reproduces the engine's wrap
    /// (frames 0..n-1 form a cycle and translation accumulates per cycle, i.e.
    /// root motion); otherwise the time is clamped.
    pub fn sample(&self, frame: f32, looped: bool) -> Key {
        let n = self.keys.len();
        if n == 0 || frame < 0.0 {
            return IDENTITY_KEY;
        }
        let c = &self.columns;
        if let Some(key) = c.constant {
            return key;
        }
        // `frame` is not negative here: the cast truncates to the floor.
        let i0 = frame as usize;
        let t = frame - i0 as f32;
        // The translation, the rotation segment, and the keys the scale lerps between.
        let (translation, seg, a, b) = if !looped {
            if i0 >= n {
                return self.keys[n - 1];
            }
            let i1 = (i0 + 1).min(n - 1);
            (lerp3(c.t[i0], c.t[i1], t), i0, i0, i1)
        } else {
            let last = n.saturating_sub(1).max(1);
            // Engine: key[i] = key[i % last] with translation (key[last] - key[0]) * (i / last) added.
            // Compute the quotient and index once per pair, sharing them between translation and
            // the other components. The next key is adjacent except at a cycle boundary.
            let (cycle, a) = if i0 < last {
                (0, i0)
            } else {
                let cycle = i0 / last;
                (cycle, i0 - cycle * last)
            };
            // Saturating: `frame = +inf` gives `i0 = usize::MAX`.
            let i1 = i0.saturating_add(1);
            let (next_cycle, b) = if i1 == i0 {
                (cycle, a)
            } else if a + 1 == last {
                (cycle + 1, 0)
            } else {
                (cycle, a + 1)
            };
            let pos = |i: usize, cycle: usize, k: usize| -> [f32; 3] {
                if i < last || n == 1 {
                    c.t[i.min(n - 1)]
                } else {
                    let f = cycle as f32;
                    let p = c.t[k];
                    [
                        c.cycle[0] * f + p[0],
                        c.cycle[1] * f + p[1],
                        c.cycle[2] * f + p[2],
                    ]
                }
            };
            let seg = if a + 1 == last { n } else { a };
            (
                lerp3(pos(i0, cycle, a), pos(i1, next_cycle, b), t),
                seg,
                a,
                b,
            )
        };
        let (scale, scale_rotation) = match &c.stretch {
            None => (IDENTITY_KEY.scale, IDENTITY_KEY.scale_rotation),
            Some(s) => (lerp3(s.s[a], s.s[b], t), s.sr[seg].at(t)),
        };
        Key {
            translation,
            rotation: c.rot[seg].at(t),
            scale,
            scale_rotation,
        }
    }
}

/// A trailer `CallbackPoint` / `CreateEntity` / `RemoveEntity` block with its frame read once
/// ([`Animation::events`]).
#[derive(Debug, Clone, Copy)]
pub struct TrailerEvent {
    /// `CallbackPoint`: the block's `frame` (0 when absent); entity events: its `frame` (-1 when absent).
    pub frame: f32,
    pub what: TrailerEventKind,
}

/// The callback point names the game acts on (`Character::AnimationCallback` and its skill / effect readers),
/// parsed once at load so events carry a `Copy` id; every other name is [`Callback::Other`].
macro_rules! callbacks {
    ($($v:ident = $n:literal),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Callback {
            $($v,)*
            Other,
        }

        impl Callback {
            const TABLE: &[(&str, Callback)] = &[$(($n, Callback::$v)),*];

            /// The point's name as the data spells it (a sound record's field key); empty for `Other`.
            pub fn name(self) -> &'static str {
                match self {
                    $(Callback::$v => $n,)*
                    Callback::Other => "",
                }
            }
        }
    };
}

callbacks! {
    End = "End",
    RightHandHit = "RightHandHit",
    LeftHandHit = "LeftHandHit",
    AllowInterrupt = "AllowInterrupt",
    StartJump = "StartJump",
    StopJump = "StopJump",
    Pickup = "Pickup",
    RagDoll = "ragDoll",
    Dissolve = "dissolve",
    OnDie = "OnDie",
    SkillScript = "SkillScript",
    Ps1Start = "PS1Start",
    Ps1End = "PS1End",
    Ps2Start = "PS2Start",
    Ps2End = "PS2End",
    Ps3Start = "PS3Start",
    Ps3End = "PS3End",
    Obstacle = "Obstacle",
    TurnStart = "TurnStart",
    TurnEnd = "TurnEnd",
    StopRotation = "StopRotation",
    Swipe = "Swipe",
    SwipeRight = "SwipeRight",
    SwipeLeft = "SwipeLeft",
    SwipeBoth = "SwipeBoth",
    SwipeRightOff = "SwipeRightOff",
    SwipeLeftOff = "SwipeLeftOff",
    SwipeBothOff = "SwipeBothOff",
    HideRightHand = "HideRightHand",
    ShowRightHand = "ShowRightHand",
    HideLeftHand = "HideLeftHand",
    ShowLeftHand = "ShowLeftHand",
    LeftFootstep = "L Footstep",
    RightFootstep = "R Footstep",
    DeathSound1 = "deathSound1",
    DeathSound2 = "deathSound2",
    DeathSound3 = "deathSound3",
    GenericSound1 = "genericSound1",
    GenericSound2 = "genericSound2",
    GenericSound3 = "genericSound3",
    GenericSound4 = "genericSound4",
    BodyFallSound = "bodyFallSound",
    VoiceSound1 = "voiceSound1",
    VoiceSound2 = "voiceSound2",
    VoiceSound3 = "voiceSound3",
    VoxSound = "voxSound",
    SpecialAttackSound1 = "specialAttackSound1",
    SpecialAttackSound2 = "specialAttackSound2",
    SpecialAttackSound3 = "specialAttackSound3",
    SpecialAttackSound4 = "specialAttackSound4",
}

impl Callback {
    /// The point named `name` (ASCII case-insensitive), `Other` if the game acts on none such. Load-time.
    pub fn parse(name: &str) -> Callback {
        Self::TABLE
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map_or(Callback::Other, |&(_, c)| c)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum TrailerEventKind {
    Callback(Callback),
    Entity {
        /// `CreateEntity` (false: `RemoveEntity`).
        create: bool,
        entity: Sym,
        attach: Sym,
    },
}

#[derive(Debug, Clone)]
pub struct Animation {
    /// 1 = headerless legacy, 2 = "ANM\x02".
    pub version: u32,
    pub num_frames: u32,
    /// Frames per second (`GetPose` uses frame = fps * ms / 1000).
    pub frame_rate: u32,
    pub tracks: Vec<Track>,
    /// The text trailer's `CallbackPoint` / `CreateEntity` / `RemoveEntity` blocks in trailer order.
    events: Vec<TrailerEvent>,
    /// The trailer's `RagDollData` block (the first), `None` without one.
    ragdoll: Option<RagdollData>,
    /// The latest frame of a `CallbackPoint` block, `None` without one.
    last_callback: Option<f32>,
    /// The skeletons this clip was matched to; every character playing it on one shares the map.
    track_maps: TrackMaps,
}

/// A clip's tracks matched to one skeleton's bones, built once per (clip, skeleton) by [`Animation::track_map`].
/// The maps of a clip are an append-only chain.
pub struct TrackMap {
    /// [`Mesh::skeleton`] of the bones it was built for.
    skeleton: u64,
    next: spin::Once<Box<TrackMap>>,
    /// Each track's bone index in the skeleton (`u16::MAX`: a bone it lacks).
    pub bones: Vec<u16>,
    /// The tracks cover every bone of the skeleton, so a sample overwrites a whole pose.
    pub full: bool,
    /// Each bone's track, the one [`Animation::track`] finds for its name (`u16::MAX`: none).
    by_bone: Vec<u16>,
}

#[derive(Default)]
struct TrackMaps(spin::Once<Box<TrackMap>>);

impl Clone for TrackMaps {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl core::fmt::Debug for TrackMaps {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("TrackMaps")
    }
}

/// `PhysicsUtil::GetEffectEnum` (Engine.dll).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RagdollEffect {
    /// 0: the bodies keep the character's motion.
    Crumple,
    /// 1: thrown along the motion's direction.
    TakeHit,
    /// 2: thrown every which way.
    Random,
}

impl RagdollEffect {
    /// "Crumple" 0, "Random" 2, anything else (empty too) 1.
    pub fn parse(s: &str) -> Self {
        match s {
            "Crumple" => RagdollEffect::Crumple,
            "Random" => RagdollEffect::Random,
            _ => RagdollEffect::TakeHit,
        }
    }
}

/// A clip's `RagDollData { effectType, direction (Push|Pull), elevation (Upward|Downward), push (Left|Right) }`
/// block (`GraphicsAnim::GetRagDollEffectType` & co.). A skill captures its clip's block
/// (`Skill::CaptureAnimationRagDollInfo`); its `effectType` is the hit's ragdoll effect when the skill names
/// none. Only the effect is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RagdollData {
    /// `effectType`; `None` when the block lacks it.
    pub effect: Option<RagdollEffect>,
}

fn trailer_events(trailer: &[MifBlock]) -> (Vec<TrailerEvent>, Option<f32>, Option<RagdollData>) {
    let mut last: Option<f32> = None;
    let mut ragdoll = None;
    let events = trailer
        .iter()
        .filter_map(|b| match b.kind {
            "CallbackPoint" => {
                let frame = b.int("frame").unwrap_or(0) as f32;
                last = Some(last.map_or(frame, |l| l.max(frame)));
                Some(TrailerEvent {
                    frame,
                    what: TrailerEventKind::Callback(Callback::parse(
                        b.str("name").unwrap_or_default(),
                    )),
                })
            }
            "CreateEntity" | "RemoveEntity" => Some(TrailerEvent {
                frame: b.int("frame").unwrap_or(-1) as f32,
                what: TrailerEventKind::Entity {
                    create: b.kind == "CreateEntity",
                    entity: Sym::new(b.str("entity").unwrap_or_default()),
                    attach: Sym::new(b.str("attach").unwrap_or_default()),
                },
            }),
            "RagDollData" => {
                ragdoll.get_or_insert(RagdollData {
                    effect: b.str("effectType").map(RagdollEffect::parse),
                });
                None
            }
            _ => None,
        })
        .collect();
    (events, last, ragdoll)
}

impl Animation {
    /// A file's frame count and frame rate, read from its header without parsing the tracks.
    pub fn header(data: &[u8]) -> Result<(u32, u32)> {
        let body = match data {
            [b'A', b'N', b'M', 2, rest @ ..] => rest,
            [b'A', b'N', b'M', v, ..] => bail!("unsupported ANM version {v}"),
            _ => data,
        };
        let mut r = Reader::new(body);
        let _bones = r.i32()?;
        Ok((r.u32()?, r.u32()?))
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        let (version, body) = if data.len() >= 4 && &data[..3] == b"ANM" {
            if data[3] != 2 {
                bail!("unsupported ANM version {}", data[3]);
            }
            (2, &data[4..])
        } else {
            (1, data)
        };
        let mut r = Reader::new(body);
        let nbones = r.i32()?;
        let num_frames = r.u32()?;
        let frame_rate = r.u32()?;
        if !(0..=4096).contains(&nbones) {
            bail!("bad bone count {nbones}");
        }
        let mut tracks = Vec::with_capacity(nbones as usize);
        for _ in 0..nbones {
            let bone = if version == 1 {
                crate::msh::name32(&mut r)?
            } else {
                r.string()?
            };
            let mut keys = Vec::with_capacity(r.capacity(num_frames as usize, 28));
            for _ in 0..num_frames {
                let translation = r.vec3()?;
                let q = [r.f32()?, r.f32()?, r.f32()?, r.f32()?];
                let (scale, sq) = if version == 1 {
                    ([1.0; 3], [0.0, 0.0, 0.0, 1.0])
                } else {
                    (r.vec3()?, [r.f32()?, r.f32()?, r.f32()?, r.f32()?])
                };
                let conj = |q: [f32; 4]| [-q[0], -q[1], -q[2], q[3]];
                keys.push(Key {
                    translation,
                    rotation: conj(q),
                    scale,
                    scale_rotation: conj(sq),
                });
            }
            tracks.push(Track::new(bone, keys));
        }
        let text = latin1_cow(r.bytes(r.remaining())?);
        let (events, last_callback, ragdoll) =
            trailer_events(&parse_mif(&text).context("anm text trailer")?);
        Ok(Self {
            version,
            num_frames,
            frame_rate,
            tracks,
            events,
            ragdoll,
            last_callback,
            track_maps: TrackMaps::default(),
        })
    }

    /// The track → bone map for `mesh`'s skeleton (case-insensitive names, as the engine's pose lookup), built on
    /// first use; every mesh with the same bone names shares it.
    pub fn track_map(&self, mesh: &Mesh) -> &TrackMap {
        let mut link = &self.track_maps.0;
        loop {
            let m = link.call_once(|| Box::new(self.build_track_map(mesh)));
            if m.skeleton == mesh.skeleton {
                return m;
            }
            link = &m.next;
        }
    }

    fn build_track_map(&self, mesh: &Mesh) -> TrackMap {
        let bones: Vec<u16> = self
            .tracks
            .iter()
            .map(|t| {
                mesh.bone_index(&t.bone)
                    .and_then(|i| u16::try_from(i).ok())
                    .unwrap_or(u16::MAX)
            })
            .collect();
        let mut covered = alloc::vec![false; mesh.bones.len()];
        for &b in &bones {
            if let Some(c) = covered.get_mut(b as usize) {
                *c = true;
            }
        }
        // At most 4096 tracks (`parse`), so an index fits a `u16`.
        let by_bone = mesh
            .bones
            .iter()
            .map(|b| {
                self.tracks
                    .iter()
                    .position(|t| t.bone.eq_ignore_ascii_case(&b.name))
                    .map_or(u16::MAX, |t| t as u16)
            })
            .collect();
        TrackMap {
            skeleton: mesh.skeleton,
            next: spin::Once::new(),
            full: covered.iter().all(|&c| c),
            bones,
            by_bone,
        }
    }

    pub fn events(&self) -> &[TrailerEvent] {
        &self.events
    }

    pub fn last_callback_frame(&self) -> Option<f32> {
        self.last_callback
    }

    pub fn track(&self, bone: &str) -> Option<&Track> {
        self.tracks
            .iter()
            .find(|t| t.bone.eq_ignore_ascii_case(bone))
    }

    pub fn ragdoll(&self) -> Option<RagdollData> {
        self.ragdoll
    }
}

/// Mesh-space skinning matrices for a pose (`GraphicsMesh::GetAbsCoords`):
/// `anim_abs[i] = anim_abs[parent] * bone.local * key(i)`,
/// `skin[i] = anim_abs[i] * inverse(bone.abs)`. Bones without a track use an identity key (bind
/// pose relative to the parent).
pub fn pose_mesh(
    mesh: &crate::msh::Mesh,
    anim: &Animation,
    frame: f32,
    looped: bool,
) -> (Vec<Coords>, Vec<Coords>) {
    let mut abs = Vec::new();
    pose_mesh_abs_into(mesh, anim, frame, looped, &mut abs);
    let skin = abs
        .iter()
        .zip(&mesh.bones)
        .map(|(a, b)| a.mul(&b.abs.inverse()))
        .collect();
    (abs, skin)
}

pub fn pose_mesh_abs_into(
    mesh: &crate::msh::Mesh,
    anim: &Animation,
    frame: f32,
    looped: bool,
    abs: &mut Vec<Coords>,
) {
    let n = mesh.bones.len();
    abs.clear();
    abs.resize(n, Coords::IDENTITY);
    let mut done = crate::msh::BoneSet::new(n);
    struct Ctx<'a> {
        mesh: &'a crate::msh::Mesh,
        anim: &'a Animation,
        /// [`TrackMap::by_bone`] of `mesh`'s skeleton.
        by_bone: &'a [u16],
    }
    fn go(
        i: usize,
        ctx: &Ctx<'_>,
        f: f32,
        l: bool,
        abs: &mut [Coords],
        done: &mut crate::msh::BoneSet,
    ) -> Coords {
        if done.contains(i) {
            return abs[i];
        }
        let b = &ctx.mesh.bones[i];
        let parent = b
            .parent
            .map(|p| go(p, ctx, f, l, abs, done))
            .unwrap_or(Coords::IDENTITY);
        let key = match ctx.by_bone[i] {
            u16::MAX => IDENTITY_KEY,
            t => ctx.anim.tracks[t as usize].sample(f, l),
        };
        abs[i] = parent.mul(&b.local).mul(&key.to_coords());
        done.insert(i);
        abs[i]
    }
    let ctx = Ctx {
        mesh,
        anim,
        by_bone: &anim.track_map(mesh).by_bone,
    };
    for i in 0..n {
        go(i, &ctx, frame, looped, abs, &mut done);
    }
}
