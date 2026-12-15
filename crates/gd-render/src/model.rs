//! `.msh` models: one mesh per material and fading section, skeletons as joint entities
//! whose `GlobalTransform` is written directly from the engine's pose math
//! (`gd_sim::anim::pose_abs_into`, the engine's `GetAbsCoords` math) so non-uniform/sheared bone keys are exact.
//! The same pass writes the skeleton's skinning palette ([`SkinPalette`]) for the drawers.
//!
//! PORT: the engine draws a mesh face set by face set (`GraphicsMesh`); the port merges the face sets that
//! share a material and fading section (`part_sections`) into one mesh with their index ranges
//! concatenated in face-set order, holding only the vertices they use. Bone indices are already global
//! (`Msh::global_bone_indices`), so the face sets' palettes are not needed to draw.
//!
//! Conventions: object space is right-handed, Y-up, matching
//! the engine's; the game winds front faces clockwise, so triangles are reversed.
//!
//! Animation entity events ([`anim_entities`] for object models,
//! [`character_anim_entities`] for characters), Engine.dll
//! `AnimChannel::Advance`: each `CreateEntity { frame, entity,
//! attach }` of the playing `.anm` fires as the channel's advance crosses its
//! frame — the same interval as the callback points, one wrap rule
//! (`gd_sim::anim::ChannelEvents::entities`; again on every pass of a looped
//! one) — and creates `entity` at the mesh's `attach` point (`Entity::
//! CreateAttachedEntity`: `ObjectManager` create, then the
//! actor's `Attach` by point name with the identity offset); an
//! `EffectEntity` (or subclass) made so is a self-deleting child
//! (`EffectEntity::MakeSelfDeletingChild`: it goes once its emitters are
//! done). Only the channel's current animation fires: `AnimChannel::Update`
//! passes the entity to the fading ones as null. Objects animate through the
//! same channel as characters ([`Animator`] + its `ObjectAnim` channel:
//! cross-fades, callbacks and entity events from the one advance).
//! A `RemoveEntity { frame, entity, attach }` passing removes the
//! first entity attached to the root with that record and attach point
//! (`Entity::RemoveAttachedEntity`: `Detach` + `DestroyObjectEx`, no fade).
//! The effect follows its attach point as posed this frame ([`AnimFx`]:
//! `Actor::GetAttachedCoordsInRegion`, the parent bone's posed frame × the
//! point, scaled by the actor) and goes with the root, unless the root has
//! [`DetachEffects`] (it then stops emitting and fades out where it is).
//! A `GibEffectEntity` also launches its gib meshes from the point
//! ([`AnimGibs`]; `GibEffectEntity::InitialUpdate`).
//! PORT:
//! the engine's `RemoveAttachedEntity` compares the attach name with a
//! function-static `Name` made from its first call's argument, the port
//! compares each event's own; paper dolls fire nothing.
//! PORT: the model cache holds its models weakly and each spawned part holds its model
//! ([`ModelRef`]), so a model and its meshes go with its last instance instead of 5 s after (the engine's
//! `BaseResourceManager`).
//! PORT: an animated object model out of every view (its bounds beyond `character::POSE_MARGIN` of every active
//! camera's frustum, the characters' rule) still advances its channel clock (`AnimChannel::advance_clock`), so its
//! callbacks and entity events run on and it resumes in phase, but its tracks are not sampled, it is not posed and its
//! joints are not written until it comes back ([`animate_skeletons`]).
//!
//! Load-time mesh pipeline ([`model_cpu`], per part; `anvil_scene::mesh`'s module doc has the passes):
//! - `Mesh::optimize`, lossless: the vertices identical in every attribute (vertex colours included) weld, the
//!   triangles left with two equal corners drop, a part whose triangle order is free (its material neither blends
//!   nor skips the depth write) is Tipsify-ordered, and every part's vertices are renumbered in first-use order.
//!   Skinned and wind parts keep all their attributes (joints, weights, colours move with their vertex).
//! - Unskinned parts: `Mesh::generate_shadow`, the depth passes' 20-byte stream (welded by position + uv0 for the
//!   alpha-tested / dissolving casters, by position for the rest), its position-only list simplified within
//!   [`SHADOW_ERROR`]. `.msh` files carry no lower levels of detail; skinned casters draw their full mesh.
//! - Both run once per exact part input: the model's parts go through the on-disk cache (`mesh_cache`, keyed by
//!   their vertex and index arrays and the passes' parameters), which replays the recorded result bit-identically.
//!
//! [`SHADOW_ERROR`] is the simplification's geometric bound (object space, metres): no surface of the position-only
//! list moves off an original triangle's plane, and no open edge or fold off its line, by more than it. Only the
//! opaque, windless, unskinned casters draw that list. 2 mm is about a tenth of an ultra sun-map texel near the view
//! (the 3072-texel LiSPSM map spans the receivers out to the 80 m shadow distance, warped toward the camera: about
//! 1-3 cm per texel at the 10-40 m camera distances), under half a 1024-texel point map's texel 2.5 m from its light
//! (the paraboloid's texel is 2-4 mrad, 5-10 mm there), under a pixel of the main view at its nearest zoom, and under
//! a quarter of the point receivers' 9 mm depth bias (the sun's is centimetres), so a surface the collapse moved
//! toward the light stays inside the depth tolerance the receivers already have (no new self-shadowing). The art is
//! already low-poly, so the bound, not the simplifier, limits the reduction. The alpha-tested lists stay whole: their
//! outline is the texture's alpha, which a geometric bound does not hold. Skinned parts are left out: they draw the
//! full vertex and index buffers, and a bound in bind pose does not survive skinning unless every collapse joins
//! vertices of identical joints and weights. Wind parts draw the full vertex (the sway reads the colour) and so the
//! full list.

use crate::prelude::*;
use crate::render::material::{MaterialAssets, MeshFacts, PartMaterial};
use crate::textures::Textures;
use anvil_gfx::view::{Bone, bone_of};
use anvil_scene::math::{Affine3A, Vec3A};
use anvil_scene::mesh::Indices;
use anvil_scene::primitives::Aabb;
use anvil_scene::skin::{SkinnedMesh, SkinnedMeshInverseBindposes};
use gd_formats::anm::Animation;
use gd_formats::msh::{AttachPoint, Coords, Mesh as Msh};
use gd_formats::sym::Sym;
use gd_game_core::character::{AnimCache, AnimCallback, CharPose, Character, mesh_of};
use gd_game_core::data::GameData;
use gd_game_core::data::ModChanged;
use gd_sim::anim::{self, AnimChannel, AnimType, Pose};

pub struct ModelPlugin;

impl Plugin for ModelPlugin {
    fn build(&self, app: &mut App) {
        app.init_assets::<ModelAsset>()
            .init_assets::<Msh>()
            .init_default::<ModelCache>()
            .init_default::<gd_game_core::character::AnimCache>()
            .init_default::<crate::render::terrain::TerrainLayers>()
            .add_message::<gd_game_core::data::ModChanged>()
            .add_message::<AnimGibs>()
            .configure_sets(First, gd_game_core::data::DataReloadSet)
            .add_systems(
                First,
                (drop_on_mod_change, collect_model_loads)
                    .chain()
                    .in_set(gd_game_core::data::DataReloadSet),
            )
            .register_required_components::<Animator, ObjectAnim>()
            .add_systems(
                PostUpdate,
                (
                    (
                        animate_skeletons,
                        anim_entities.in_set(AnimEntitySet),
                        follow_bone_fx,
                    )
                        .chain()
                        .after(TransformSystems::Propagate),
                    character_anim_entities
                        .in_set(AnimEntitySet)
                        .after(TransformSystems::Propagate),
                    // After the same-frame pose (characters and object models)
                    // and the events that create the effects, before the effect
                    // systems read their frames.
                    follow_anim_fx
                        .after(TransformSystems::Propagate)
                        .after(crate::character::CharacterRenderStage::Pose)
                        .after(animate_skeletons)
                        .after(anim_entities)
                        .after(character_anim_entities)
                        .before(crate::fx::FxSystems),
                ),
            );
        // `gd_game::session::set_mod_data` runs the same drop synchronously with the mod swap; the `First` run is the
        // backstop for a mount that bypassed it.
        app.world_mut()
            .insert_resource(gd_game_core::data::ModCacheDrop(drop_on_mod_change));
    }
}

