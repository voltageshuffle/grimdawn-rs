//! Particle effects (`.pfx`, `GAME::Effect`/`Emitter`/`EffectEntity`).
//!
//! Usage from other systems:
//! - [`spawn_effect_record`] for an `EffectEntity` record (reads `effectFile`,
//!   `localOrientFix`, `canBeSoft`), e.g. a skill's or projectile's fx,
//! - or insert an [`EffectSpec`] (`EffectSpec::pfx` for a raw `.pfx`) on any entity with a `Transform` (it
//!   follows the entity; world-space emitters leave trails, local ones move with it).
//!
//! Set `despawn_when_complete` for one-shot hit/cast effects; looping placed
//! effects run while their level is loaded. Effects farther than
//! [`SIM_RADIUS`] from the camera are paused and hidden, and a far looping
//! placed effect's init is deferred until the camera comes near.
//!
//! Each emitter is drawn by its own top-level mesh entity whose transform is
//! the engine's render frame (identity for world-space emitters, the effect's
//! coords for local ones), refilled every frame from the CPU simulation in
//! [`sim`] (storage buffer per emitter, see [`render`]). Lights (`bools[6]`) become point lights; with
//! `bools[7]` and not in simple mode one casts a point shadow of priority 1
//! ([`crate::render::point_shadow`]).
//!
//! Draw entities are frustum-culled by an origin-centred `Aabb` refitted each frame from the particles
//! ([`render::half_extents`]); an emitter culled in every view last frame keeps simulating (its lights,
//! decals and completion depend on it) but skips the buffer fill.
//!
//! PORT: the effects simulate in parallel across the task pool ([`update_effects`]; each emitter draws from its
//! own `rand()` stream, [`sim`]); what touches the world (decals, meshes, buffers, lights, despawns) follows in
//! one serial pass in query order.
//!
//! PORT: a finished emitter's material + storage buffer return to a pool ([`FxAssets`]) for the next emitter; and
//! during the loading cover [`preload_effects`] parses the player's skill effect pfx and every placed effect's pfx +
//! flipbook textures into the caches (the engine pre-loads through its resource manager).
//!
//! PORT: an effect whose files are still loading holds its pfx and the flipbooks already in, and a finished
//! background read is held for [`gd_game_core::weak_cache::FRESH_FRAMES`] (`FxAssets::fresh_*`), so the caches
//! cannot evict an effect's early files before its last one arrives (the engine's resource manager keeps a released
//! resource 5 s instead).
pub mod enchant;
pub mod items;
pub mod mesh;
pub mod render;
pub mod sim;

use crate::prelude::*;
use anvil_ecs::batching::BatchingStrategy;
use anvil_gfx::buffer::ShaderBuffer;
use anvil_gfx::material::MeshMaterial3d;
use anvil_platform::collections::{HashMap, IdMap};
use anvil_scene::light::NotShadowCaster;
use anvil_scene::math::Affine3A;
use anvil_scene::primitives::Aabb;
use anvil_scene::visibility::{NoAutoAabb, RenderLayers};
use gd_formats::pfx::Pfx;
use gd_formats::sym::Sym;
use gd_game_core::data::GameData;
use gd_game_core::visuals::DropDecal;
use render::ParticleMaterial;
use sim::{Coords, EmitterState, fx_density};

/// Effects beyond this distance from the camera's focus are not simulated.
pub const SIM_RADIUS: f32 = 90.0;

/// On a [`gd_game_core::visuals::PendingDecal`]: the decal of an effect spawned with
/// [`WithDecal`] (level-placed, mesh- or gate-attached), kept while that effect
/// lives (and by its own `life`).
#[derive(Clone, Copy)]
pub struct DecalOwner(pub Entity);
anvil_ecs::components!(DecalOwner);

/// On a particle's [`DropDecal`]: its quad is tilted to the terrain normal
/// under it (`Emitter::UpdateParticles`: the coords' Y is the level
/// terrain's `GetNormalInterpolated` at the point, up without terrain, with
/// the particle's random yaw about it).
pub struct GroundTilt;
anvil_ecs::components!(GroundTilt);

pub struct FxPlugin;

impl Plugin for FxPlugin {
    fn build(&self, app: &mut App) {
        app.register_required_components::<EffectSpec, Visibility>();
        // `GD_NO_FX`: leave effects out.
        #[cfg(feature = "dev")]
        if app
            .world()
            .resource::<gd_game_core::hooks::Hooks>()
            .render
            .no_fx
        {
            return;
        }
        app.init_assets::<Pfx>()
            .init_default::<FxAssets>()
            .add_observer(cleanup_effect)
            .add_systems(
                Update,
                preload_effects.run_if(gd_game_core::session::session_loading),
            )
            .add_systems(
                PostUpdate,
                (collect_fx_loads, init_effects, update_effects)
                    .chain()
                    .in_set(FxSystems)
                    .after(TransformSystems::Propagate),
            )
            .add_plugins((
                items::ItemFxPlugin,
                enchant::EnchantPlugin,
                mesh::FxMeshPlugin,
            ));
        #[cfg(feature = "dev")]
        app.init_default::<FxStats>();
    }
}

pub use gd_game_core::visuals::{EffectSource, EffectSpec, Restart, StopEmitting};

#[cfg(feature = "dev")]
#[derive(Default)]
pub struct FxStats {
    pub update_ms: f32,
}
#[cfg(feature = "dev")]
anvil_ecs::resources!(FxStats);

/// The effect start-up and simulation systems (PostUpdate, after transform
/// propagation): systems that place effects by hand run before them.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct FxSystems;
anvil_ecs::system_sets!(FxSystems);

/// On an effect drawn by another view than the world camera (a paper doll):
/// its emitter meshes and lights take these render layers, and it runs
/// whatever its distance from the world camera's focus ([`SIM_RADIUS`]).
#[derive(Clone)]
pub struct FxView(pub RenderLayers);
anvil_ecs::components!(FxView);

/// Spawns an `EffectEntity` record (e.g. `records/fx/.../x_fx01.dbr`) at
/// `transform`, with the record's ground decal ([`WithDecal`]).
pub fn spawn_effect_record(
    commands: &mut Commands,
    record: &'static str,
    transform: Transform,
) -> Entity {
    spawn_effect(commands, Sym::new(record), transform)
}

