//! Character assembly and animation (players and creatures), following the engine:
//! - body: the record's `mesh` (for players the head, which carries the skeleton and attach points) with its
//!   `CreateEntity` effects on its bones (`Actor::CreateAttachmentsFromMesh`, every actor), `scale`, texture overrides
//!   (`baseTexture`/`bumpTexture` for all materials, `baseTextures[i]` per material index; players:
//!   `playerTextures[0]`; monsters: one of `monsterMesh`/`monsterBaseTexture`/`monsterBumpTexture` by object id).
//! - armour: every equipped (or default) piece is its own skinned mesh posed with the character's skeletal pose, its
//!   root bone on the wearer's (`anim::pose_abs_attached_into`); `armorMaleMesh`/`armorFemaleMesh` + textures replace
//!   the item's own `mesh` when set.
//! - weapons: static meshes at the body's "R Hand"/"L Hand" attach points (`EquipManager::AttachItemAction` ->
//!   `Item::AttachItem` -> `Actor::Attach` with the identity offset; `Entity::GetCoords` =
//!   `Actor::GetAttachedCoordsInRegion` times the offset = actor coords * scale * the point in mesh space,
//!   `GraphicsMesh::GetAttachedCoords` = parent bone's posed abs * the point). No grip or per-weapon-type correction.
//!   The player's hand is the inventory slot the item is worn in (main hand -> "R Hand", off hand -> "L Hand"), not
//!   its class.
//!   The hero's mirrored "R Hand" basis (x, -y, z) is kept: it cancels the mirrored bind of `Weapon_R_Parent_Fix`, so
//!   the right weapon frame is a proper rotation, the left one's its mirror image (`AttachPoint::coords_in`). The
//!   bone's posed abs is `GraphicsMesh::GetAbsCoords` (`local * key` per bone up to the root; skinning chain
//!   `GraphicsMesh::GetSkinningCoords`: `parent * local * key`; key `SkeletalPose::CacheCoords` `T * R * S * SR`, one
//!   `AnimChannel` per mesh instance: no additive layer, IK or per-bone override); `Actor::GetAttachedCoordsInRegion`
//!   scales it by the mesh-instance scale (`mmPlayerScale` on the menu). Weapon scale = the item's base scale times
//!   the wearer's `weaponScale` (`Weapon::AttachItem`, `Character::GetWeaponScale`, `Character.weaponScale`); the
//!   attach offset is the identity (`Weapon::GetAttachOffset`).
//! - animation: `gd_sim::anim` sets by hand state, one channel with 200 ms cross-fades, root motion, callback points.
//! - hidden (`gd_game_core::visuals::Hidden`, a blink's warm-up): the root, its weapons, everything attached to
//!   them and their shadows are not drawn ([`hide_actors`]).
//! - shapeshift form (`gd_game_core::character::Character::form_mesh`): [`wear_forms`] draws the form mesh (own
//!   materials, under the root so the character's scale applies) instead of the body; armour, weapons and their
//!   effects are not drawn (`Character::SetHideEquipment`, `Character::AddAttachedEntitiesToScene`). The entity stays
//!   the same (hover, targeting, effect anchors). The form mesh's `CreateEntity` effects are made on its bones
//!   (`Character::SetOverrideMesh`). The paper doll wears the form too and keeps its armour, default pieces and
//!   weapons drawn. PORT: the form mesh loads in the background, so the old look stays a few frames (the engine's
//!   `SetOverrideMesh` swaps at once).
//! - equipment change: the player's body is rebuilt once every new part is loaded ([`player_body_ready`]); the old
//!   body stays until then.
use crate::model::{ExternalPose, ModelAsset, ModelCache, Skeleton, SkinPalette, coords_to_affine};
use crate::prelude::*;
use crate::render::material::{MaterialAssets, PartMaterial};
use crate::textures::Textures;
use alloc::sync::Arc;
use anvil_ecs::batching::BatchingStrategy;
use anvil_ecs::system::SystemParam;
use anvil_platform::collections::HashMap;
use anvil_scene::math::Vec3A;
use anvil_scene::primitives::Frustum;
use anvil_scene::skin::SkinnedMeshInverseBindposes;
use anvil_scene::visibility::RenderLayers;
use gd_formats::arz::{RawValue, Record};
use gd_formats::inventory::{EquipSlot, hand_types};
use gd_formats::msh::{AttachPoint, Coords};
use gd_game_core::character::DollBody;
use gd_game_core::data::GameData;
use gd_sim::anim::{self, AnimType};
use gd_sim::equip::{HandState, WeaponType};

pub use gd_game_core::character::{AnimCallback, CharState, Character};

pub struct CharacterPlugin;

impl Plugin for CharacterPlugin {
    fn build(&self, app: &mut App) {
        use anvil_scene::transform::TransformSystems;
        app.register_required_components::<Character, Visibility>()
            .add_systems(
                Update,
                (
                    dress_bodies,
                    hide_actors,
                    wear_forms
                        .in_set(CharacterRenderStage::WearForms)
                        .after(gd_game_core::shapeshift::ShapeshiftSet::Wear),
                ),
            )
            // The animation advance runs in Update (`CharacterStage::Animate`); the pose reads the propagated
            // `GlobalTransform`s, so it runs after this frame's propagation (what draws on the bodies orders after
            // `CharacterRenderStage::Pose`).
            .configure_sets(
                PostUpdate,
                CharacterRenderStage::Pose.after(TransformSystems::Propagate),
            )
            .add_systems(PostUpdate, pose_bodies.in_set(CharacterRenderStage::Pose));
    }
}