/// GPU-ready parts of a model, shared by every instance (each part holds it, [`ModelRef`]). A part is the face
/// sets of one material and fading section merged (module doc).
pub struct ModelAsset {
    pub msh: Handle<Msh>,
    pub parts: Vec<(Handle<Mesh>, PartMaterial)>,
    pub part_materials: Vec<u32>,
    /// Mesh section (`Msh::sections` index, the face set's +64 int) of each
    /// part; `None` when the part's material can never fade (no "…T.ssh"
    /// variant of its shader, [`transparent_variant_exists`]).
    pub part_sections: Vec<Option<u32>>,
    pub skinned_bounds: Aabb,
    pub mesh: MeshFacts,
    pub inverse_bindposes: Option<Handle<SkinnedMeshInverseBindposes>>,
    pub creations: Vec<crate::fx::MeshCreation>,
    /// A skinned model's bone frames in mesh space, bind pose (the joints' start).
    pub joint_frames: Vec<Affine3A>,
}

impl ModelAsset {
    pub fn msh_material<'a>(
        &self,
        meshes: &'a Assets<Msh>,
        i: u32,
    ) -> Option<&'a gd_formats::msh::Material> {
        meshes.get(&self.msh)?.materials.get(i as usize)
    }
}

/// On each part entity of a spawned model: the model, kept while the instance lives ([`ModelCache`] holds it
/// weakly).
#[derive(Component)]
pub struct ModelRef(pub Handle<ModelAsset>);

#[derive(Resource, Default)]
pub struct ModelCache {
    models: gd_game_core::weak_cache::WeakCache<ModelAsset>,
    mounted: Option<String>,
    loading: Vec<anvil_tasks::Job<(Sym, Option<(Msh, ModelCpu)>)>>,
    in_flight: anvil_platform::collections::HashSet<Sym>,
    fresh: gd_game_core::weak_cache::Fresh<Handle<ModelAsset>>,
}

/// The render caches keyed by asset path (models, animations, textures, effects, terrain layers, shaders and grass
/// materials) hold files of the mounted data; when `GameData`'s mounted mod changes they are emptied, so a mod's
/// overrides are loaded and models share the new `BodyCache` meshes.
pub fn drop_on_mod_change(world: &mut World) {
    let Some(data) = world.get_resource::<GameData>() else {
        return;
    };
    let active = data.active_mod();
    if world.resource::<ModelCache>().mounted.as_deref() == active {
        return;
    }
    let active = active.map(str::to_owned);
    let mut cache = world.resource_mut::<ModelCache>();
    cache.models.clear();
    cache.loading.clear();
    cache.in_flight.clear();
    cache.fresh.clear();
    cache.mounted = active;
    world
        .resource_mut::<gd_game_core::character::AnimCache>()
        .clips
        .clear();
    if let Some(mut t) = world.get_resource_mut::<Textures>() {
        t.clear();
    }
    if let Some(mut fx) = world.get_resource_mut::<crate::fx::FxAssets>() {
        fx.clear();
    }
    world
        .resource_mut::<crate::render::terrain::TerrainLayers>()
        .clear();
    world
        .resource_mut::<crate::render::material::MaterialCache>()
        .clear();
    world.write_message(ModChanged);
}

#[derive(Component)]
pub struct Skeleton {
    pub msh: Handle<Msh>,
    pub joints: Vec<Entity>,
    pub inverse_bindposes: Handle<SkinnedMeshInverseBindposes>,
}

/// On a skeleton's first joint: the skeleton's world-space skinning palette, `joint_world[j] ×
/// inverse_bindpose[j]` per joint. The system that writes the joints' [`GlobalTransform`]s writes it in
/// the same pass, so the drawers read one slice per skeleton instead of visiting every joint
/// (`gfx::palette`); it is empty until the skeleton is first posed, and stays empty for a skeleton
/// whose joints another system moves (the drawers then build it from the joints).
#[derive(Component, Default)]
pub struct SkinPalette(pub Vec<Bone>);

impl SkinPalette {
    pub fn entry(world: &Affine3A, inverse_bindpose: &Mat4) -> Bone {
        bone_of(Mat4::from(*world) * *inverse_bindpose)
    }
}

/// Plays one animation on a skeleton: the fields are the clip to play (a replaced or mutated `Animator` restarts it
/// with a cross-fade, one whose time alone moved seeks it); the playback runs through the required `ObjectAnim`
/// channel. `time` is seconds into the clip, written back each frame as the channel advances.
#[derive(Component)]
pub struct Animator {
    pub anim: Handle<Animation>,
    pub time: f32,
    pub speed: f32,
    pub looped: bool,
}

/// The [`AnimChannel`] behind an [`Animator`] (required component): objects animate through the same channel as
/// characters (module doc).
#[derive(Component, Default)]
pub(crate) struct ObjectAnim {
    channel: AnimChannel,
    pose: Pose,
    abs: Vec<Coords>,
    /// The joints lag [`Self::pose`] or the root: posing was skipped while the model was out of
    /// view (`character::near_view`); the first frame back in view poses it again.
    stale: bool,
    /// The channel's clock ran ahead of [`Self::pose`] (out of view, `AnimChannel::advance_clock`): the next
    /// frame in view samples it again, even a settled clip.
    unsampled: bool,
    /// (anim, time, speed, looped) the channel was last synced with.
    synced: Option<(Handle<Animation>, f32, f32, bool)>,
    events: anim::ChannelEvents,
}

/// An animation event's `GibEffectEntity` record fired at the point `at` ([`AnimEntitySet`]): its gib meshes launch
/// the same frame (after the set, before this frame's bounds and visibility).
#[derive(Message)]
pub struct AnimGibs {
    pub record: Sym,
    pub at: Vec3,
}

/// The systems firing the animation entity events ([`anim_entities`], [`character_anim_entities`];
/// PostUpdate, after transform propagation), which write [`AnimGibs`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct AnimEntitySet;

/// The PostUpdate systems that spawn models; a part has its material from the spawn, so what reads its material or
/// render layers orders after them. Every other spawner runs in `Update`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModelSpawnSet;

/// An entity an animation created at an attach point of `root` (module doc):
/// it follows the point as posed each frame.
#[derive(Component)]
pub struct AnimFx {
    pub root: Entity,
    pub record: Sym,
    /// The attach point's name ([`AttachPoint::sym`]), its parent bone and frame.
    pub attach: Sym,
    pub parent_bone: Option<usize>,
    pub coords: Coords,
    pub detach: bool,
    pub scale: f32,
}

/// What an animation event does with a record, baked once per record ([`AnimEntityInfo::of`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnimEntityKind {
    Effect,
    Gib,
    FxMesh,
    Other,
}

struct AnimEntityInfo {
    kind: AnimEntityKind,
    /// An `FxMesh`'s `scale`.
    scale: f32,
}