/// [`spawn_effect_record`] of an interned record.
pub fn spawn_effect(commands: &mut Commands, record: Sym, transform: Transform) -> Entity {
    commands
        .spawn((
            EffectSpec::record(record),
            transform,
            Visibility::default(),
            WithDecal,
        ))
        .id()
}

/// On an effect entity: its record's `decal` is placed when the effect
/// starts and kept while it lives ([`DecalOwner`]). Set by
/// [`spawn_effect_record`] (level-placed, mesh-, gate- and shrine-attached
/// effects); gameplay effects (`gd_game_core::visuals::spawn_fx`) place their
/// own timed decal.
pub struct WithDecal;
anvil_ecs::components!(WithDecal);

pub struct PlacedEffect {
    pub record: Sym,
    pub transform: Transform,
}

pub fn spawn_placed(commands: &mut Commands, p: &PlacedEffect) -> Entity {
    spawn_effect(commands, p.record, p.transform)
}

pub struct Effect {
    pub pfx: Handle<Pfx>,
    pub emitters: Vec<EmitterRuntime>,
    pub local_orient_fix: bool,
    pub despawn_when_complete: bool,
    /// This frame's [`coords_of`] the entity, set by [`update_effects`]' parallel pass for its serial one.
    coords: Coords,
}
anvil_ecs::components!(Effect);

pub struct EmitterRuntime {
    pub state: EmitterState,
    pub draw: Option<Draw>,
    pub light: Option<Entity>,
}

/// An emitter's mesh entity: a shared static quad mesh of `cap` particles and
/// the storage buffer that holds the particles ([`render`]).
pub struct Draw {
    pub entity: Entity,
    pub mesh: Handle<Mesh>,
    pub buffer: Handle<ShaderBuffer>,
    pub cap: usize,
    /// The buffer's size in bytes: at least [`render::buffer_bytes`]`(cap)`, more for a pooled buffer that grew for
    /// an earlier emitter (uploads keep the size).
    buffer_size: u64,
    drawn: Option<Drawn>,
}

/// A drawn emitter with particles this frame, as [`update_effects`]' parallel pass leaves it for the serial one.
struct Drawn {
    frame: Transform,
    /// The effect origin in the emitter's frame (the buffer's particle positions are relative to it).
    anchor: Vec3,
    ext: Vec3,
    fill: bool,
}

/// How many finished emitters' material + buffer pairs the pool keeps; beyond this the pairs drop and their assets
/// free with the despawned draw entities.
const PARTICLE_POOL_CAP: usize = 128;
#[derive(Default)]
pub struct FxAssets {
    /// Parsed effect files and flipbook textures (with their frame count), held weakly: a running effect holds
    /// its `.pfx` and its emitters' materials the textures; the last effect files used stay parsed (the cache's
    /// recent set).
    pfx: gd_game_core::weak_cache::WeakCache<Pfx>,
    textures: crate::textures::WeakHandles<Image, u32>,
    /// Background reads of effect files and flipbooks on first use during play ([`FxAssets::pfx_ready`],
    /// [`collect_fx_loads`]); a waiting effect holds those already in ([`init_effects`]' `FxWaiting`).
    loading: Vec<anvil_tasks::Job<(Sym, FxLoad)>>,
    /// A finished read, held [`gd_game_core::weak_cache::FRESH_FRAMES`] until its waiter takes it.
    fresh_pfx: gd_game_core::weak_cache::Fresh<Handle<Pfx>>,
    fresh_textures: gd_game_core::weak_cache::Fresh<Handle<Image>>,
    in_flight: gd_formats::sym::SymSet,
    quads: IdMap<usize, Handle<Mesh>>,
    /// `fx-instanced-quads`: the one quad mesh every emitter draws with.
    #[cfg(feature = "fx-instanced-quads")]
    strip: Option<Handle<Mesh>>,
    /// Finished emitters' (material, buffer, buffer size) triples, ready for the next emitter ([`cleanup_effect`]).
    pool: Vec<(Handle<ParticleMaterial>, Handle<ShaderBuffer>, u64)>,
}
anvil_ecs::resources!(FxAssets);

enum FxLoad {
    Pfx(Option<Pfx>),
    Texture(Option<Box<(Image, u32)>>),
}

enum Ready<T> {
    Done(T),
    Loading,
    Failed,
}

impl FxAssets {
    pub fn count(&self) -> (usize, usize) {
        (self.pfx.live(), self.textures.live())
    }

    /// Drops the loaded effects and their textures (the mounted mod changed); the quad meshes don't depend on the
    /// data.
    pub fn clear(&mut self) {
        self.pfx.clear();
        self.textures.clear();
        self.fresh_pfx.clear();
        self.fresh_textures.clear();
        self.loading.clear();
        self.in_flight.clear();
        self.pool.clear();
    }

    /// Starts reading `key` in the background ([`collect_fx_loads`] files it), once.
    fn fetch(&mut self, data: &GameData, key: Sym, texture: bool) {
        if !self.in_flight.insert(key) {
            return;
        }
        let data = *data;
        self.loading.push(anvil_tasks::Job::spawn(move || {
            let bytes = data.vfs.read(key.as_str());
            let load = if texture {
                FxLoad::Texture(
                    bytes
                        .and_then(gd_formats::tex::Tex::parse_owned)
                        .and_then(render::flipbook_image)
                        .inspect_err(|e| warn!("particle texture ", key, ": ", e))
                        .ok()
                        .map(Box::new),
                )
            } else {
                FxLoad::Pfx(
                    bytes
                        .and_then(|b| Pfx::parse(&b))
                        .inspect_err(|e| warn!("pfx ", key, ": ", e))
                        .ok(),
                )
            };
            (key, load)
        }));
    }

    /// The effect file `key` if parsed; else its read starts in the background.
    fn pfx_ready(&mut self, data: &GameData, key: Sym) -> Ready<Handle<Pfx>> {
        match self.pfx.get_kept(key) {
            Some(Some(p)) => Ready::Done(p),
            Some(None) => Ready::Failed,
            None => {
                self.fetch(data, key, false);
                Ready::Loading
            }
        }
    }