/// `gd_game_core::visuals::Hidden` on a character: its root and weapon roots are hidden while it is on (every frame:
/// a re-dressed body's new weapons, a `ShowRightHand` callback), shown again when it goes, except a weapon whose hand
/// the animation hid ([`AttachedWeapon::hand_hidden`]): the actor's visibility only decides whether its attached
/// entities are drawn, each keeps its own (`Actor::AddToScene`).
fn hide_actors(
    hidden: Query<(Entity, &Body), With<gd_game_core::visuals::Hidden>>,
    mut shown: RemovedComponents<gd_game_core::visuals::Hidden>,
    bodies: Query<&Body>,
    mut vis: Query<&mut Visibility>,
) {
    let set = |e: Entity, v: Visibility, vis: &mut Query<&mut Visibility>| {
        if let Ok(mut cur) = vis.get_mut(e) {
            cur.set_if_neq(v);
        }
    };
    for (e, body) in &hidden {
        set(e, Visibility::Hidden, &mut vis);
        for w in &body.weapons {
            set(w.root, Visibility::Hidden, &mut vis);
        }
    }
    for e in shown.read() {
        if hidden.contains(e) {
            continue;
        }
        set(e, Visibility::Inherited, &mut vis);
        // A shapeshift form keeps its weapons hidden ([`wear_forms`]).
        for w in bodies
            .get(e)
            .ok()
            .filter(|b| b.form.is_none())
            .map(|b| b.weapons.as_slice())
            .unwrap_or_default()
        {
            if !w.hand_hidden {
                set(w.root, Visibility::Inherited, &mut vis);
            }
        }
    }
}

/// On a weapon's root: the character holding it. Weapons are top-level entities placed at the hand each frame;
/// despawned with it (`linked_spawn`).
#[derive(Component)]
#[relationship(relationship_target = HeldWeapons)]
pub struct WeaponOf(pub Entity);

#[derive(Component)]
#[relationship_target(relationship = WeaponOf, linked_spawn)]
pub struct HeldWeapons(Vec<Entity>);

pub fn doll_own_layer(view: gd_game_core::character::DollView) -> Option<RenderLayers> {
    (view != gd_game_core::character::DollView::Menu).then(|| RenderLayers::layer(view.layer()))
}

#[derive(Component)]
pub struct Body {
    pub parts: Vec<Entity>,
    pub weapons: Vec<AttachedWeapon>,
    pub armour: Vec<(Entity, Slot)>,
    pub form: Option<FormPart>,
}

pub struct FormPart {
    pub mesh: String,
    pub part: Entity,
    pub hidden: Vec<Entity>,
    /// A doll's armour pieces whose slot name is an attach point of the form mesh, with that point.
    pub attached: Vec<(Entity, AttachPoint)>,
}

/// The attach point a slot's piece goes on, `Paperdoll::GetAttachPointName`
/// (Game.dll). Stock player meshes have only `Head`
/// and `R Hand` / `L Hand` of these (`Head` at the origin), so on the player's
/// own mesh an armour piece's frame is the actor's.
fn slot_point(slot: Slot) -> &'static str {
    match slot {
        Slot::RightHand => "R Hand",
        Slot::LeftHand => "L Hand",
        Slot::Head => "Head",
        Slot::Chest => "Chest",
        Slot::Shoulders => "Shoulders",
        Slot::Hands => "Hands",
        Slot::Legs => "Legs",
        Slot::Feet => "Feet",
    }
}

/// Draws the form mesh of a shapeshifted character (`Character::form_mesh`)
/// in place of its body and hides its armour and weapons; puts the body back
/// when the form goes (module doc). A doll hides only its own mesh and moves
/// its weapons to the current mesh's hands.
pub(crate) fn wear_forms(
    mut commands: Commands,
    mut a: CharAssets,
    mut chars: Query<(Entity, &Character, &mut Body, Has<DollBody>)>,
    skels: Query<&Skeleton>,
    mut vis: Query<&mut Visibility>,
) {
    for (root, c, mut body, doll) in &mut chars {
        let wanted = c.form_mesh();
        if body.form.as_ref().map(|f| f.mesh.as_str()) == wanted {
            continue;
        }
        // The form mesh is built in the background: the character keeps what it wears until it is in.
        let form = match wanted {
            Some(m) => match a.model_ready(m) {
                crate::model::Ready::Loading => continue,
                crate::model::Ready::Done(model) => Some((m, model)),
                crate::model::Ready::Failed => None,
            },
            None => None,
        };
        let body = &mut *body;
        if let Some(f) = body.form.take() {
            if let Ok(s) = skels.get(f.part) {
                for j in &s.joints {
                    commands.entity(*j).try_despawn();
                }
            }
            commands.entity(f.part).try_despawn();
            body.parts.retain(|p| *p != f.part);
            let kept = core::mem::replace(&mut body.parts, f.hidden);
            body.parts.extend(kept);
        }
        // `Entity::GetCoords` asks the parent for the attach point by name each frame (a missing name is the identity,
        // `GraphicsMesh::GetAttachedCoords`); the port resolves the point and parent bone when the form changes.
        if doll {
            for w in &mut body.weapons {
                let name = slot_point(if w.right {
                    Slot::RightHand
                } else {
                    Slot::LeftHand
                });
                w.point = c.body.attach_point(name).cloned().unwrap_or(AttachPoint {
                    name: name.to_owned(),
                    parent: None,
                    parent_bone: None,
                    coords: Coords::IDENTITY,
                });
            }
        }
        let show = if form.is_some() {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        let own = if doll { 1 } else { body.parts.len() };
        let held = if doll { Visibility::Inherited } else { show };
        for (e, v) in body
            .parts
            .iter()
            .take(own)
            .map(|e| (e, show))
            .chain(body.weapons.iter().map(|w| {
                let v = if w.hand_hidden {
                    Visibility::Hidden
                } else {
                    held
                };
                (&w.root, v)
            }))
        {
            if let Ok(mut cur) = vis.get_mut(*e) {
                cur.set_if_neq(v);
            }
        }
        let Some((mesh, model)) = form else { continue };
        let (e, _) = a.spawn_textured(&mut commands, root, &model, &TexOverride::default());
        commands.entity(e).put(ExternalPose);
        // The form mesh's own `CreateEntity` effects (`SetOverrideMesh` makes
        // the new mesh's attachments), on its bones; they go with the part.
        crate::fx::items::attach_armour(&mut commands, &model, &c.body, root, e);
        let attached = if doll {
            body.armour
                .iter()
                .filter_map(|(p, s)| Some((*p, model.msh.attach_point(slot_point(*s))?.clone())))
                .collect()
        } else {
            Vec::new()
        };
        let hidden: Vec<Entity> = body.parts.drain(..own).collect();
        body.parts.insert(0, e);
        info!("{}: shapeshift mesh {mesh}", c.record);
        body.form = Some(FormPart {
            mesh: mesh.to_owned(),
            part: e,
            hidden,
            attached,
        });
    }
}

pub struct AttachedWeapon {
    pub root: Entity,
    pub parts: Vec<Entity>,
    pub point: AttachPoint,
    pub scale: f32,
    pub right: bool,
    pub item: String,
    /// The weapon mesh (attach points: the trail's `Anchor1` / `Anchor2`).
    pub msh: Arc<gd_formats::msh::Mesh>,
    /// The animation hid the hand (Game.dll `Character::
    /// AnimationCallback`: `HideRightHand` / `HideLeftHand` set the weapon
    /// item's own visibility to 0 and the character's `Character.rightHandHidden` / `leftHandHidden`, the
    /// `Show…` callbacks undo both): the weapon stays hidden whatever the
    /// actor's visibility does until the animation shows it.
    pub hand_hidden: bool,
}

/// On an entity a dressing system gave its record model once it was ready ([`CharAssets::record_ready`]): those
/// systems take the entities without it, so one still loading is dressed on a later frame, and once.
#[derive(Component)]
pub struct RecordDressed;

#[derive(SystemParam)]
pub struct CharAssets<'w> {
    pub data: Res<'w, GameData>,
    pub cache: ResMut<'w, ModelCache>,
    pub textures: ResMut<'w, Textures>,
    pub meshes: ResMut<'w, Assets<Mesh>>,
    pub materials: ResMut<'w, Assets<crate::gfx::weather_ribbon::RibbonMaterial>>,
    pub mats: MaterialAssets<'w>,
    pub bindposes: ResMut<'w, Assets<SkinnedMeshInverseBindposes>>,
    pub images: ResMut<'w, Assets<Image>>,
    pub bodies: ResMut<'w, gd_game_core::creature::BodyCache>,
}