impl AnimEntityInfo {
    fn of(rec: &gd_formats::arz::Record) -> gd_formats::arz::Derived<'_, Self> {
        static BAKED: gd_formats::arz::Side<AnimEntityInfo> = gd_formats::arz::Side::new();
        BAKED.get_or_fresh(rec, || Self {
            kind: match rec.class {
                "EffectEntity" => AnimEntityKind::Effect,
                "GibEffectEntity" => AnimEntityKind::Gib,
                "FxMesh" => AnimEntityKind::FxMesh,
                _ => AnimEntityKind::Other,
            },
            scale: rec.f32("scale").unwrap_or(1.0),
        })
    }
}

/// An effect or light at a bone-parented attach point of `root`'s mesh
/// (record models, animated level scenery): follows the posed bone, `local` being the attach frame relative to the
/// bone (`Actor::Attach` to a bone). Assets hide an attachment this way (the Mogdrogen shrine's `FX_Rune` sits on an
/// unskinned bone 15 m below until the restore animation raises it).
#[derive(Component)]
pub struct BoneFx {
    pub root: Entity,
    pub bone: usize,
    pub local: Affine3A,
}

/// The world frame of an attachment this frame: `anchor`, the posed frame it hangs on (a joint, a character's posed
/// attach point, a weapon root, the root itself), × `local`, its frame relative to it; a `stationary` one (an
/// `FxMesh` with `stationaryAttachment`, the root given) keeps its place on the root but not the root's turn
/// (Engine.dll `Entity::UpdateAttachedEntities` / `Actor::FastUpdate`: each update its attach
/// offset becomes the parent's rotation transposed, applied after the attach frame). Every follower places by it.
pub fn attach_frame(
    anchor: Affine3A,
    local: Affine3A,
    stationary: Option<&GlobalTransform>,
) -> Affine3A {
    let world = anchor * local;
    match stationary {
        Some(root) => world * Affine3A::from_quat(root.rotation().inverse()),
        None => world,
    }
}

/// A named attach point of a character's body mesh, resolved to its index when first read and again only when the
/// body mesh changes (a form swap): the readers' per-frame cost is the pose lookup, not a name scan.
#[derive(Clone)]
pub struct BodyPoint {
    name: &'static str,
    body: Option<anvil_scene::assets::AssetId<Msh>>,
    index: Option<usize>,
}

impl BodyPoint {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            body: None,
            index: None,
        }
    }

    fn point<'a>(
        &mut self,
        c: &Character,
        meshes: &'a Assets<Msh>,
    ) -> Option<(&'a Msh, &'a AttachPoint)> {
        let body = c.mesh(meshes);
        if self.body != Some(c.body.id()) {
            self.body = Some(c.body.id());
            self.index = body.attach_index(self.name);
        }
        Some((body, &body.attach[self.index?]))
    }

    /// The point's origin in model space on `c`'s posed body (`Actor::GetAttachPointCoords`).
    pub fn posed(&mut self, c: &Character, p: &CharPose, meshes: &Assets<Msh>) -> Option<Vec3> {
        let (body, point) = self.point(c, meshes)?;
        Some(Vec3::from(point.coords_in(p.posed(body)).origin))
    }

    /// The point's frame in model space on `c`'s posed body (`Actor::GetAttachPointCoords`).
    pub fn posed_frame(
        &mut self,
        c: &Character,
        p: &CharPose,
        meshes: &Assets<Msh>,
    ) -> Option<Affine3A> {
        let (body, point) = self.point(c, meshes)?;
        Some(coords_to_affine(&point.coords_in(p.posed(body))))
    }

    /// The point's origin in model space in the bind pose.
    pub fn bind(&mut self, c: &Character, meshes: &Assets<Msh>) -> Option<Vec3> {
        let (body, point) = self.point(c, meshes)?;
        let parent = point
            .parent_bone
            .map_or(Coords::IDENTITY, |i| body.bones[i].abs);
        Some(Vec3::from(parent.mul(&point.coords).origin))
    }
}

/// Places [`BoneFx`] attachments (a child of their root) at their bone's pose.
pub(crate) fn follow_bone_fx(
    mut fx: Query<(&BoneFx, &mut Transform, &mut GlobalTransform)>,
    roots: Query<(&GlobalTransform, &Skeleton), Without<BoneFx>>,
    joints: Query<&GlobalTransform, (Without<Skeleton>, Without<BoneFx>)>,
) {
    for (f, mut tf, mut g) in &mut fx {
        let Ok((root, skel)) = roots.get(f.root) else {
            continue;
        };
        let Some(joint) = skel.joints.get(f.bone).and_then(|j| joints.get(*j).ok()) else {
            continue;
        };
        let world = attach_frame(joint.affine(), f.local, None);
        let local = root.affine().inverse() * world;
        let t = crate::fx::affine_transform(local);
        tf.set_if_neq(t);
        // After Propagate: write the global frame too so the attachment follows this frame's posed bone.
        g.set_if_neq(GlobalTransform::from(world));
    }
}

/// On a model root: effects its animations attached stay when it goes,
/// stop emitting and finish (`FixedItemTeleport::UpdateSelf`:
/// a removed personal portal detaches its `EffectEntity` children,
/// `StopEmitting`, and leaves them in the world).
#[derive(Component)]
pub struct DetachEffects;

/// Fires the entity events the objects' channel advances crossed this frame
/// (module doc): `animate_skeletons` just collected them.
#[allow(clippy::type_complexity)] // engine system params / bundled query tuples
fn anim_entities(
    mut commands: Commands,
    data: Res<GameData>,
    meshes: Res<Assets<Msh>>,
    mut roots: Query<
        (
            Entity,
            &GlobalTransform,
            &Skeleton,
            &mut ObjectAnim,
            Has<DetachEffects>,
        ),
        Without<ExternalPose>,
    >,
    joints: Query<&GlobalTransform, Without<Skeleton>>,
    made: Query<(Entity, &AnimFx)>,
) {
    for (e, gt, skel, mut st, detach) in &mut roots {
        // Read first: draining an empty list would still flag every animated object changed.
        if st.events.entities.is_empty() {
            continue;
        }
        for ev in st.events.entities.drain(..) {
            if ev.create {
                let msh = mesh_of(&meshes, &skel.msh);
                let Some(point) = msh.attach_index_sym(ev.attach).map(|i| &msh.attach[i]) else {
                    continue;
                };
                let world = attach_world(
                    point.parent_bone,
                    &point.coords,
                    gt,
                    None,
                    Some(skel),
                    &meshes,
                    &joints,
                    None,
                );
                create_attached(&mut commands, &data, e, point, world, ev.entity, detach);
            } else {
                remove_attached(&mut commands, &made, e, ev.entity, ev.attach);
            }
        }
    }
}

/// Fires the entity events each character's advance crossed this frame ([`CharPose::events`], module doc).
fn character_anim_entities(
    mut commands: Commands,
    data: Res<GameData>,
    meshes: Res<Assets<Msh>>,
    mut chars: Query<(
        Entity,
        &GlobalTransform,
        &Character,
        &mut CharPose,
        Has<gd_game_core::character::DollBody>,
    )>,
    joints: Query<&GlobalTransform, Without<Skeleton>>,
    made: Query<(Entity, &AnimFx)>,
) {
    for (e, gt, c, mut p, doll) in &mut chars {
        if p.events.entities.is_empty() {
            continue;
        }
        // Paper dolls fire nothing (module doc); clear so events do not pile up.
        let mut events = core::mem::take(&mut p.events.entities);
        if !doll {
            for ev in &events {
                if ev.create {
                    let msh = c.mesh(&meshes);
                    let Some(point) = msh.attach_index_sym(ev.attach).map(|i| &msh.attach[i])
                    else {
                        continue;
                    };
                    let world = attach_world(
                        point.parent_bone,
                        &point.coords,
                        gt,
                        Some((c, &p)),
                        None,
                        &meshes,
                        &joints,
                        None,
                    );
                    create_attached(&mut commands, &data, e, point, world, ev.entity, false);
                } else {
                    remove_attached(&mut commands, &made, e, ev.entity, ev.attach);
                }
            }
        }
        events.clear();
        p.events.entities = events;
    }
}