    /// Whether the flipbook `key` is loaded (or failed), its handle pushed to `held`; else its read starts in the
    /// background.
    fn texture_ready_held(
        &mut self,
        data: &GameData,
        key: Sym,
        held: &mut Vec<Handle<Image>>,
    ) -> bool {
        match self.textures.get(key) {
            Some(Some((h, _))) => {
                held.push(h);
                true
            }
            Some(None) => true,
            None => {
                self.fetch(data, key, true);
                false
            }
        }
    }

    pub fn pfx(
        &mut self,
        pfxs: &mut Assets<Pfx>,
        data: &GameData,
        key: Sym,
    ) -> Option<Handle<Pfx>> {
        self.pfx.get_or_load(pfxs, key, || {
            data.vfs
                .read(key.as_str())
                .and_then(|b| Pfx::parse(&b))
                .inspect_err(|e| warn!("pfx ", key, ": ", e))
                .ok()
        })
    }

    pub fn texture(
        &mut self,
        data: &GameData,
        key: Sym,
        images: &mut Assets<Image>,
    ) -> Option<(Handle<Image>, u32)> {
        if let Some(hit) = self.textures.get(key) {
            return hit;
        }
        let r = data
            .vfs
            .read(key.as_str())
            .and_then(gd_formats::tex::Tex::parse_owned)
            .and_then(render::flipbook_image);
        let t = match r {
            Ok((img, n)) => Some((images.add(img), n)),
            Err(e) => {
                warn!("particle texture ", key, ": ", e);
                None
            }
        };
        self.textures.insert(key, t.as_ref().map(|(h, n)| (h, *n)));
        t
    }

    pub fn quads(&mut self, cap: usize, meshes: &mut Assets<Mesh>) -> Handle<Mesh> {
        self.quads
            .entry(cap)
            .or_insert_with(|| meshes.add(render::quad_mesh(cap)))
            .clone()
    }

    /// The mesh of an emitter with room for `cap` particles: [`quads`](Self::quads), or with `fx-instanced-quads`
    /// the single shared quad.
    pub fn emitter_quads(&mut self, cap: usize, meshes: &mut Assets<Mesh>) -> Handle<Mesh> {
        #[cfg(feature = "fx-instanced-quads")]
        {
            let _ = cap;
            self.strip
                .get_or_insert_with(|| meshes.add(render::quad_mesh(1)))
                .clone()
        }
        #[cfg(not(feature = "fx-instanced-quads"))]
        self.quads(cap, meshes)
    }
}

/// A preloaded effect file and its flipbook textures, held so the caches keep them ([`preload_effects`]): on a
/// placed effect entity until it goes, and the player's skill effects for the session.
#[derive(Default)]
pub struct WarmFx {
    _pfx: Vec<Handle<Pfx>>,
    _textures: Vec<Handle<Image>>,
}
anvil_ecs::components!(WarmFx);

/// Parses `path`'s pfx and decodes its emitters' flipbook textures into the caches (no emitter builds), held by
/// `warm`.
fn warm_pfx(
    assets: &mut FxAssets,
    pfxs: &mut Assets<Pfx>,
    data: &GameData,
    images: &mut Assets<Image>,
    path: Sym,
    warm: &mut WarmFx,
) {
    let Some(pfx) = assets.pfx(pfxs, data, path) else {
        return;
    };
    for d in &pfxs.get(&pfx).expect("just loaded").emitters {
        if let Some(tex) = d.texture
            && let Some((h, _)) = assets.texture(data, tex, images)
        {
            warm._textures.push(h);
        }
    }
    warm._pfx.push(pfx);
}

/// An `EffectEntity` record's `effectFile` ([`warm_pfx`]); other records do nothing.
fn warm_record(
    assets: &mut FxAssets,
    pfxs: &mut Assets<Pfx>,
    data: &GameData,
    images: &mut Assets<Image>,
    record: Sym,
    warm: &mut WarmFx,
) {
    if let Some(file) = data.db.get_sym(record).and_then(|r| EffectInfo::of(r).file) {
        warm_pfx(assets, pfxs, data, images, file, warm);
    }
}

/// An `EffectEntity` record's fields [`init_effects`] reads, baked once per record.
struct EffectInfo {
    /// `effectFile`; `None` when empty or missing.
    file: Option<Sym>,
    /// `localOrientFix`.
    orient_fix: bool,
    /// `canBeSoft`.
    can_be_soft: bool,
    /// The record has a `decal` ([`WithDecal`]).
    decal: bool,
}

impl EffectInfo {
    fn of(rec: &gd_formats::arz::Record) -> gd_formats::arz::Derived<'_, Self> {
        static BAKED: gd_formats::arz::Side<EffectInfo> = gd_formats::arz::Side::new();
        BAKED.get_or_fresh(rec, || Self {
            file: rec.str("effectFile").map(Sym::new),
            orient_fix: rec.i32("localOrientFix").unwrap_or(0) != 0,
            can_be_soft: rec.bool("canBeSoft"),
            decal: rec.str("decal").is_some(),
        })
    }
}