impl CharAssets<'_> {
    pub fn model(&mut self, path: &str) -> Option<Arc<ModelAsset>> {
        self.cache.model(
            &self.data,
            &mut self.bodies,
            path,
            &mut self.meshes,
            &mut self.mats,
            &mut self.bindposes,
            &mut self.textures,
            &mut self.images,
        )
    }

    /// The model when built, else it loads in the background and the caller spawns it on a later frame.
    pub fn model_ready(&mut self, path: &str) -> crate::model::Ready<Arc<ModelAsset>> {
        self.cache.model_ready(&self.data, &self.bodies, path)
    }

    /// Whether every model of `paths` is built (or failed); the rest start loading in the background.
    pub fn models_ready<'p>(&mut self, paths: impl IntoIterator<Item = &'p str>) -> bool {
        let mut ready = true;
        for p in paths {
            ready &= !matches!(self.model_ready(p), crate::model::Ready::Loading);
        }
        ready
    }

    /// Whether [`Self::spawn_record_model`] of `rec` decodes nothing on the game thread: its `mesh`, texture overrides
    /// and shader override are in (or failed); the rest start loading. Dressing systems that wait mark
    /// [`RecordDressed`].
    pub fn record_ready(&mut self, rec: &Record) -> bool {
        let Some(mesh) = rec.str("mesh") else {
            return true;
        };
        let mut ready = self.models_ready([mesh]);
        let tex = TexOverride::from_record(rec);
        let bumps = rec.get("bumpTextures").unwrap_or(&[]);
        for p in tex.paths().chain(texture_entries(bumps)) {
            ready &= self.textures.ready(&self.data, p);
        }
        if let Some(sh) = tex.shader.filter(|s| !s.trim().is_empty()) {
            let skinned =
                matches!(self.model_ready(mesh), crate::model::Ready::Done(m) if m.mesh.skinned);
            ready &= self.mats.cache.shader_ready(&self.data, sh, skinned);
        }
        ready
    }

    /// Spawns an object record's `mesh` under `root` the way `Actor::Load`
    /// (Engine.dll) sets it up: the texture overrides
    /// ([`TexOverride`]: `baseTexture` / `bumpTexture` for every material,
    /// else `baseTextures[i]` / `bumpTextures[i]`), `castsShadows` (default
    /// true) and the mesh's `CreateEntity` effects. Returns the part entities (None without a model).
    pub fn spawn_record_model(
        &mut self,
        commands: &mut Commands,
        root: Entity,
        rec: &Record,
    ) -> Option<Vec<Entity>> {
        let mesh = rec.str("mesh")?;
        let model = self.model(mesh)?;
        let tex = TexOverride::from_record(rec);
        let bumps = rec.get("bumpTextures").unwrap_or(&[]);
        let mut mats: HashMap<u32, PartMaterial> = HashMap::default();
        for (mi, (_, def)) in model.part_materials.iter().zip(&model.parts) {
            // Parts of one material (split by fading section) share its default and so its override.
            if mats.contains_key(mi) {
                continue;
            }
            let i = *mi as usize;
            let base = tex
                .base
                .filter(|s| !s.is_empty())
                .or_else(|| texture_at(tex.base_per_material, i));
            let bump = tex
                .bump
                .filter(|s| !s.is_empty())
                .or_else(|| texture_at(bumps, i));
            let Some(m) = model.msh_material(*mi) else {
                continue;
            };
            let h = self.mats.reshade(
                &self.data,
                def,
                m,
                model.mesh,
                tex.reshade(i),
                &mut self.textures,
                &mut self.images,
            );
            let m = self.mats.retexture(
                &self.data,
                &h,
                base,
                bump,
                &mut self.textures,
                &mut self.images,
            );
            mats.insert(*mi, m);
        }
        let parts = crate::model::spawn_model_with(commands, root, &model, |mi, d| {
            mats.get(&mi).cloned().unwrap_or_else(|| d.clone())
        });
        // The mesh's own `CreateEntity` effects (`Actor::CreateAttachmentsFromMesh`).
        crate::fx::spawn_mesh_attachments(commands, &self.data, &model, root);
        if rec.i32("castsShadows") == Some(0) {
            for p in &parts {
                commands
                    .entity(*p)
                    .try_insert(anvil_scene::light::NotShadowCaster);
            }
        }
        Some(parts)
    }

    /// Spawns `model` under `parent` with texture overrides (engine priority:
    /// global override > per-material-index override > material's own).
    fn spawn_textured(
        &mut self,
        commands: &mut Commands,
        parent: Entity,
        model: &Arc<ModelAsset>,
        tex: &TexOverride,
    ) -> (Entity, Vec<Entity>) {
        let e = commands
            .spawn((Transform::IDENTITY, Visibility::default()))
            .id();
        crate::model::try_add_child(commands, parent, e);
        // The record's own textures and shader (`MaterialAssets`), so the override renders (and outlines)
        // like the mesh's own.
        let bump = tex.bump.filter(|s| !s.is_empty());
        let mut made: HashMap<u32, PartMaterial> = HashMap::default();
        let (data, textures, images, mats) = (
            &self.data,
            &mut self.textures,
            &mut self.images,
            &mut self.mats,
        );
        let mut choose = |mi: u32, def: &PartMaterial| -> PartMaterial {
            let ov = tex.reshade(mi as usize);
            let reshaded = ov.shader.is_some() || ov.glow.is_some_and(|g| !g.trim().is_empty());
            let b = tex.base.filter(|s| !s.is_empty()).or_else(|| {
                texture_at(tex.base_per_material, mi as usize).filter(|s| !s.is_empty())
            });
            let Some(m) = model.msh_material(mi) else {
                return def.clone();
            };
            // The bump only replaces a material's own normal map.
            let n = bump.filter(|_| m.texture("bumpTexture").is_some());
            if b.is_none() && n.is_none() && !reshaded {
                return def.clone();
            }
            made.entry(mi)
                .or_insert_with(|| {
                    let def = mats.reshade(data, def, m, model.mesh, ov, textures, images);
                    mats.retexture(data, &def, b, n, textures, images)
                })
                .clone()
        };
        let parts = crate::model::spawn_model_with(commands, e, model, |mi, def| choose(mi, def));
        (e, parts)
    }
}