/// `point`'s world frame on `root` as posed now: a character's posed bones, an
/// object model's posed joint, or the point in the root's space without a
/// parent bone (`Actor::GetAttachedCoordsInRegion`, module doc); `stationary`: [`attach_frame`].
#[allow(clippy::too_many_arguments)] // the point's two fields and the root's pose sources
fn attach_world<F: anvil_ecs::query::QueryFilter>(
    parent_bone: Option<usize>,
    coords: &Coords,
    root: &GlobalTransform,
    character: Option<(&Character, &CharPose)>,
    skel: Option<&Skeleton>,
    meshes: &Assets<Msh>,
    joints: &Query<&GlobalTransform, F>,
    stationary: Option<&GlobalTransform>,
) -> Affine3A {
    if let Some((c, p)) = character {
        let abs = p.posed(c.mesh(meshes));
        let bone = parent_bone
            .and_then(|i| abs.get(i))
            .unwrap_or(&Coords::IDENTITY);
        let local = coords_to_affine(&bone.mul(coords));
        return attach_frame(root.affine(), local, stationary);
    }
    let anchor = parent_bone
        .zip(skel)
        .and_then(|(b, s)| s.joints.get(b))
        .and_then(|j| joints.get(*j).ok())
        .unwrap_or(root);
    attach_frame(anchor.affine(), coords_to_affine(coords), stationary)
}

/// `Entity::CreateAttachedEntity` of an animation event (module doc). Attach
/// frames can be mirrored (`FX_Floor` on the endless rift: y = -Y); a
/// quaternion cannot hold a mirror, so the transform keeps it as a negative scale.
fn create_attached(
    commands: &mut Commands,
    data: &GameData,
    root: Entity,
    point: &AttachPoint,
    world: Affine3A,
    record: Sym,
    detach: bool,
) {
    let Some(rec) = data.db.get_sym(record) else {
        return;
    };
    let info = AnimEntityInfo::of(rec);
    let tf = Transform::from_matrix(Mat4::from(world));
    let fx = |scale| AnimFx {
        root,
        record,
        attach: point.sym,
        parent_bone: point.parent_bone,
        coords: point.coords,
        detach,
        scale,
    };
    match info.kind {
        AnimEntityKind::Effect | AnimEntityKind::Gib => {
            let mut spec = gd_game_core::visuals::EffectSpec::record(record);
            spec.despawn_when_complete = true;
            commands.spawn((
                spec,
                tf,
                GlobalTransform::from(tf),
                Visibility::default(),
                fx(1.0),
            ));
            if info.kind == AnimEntityKind::Gib {
                commands.write_message(AnimGibs {
                    record,
                    at: tf.translation,
                });
            }
        }
        AnimEntityKind::FxMesh => {
            commands.spawn((
                gd_game_core::visuals::FxMeshRequest(record),
                tf,
                GlobalTransform::from(tf),
                fx(info.scale),
            ));
        }
        AnimEntityKind::Other => {}
    }
}

/// `Entity::RemoveAttachedEntity`: the first entity attached to
/// `root` with this record (and this attach point, when one is named) goes now.
fn remove_attached(
    commands: &mut Commands,
    made: &Query<(Entity, &AnimFx)>,
    root: Entity,
    record: Sym,
    attach: Sym,
) {
    let any_point = attach.as_str().is_empty();
    if let Some((e, _)) = made
        .iter()
        .find(|(_, f)| f.root == root && f.record == record && (any_point || f.attach == attach))
    {
        commands.entity(e).try_despawn();
    }
}

/// Animation effects follow their attach point as posed; when the root goes
/// they go too, or stop emitting ([`DetachEffects`]). A `stationaryAttachment`
/// mesh effect keeps its place on the root but not the root's turn
/// (`Entity::UpdateAttachedEntities`). A root
/// can itself be such an effect (an animated `FxMesh` firing its own events):
/// parents go first, and a child is carried by its parent's move this pass
/// (the parent's joints were posed from its old frame).
#[allow(clippy::type_complexity)] // engine system params / bundled query tuples
fn follow_anim_fx(
    mut commands: Commands,
    mut fx: Query<
        (
            Entity,
            &AnimFx,
            &mut Transform,
            Has<crate::fx::mesh::Stationary>,
        ),
        Without<gd_game_core::visuals::FxMeshRequest>,
    >,
    meshes: Res<Assets<Msh>>,
    roots: Query<(Option<(&Character, &CharPose)>, Option<&Skeleton>)>,
    mut globals: Query<&mut GlobalTransform>,
    mut order: Local<Vec<(u8, Entity)>>,
    mut moved: Local<anvil_ecs::entity::EntityHashMap<(GlobalTransform, Affine3A)>>,
) {
    // Nesting depth: the effect roots above each effect (bounded, so a
    // malformed cycle cannot hang).
    order.clear();
    order.extend(fx.iter().map(|(e, f, ..)| {
        let mut depth = 0u8;
        let mut r = f.root;
        while depth < 8
            && let Ok((_, p, ..)) = fx.get(r)
        {
            r = p.root;
            depth += 1;
        }
        (depth, e)
    }));
    order.sort_unstable_by_key(|&(d, _)| d);
    // Effects moved this pass: their old frame and the move (old → new).
    moved.clear();
    for &(_, e) in order.iter() {
        let Ok((_, f, mut tf, stationary)) = fx.get_mut(e) else {
            continue;
        };
        let frame = match (roots.get(f.root), globals.get(f.root)) {
            (Ok((c, s)), Ok(&now)) => {
                let (root, carry) = moved
                    .get(&f.root)
                    .copied()
                    .unwrap_or((now, Affine3A::IDENTITY));
                let stationary = stationary.then_some(&now);
                Some(
                    carry
                        * attach_world(
                            f.parent_bone,
                            &f.coords,
                            &root,
                            c,
                            s,
                            &meshes,
                            &globals.as_readonly(),
                            stationary,
                        ),
                )
            }
            _ => None,
        };
        match frame {
            Some(m) => {
                let mut t = Transform::from_matrix(Mat4::from(m));
                t.scale *= f.scale;
                tf.set_if_neq(t);
                // After Propagate and the same-frame pose: write the global frame directly so the effect follows
                // this frame's attach point.
                if let Ok(mut g) = globals.get_mut(e) {
                    let (old, new) = (*g, GlobalTransform::from(t));
                    if g.set_if_neq(new) {
                        moved.insert(e, (old, new.affine() * old.affine().inverse()));
                    }
                }
            }
            None if f.detach => {
                commands
                    .entity(e)
                    .try_strip::<AnimFx>()
                    .try_put(crate::fx::StopEmitting);
            }
            None => commands.entity(e).try_despawn(),
        }
    }
}

pub fn coords_to_mat4(c: &Coords) -> Mat4 {
    Mat4::from_cols_array(&c.to_mat4())
}

pub fn coords_to_affine(c: &Coords) -> Affine3A {
    Affine3A::from_cols(c.x.into(), c.y.into(), c.z.into(), c.origin.into())
}

impl ModelCache {
    pub fn count(&self) -> usize {
        self.models.live()
    }