/// During the loading cover: the skill effect records of the player's loadout and every placed effect spec warm the
/// pfx / texture caches once per session (file IO only; `init_effects` still defers a far placed effect's emitter
/// builds). The caches hold weakly, so what is warmed is held ([`WarmFx`]): by the placed entity, and the skills' by
/// `skills` for the session.
fn preload_effects(
    mut commands: Commands,
    data: Res<GameData>,
    mut assets: ResMut<FxAssets>,
    mut pfxs: ResMut<Assets<Pfx>>,
    mut images: ResMut<Assets<Image>>,
    players: Query<(
        &gd_game_core::player::Loadout,
        Option<&gd_game_core::weapon_pool::SkillLinks>,
    )>,
    placed: Query<(Entity, &EffectSpec), (Without<Effect>, Without<WarmFx>)>,
    mut skills: Local<Option<WarmFx>>,
    mut fresh: gd_game_core::session::NewSession,
) {
    if fresh.begun() {
        *skills = None;
    }
    if skills.is_none() {
        let warm = skills.insert(WarmFx::default());
        for (loadout, links) in &players {
            let book = loadout.effective_skills(data.db, data.skill_trees());
            for (skill, _) in &book.skills {
                let Some(rec) = data.db.get(skill.as_str()) else {
                    continue;
                };
                let li = book.effective_level(data.db, *skill).max(1) as usize - 1;
                let mods = gd_game_core::skill_fx::override_mods(
                    data.db,
                    links,
                    Some(&loadout.skills),
                    *skill,
                );
                let mut records: Vec<Sym> = Vec::new();
                let mut push = |r: Option<Sym>| {
                    if let Some(r) = r {
                        records.push(r);
                    }
                };
                push(gd_game_core::skill_fx::target_fx(rec, li, &mods));
                for slot in 0..3 {
                    push(gd_game_core::skill_fx::particle_effect(rec, slot, &mods));
                }
                push(gd_game_core::skill_fx::radius_effect(rec, li, &mods));
                push(gd_game_core::skill_fx::cone_effect(rec, li, &mods));
                push(gd_game_core::skill_fx::spin_aura(rec, li, &mods));
                push(gd_game_core::skill_fx::lightning(rec, &mods));
                for r in gd_game_core::skill_fx::beam_effects(rec, &mods) {
                    push(r);
                }
                for r in gd_game_core::skill_fx::projectile_effects(
                    data.db,
                    links,
                    Some(&loadout.skills),
                    rec,
                    &mods,
                    None,
                    &mut Vec::new(),
                )
                .into_iter()
                .flatten()
                {
                    push(Some(r));
                }
                push(gd_game_core::skill_fx::projectile_name(rec, li, &mods));
                for r in records {
                    warm_record(&mut assets, &mut pfxs, &data, &mut images, r, warm);
                }
            }
        }
    }
    for (e, spec) in &placed {
        let mut warm = WarmFx::default();
        match &spec.source {
            EffectSource::Pfx(p) => {
                warm_pfx(&mut assets, &mut pfxs, &data, &mut images, *p, &mut warm)
            }
            EffectSource::Record(r) => {
                warm_record(&mut assets, &mut pfxs, &data, &mut images, *r, &mut warm)
            }
        }
        commands.entity(e).try_put(warm);
    }
}

/// The effect's coords: the entity's frame without its scale, a mirror kept.
/// `Emitter::Update` / `EmitParticle` / `RenderPass`: the
/// emitter takes the entity's `WorldCoords` matrix as it is, so a frame that
/// mirrors (a weapon on the body's "R Hand" point, whose basis has det −1)
/// mirrors the particles' spawn points and velocities, and local particles are
/// drawn through it.
fn coords_of(g: &GlobalTransform) -> Coords {
    let a = g.affine();
    let m = Mat3::from(a.matrix3);
    Coords {
        rot: Mat3::from_cols(
            m.x_axis.normalize_or(Vec3::X),
            m.y_axis.normalize_or(Vec3::Y),
            m.z_axis.normalize_or(Vec3::Z),
        ),
        pos: Vec3::from(a.translation),
    }
}

/// `rot` (orthonormal, possibly a mirror) as a `Transform`'s rotation and a
/// ±1 scale.
fn rot_transform(rot: Mat3) -> (Quat, Vec3) {
    let (s, r, _) = Affine3A::from_mat3(rot).to_scale_rotation_translation();
    (r, s.signum())
}

/// Files the finished background reads ([`FxAssets::fetch`]) into the caches, kept warm until the waiting effects
/// take them.
fn collect_fx_loads(
    mut assets: ResMut<FxAssets>,
    mut pfxs: ResMut<Assets<Pfx>>,
    mut images: ResMut<Assets<Image>>,
) {
    assets.fresh_pfx.tick();
    assets.fresh_textures.tick();
    if assets.loading.is_empty() {
        return;
    }
    let assets = &mut *assets;
    let mut i = 0;
    while i < assets.loading.len() {
        let Some((key, load)) = assets.loading[i].poll() else {
            i += 1;
            continue;
        };
        drop(assets.loading.swap_remove(i));
        assets.in_flight.remove(&key);
        match load {
            FxLoad::Pfx(p) => {
                if let Some(p) = assets.pfx.put(&mut pfxs, key, p) {
                    assets.fresh_pfx.hold(p);
                }
            }
            FxLoad::Texture(t) => {
                let t = t.map(Box::into_inner).map(|(img, n)| (images.add(img), n));
                assets
                    .textures
                    .insert(key, t.as_ref().map(|(h, n)| (h, *n)));
                if let Some((h, _)) = t {
                    assets.fresh_textures.hold(h);
                }
            }
        }
    }
}

/// What [`init_effects`] holds for an effect still waiting on its flipbooks: its pfx and the flipbooks already in,
/// so the caches' recent sets cannot evict them before the last one arrives. Dropped when the effect starts or its
/// entity goes.
#[derive(Default)]
struct FxWaiting {
    pfx: Option<Handle<Pfx>>,
    textures: Vec<Handle<Image>>,
}