/// A per-material texture list (`baseTextures` / `bumpTextures`): every
/// entry of the array field with empty ones kept (they keep the material's
/// own texture), so entry i is msh material i.
pub fn texture_list(r: &Record, key: &str) -> Vec<String> {
    r.get(key)
        .unwrap_or(&[])
        .iter()
        .map(|v| match v {
            gd_formats::arz::RawValue::Str(s) => s.trim().to_owned(),
            _ => String::new(),
        })
        .collect()
}

/// The record's texture / shader overrides, borrowed from it (nothing is allocated or cloned).
#[derive(Default, Debug, Clone, Copy)]
pub struct TexOverride<'r> {
    pub base: Option<&'r str>,
    pub bump: Option<&'r str>,
    pub base_per_material: &'r [RawValue],
    /// `shader`, `glowTexture`, `glowTextures`
    /// ([`crate::render::material::Reshade`]).
    pub shader: Option<&'r str>,
    pub glow: Option<&'r str>,
    pub glow_per_material: &'r [RawValue],
}

/// Entry `i` of a per-material texture list, trimmed; a non-string entry is empty.
fn texture_at(list: &[RawValue], i: usize) -> Option<&str> {
    match list.get(i)? {
        RawValue::Str(s) => Some(s.trim()),
        _ => Some(""),
    }
}

fn texture_entries(list: &[RawValue]) -> impl Iterator<Item = &str> {
    (0..list.len())
        .filter_map(|i| texture_at(list, i))
        .filter(|p| !p.is_empty())
}

impl<'r> TexOverride<'r> {
    fn from_record(r: &'r Record) -> Self {
        Self {
            base: r.str("baseTexture"),
            bump: r.str("bumpTexture"),
            base_per_material: r.get("baseTextures").unwrap_or(&[]),
            shader: r.str("shader"),
            glow: r.str("glowTexture"),
            glow_per_material: r.get("glowTextures").unwrap_or(&[]),
        }
    }

    fn paths(&self) -> impl Iterator<Item = &'r str> {
        [self.base, self.bump, self.glow]
            .into_iter()
            .flatten()
            .chain(texture_entries(self.base_per_material))
            .chain(texture_entries(self.glow_per_material))
            .filter(|p| !p.is_empty())
    }

    fn reshade(&self, i: usize) -> crate::render::material::Reshade<'r> {
        crate::render::material::Reshade {
            shader: self.shader,
            glow: self
                .glow
                .filter(|s| !s.is_empty())
                .or(texture_at(self.glow_per_material, i)),
        }
    }
}

pub use gd_game_core::creature::{Slot, slot_of};

/// Item mesh + textures for a gender (`Armor::SetArmorGender` →
/// `ChangeArmorMesh`): the gendered mesh with its textures, each texture
/// falling back to the record's; no gendered mesh → the item's own `mesh`
/// and record textures.
fn item_visual(r: &Record, female: bool) -> Option<(&str, TexOverride<'_>)> {
    let [mesh, base, bump] = if female {
        [
            "armorFemaleMesh",
            "armorFemaleBaseTexture",
            "armorFemaleBumpTexture",
        ]
    } else {
        [
            "armorMaleMesh",
            "armorMaleBaseTexture",
            "armorMaleBumpTexture",
        ]
    };
    let rec_tex = TexOverride::from_record(r);
    if let Some(m) = r.str(mesh) {
        let base = r.str(base).or(rec_tex.base);
        let bump = r.str(bump).or(rec_tex.bump);
        return Some((
            m,
            TexOverride {
                base,
                bump,
                ..rec_tex
            },
        ));
    }
    Some((r.str("mesh")?, rec_tex))
}

pub use gd_game_core::player::player_record;

/// Spawns a player character (`female` selects femalepc01) wearing
/// `equipment` (item record paths) over the record's default pieces.
pub fn spawn_player(
    commands: &mut Commands,
    a: &mut CharAssets,
    transform: Transform,
    female: bool,
    equipment: &[(EquipSlot, String)],
) -> Option<Entity> {
    player_body(
        commands, a, None, transform, female, equipment, [false; 2], None,
    )
}