    /// The render model of the mesh at `path`, built once while an instance holds it ([`ModelRef`]). The parsed
    /// mesh is gd-game's (`gd_game_core::creature::BodyCache`), so a character's `Character::body` and the model's
    /// `ModelAsset::msh` are the same handle. Loads on the spot; see [`ModelCache::model_ready`].
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn model(
        &mut self,
        data: &GameData,
        bodies: &mut gd_game_core::creature::BodyCache,
        path: &str,
        models: &mut Assets<ModelAsset>,
        msh_assets: &mut Assets<Msh>,
        meshes: &mut Assets<Mesh>,
        mats: &mut MaterialAssets,
        bindposes: &mut Assets<SkinnedMeshInverseBindposes>,
        textures: &mut Textures,
        images: &mut Assets<Image>,
    ) -> Option<Handle<ModelAsset>> {
        let key = Sym::new(path);
        self.models.get_or_load(models, key, || {
            let handle = bodies.get(msh_assets, data, path)?;
            let msh = msh_assets.get(&handle)?;
            Some(finish_model(
                model_cpu(data, msh, false),
                msh,
                handle,
                data,
                meshes,
                mats,
                bindposes,
                textures,
                images,
            ))
        })
    }

    /// The render model of the mesh at `path` when it is built; otherwise its load starts in the background
    /// ([`collect_model_loads`] finishes it on a later frame) and this returns [`Ready::Loading`].
    pub fn model_ready(
        &mut self,
        data: &GameData,
        bodies: &gd_game_core::creature::BodyCache,
        path: &str,
    ) -> Ready<Handle<ModelAsset>> {
        self.model_ready_sym(data, bodies, Sym::new(path))
    }

    /// [`Self::model_ready`] of an interned path (the per-frame check of a model still loading).
    pub fn model_ready_sym(
        &mut self,
        data: &GameData,
        bodies: &gd_game_core::creature::BodyCache,
        key: Sym,
    ) -> Ready<Handle<ModelAsset>> {
        match self.models.get_kept(key) {
            Some(Some(m)) => return Ready::Done(m),
            Some(None) => return Ready::Failed,
            None => {}
        }
        if self.in_flight.contains(&key) {
            return Ready::Loading;
        }
        if let Some(None) = bodies.loaded(key) {
            self.models.insert(key, None);
            return Ready::Failed;
        }
        self.in_flight.insert(key);
        let data = *data;
        self.loading.push(anvil_tasks::Job::spawn(move || {
            let msh = data
                .vfs
                .read(key.as_str())
                .and_then(|b| Msh::parse(&b))
                .inspect_err(|e| warn!("mesh {key}: {e:#}"))
                .ok();
            let parsed = msh.map(|m| {
                let cpu = model_cpu(&data, &m, true);
                (m, cpu)
            });
            (key, parsed)
        }));
        Ready::Loading
    }
}

pub enum Ready<T> {
    Done(T),
    Loading,
    Failed,
}

/// Main-thread time a frame spends finishing background model loads (`finish_model`, GPU uploads) before leaving
/// the rest for the next frame. Outside gameplay ([`LoadFast`]) the cap widens: no gameplay needs the frame
/// time, and draining the queue fast is the whole job.
pub const FINISH_BUDGET: core::time::Duration = core::time::Duration::from_millis(2);

/// Not in gameplay (`AppState` other than `InGame` — the loading cover, the menu and its backdrop build,
/// set by the binary): background-load finishers and level spawning may spend most of a frame instead of
/// their in-game slice.
#[derive(Resource, Default)]
pub struct LoadFast(pub bool);

pub fn finish_budget(fast: Option<Res<LoadFast>>) -> core::time::Duration {
    if fast.is_some_and(|f| f.0) {
        core::time::Duration::from_millis(12)
    } else {
        FINISH_BUDGET
    }
}

/// Finishes the models read in the background ([`ModelCache::model_ready`], within [`finish_budget`]):
/// files their meshes and textures and
/// adds their GPU assets, kept warm until the waiting spawns take them. Stops after [`finish_budget`] is spent.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
pub fn collect_model_loads(
    mut cache: ResMut<ModelCache>,
    data: Res<GameData>,
    mut bodies: ResMut<gd_game_core::creature::BodyCache>,
    mut models: ResMut<Assets<ModelAsset>>,
    mut msh_assets: ResMut<Assets<Msh>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: MaterialAssets,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    mut textures: ResMut<Textures>,
    mut images: ResMut<Assets<Image>>,
    fast: Option<Res<LoadFast>>,
) {
    cache.fresh.tick();
    if cache.loading.is_empty() {
        return;
    }
    let cache = &mut *cache;
    let deadline = anvil_platform::time::Instant::now() + finish_budget(fast);
    let mut done = 0;
    let mut i = 0;
    while i < cache.loading.len() {
        if done > 0 && anvil_platform::time::Instant::now() >= deadline {
            break;
        }
        let Some((key, parsed)) = cache.loading[i].poll() else {
            i += 1;
            continue;
        };
        drop(cache.loading.swap_remove(i));
        cache.in_flight.remove(&key);
        done += 1;
        let Some((msh, cpu)) = parsed else {
            cache.models.insert(key, None);
            continue;
        };
        // One parsed mesh per path: a body gd-game parsed meanwhile is the one the model keeps.
        let (handle, spare) = match bodies.loaded(key) {
            Some(Some(h)) => (h, Some(msh)),
            _ => {
                let h = msh_assets.add(msh);
                bodies.put(key, &h);
                (h, None)
            }
        };
        let msh = match &spare {
            Some(m) => m,
            None => msh_assets.get(&handle).expect("just added"),
        };
        let model = finish_model(
            cpu,
            msh,
            handle,
            &data,
            &mut meshes,
            &mut mats,
            &mut bindposes,
            &mut textures,
            &mut images,
        );
        let handle = models.add(model);
        cache.models.insert_kept(key, &handle);
        cache.fresh.hold(handle);
    }
}

/// Whether a material shader has the transparent variant a faded section
/// draws with.
///
/// Engine.dll `GraphicsMesh::LoadMaterials`: each material loads its shader (`MeshMaterial.shader`) and the same name
/// with 'T' inserted before the extension (`Engine::TransparentShaderName`) as its transparent shader
/// (`MeshMaterial.transparentShader`), or the shader itself when that file does not exist.
/// `GraphicsMeshInstance::GetShader2` draws a section with opacity < 1 with the transparent one, and
/// `GraphicsMeshInstance::RenderPass` always draws a material whose two shaders are the same. So
/// "standardstatic_nofade.ssh" (no "…_nofadeT.ssh" exists) marks the parts of a see-through object that stay.
pub fn transparent_variant_exists(vfs: &gd_formats::vfs::Vfs, shader: &str) -> bool {
    let s = shader.replace('\\', "/");
    match s.rfind('.') {
        Some(i) => vfs.exists(&format!("{}T{}", &s[..i], &s[i..])),
        None => false,
    }
}

/// the engine tangents (xyz, w = handedness of the stored bitangent) of a mesh's vertices; empty without
/// normals and tangents.
pub fn msh_tangents(msh: &Msh) -> Vec<[f32; 4]> {
    let v = &msh.vertices;
    let n = msh.num_vertices as usize;
    if v.tangents.len() != n || v.normals.len() != n {
        return Vec::new();
    }
    (0..n)
        .map(|i| {
            let (nn, t) = (Vec3::from(v.normals[i]), Vec3::from(v.tangents[i]));
            let b = v.bitangents.get(i).map(|b| Vec3::from(*b));
            let w = b.map_or(1.0, |b| if nn.cross(t).dot(b) < 0.0 { -1.0 } else { 1.0 });
            [t.x, t.y, t.z, w]
        })
        .collect()
}

/// A model's data built off the game thread ([`model_cpu`]): the parsed mesh, each part's vertex data, the inverse
/// bind poses, the mesh's creations and (for a background load) its materials' textures decoded. [`finish_model`]
/// adds the GPU assets and materials.
struct ModelCpu {
    facts: MeshFacts,
    parts: Vec<CpuPart>,
    bounds: Option<Aabb>,
    inverse_bindposes: Option<Vec<Mat4>>,
    creations: Vec<crate::fx::MeshCreation>,
    textures: Vec<(gd_formats::sym::Sym, Option<(Image, u8)>)>,
    shaders: Vec<(
        gd_formats::sym::Sym,
        Option<crate::render::material::ShaderInfo>,
    )>,
}