fn init_effects(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    q: Query<
        (
            Entity,
            &EffectSpec,
            &Transform,
            &GlobalTransform,
            Has<WithDecal>,
            Option<&FxView>,
        ),
        Without<Effect>,
    >,
    data: Res<GameData>,
    mut assets: ResMut<FxAssets>,
    pfxs: Res<Assets<Pfx>>,
    mut images: ResMut<Assets<Image>>,
    mut mats: ResMut<Assets<ParticleMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
    cams: Query<&gd_game_core::camera::GameCamera>,
    mut held: Local<HashMap<Entity, FxWaiting>>,
    mut taken: Local<FxWaiting>,
    mut started: Local<u32>,
) {
    held.retain(|e, _| q.contains(*e));
    let focus = cams.iter().next().map(|c| c.target);
    for (e, spec, tf, gt, with_decal, view) in &q {
        // Defer a far looping placed effect's init (pfx / texture / material
        // builds) until the camera comes near (`SIM_RADIUS`); one-shots and
        // other-view (paper doll) effects init at once.
        if !spec.despawn_when_complete
            && view.is_none()
            && focus.is_some_and(|f| f.distance(gt.translation()) >= SIM_RADIUS)
        {
            continue;
        }
        let (path, orient_fix, can_be_soft, has_decal) = match &spec.source {
            EffectSource::Pfx(p) => (Some(*p), false, false, false),
            EffectSource::Record(r) => match data.db.get_sym(*r) {
                Some(rec) => {
                    let info = EffectInfo::of(rec);
                    (info.file, info.orient_fix, info.can_be_soft, info.decal)
                }
                None => (None, false, false, false),
            },
        };
        let pfx = match path {
            None => Ready::Failed,
            Some(p) => assets.pfx_ready(&data, p),
        };
        let pfx = match pfx {
            Ready::Done(pfx) => pfx,
            // Read in the background: the effect starts once its file and flipbooks are in (the engine's
            // `ResourceLoader` loads in the background too).
            Ready::Loading => continue,
            Ready::Failed => {
                held.remove(&e);
                // A one-shot that never plays is complete: don't leave its bare entity behind.
                if spec.despawn_when_complete {
                    commands.entity(e).try_despawn();
                } else {
                    commands.entity(e).try_strip::<EffectSpec>();
                }
                continue;
            }
        };
        let file = pfxs.get(&pfx).expect("a held file is stored");
        // This frame's holds go into `taken` and swap with last frame's, which are dropped only after: a flipbook
        // the caches already let go of stays alive in between.
        let mut ready = true;
        for tex in file.emitters.iter().filter_map(|d| d.texture) {
            ready &= assets.texture_ready_held(&data, tex, &mut taken.textures);
        }
        if !ready {
            let w = held.entry(e).or_default();
            w.pfx = Some(pfx);
            core::mem::swap(&mut w.textures, &mut taken.textures);
            taken.textures.clear();
            continue;
        }
        taken.textures.clear();
        debug!(
            "effect ",
            match &spec.source {
                EffectSource::Pfx(s) | EffectSource::Record(s) => s.as_str(),
            },
            " -> ",
            path.map_or("-", |p| p.as_str()),
            " (",
            file.emitters.len(),
            " emitters) at ",
            tf.translation.x,
            ",",
            tf.translation.y,
            ",",
            tf.translation.z
        );
        // The record's ground decal ([`WithDecal`]), framed by the effect's world coords.
        if let (&EffectSource::Record(r), true, true) = (&spec.source, with_decal, has_decal) {
            let (_, rotation, translation) = gt.to_scale_rotation_translation();
            commands.spawn((
                gd_game_core::visuals::PendingDecal(r.as_str()),
                Transform {
                    translation,
                    rotation,
                    ..default()
                },
                DecalOwner(e),
            ));
        }
        let mut emitters = Vec::with_capacity(file.emitters.len());
        for (order, d) in file.emitters.iter().enumerate() {
            let mut frames = 1;
            // `GD_FX_SKIP=<emitter name>`: don't draw that emitter.
            #[cfg(feature = "dev")]
            let skip = hooks
                .render
                .fx_skip
                .as_ref()
                .is_some_and(|n| n.split(',').any(|n| n == d.name));
            #[cfg(not(feature = "dev"))]
            let skip = false;
            let draw = if skip {
                None
            } else if let Some(tex) = d.texture
                && let Some((img, n)) = assets.texture(&data, tex, &mut images)
            {
                frames = n;
                // One material (and buffer) per emitter: the particles live in the material's buffer. A pooled
                // pair's stale contents are never drawn (the entity hides until the first update).
                let cap = render::MIN_CAPACITY;
                let params = Vec4::new(
                    d.orient_vertically() as u32 as f32,
                    crate::render::distort::SCREEN_TEXTURE_SCALE,
                    d.distort_additive() as u32 as f32,
                    0.0,
                );
                // ReloadShader only supplies soft variants for three particle programs ([`Emitter::soft_capable`]).
                let soft = can_be_soft && d.soft_capable();
                let (mat, buffer, buffer_size) =
                    if let Some((mat, buffer, size)) = assets.pool.pop() {
                        if let Some(m) = mats.get_mut(&mat) {
                            m.params = params;
                            m.texture = img;
                            m.blend = d.blend();
                            m.soft = soft;
                            m.sort = d.sort_order();
                            m.order = order as u32;
                        }
                        (mat, buffer, size)
                    } else {
                        let size = render::buffer_bytes(cap);
                        let mut buf = ShaderBuffer::new(vec![[0.0f32; 4]]);
                        buf.resize_buffer(size);
                        let buffer = buffers.add(buf);
                        let mat = mats.add(ParticleMaterial {
                            params,
                            texture: img,
                            particles: buffer.clone(),
                            blend: d.blend(),
                            soft,
                            sort: d.sort_order(),
                            order: order as u32,
                        });
                        (mat, buffer, size)
                    };
                let mesh = assets.emitter_quads(cap, &mut meshes);
                let me = commands
                    .spawn((
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(mat),
                        Transform::IDENTITY,
                        Visibility::Hidden,
                        ViewVisibility::default(),
                        // Bounds from the particles each frame (`update_effects`); the quad
                        // mesh's positions are all zero.
                        Aabb::default(),
                        NoAutoAabb,
                        NotShadowCaster,
                    ))
                    .id();
                if let Some(v) = view {
                    commands.entity(me).put(v.0);
                }
                Some(Draw {
                    entity: me,
                    mesh,
                    buffer,
                    cap,
                    buffer_size,
                    drawn: None,
                })
            } else {
                None
            };
            let mut state = EmitterState::new(d, frames, fx_density(), *started);
            *started = started.wrapping_add(1);
            state.scale = spec.scale;
            state.loop_allowed = !spec.no_loop;
            let light = d.light().then(|| {
                commands
                    .spawn((
                        PointLight {
                            intensity: 0.0,
                            ..default()
                        },
                        Transform::IDENTITY,
                        Visibility::Hidden,
                        ViewVisibility::default(),
                    ))
                    .id()
            });
            if let (Some(l), Some(v)) = (light, view) {
                commands.entity(l).put(v.0);
            }
            if let Some(l) = light {
                if d.light_simple() {
                    commands.entity(l).put(crate::render::env::SimpleLight);
                } else if d.light_shadows() {
                    // `Emitter::UpdateLight` (priority = bools[7]) and
                    // `Light::AddToScene` (no shadow in simple mode, `Light.simpleMode`).
                    commands
                        .entity(l)
                        .put(crate::render::point_shadow::ShadowPriority(1));
                }
            }
            emitters.push(EmitterRuntime { state, draw, light });
        }
        commands.entity(e).put(Effect {
            pfx,
            emitters,
            local_orient_fix: orient_fix,
            despawn_when_complete: spec.despawn_when_complete,
            coords: Coords::IDENTITY,
        });
        held.remove(&e);
    }
}