/// Gives the existing player entity `root` a new body for `equipment` (after
/// [`despawn_body`]); its gameplay components stay, `character` keeps its animation state and only takes the new
/// hand state. `hands_hidden` (right, left) carries a `Hide…Hand` callback over to the new weapons. A caller in game
/// waits for [`player_body_ready`] first.
#[allow(clippy::too_many_arguments)]
pub fn rebuild_player_body(
    commands: &mut Commands,
    a: &mut CharAssets,
    root: Entity,
    transform: Transform,
    female: bool,
    equipment: &[(EquipSlot, String)],
    hands_hidden: [bool; 2],
    character: &mut Character,
) -> Option<Entity> {
    player_body(
        commands,
        a,
        Some(root),
        transform,
        female,
        equipment,
        hands_hidden,
        Some(character),
    )
}

/// Despawns a character's body (mesh parts, their joints, weapons) but not
/// the character entity itself.
pub fn despawn_body(
    commands: &mut Commands,
    root: Entity,
    ch: &Body,
    skels: &Query<&crate::model::Skeleton>,
) {
    let hidden = ch
        .form
        .as_ref()
        .map(|f| f.hidden.as_slice())
        .unwrap_or_default();
    for e in core::iter::once(&root)
        .chain(&ch.parts)
        .chain(hidden)
        .chain(
            ch.weapons
                .iter()
                .flat_map(|w| core::iter::once(&w.root).chain(&w.parts)),
        )
    {
        if let Ok(s) = skels.get(*e) {
            for j in &s.joints {
                commands.entity(*j).try_despawn();
            }
        }
    }
    commands.entity(root).try_strip::<crate::model::Skeleton>();
    for e in ch.parts.iter().chain(hidden).chain(
        ch.weapons
            .iter()
            .flat_map(|w| core::iter::once(&w.root).chain(&w.parts)),
    ) {
        commands.entity(*e).try_despawn();
    }
}

/// Whether [`rebuild_player_body`] of `equipment` builds and decodes nothing on the game thread: the body, armour and
/// weapon models, the override textures and the record shaders are in (or failed); the ones that are not start
/// loading in the background. `held` takes what is already in; the caller keeps it while it waits, so the warm sets
/// cannot drop an early part before the last one arrives ([`Waiting`]).
pub fn player_body_ready(
    a: &mut CharAssets,
    female: bool,
    equipment: &[(EquipSlot, String)],
    held: &mut Waiting,
) -> bool {
    let db = a.data.db.clone();
    let Some(look) = player_look(&db, female, equipment) else {
        return true;
    };
    let items: Vec<(&str, TexOverride<'_>)> = look
        .by_slot
        .values()
        .filter_map(|item| item_visual(db.get(item)?, female))
        .collect();
    let mut taken = Waiting::default();
    let mut ready = true;
    for (mesh, tex) in
        core::iter::once((look.mesh.as_str(), &look.tex)).chain(items.iter().map(|(m, t)| (*m, t)))
    {
        match a.model_ready(mesh) {
            crate::model::Ready::Done(m) => {
                // A record shader override is analysed in the background too.
                if let Some(sh) = tex.shader.filter(|s| !s.trim().is_empty()) {
                    ready &= a.mats.cache.shader_ready(&a.data, sh, m.mesh.skinned);
                }
                taken.models.push(m);
            }
            crate::model::Ready::Loading => ready = false,
            crate::model::Ready::Failed => {}
        }
        for p in tex.paths() {
            ready &= a.textures.ready_held(&a.data, p, &mut taken.textures);
        }
    }
    *held = taken;
    ready
}

struct PlayerLook<'d> {
    path: &'static str,
    rec: &'d Record,
    mesh: String,
    tex: TexOverride<'d>,
    by_slot: HashMap<Slot, String>,
}

fn player_look<'d>(
    db: &'d gd_formats::vfs::Database,
    female: bool,
    equipment: &[(EquipSlot, String)],
) -> Option<PlayerLook<'d>> {
    let path = player_record(female);
    let rec = db.get(path)?;
    let mut tex = TexOverride::from_record(rec);
    // Player::PickNewTexture(0) → SetBaseTexture(playerTextures[0]).
    if let Some(t) = rec.strs_iter("playerTextures").next() {
        tex.base = Some(t);
    }
    let mesh = rec.str("mesh")?.to_owned();
    // EquipManager::Load: default pieces, hidden while a real item occupies the slot.
    let mut by_slot: HashMap<Slot, String> = HashMap::default();
    for (key, slot) in [
        ("defaultHeadPiece", Slot::Head),
        ("defaultShouldersPiece", Slot::Shoulders),
        ("defaultChestPiece", Slot::Chest),
        ("defaultLegsPiece", Slot::Legs),
        ("defaultFeetPiece", Slot::Feet),
        ("defaultHandsPiece", Slot::Hands),
    ] {
        if let Some(p) = rec.str(key) {
            by_slot.insert(slot, p.to_owned());
        }
    }
    // The hand is the slot the item is worn in, not its class (two one-handers or pistols dual wield).
    for (at, item) in equipment {
        let Some(r) = db.get(item) else { continue };
        let slot = match at {
            EquipSlot::MainHand => Slot::RightHand,
            // A two-hander / staff / 2h ranged has no left-hand type (`hand_types`): never drawn in the left hand.
            EquipSlot::OffHand if hand_types(&r.class).1 != 0 => Slot::LeftHand,
            EquipSlot::OffHand => continue,
            _ => match slot_of(&r.class) {
                Some(s) => s,
                None => continue,
            },
        };
        by_slot.insert(slot, item.clone());
    }
    Some(PlayerLook {
        path,
        rec,
        mesh,
        tex,
        by_slot,
    })
}

#[allow(clippy::too_many_arguments)]
fn player_body(
    commands: &mut Commands,
    a: &mut CharAssets,
    root: Option<Entity>,
    transform: Transform,
    female: bool,
    equipment: &[(EquipSlot, String)],
    hands_hidden: [bool; 2],
    existing: Option<&mut Character>,
) -> Option<Entity> {
    // The database by its own handle: the record stays borrowed while `a` spawns.
    let db = a.data.db.clone();
    let look = player_look(&db, female, equipment)?;
    spawn_character(
        commands,
        a,
        root,
        transform,
        look.path,
        look.rec,
        &look.mesh,
        look.tex,
        &look.by_slot,
        female,
        true,
        hands_hidden,
        existing,
    )
}