/// One part of a [`ModelCpu`]: the face sets of one material and fading section merged into one mesh over the
/// vertices they use (module doc). The mesh carries the vertex colours of a mesh that has them; [`finish_model`]
/// drops them when the material reads none.
struct CpuPart {
    mesh: Mesh,
    material: u32,
    section: Option<u32>,
}

/// The shadow simplification's geometric bound, metres in object space (module doc).
const SHADOW_ERROR: f32 = 0.002;

fn gather<T: Copy>(src: &[T], used: &[u32]) -> Vec<T> {
    used.iter().map(|&u| src[u as usize]).collect()
}

fn model_cpu(data: &GameData, msh: &Msh, decode_textures: bool) -> ModelCpu {
    let v = &msh.vertices;
    let skinned = !v.bone_weights.is_empty() && !msh.bones.is_empty();
    let n = msh.num_vertices as usize;

    let tangents = msh_tangents(msh);
    let joints = skinned.then(|| msh.global_bone_indices());
    // Vertex colours drive the foliage wind and tint the vertex-colour shaders (`FLAG_VERTEX_COLOR`,
    // `FLAG_VERTEX_ALPHA`); only those parts get them. B8G8R8A8 (Direct3D11.dll
    // `Direct3DVertexDeclaration::Direct3DVertexDeclaration`).
    let has_colors = v.colors.len() == n;
    let colors: Vec<[f32; 4]> = if has_colors {
        v.colors
            .iter()
            .map(|c| [c[2], c[1], c[0], c[3]].map(|x| x as f32 / 255.0))
            .collect()
    } else {
        Vec::new()
    };
    // Some meshes store weights summing to < 1 (influences beyond four dropped, e.g. coat tails). Skinning here is
    // in world space, where the missing part would pull a vertex toward the world origin; the game skins in model
    // space. Normalise them.
    let weights: Vec<[f32; 4]> = if skinned {
        v.bone_weights
            .iter()
            .map(|w| {
                let s: f32 = w.iter().sum();
                if s > 1e-4 {
                    w.map(|x| x / s)
                } else {
                    [1.0, 0.0, 0.0, 0.0]
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    // Whether each material can fade: its shader has a "…T.ssh" variant ([`transparent_variant_exists`]).
    let fades: Vec<bool> = msh
        .materials
        .iter()
        .map(|m| transparent_variant_exists(data.vfs, &m.shader))
        .collect();
    // The face sets merged by (material, fading section), in face-set order (module doc): their triangles in the
    // mesh's vertex numbering.
    let mut groups: Vec<(u32, Option<u32>, Vec<u16>)> = Vec::new();
    for fs in &msh.face_sets {
        // A skinned mesh's set with an empty bone palette has only zero blend weights (`Msh::validate`): the
        // engine's skinning collapses it to the model origin, so it never shows (the weight fallback below would
        // pin it to bone 0).
        if skinned && fs.bones.is_empty() {
            continue;
        }
        let s = fs.start_face as usize * 3;
        let e = (s + fs.num_faces as usize * 3).min(msh.indices.len());
        if s >= e {
            continue;
        }
        let section = fades
            .get(fs.material as usize)
            .is_some_and(|f| *f)
            .then_some(fs.section.max(0) as u32);
        let g = match groups
            .iter()
            .position(|(m, sec, _)| *m == fs.material && *sec == section)
        {
            Some(g) => g,
            None => {
                groups.push((fs.material, section, Vec::new()));
                groups.len() - 1
            }
        };
        // Reverse winding: game front faces are clockwise.
        for t in msh.indices[s..e].as_chunks::<3>().0 {
            groups[g].2.extend_from_slice(&[t[0], t[2], t[1]]);
        }
    }
    // Analysed here for both paths (the main-thread load files them in the cache, as the background one).
    let mut shaders: Vec<gd_formats::sym::Sym> = msh
        .materials
        .iter()
        .map(|m| gd_formats::sym::Sym::new(&m.shader))
        .collect();
    shaders.sort_unstable();
    shaders.dedup();
    let analysed: Vec<_> = shaders
        .into_iter()
        .map(|s| (s, crate::render::material::analyse_shader(data, s, skinned)))
        .collect();
    // Whether a material's triangle order is free (no blending within the part; a fading section's colour pass
    // blends only over the depth its depth pass left): those parts are reordered for the vertex cache. `analysed`
    // is sorted by shader.
    let order_free = |material: usize| {
        msh.materials.get(material).is_some_and(|m| {
            let s = gd_formats::sym::Sym::new(&m.shader);
            analysed
                .binary_search_by_key(&s, |(k, _)| *k)
                .ok()
                .and_then(|i| analysed[i].1.as_ref())
                .is_some_and(|i| i.states.blend.is_none() && i.states.depth_write)
        })
    };
    // Each part keeps only the vertices its triangles use, renumbered in first-use order.
    let mut remap = vec![u32::MAX; n];
    let mut meshes = Vec::with_capacity(groups.len());
    let mut passes = Vec::with_capacity(groups.len());
    let mut slots = Vec::with_capacity(groups.len());
    for (material, section, mut idx) in groups {
        let mut used: Vec<u32> = Vec::new();
        for i in &mut idx {
            let r = &mut remap[*i as usize];
            if *r == u32::MAX {
                *r = used.len() as u32;
                used.push(*i as u32);
            }
            *i = *r as u16;
        }
        for &u in &used {
            remap[u as usize] = u32::MAX;
        }
        meshes.push(Mesh {
            positions: gather(&v.positions, &used),
            normals: if v.normals.len() == n {
                gather(&v.normals, &used)
            } else {
                Vec::new()
            },
            uv0: v
                .uvs
                .first()
                .filter(|u| u.len() == n)
                .map_or_else(Vec::new, |uv| gather(uv, &used)),
            // TEXCOORD1: detail-map UVs (standard*detail shaders).
            uv1: v
                .uvs
                .get(1)
                .filter(|u| u.len() == n)
                .map_or_else(Vec::new, |uv| gather(uv, &used)),
            tangents: if tangents.is_empty() {
                Vec::new()
            } else {
                gather(&tangents, &used)
            },
            joints: joints.as_ref().map_or_else(Vec::new, |j| gather(j, &used)),
            weights: if joints.is_some() {
                gather(&weights, &used)
            } else {
                Vec::new()
            },
            colors: if has_colors {
                gather(&colors, &used)
            } else {
                Vec::new()
            },
            indices: Indices::U16(idx),
            ..Mesh::new()
        });
        passes.push(anvil_scene::mesh::Prepare {
            order_free: order_free(material as usize),
            // The depth passes' welded, cache-ordered geometry (skinned casters read the full vertex).
            shadow_error: (!skinned).then_some(SHADOW_ERROR),
        });
        slots.push((material, section));
    }
    let mut mesh_scratch = anvil_scene::mesh::MeshScratch::default();
    crate::mesh_cache::prepare(&mut meshes, &passes, &mut mesh_scratch);
    let mut skin_scratch = anvil_scene::mesh::SkinBoundsScratch::default();
    let parts = meshes
        .into_iter()
        .zip(slots)
        .map(|(mut mesh, (material, section))| {
            if skinned && !mesh.generate_skin_bounds(&mut skin_scratch) {
                mesh = Mesh::new();
            }
            CpuPart {
                mesh,
                material,
                section,
            }
        })
        .collect();
    let mut textures = Vec::new();
    if decode_textures {
        let mut keys: Vec<gd_formats::sym::Sym> = msh
            .materials
            .iter()
            .flat_map(|m| &m.params)
            .filter_map(|p| match &p.value {
                gd_formats::msh::ParamValue::Texture(t) if !t.is_empty() => {
                    Some(gd_formats::sym::Sym::new(t))
                }
                _ => None,
            })
            .collect();
        keys.sort_unstable();
        keys.dedup();
        textures = keys
            .into_iter()
            .map(|k| {
                // A mesh-embedded path that does not resolve is a leftover the records override
                // ([`Textures::get_embedded`]): not a warning.
                let img = crate::textures::decode(data, k.as_str())
                    .inspect_err(|e| debug!("texture {k}: {e:#}"))
                    .ok();
                (k, img)
            })
            .collect();
    }
    ModelCpu {
        facts: MeshFacts {
            skinned,
            tangents: !tangents.is_empty(),
            colors: has_colors,
        },
        parts,
        bounds: skinned.then(|| conservative_bounds(&v.positions)),
        inverse_bindposes: skinned.then(|| {
            msh.bones
                .iter()
                .map(|b| coords_to_mat4(&b.abs.inverse()))
                .collect()
        }),
        creations: crate::fx::mesh_creations(data, msh),
        textures,
        shaders: analysed,
    }
}

#[allow(clippy::too_many_arguments, reason = "engine system params")]
fn finish_model(
    cpu: ModelCpu,
    msh: &Msh,
    body: Handle<Msh>,
    data: &GameData,
    meshes: &mut Assets<Mesh>,
    mats: &mut MaterialAssets,
    bindposes: &mut Assets<SkinnedMeshInverseBindposes>,
    textures: &mut Textures,
    images: &mut Assets<Image>,
) -> ModelAsset {
    let ModelCpu {
        facts,
        parts: cpu_parts,
        bounds,
        inverse_bindposes,
        creations,
        textures: decoded,
        shaders,
    } = cpu;
    for (key, img) in decoded {
        textures.put(key, img, images);
    }
    for (path, info) in shaders {
        mats.cache.put_shader(path, info);
    }
    let color_material: Vec<bool> = msh
        .materials
        .iter()
        .map(|m| {
            facts.colors
                && mats
                    .cache
                    .shader_info(data, &m.shader, facts.skinned)
                    .is_some_and(|i| i.wind.is_some() || i.vertex_color || i.vertex_alpha)
        })
        .collect();
    let mut materials: Vec<PartMaterial> = msh
        .materials
        .iter()
        .map(|m| mats.msh_material(data, m, facts, textures, images))
        .collect();
    if materials.is_empty() {
        materials.push(mats.plain());
    }
    let mut parts = Vec::with_capacity(cpu_parts.len());
    let mut part_materials = Vec::with_capacity(cpu_parts.len());
    let mut part_sections = Vec::with_capacity(cpu_parts.len());
    for CpuPart {
        mut mesh,
        material,
        section,
    } in cpu_parts
    {
        if color_material.get(material as usize) != Some(&true) {
            mesh.colors = Vec::new();
        }
        let mat = materials
            .get(material as usize)
            .cloned()
            .unwrap_or_else(|| materials[0].clone());
        parts.push((meshes.add(mesh), mat));
        part_materials.push(material);
        part_sections.push(section);
    }
    ModelAsset {
        creations,
        msh: body,
        parts,
        part_materials,
        part_sections,
        skinned_bounds: bounds.unwrap_or_default(),
        mesh: facts,
        joint_frames: if inverse_bindposes.is_some() {
            msh.bones.iter().map(|b| coords_to_affine(&b.abs)).collect()
        } else {
            Vec::new()
        },
        inverse_bindposes: inverse_bindposes
            .map(|b| bindposes.add(SkinnedMeshInverseBindposes::from(b))),
    }
}

/// A static culling AABB generous enough to enclose a skinned mesh's animation range: twice the whole mesh's
/// bind-pose half-extents plus half a metre.
fn conservative_bounds(positions: &[[f32; 3]]) -> Aabb {
    let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for &v in positions {
        let v = Vec3::from_array(v);
        min = min.min(v);
        max = max.max(v);
    }
    if positions.is_empty() {
        (min, max) = (Vec3::splat(-0.5), Vec3::splat(0.5));
    }
    let a = Aabb::from_min_max(min, max);
    Aabb {
        center: a.center,
        half_extents: a.half_extents * 2.0 + Vec3A::splat(0.5),
    }
}

#[derive(Component)]
pub struct ExternalPose;

/// Spawns a model instance as children of `root`; its parts hold the model ([`ModelRef`]).
pub fn spawn_model(
    commands: &mut Commands,
    root: Entity,
    models: &Assets<ModelAsset>,
    model: &Handle<ModelAsset>,
) {
    spawn_model_with(commands, root, models, model, |_, m| m.clone());
}

/// [`spawn_model`] under a root spawned after this frame's transform propagation with its world
/// frame `at` already written: the parts and the joints take their world frames from it now, so the model draws
/// this frame.
pub fn spawn_model_at(
    commands: &mut Commands,
    root: Entity,
    models: &Assets<ModelAsset>,
    model: &Handle<ModelAsset>,
    at: &GlobalTransform,
) {
    spawn_parts(commands, root, models, model, |_, m| m.clone(), Some(at));
}

/// `commands.entity(parent).add_child(child)` that survives a parent another system despawned in the same
/// frame (a level unloaded right after its breakables were added): the orphaned child is despawned instead
/// of the command panicking.
pub fn try_add_child(commands: &mut Commands, parent: Entity, child: Entity) {
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_ok() {
            world.entity_mut(child).insert(ChildOf(parent));
        } else if let Ok(c) = world.get_entity_mut(child) {
            c.despawn();
        }
    });
}

/// Like [`spawn_model`], with a per-part material choice
/// `(part material index, default material) -> material`. Returns the part entities.
pub fn spawn_model_with(
    commands: &mut Commands,
    root: Entity,
    models: &Assets<ModelAsset>,
    model: &Handle<ModelAsset>,
    material: impl FnMut(u32, &PartMaterial) -> PartMaterial,
) -> Vec<Entity> {
    spawn_parts(commands, root, models, model, material, None)
}

/// [`spawn_model_with`]; `at`: the root's world frame, written to the parts and joints at once
/// ([`spawn_model_at`]), else propagation and [`animate_skeletons`] place them.
fn spawn_parts(
    commands: &mut Commands,
    root: Entity,
    models: &Assets<ModelAsset>,
    handle: &Handle<ModelAsset>,
    mut material: impl FnMut(u32, &PartMaterial) -> PartMaterial,
    at: Option<&GlobalTransform>,
) -> Vec<Entity> {
    let model = models.get(handle).expect("a held model is stored");
    let mut out = Vec::new();
    let joints: Vec<Entity> = model
        .joint_frames
        .iter()
        .enumerate()
        .map(|(i, mesh)| {
            let mut joint = commands.spawn(GlobalTransform::from(
                at.map_or(*mesh, |g| g.affine() * *mesh),
            ));
            if i == 0 {
                joint.insert(SkinPalette::default());
            }
            joint.id()
        })
        .collect();
    if !joints.is_empty() {
        // Linked to the root once it is known to exist (a root despawned this frame takes them along).
        let linked = joints.clone();
        commands.queue(move |world: &mut World| {
            if world.get_entity(root).is_ok() {
                for &j in &linked {
                    world.entity_mut(j).insert(JointOf(root));
                }
            } else {
                for j in linked {
                    if let Ok(j) = world.get_entity_mut(j) {
                        j.despawn();
                    }
                }
            }
        });
    }
    for ((mesh, mat), mi) in model.parts.iter().zip(&model.part_materials) {
        let mut e = commands.spawn((
            Mesh3d(mesh.clone()),
            Transform::IDENTITY,
            ModelRef(handle.clone()),
        ));
        material(*mi, mat).insert(&mut e);
        if let Some(g) = at {
            e.insert(*g);
        }
        if let Some(ibp) = &model.inverse_bindposes {
            e.insert((
                SkinnedMesh {
                    inverse_bindposes: ibp.clone(),
                    joints: joints.clone(),
                },
                model.skinned_bounds,
            ));
        }
        let id = e.id();
        try_add_child(commands, root, id);
        out.push(id);
    }
    if !joints.is_empty()
        && let Some(ibp) = &model.inverse_bindposes
    {
        commands.entity(root).try_put(Skeleton {
            msh: model.msh.clone(),
            joints,
            inverse_bindposes: ibp.clone(),
        });
    }
    out
}

/// On a skeleton joint: its model root. Joints are top-level (posed in world space each frame); despawning the
/// root despawns them ([`Joints`]).
#[derive(Component)]
#[relationship(relationship_target = Joints)]
pub struct JointOf(pub Entity);

#[derive(Component, Default)]
#[relationship_target(relationship = JointOf, linked_spawn)]
pub struct Joints(Vec<Entity>);

/// Poses each skeleton: an [`Animator`]'s clip through its `ObjectAnim`
/// channel every frame (cross-fades, callbacks and entity events as for
/// characters, module doc); a skeleton with none (a skinned prop placed without an `animation`) stays at the bind
/// pose, written only when the skeleton is new or its root moved. A settled one-shot (an opened chest or door) keeps
/// its last pose. Off view, the channel advances but nothing is posed (module doc).
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
pub(crate) fn animate_skeletons(
    time: Res<Time>,
    mut roots: Query<
        (
            Entity,
            Ref<GlobalTransform>,
            Ref<Skeleton>,
            Option<(&mut Animator, &mut ObjectAnim)>,
        ),
        Without<ExternalPose>,
    >,
    mut joints: Query<&mut GlobalTransform, Without<Skeleton>>,
    mut palettes: Query<&mut SkinPalette>,
    bindposes: Res<Assets<SkinnedMeshInverseBindposes>>,
    meshes: Res<Assets<Msh>>,
    anims: Res<AnimCache>,
    cameras: Query<(&Camera, &anvil_scene::primitives::Frustum)>,
    mut out: MessageWriter<AnimCallback>,
    mut buf: Local<Vec<Coords>>,
    mut frusta: Local<Vec<anvil_scene::primitives::Frustum>>,
) {
    let dt_ms = time.delta_secs() * 1000.0;
    crate::character::view_frusta(&cameras, &mut frusta);
    let frusta = &*frusta;
    for (e, root_tf, skel, animator) in &mut roots {
        let root = root_tf.affine();
        let msh = mesh_of(&meshes, &skel.msh);
        let near = || match msh.bounding_box {
            Some((lo, hi)) => {
                let (lo, hi) = (Vec3A::from(lo), Vec3A::from(hi));
                let m = root.matrix3;
                let scale = m
                    .x_axis
                    .length()
                    .max(m.y_axis.length())
                    .max(m.z_axis.length());
                let centre = root.transform_point3a((lo + hi) * 0.5);
                crate::character::near_view(frusta, centre, (hi - lo).length() * 0.5 * scale)
            }
            None => crate::character::near_view(frusta, root.translation, 0.0),
        };
        let coords: &[Coords] = match animator {
            Some((mut a, st)) => {
                // A replaced or mutated Animator restarts the channel (with a
                // cross-fade) at its own time: an already-open chest starts at
                // the clip's end, a decoration's next clip carries its overshoot.
                // Only the time moved (the same clip again) is a seek, no restart: a short clip
                // otherwise piles up a cross-fade every frame or two.
                let (changed, seek) = match &st.synced {
                    Some((anim, t, s, l)) => {
                        let same = *anim == a.anim && *s == a.speed && *l == a.looped;
                        (!same || *t != a.time, same)
                    }
                    None => (true, false),
                };
                // A settled clip keeps its pose (`abs`, or `pose` while stale).
                if !changed
                    && !st.unsampled
                    && st.channel.settled()
                    && (!st.abs.is_empty() || st.stale)
                {
                    if !st.stale && !root_tf.is_changed() && !skel.is_changed() {
                        continue;
                    }
                    let st = st.into_inner();
                    if !near() {
                        st.stale = true;
                        continue;
                    }
                    if st.stale {
                        pose_object(msh, &st.pose, &mut st.abs);
                        st.stale = false;
                    }
                    &st.abs
                } else {
                    let st = st.into_inner();
                    if changed {
                        if !seek {
                            st.channel
                                .play(&anims.store, a.anim.clone(), a.looped, a.speed, 200.0);
                        }
                        st.channel.seek(a.time * 1000.0);
                        st.synced = Some((a.anim.clone(), a.time, a.speed, a.looped));
                    }
                    if near() {
                        st.unsampled = false;
                        st.channel
                            .update(dt_ms, msh, &anims.store, &mut st.pose, &mut st.events);
                        // Objects pin root motion themselves (`pose_object`): put the
                        // sampled root translation back for the pose.
                        if let Some(ri) = msh.root_bone {
                            st.pose.set_root_translation(ri, st.events.root_translation);
                        }
                    } else {
                        st.unsampled = true;
                        st.channel
                            .advance_clock(dt_ms, &anims.store, &mut st.events);
                    }
                    // The same callback path as characters (the engine walks the
                    // callback array for every actor, doors and chests included).
                    for &name in &st.events.callbacks {
                        out.write(AnimCallback {
                            entity: e,
                            anim: AnimType::None,
                            name,
                            cast: false,
                        });
                    }
                    a.time = st
                        .channel
                        .current
                        .as_ref()
                        .map_or(0.0, |c| c.time_ms * 0.001);
                    if let Some(s) = &mut st.synced {
                        s.1 = a.time;
                    }
                    if st.unsampled {
                        st.stale = true;
                        continue;
                    }
                    pose_object(msh, &st.pose, &mut st.abs);
                    st.stale = false;
                    &st.abs
                }
            }
            None if !root_tf.is_changed() && !skel.is_changed() => continue,
            None => {
                buf.clear();
                buf.extend(msh.bones.iter().map(|b| b.abs));
                &buf
            }
        };
        let ibp = bindposes.get(&skel.inverse_bindposes);
        let mut palette = skel.joints.first().and_then(|j| palettes.get_mut(*j).ok());
        if let Some(p) = &mut palette {
            p.0.clear();
        }
        for (i, (j, c)) in skel.joints.iter().zip(coords).enumerate() {
            let world = root * coords_to_affine(c);
            if let Ok(mut g) = joints.get_mut(*j) {
                *g = GlobalTransform::from(world);
            }
            if let (Some(p), Some(ib)) = (palette.as_mut(), ibp.and_then(|b| b.get(i))) {
                p.0.push(SkinPalette::entry(&world, ib));
            }
        }
    }
}

/// An object's mesh-space pose from its channel's blended keys (root translation included) into
/// `abs` ([`animate_skeletons`]). Root motion is applied by the movement code, not the pose: the
/// root-motion bone's translation is pinned to the bind pose.
fn pose_object(msh: &Msh, pose: &Pose, abs: &mut Vec<Coords>) {
    anim::pose_abs_into(msh, pose, abs);
    if let Some(ri) = msh.root_bone
        && let Some(&posed) = abs.get(ri)
    {
        let bind = msh.bones[ri].abs.origin;
        let delta = [
            posed.origin[0] - bind[0],
            posed.origin[1] - bind[1],
            posed.origin[2] - bind[2],
        ];
        for c in abs.iter_mut() {
            for k in [0, 2] {
                c.origin[k] -= delta[k];
            }
        }
    }
}