/// Despawn the emitter meshes/lights with their effect; the drawn emitters' material + buffer pairs return
/// to the pool for the next effect ([`init_effects`]).
fn cleanup_effect(
    ev: On<Remove<Effect>>,
    q: Query<&Effect>,
    mats: Query<&MeshMaterial3d<ParticleMaterial>>,
    mut assets: ResMut<FxAssets>,
    mut commands: Commands,
) {
    if let Ok(fx) = q.get(ev.entity) {
        for em in &fx.emitters {
            if let Some(dr) = &em.draw {
                if let Ok(mat) = mats.get(dr.entity)
                    && assets.pool.len() < PARTICLE_POOL_CAP
                {
                    assets
                        .pool
                        .push((mat.0.clone(), dr.buffer.clone(), dr.buffer_size));
                }
                commands.entity(dr.entity).try_despawn();
            }
            if let Some(l) = em.light {
                commands.entity(l).try_despawn();
            }
        }
    }
}

/// Whether an effect is simulated this frame: shown and within [`SIM_RADIUS`] of the camera's `focus` (an effect
/// of another view runs at any distance).
pub fn simulated(
    pos: Vec3,
    inherited: Option<&InheritedVisibility>,
    other_view: bool,
    focus: Option<Vec3>,
) -> bool {
    inherited.is_none_or(|v| v.get())
        && (other_view || focus.is_none_or(|f| f.distance(pos) < SIM_RADIUS))
}