/// Dresses new creatures (`gd_game_core::creature::BodyRequest`) with their body, armour and weapon meshes once every
/// one of them and every override texture they name is loaded; what is not yet loads in the background and the
/// creature is dressed on a later frame. While it waits the creature holds what is already in ([`Waiting`]): the
/// caches only keep their last [`gd_game_core::weak_cache::RECENT`] values warm, so in a crowd an early part could
/// otherwise be evicted before the last one arrives, and the creature would never be dressed.
fn dress_bodies(
    mut commands: Commands,
    mut a: CharAssets,
    new: Query<(Entity, &gd_game_core::creature::BodyRequest, &Character)>,
    mut waiting: Local<HashMap<Entity, Waiting>>,
    mut taken: Local<Waiting>,
) {
    if new.is_empty() {
        waiting.clear();
        return;
    }
    waiting.retain(|e, _| new.contains(*e));
    let db = a.data.db.clone();
    for (e, req, ch) in &new {
        let Some(rec) = db.get(&req.record) else {
            commands
                .entity(e)
                .try_strip::<gd_game_core::creature::BodyRequest>();
            continue;
        };
        let mut tex = TexOverride::from_record(rec);
        if req.look.base_texture.is_some() {
            tex.base = req.look.base_texture.as_deref();
        }
        if req.look.bump_texture.is_some() {
            tex.bump = req.look.bump_texture.as_deref();
        }
        let items: Vec<(&str, TexOverride<'_>)> = req
            .look
            .items
            .values()
            .filter_map(|item| item_visual(db.get(item)?, false))
            .collect();
        // This frame's holds go into `taken` and swap with last frame's, which are dropped only after: a part the
        // caches already let go of stays alive in between.
        let mut models = true;
        for mesh in core::iter::once(req.look.mesh.as_str()).chain(items.iter().map(|(m, _)| *m)) {
            match a.model_ready(mesh) {
                crate::model::Ready::Done(m) => taken.models.push(m),
                crate::model::Ready::Loading => models = false,
                crate::model::Ready::Failed => {}
            }
        }
        let mut textures = true;
        for p in tex.paths().chain(items.iter().flat_map(|(_, t)| t.paths())) {
            textures &= a.textures.ready_held(&a.data, p, &mut taken.textures);
        }
        let w = waiting.entry(e).or_default();
        core::mem::swap(&mut w.models, &mut taken.models);
        core::mem::swap(&mut w.textures, &mut taken.textures);
        taken.models.clear();
        taken.textures.clear();
        // A record shader override is analysed in the background too.
        let looks = core::iter::once((req.look.mesh.as_str(), &tex))
            .chain(items.iter().map(|(m, t)| (*m, t)));
        let mut shaders = true;
        for (mesh, t) in looks {
            let Some(sh) = t.shader.filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let skinned =
                matches!(a.model_ready(mesh), crate::model::Ready::Done(m) if m.mesh.skinned);
            shaders &= a.mats.cache.shader_ready(&a.data, sh, skinned);
        }
        if !(models && textures && shaders) {
            continue;
        }
        commands
            .entity(e)
            .try_strip::<gd_game_core::creature::BodyRequest>();
        let body = dress(
            &mut commands,
            &mut a,
            e,
            &req.record,
            rec,
            &req.look.mesh,
            tex,
            &req.look.items,
            false,
            [false; 2],
        );
        waiting.remove(&e);
        let Some(body) = body else {
            continue;
        };
        log_body(&req.record, &req.look.mesh, ch, &body);
        commands.entity(e).put(body);
    }
}

/// What [`dress_bodies`] holds for a creature still waiting: the models and textures already in (also the player's
/// body rebuild, [`player_body_ready`]).
#[derive(Default)]
pub struct Waiting {
    models: Vec<Arc<crate::model::ModelAsset>>,
    textures: Vec<Handle<Image>>,
}

#[allow(clippy::too_many_arguments)]
fn spawn_character(
    commands: &mut Commands,
    a: &mut CharAssets,
    root: Option<Entity>,
    transform: Transform,
    path: &str,
    rec: &Record,
    mesh: &str,
    tex: TexOverride<'_>,
    items: &HashMap<Slot, String>,
    female: bool,
    is_player: bool,
    hands_hidden: [bool; 2],
    existing: Option<&mut Character>,
) -> Option<Entity> {
    let body = a.model(mesh)?;
    let scale = gd_game_core::creature::record_scale(rec);
    // Explicit GlobalTransform: a default one would put a respawned body at the world origin for a frame (the camera
    // follows the player before transform propagation).
    let tf = transform.with_scale(Vec3::splat(scale));
    let root = match root {
        Some(r) => commands
            .entity(r)
            .insert((tf, GlobalTransform::from(tf), Visibility::default()))
            .id(),
        None => commands
            .spawn((tf, GlobalTransform::from(tf), Visibility::default()))
            .id(),
    };
    #[cfg(feature = "dev")]
    commands.entity(root).insert(Name::new(path.to_owned()));
    // Weapons decide the hand state (EquipManager::GetHandState).
    let wtype = |s: Slot| {
        items
            .get(&s)
            .and_then(|p| a.data.db.get(p))
            .and_then(|r| WeaponType::from_class(&r.class))
    };
    let right = wtype(Slot::RightHand);
    let left = wtype(Slot::LeftHand);
    match existing {
        None => {
            let character = gd_game_core::character::character_for(
                &a.data,
                path,
                rec,
                body.msh.clone(),
                right,
                left,
                is_player,
                scale,
                root.to_bits(),
            );
            let parts = dress(
                commands,
                a,
                root,
                path,
                rec,
                mesh,
                tex,
                items,
                female,
                hands_hidden,
            )?;
            log_body(path, mesh, &character, &parts);
            commands.entity(root).insert((character, parts));
        }
        Some(c) => {
            let hand = HandState::from_weapons(right, left);
            if hand != c.hand {
                let set = gd_game_core::character::anim_set_for(&a.data, rec, hand);
                c.rearm(hand, Arc::new(set));
            }
            let parts = dress(
                commands,
                a,
                root,
                path,
                rec,
                mesh,
                tex,
                items,
                female,
                hands_hidden,
            )?;
            log_body(path, mesh, c, &parts);
            commands.entity(root).insert(parts);
        }
    }
    Some(root)
}

fn log_body(path: &str, mesh: &str, character: &Character, body: &Body) {
    // Animation table (Character::LoadAnimations).
    let set = &character.anims;
    info!(
        "{path}: mesh {mesh}, scale {}, hand {:?}, {} parts, {} weapons, idle {:?} run {:?} attack {:?}",
        character.scale,
        character.hand,
        body.parts.len(),
        body.weapons.len(),
        set.slot(AnimType::AttackIdle)
            .entries
            .iter()
            .map(|e| &e.path)
            .collect::<Vec<_>>(),
        set.slot(AnimType::Run).entries.first().map(|e| &e.path),
        set.slot(AnimType::Attack)
            .entries
            .iter()
            .map(|e| (&e.path, e.weight))
            .collect::<Vec<_>>()
    );
}

/// Spawns `root`'s body: the `mesh` with `tex`, armour pieces posed with its
/// skeleton and weapons at its hand attach points.
#[allow(clippy::too_many_arguments)]
fn dress(
    commands: &mut Commands,
    a: &mut CharAssets,
    root: Entity,
    path: &str,
    rec: &Record,
    mesh: &str,
    tex: TexOverride<'_>,
    items: &HashMap<Slot, String>,
    female: bool,
    hands_hidden: [bool; 2],
) -> Option<Body> {
    let body = a.model(mesh)?;
    let mut parts = Vec::new();
    let mut armour = Vec::new();
    let (e, _) = a.spawn_textured(commands, root, &body, &tex);
    commands.entity(e).put(ExternalPose);
    // The body mesh's own `CreateEntity` effects (`Actor::CreateAttachmentsFromMesh`, every actor), on its bones
    // (the whole look of a wisp). They go with the part (a shapeshift form hides them).
    crate::fx::items::attach_armour(commands, &body, &body.msh, root, e);
    parts.push(e);
    let weapon_scale = rec.f32("weaponScale").filter(|s| *s > 0.0).unwrap_or(1.0);
    let mut weapons = Vec::new();
    let mut slots: Vec<_> = items.iter().collect();
    slots.sort_by_key(|(s, _)| s.name());
    // The database by its own handle: a record stays borrowed while `a` spawns.
    let db = a.data.db.clone();
    for (slot, item) in slots {
        let Some(r) = db.get(item) else {
            continue;
        };
        let Some((m, t)) = item_visual(r, female) else {
            continue;
        };
        let Some(model) = a.model(m) else { continue };
        match slot {
            Slot::RightHand | Slot::LeftHand => {
                let name = if *slot == Slot::RightHand {
                    "R Hand"
                } else {
                    "L Hand"
                };
                let Some(point) = body.msh.attach_point(name).cloned() else {
                    warn!("{path}: no attach point {name}");
                    continue;
                };
                let hidden = hands_hidden[(*slot == Slot::LeftHand) as usize];
                let w = commands
                    .spawn((
                        Transform::IDENTITY,
                        if hidden {
                            Visibility::Hidden
                        } else {
                            Visibility::default()
                        },
                        WeaponOf(root),
                    ))
                    .id();
                let (e, wparts) = a.spawn_textured(commands, w, &model, &t);
                crate::fx::items::attach_weapon(commands, &model, root, w);
                let item_scale = r.f32("scale").filter(|s| *s > 0.0).unwrap_or(1.0);
                weapons.push(AttachedWeapon {
                    root: w,
                    parts: [vec![e], wparts].concat(),
                    point,
                    scale: weapon_scale * item_scale,
                    right: *slot == Slot::RightHand,
                    item: item.clone(),
                    msh: model.msh.clone(),
                    hand_hidden: hidden,
                });
            }
            _ => {
                if model.inverse_bindposes.is_none() {
                    warn!("{path}: armour mesh {m} is not skinned");
                    continue;
                }
                let (e, _) = a.spawn_textured(commands, root, &model, &t);
                crate::fx::items::attach_armour(commands, &model, &model.msh, root, e);
                debug!("{path}: part {m} ({} bones)", model.msh.bones.len());
                commands.entity(e).put(ExternalPose);
                parts.push(e);
                armour.push((e, *slot));
            }
        }
    }
    Some(Body {
        parts,
        weapons,
        armour,
        form: None,
    })
}

/// PORT: radius (m) around a character, or beyond an animated object model's bounds, that must touch an active
/// camera's frustum for it to be posed ([`near_view`]); further out it is invisible and casts no shadow into the
/// view. It resumes with the current pose the frame it comes back; the animation clock never stops. Paper dolls and
/// the player are always posed. The engine's own rule for off-screen animation is not traced.
const POSE_MARGIN: f32 = 40.0;

pub(crate) fn view_frusta(cameras: &Query<(&Camera, &Frustum)>, out: &mut Vec<Frustum>) {
    out.clear();
    out.extend(cameras.iter().filter(|(c, _)| c.is_active).map(|(_, f)| *f));
}

/// Whether a model reaching `extent` m from `center` lies within [`POSE_MARGIN`] of one of `frusta`
/// ([`view_frusta`]); with no active camera every model is near.
pub(crate) fn near_view(frusta: &[Frustum], center: Vec3A, extent: f32) -> bool {
    let radius = POSE_MARGIN + extent;
    frusta.is_empty()
        || frusta
            .iter()
            .any(|f| f.intersects_sphere(center, radius, false))
}

/// Writes joints of every part and places weapons from the character's posed bones
/// (`Character::posed`). Runs after transform propagation. The characters are posed in parallel: each one
/// writes only its own parts' joints and its own weapons (see the SAFETY notes).
#[allow(clippy::too_many_arguments)]
pub(crate) fn pose_bodies(
    mut chars: Query<(
        &GlobalTransform,
        &Character,
        &mut Body,
        Has<DollBody>,
        Has<gd_game_core::player::Player>,
        Has<gd_game_core::visuals::Hidden>,
    )>,
    cameras: Query<(&Camera, &Frustum)>,
    skels: Query<&Skeleton>,
    globals: Query<&mut GlobalTransform, Without<Character>>,
    palettes: Query<&mut SkinPalette>,
    bindposes: Res<Assets<SkinnedMeshInverseBindposes>>,
    mut vis: Query<&mut Visibility>,
    mut callbacks: MessageReader<AnimCallback>,
    mut frusta: Local<Vec<Frustum>>,
) {
    for cb in callbacks.read() {
        use gd_formats::anm::Callback::{HideLeftHand, HideRightHand, ShowLeftHand, ShowRightHand};
        let name = cb.name;
        if !matches!(
            name,
            HideRightHand | ShowRightHand | HideLeftHand | ShowLeftHand
        ) {
            continue;
        }
        let Ok((_, _, mut body, _, _, actor_hidden)) = chars.get_mut(cb.entity) else {
            continue;
        };
        let form = body.form.is_some();
        let right = matches!(name, HideRightHand | ShowRightHand);
        let show = matches!(name, ShowRightHand | ShowLeftHand);
        for w in body.weapons.iter_mut().filter(|w| w.right == right) {
            w.hand_hidden = !show;
            // A form hides the weapons itself.
            if !form && let Ok(mut v) = vis.get_mut(w.root) {
                v.set_if_neq(if show && !actor_hidden {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                });
            }
        }
    }
    view_frusta(&cameras, &mut frusta);
    let frusta = &*frusta;
    // The characters in view cost far more than the rest and sit together: small batches keep the threads even.
    chars
        .par_iter()
        .batching_strategy(
            BatchingStrategy::new().batches_per_thread(core::num::NonZeroU32::new(4).unwrap()),
        )
        .for_each_init(
            Vec::<Coords>::new,
            |part_abs, (root_tf, c, body, doll, player, _)| {
                let root = root_tf.affine();
                // PORT: characters well outside every camera's view keep their last pose (see POSE_MARGIN).
                if !doll && !player && !near_view(frusta, root.translation + Vec3A::Y * 1.5, 0.0) {
                    // A skeleton not posed yet has its palette written once from its spawn joints, so the drawers
                    // read it like any other.
                    for &p in &body.parts {
                        let Ok(skel) = skels.get(p) else { continue };
                        let Some(&first) = skel.joints.first() else {
                            continue;
                        };
                        // SAFETY: as the pose below: a skeleton's joints belong to one character's
                        // parts, and this task is the only one touching that character.
                        let Ok(mut palette) = (unsafe { palettes.get_unchecked(first) }) else {
                            continue;
                        };
                        if !palette.0.is_empty() {
                            continue;
                        }
                        let Some(ibp) = bindposes.get(&skel.inverse_bindposes) else {
                            continue;
                        };
                        if ibp.len() != skel.joints.len() {
                            continue;
                        }
                        for (j, ib) in skel.joints.iter().zip(ibp.iter()) {
                            // SAFETY: as above.
                            let Ok(g) = (unsafe { globals.get_unchecked(*j) }) else {
                                palette.0.clear();
                                break;
                            };
                            palette.0.push(SkinPalette::entry(&g.affine(), ib));
                        }
                    }
                    return;
                }
                // Every part's joints: the body's own from the posed bones, another (armour) posed on them.
                let body_abs = c.posed();
                for &p in &body.parts {
                    let Ok(skel) = skels.get(p) else { continue };
                    let abs = if Arc::ptr_eq(&skel.msh, &c.body) {
                        body_abs
                    } else {
                        anim::pose_abs_attached_into(
                            &skel.msh, &c.pose, &c.body, body_abs, part_abs,
                        );
                        &part_abs[..]
                    };
                    // A doll's piece on a form's attach point.
                    let frame = body
                        .form
                        .iter()
                        .flat_map(|f| &f.attached)
                        .find(|(e, _)| *e == p)
                        .map_or(root, |(_, at)| {
                            root * coords_to_affine(&at.coords_in(body_abs))
                        });
                    let ibp = bindposes.get(&skel.inverse_bindposes);
                    let mut palette = skel.joints.first().and_then(|j| {
                        // SAFETY: a skeleton's first joint is one of its joints, which belong to one
                        // character's parts, and this task is the only one posing that character, so no
                        // other task holds it.
                        unsafe { palettes.get_unchecked(*j) }.ok()
                    });
                    if let Some(p) = &mut palette {
                        p.0.clear();
                    }
                    for (i, (j, m)) in skel.joints.iter().zip(abs).enumerate() {
                        let world = frame
                            * anvil_scene::math::Affine3A::from_cols(
                                m.x.into(),
                                m.y.into(),
                                m.z.into(),
                                m.origin.into(),
                            );
                        // SAFETY: a joint entity belongs to the skeletons of one character's parts, and
                        // this task is the only one posing that character, so no other task holds it.
                        if let Ok(mut g) = unsafe { globals.get_unchecked(*j) } {
                            *g = GlobalTransform::from(world);
                        }
                        if let (Some(p), Some(ib)) = (palette.as_mut(), ibp.and_then(|b| b.get(i)))
                        {
                            p.0.push(SkinPalette::entry(&world, ib));
                        }
                    }
                }
                for w in &body.weapons {
                    let m = root
                        * coords_to_affine(&w.point.coords_in(body_abs))
                        * anvil_scene::math::Affine3A::from_scale(Vec3::splat(w.scale));
                    for &e in core::iter::once(&w.root).chain(&w.parts) {
                        // SAFETY: a weapon's root and parts are spawned for this character alone (`WeaponOf`).
                        if let Ok(mut g) = unsafe { globals.get_unchecked(e) } {
                            *g = GlobalTransform::from(m);
                        }
                    }
                }
            },
        );
}

/// The character's render steps: `Pose` poses the bodies, `WearForms` swaps bodies for shape changes; what draws on
/// them orders after.
#[derive(crate::prelude::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CharacterRenderStage {
    Pose,
    WearForms,
}