/// Advances the effects and hands the results to their draw entities and lights, in two passes. The parallel
/// one (`par_iter_mut`) does all the per-particle work, touching only the effect itself: each simulated
/// effect's emitters update (each draws from its own `rand()` stream, [`sim`]) and its drawn emitters' bounds
/// and buffer contents are computed ([`Drawn`]). The serial one, in query order as one loop over the effects
/// would, applies what touches the world: the drop decals, the mesh growth, the buffer uploads, the draw and
/// light components, the despawns and restarts.
fn update_effects(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    time: Res<Time>,
    mut fx: Query<(
        Entity,
        &mut Effect,
        &GlobalTransform,
        Option<&InheritedVisibility>,
        Option<&Restart>,
        Has<StopEmitting>,
        Has<FxView>,
        Option<&gd_game_core::visuals::EffectAnchors>,
    )>,
    mut draws: Query<
        (
            &mut Transform,
            &mut GlobalTransform,
            &mut Visibility,
            &ViewVisibility,
            &mut Aabb,
        ),
        (With<Mesh3d>, Without<Effect>),
    >,
    mut lights: Query<
        (&mut PointLight, &mut Transform, &mut GlobalTransform),
        (Without<Mesh3d>, Without<Effect>),
    >,
    cams: Query<&gd_game_core::camera::GameCamera>,
    // Only a growing emitter swaps its quad mesh (`fx-instanced-quads` keeps the one quad).
    #[cfg(not(feature = "fx-instanced-quads"))] mut meshes: ResMut<Assets<Mesh>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
    #[cfg(not(feature = "fx-instanced-quads"))] mut assets: ResMut<FxAssets>,
    pfxs: Res<Assets<Pfx>>,
    #[cfg(feature = "dev")] mut stats: ResMut<FxStats>,
) {
    #[cfg(feature = "dev")]
    let t0 = anvil_platform::time::Instant::now();
    let dt = time.delta_secs();
    let focus = cams.iter().next().map(|c| c.target);
    // At least 8 effects per task, up to 4 tasks per thread (particle counts differ a hundredfold).
    let batching = BatchingStrategy::new()
        .min_batch_size(8)
        .batches_per_thread(core::num::NonZeroU32::new(4).unwrap());
    let shown = &draws;
    fx.par_iter_mut().batching_strategy(batching).for_each(
        |(_, mut effect, g, inherited, _, stop, other_view, anchored)| {
            let coords = coords_of(g);
            let effect = &mut *effect;
            effect.coords = coords;
            if stop {
                for em in &mut effect.emitters {
                    em.state.stopped = true;
                }
            }
            if !simulated(coords.pos, inherited, other_view, focus) {
                return;
            }
            let pfx = pfxs
                .get(&effect.pfx)
                .expect("a running effect holds its file");
            for (d, em) in pfx.emitters.iter().zip(effect.emitters.iter_mut()) {
                // `EffectEntity::UpdateSelf`: a `SetAnchored` effect hands its
                // anchors to every emitter before the update.
                if let Some(a) = anchored {
                    em.state.set_anchors(a.0, a.1);
                }
                em.state.update(d, coords, dt);
                let particles = &em.state.particles;
                let Some(dr) = &mut em.draw else {
                    continue;
                };
                if particles.is_empty() {
                    continue;
                }
                let Ok((_, _, vis, seen, _)) = shown.get(dr.entity) else {
                    continue;
                };
                // Render frame: local particles live in the effect's coords
                // (translation only with localOrientFix); world ones in world space.
                let frame = if d.local() {
                    if effect.local_orient_fix {
                        Transform::from_translation(coords.pos)
                    } else {
                        let (rotation, scale) = rot_transform(coords.rot);
                        Transform {
                            translation: coords.pos,
                            rotation,
                            scale,
                        }
                    }
                } else {
                    Transform::IDENTITY
                };
                let anchor = frame
                    .compute_affine()
                    .inverse()
                    .transform_point3(coords.pos);
                // Off-screen last frame (frustum-culled in every view): keep simulating but skip the fill. Always
                // fill when just shown (a pooled or stale buffer) or about to grow.
                let fill = particles.len() > dr.cap || *vis != Visibility::Visible || seen.get();
                dr.drawn = Some(Drawn {
                    frame,
                    anchor,
                    ext: render::half_extents(particles, anchor),
                    fill,
                });
            }
        },
    );
    for (e, mut effect, _, inherited, restart, stop, other_view, _) in &mut fx {
        let effect = &mut *effect;
        let coords = effect.coords;
        if !simulated(coords.pos, inherited, other_view, focus) {
            if stop && effect.despawn_when_complete {
                commands.entity(e).try_despawn();
                continue;
            }
            for em in &effect.emitters {
                if let Some(dr) = &em.draw
                    && let Ok((_, _, mut vis, _, _)) = draws.get_mut(dr.entity)
                {
                    vis.set_if_neq(Visibility::Hidden);
                }
                if let Some(l) = em.light
                    && let Ok((mut pl, _, _)) = lights.get_mut(l)
                    && pl.intensity != 0.0
                {
                    pl.intensity = 0.0;
                }
            }
            continue;
        }
        let mut complete = true;
        let pfx = pfxs
            .get(&effect.pfx)
            .expect("a running effect holds its file");
        for (d, em) in pfx.emitters.iter().zip(effect.emitters.iter_mut()) {
            // Dead particles' drop decals (sim space → world: local emitters
            // live in the effect's coords). Only an emitter with a drop decal fills `dropped`.
            if let Some(decal) = d.drop_decal {
                for (p, yaw) in em.state.dropped.drain(..) {
                    let world = if d.local() {
                        if effect.local_orient_fix {
                            coords.pos + p
                        } else {
                            coords.rot * p + coords.pos
                        }
                    } else {
                        p
                    };
                    let rot = Quat::from_rotation_y(yaw.to_radians());
                    commands.spawn((
                        DropDecal(decal),
                        GroundTilt,
                        Transform::from_translation(world).with_rotation(rot),
                    ));
                }
            }
            complete &= em.state.is_complete();
            if let Some(dr) = &mut em.draw {
                let drawn = dr.drawn.take();
                if let Ok((mut t, mut gt, mut vis, _, mut aabb)) = draws.get_mut(dr.entity) {
                    // `None`: no particles.
                    if let Some(Drawn {
                        frame,
                        anchor,
                        ext,
                        fill,
                    }) = drawn
                    {
                        // Grow-only power-of-two capacity: a bigger quad mesh and buffer (`fx-instanced-quads`: the
                        // one quad stays).
                        let n = em.state.particles.len();
                        if n > dr.cap {
                            dr.cap = n.next_power_of_two();
                            dr.buffer_size = dr.buffer_size.max(render::buffer_bytes(dr.cap));
                            #[cfg(not(feature = "fx-instanced-quads"))]
                            {
                                dr.mesh = assets.quads(dr.cap, &mut meshes);
                                commands.entity(dr.entity).insert(Mesh3d(dr.mesh.clone()));
                            }
                        }
                        aabb.set_if_neq(Aabb::from_min_max(-ext, ext));
                        if fill && let Some(b) = buffers.get_mut(&dr.buffer) {
                            render::fill_buffer(
                                b,
                                &em.state.particles,
                                d.velocity_aligned(),
                                anchor,
                            );
                            b.resize_buffer(dr.buffer_size);
                        }
                        // The draw entity sits at the effect origin (the sort centre of the static mesh); the
                        // particles are relative to it.
                        let new = Transform {
                            translation: coords.pos,
                            rotation: frame.rotation,
                            scale: frame.scale,
                        };
                        t.set_if_neq(new);
                        gt.set_if_neq(GlobalTransform::from(new));
                        vis.set_if_neq(Visibility::Visible);
                    } else {
                        vis.set_if_neq(Visibility::Hidden);
                    }
                }
            }
            if let Some(l) = em.light
                && let Ok((mut pl, mut t, mut gt)) = lights.get_mut(l)
                && let Some(ls) = em.state.light(d, coords)
            {
                pl.color = Color::linear_rgb(ls.color.x, ls.color.y, ls.color.z);
                pl.range = ls.radius.max(0.1);
                // Same scale as the level FireLights; the deferred light buffer reads intensity / (40 000 × range)
                // as brightness.
                pl.intensity = 40_000.0 * ls.radius * ls.intensity;
                // `GD_NO_FX_LIGHTS=1`: effect lights off.
                #[cfg(feature = "dev")]
                if hooks.render.no_fx_lights {
                    pl.intensity = 0.0;
                }
                let tf = Transform::from_translation(ls.position);
                t.set_if_neq(tf);
                gt.set_if_neq(GlobalTransform::from(tf));
            }
        }
        if complete && effect.despawn_when_complete {
            commands.entity(e).try_despawn();
        } else if complete && let Some(r) = restart {
            commands.entity(e).try_strip::<Effect>().put(r.0.clone());
        }
    }
    #[cfg(feature = "dev")]
    {
        stats.update_ms = t0.elapsed().as_secs_f32() * 1000.0;
    }
}

pub fn collect_placed(
    level: &gd_formats::map::Level,
    data: &GameData,
    origin: Vec3,
) -> Vec<PlacedEffect> {
    let mut is_fx: IdMap<u32, bool> = IdMap::default();
    let mut out = Vec::new();
    for e in &level.entities {
        let rec = level.record_sym(e);
        if !*is_fx.entry(e.record).or_insert_with(|| {
            data.db
                .get_sym(rec)
                .is_some_and(|r| r.class == "EffectEntity")
        }) {
            continue;
        }
        let r = e.rotation;
        // Rows of the entity Mat3 are the local axes.
        let basis = Mat3::from_cols(
            Vec3::new(r[0], r[1], r[2]),
            Vec3::new(r[3], r[4], r[5]),
            Vec3::new(r[6], r[7], r[8]),
        );
        let rot = Quat::from_mat3(&basis).normalize();
        out.push(PlacedEffect {
            record: rec,
            transform: Transform::from_translation(origin + Vec3::from(e.position))
                .with_rotation(rot),
        });
    }
    out
}

/// The objects a mesh creates at its attach points (MIF `CreateEntity { attach, entity }`, e.g. the flame and the
/// light of a torch prop), as (record, record class, attach frame in mesh space), kept on the render model
/// ([`crate::model::ModelAsset::creations`]).
///
/// Engine.dll `Actor::CreateAttachmentsFromMesh` (called once from `Actor::UpdateSelf` / `FastUpdate` when the
/// actor's mesh has loaded): every actor, whatever its class, creates each `GraphicsMesh::GetCreationData` entry's
/// object and attaches it at the named attach point (`Actor::Attach`). Static level scenery goes through
/// [`mesh_attached`] (effects) and [`mesh_lights`], placed once in the world at the bind pose; scenery that moves and
/// record models go through [`spawn_mesh_attachments`], equipment worn by characters through [`items`]. PORT: only
/// effects and lights are created.
///
/// The bind-pose mesh-space frame (`MeshCreation::bind`) composes a bone-parented point with its bone's bind frame
/// (`GraphicsMesh::GetAttachedCoords`: bone abs × attach coords); [`spawn_mesh_attachments`] makes such effects and
/// lights follow the posed bone ([`crate::model::BoneFx`], `Actor::GetAttachedCoordsInRegion`).
pub(crate) fn mesh_creations(data: &GameData, m: &gd_formats::msh::Mesh) -> Vec<MeshCreation> {
    let mut out = Vec::new();
    for creation in m.create_entities() {
        let Some(class) = data
            .db
            .get_sym(creation.entity)
            .and_then(|r| match r.class {
                "EffectEntity" => Some(CreationKind::Effect),
                "FxMesh" => Some(CreationKind::FxMesh),
                class if crate::render::lights::is_light_class(class) => Some(CreationKind::Light),
                _ => None,
            })
        else {
            continue;
        };
        let ap = &m.attach[creation.attach];
        let c = &ap.coords;
        let basis = Mat3::from_cols(Vec3::from(c.x), Vec3::from(c.y), Vec3::from(c.z));
        let local = Affine3A::from_mat3_translation(basis, Vec3::from(c.origin));
        let bone = ap.parent_bone;
        let bind = bone.map_or(local, |i| {
            crate::model::coords_to_affine(&m.bones[i].abs) * local
        });
        out.push(MeshCreation {
            record: creation.entity,
            class,
            basis,
            origin: Vec3::from(c.origin),
            parent: ap.parent.clone(),
            bone,
            bind,
        });
    }
    out
}

/// What a [`MeshCreation`]'s record is (the classes the port creates).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CreationKind {
    Effect,
    FxMesh,
    Light,
}

#[derive(Clone)]
pub struct MeshCreation {
    pub record: Sym,
    pub class: CreationKind,
    pub basis: Mat3,
    pub origin: Vec3,
    pub parent: Option<String>,
    pub bone: Option<usize>,
    pub bind: Affine3A,
}

/// The light attachments (`crate::render::lights::is_light_class` records: `FireLight`, `DayNightLight`, the altars'
/// `PulseLight`, Kurn's `NightLight` lanterns) of `model` ([`mesh_creations`]) as (record, attach point in
/// mesh space).
pub fn mesh_lights(model: &crate::model::ModelAsset) -> impl Iterator<Item = (Sym, Vec3)> {
    model
        .creations
        .iter()
        .filter(|c| c.class == CreationKind::Light)
        .map(|c| (c.record, Vec3::from(c.bind.translation)))
}

/// The `EffectEntity` and `FxMesh` attachments of `model` ([`mesh_creations`])
/// as (record, attach frame, parent bone, is an `FxMesh`): the frame is
/// relative to the bone when there is one, else in mesh space.
pub fn mesh_effect_points(
    model: &crate::model::ModelAsset,
) -> impl Iterator<Item = (Sym, Affine3A, Option<&str>, bool)> {
    model
        .creations
        .iter()
        .filter(|c| c.class != CreationKind::Light)
        .map(|c| {
            (
                c.record,
                Affine3A::from_mat3_translation(c.basis, c.origin),
                c.parent.as_deref(),
                c.class == CreationKind::FxMesh,
            )
        })
}

/// An attach frame as an effect's transform: its orientation, no scale
/// (scale is not applied to particles).
pub fn affine_transform(a: Affine3A) -> Transform {
    let m = Mat3::from(a.matrix3);
    let rot = Quat::from_mat3(&Mat3::from_cols(
        m.x_axis.normalize_or(Vec3::X),
        m.y_axis.normalize_or(Vec3::Y),
        m.z_axis.normalize_or(Vec3::Z),
    ))
    .normalize();
    Transform::from_translation(Vec3::from(a.translation)).with_rotation(rot)
}

/// The `EffectEntity` attachments of `model`, a static object placed at `xf`, placed in the world
/// ([`mesh_creations`]): the bind-pose frame through the placement, its orientation only (scale is not applied to
/// particles).
pub fn mesh_attached(
    model: &crate::model::ModelAsset,
    xf: Affine3A,
) -> impl Iterator<Item = PlacedEffect> + '_ {
    model
        .creations
        .iter()
        .filter(|c| c.class == CreationKind::Effect)
        .map(move |c| PlacedEffect {
            record: c.record,
            transform: affine_transform(xf * c.bind),
        })
}

/// Spawns the `EffectEntity` and light attachments of `model` (see [`mesh_creations`]) as
/// children of `root`, the object the mesh belongs to: they follow it and go
/// with it, a bone-parented one following its posed bone ([`crate::model::BoneFx`]).
pub fn spawn_mesh_attachments(
    commands: &mut Commands,
    data: &GameData,
    model: &crate::model::ModelAsset,
    root: Entity,
) {
    for c in model.creations.iter() {
        let e = if c.class == CreationKind::Effect {
            spawn_effect(commands, c.record, affine_transform(c.bind))
        } else if c.class == CreationKind::Light {
            let Some(l) = data.db.get_sym(c.record).and_then(|rec| {
                crate::render::lights::light_from_record(rec, Vec3::from(c.bind.translation))
            }) else {
                continue;
            };
            crate::render::lights::spawn_light(commands, &l)
        } else {
            continue;
        };
        if let Some(bone) = c.bone {
            commands.entity(e).try_put(crate::model::BoneFx {
                root,
                bone,
                local: Affine3A::from_mat3_translation(c.basis, c.origin),
            });
        }
        crate::model::try_add_child(commands, root, e);
    }
}
