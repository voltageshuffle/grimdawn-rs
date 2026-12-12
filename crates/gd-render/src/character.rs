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
//!   (`Character::SetOverrideMesh`). Paper dolls keep the base mesh. PORT: the world form mesh loads in the
//!   background, so the old look stays a few frames (the engine's `SetOverrideMesh` swaps at once).
//! - equipment change: the player's body is rebuilt once every new part is loaded ([`player_body_ready`]); the old
//!   body stays until then.
use crate::model::{ExternalPose, ModelAsset, ModelCache, Skeleton, SkinPalette, coords_to_affine};
use crate::prelude::*;
use crate::render::material::{MaterialAssets, PartMaterial};
use crate::textures::Textures;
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
use gd_formats::sym::Sym;
use gd_game_core::character::DollBody;
use gd_game_core::data::GameData;
use gd_game_core::player::WornLook;
use gd_sim::anim::{self, AnimType};
use gd_sim::equip::{HandState, WeaponType};

pub use gd_game_core::character::{AnimCallback, CharCold, CharPose, CharState, Character};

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
}

/// Draws the form mesh of a shapeshifted character (`Character::form_mesh`)
/// in place of its body and hides its armour and weapons; puts the body back
/// when the form goes (module doc).
pub(crate) fn wear_forms(
    mut commands: Commands,
    mut a: CharAssets,
    mut chars: Query<(Entity, &Character, &mut Body), Without<DollBody>>,
    skels: Query<&Skeleton>,
    mut vis: Query<&mut Visibility>,
) {
    for (root, c, mut body) in &mut chars {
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
        let show = if form.is_some() {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        for (e, v) in body
            .parts
            .iter()
            .map(|e| (e, show))
            .chain(body.weapons.iter().map(|w| {
                (
                    &w.root,
                    if w.hand_hidden {
                        Visibility::Hidden
                    } else {
                        show
                    },
                )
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
        let asset = a.models.get(&model).expect("held above");
        crate::fx::items::attach_armour(&mut commands, asset, &a.msh, &c.body, root, e);
        let hidden = core::mem::take(&mut body.parts);
        body.parts.push(e);
        debug!("{}: shapeshift mesh {mesh}", c.record);
        body.form = Some(FormPart {
            mesh: mesh.to_owned(),
            part: e,
            hidden,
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
    pub msh: Handle<gd_formats::msh::Mesh>,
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
    pub models: ResMut<'w, Assets<ModelAsset>>,
    pub msh: ResMut<'w, Assets<gd_formats::msh::Mesh>>,
    pub anims: ResMut<'w, gd_game_core::character::AnimCache>,
}

impl CharAssets<'_> {
    pub fn model(&mut self, path: &str) -> Option<Handle<ModelAsset>> {
        self.cache.model(
            &self.data,
            &mut self.bodies,
            path,
            &mut self.models,
            &mut self.msh,
            &mut self.meshes,
            &mut self.mats,
            &mut self.bindposes,
            &mut self.textures,
            &mut self.images,
        )
    }

    /// The model when built, else it loads in the background and the caller spawns it on a later frame.
    pub fn model_ready(&mut self, path: &str) -> crate::model::Ready<Handle<ModelAsset>> {
        self.cache.model_ready(&self.data, &self.bodies, path)
    }

    /// [`Self::model_ready`] of an interned path.
    pub fn model_ready_sym(&mut self, path: Sym) -> crate::model::Ready<Handle<ModelAsset>> {
        self.cache.model_ready_sym(&self.data, &self.bodies, path)
    }

    /// The built model `h` names.
    pub fn asset(&self, h: &Handle<ModelAsset>) -> &ModelAsset {
        self.models.get(h).expect("a held model is stored")
    }

    /// [`crate::model::spawn_model`].
    pub fn spawn_model(&self, commands: &mut Commands, root: Entity, model: &Handle<ModelAsset>) {
        crate::model::spawn_model(commands, root, &self.models, model);
    }

    /// [`crate::model::spawn_model_with`].
    pub fn spawn_model_with(
        &self,
        commands: &mut Commands,
        root: Entity,
        model: &Handle<ModelAsset>,
        material: impl FnMut(u32, &PartMaterial) -> PartMaterial,
    ) -> Vec<Entity> {
        crate::model::spawn_model_with(commands, root, &self.models, model, material)
    }

    /// [`crate::model::spawn_model_at`].
    pub fn spawn_model_at(
        &self,
        commands: &mut Commands,
        root: Entity,
        model: &Handle<ModelAsset>,
        at: &GlobalTransform,
    ) {
        crate::model::spawn_model_at(commands, root, &self.models, model, at);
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
        for p in tex
            .paths()
            .chain(tex.bump_per_material.iter().flatten().copied())
        {
            ready &= self.textures.ready(&self.data, p);
        }
        if let Some(sh) = tex.shader {
            let skinned = matches!(self.model_ready(mesh), crate::model::Ready::Done(m) if self.models.get(&m).is_some_and(|a| a.mesh.skinned));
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
        let asset = self.models.get(&model).expect("just built");
        let tex = TexOverride::from_record(rec);
        let mut mats: HashMap<u32, PartMaterial> = HashMap::default();
        for (mi, (_, def)) in asset.part_materials.iter().zip(&asset.parts) {
            // Parts of one material (split by fading section) share its default and so its override.
            if mats.contains_key(mi) {
                continue;
            }
            let i = *mi as usize;
            let (base, bump) = tex.textures(i);
            let Some(m) = asset.msh_material(&self.msh, *mi) else {
                continue;
            };
            let h = self.mats.reshade(
                &self.data,
                def,
                m,
                asset.mesh,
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
        let parts =
            crate::model::spawn_model_with(commands, root, &self.models, &model, |mi, d| {
                mats.get(&mi).cloned().unwrap_or_else(|| d.clone())
            });
        // The mesh's own `CreateEntity` effects (`Actor::CreateAttachmentsFromMesh`).
        crate::fx::spawn_mesh_attachments(commands, &self.data, asset, root);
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
        model: &Handle<ModelAsset>,
        tex: &TexOverride,
    ) -> (Entity, Vec<Entity>) {
        let e = commands
            .spawn((Transform::IDENTITY, Visibility::default()))
            .id();
        crate::model::try_add_child(commands, parent, e);
        // The record's own textures and shader (`MaterialAssets`), so the override renders (and outlines)
        // like the mesh's own.
        let bump = tex.bump;
        let mut made: HashMap<u32, PartMaterial> = HashMap::default();
        let (data, textures, images, mats, models, msh) = (
            &self.data,
            &mut self.textures,
            &mut self.images,
            &mut self.mats,
            &self.models,
            &self.msh,
        );
        let asset = models.get(model).expect("a held model is stored");
        let mut choose = |mi: u32, def: &PartMaterial| -> PartMaterial {
            let ov = tex.reshade(mi as usize);
            let reshaded = ov.shader.is_some() || ov.glow.is_some();
            let b = tex.base.or_else(|| tex.base_at(mi as usize));
            let Some(m) = asset.msh_material(msh, mi) else {
                return def.clone();
            };
            // The bump only replaces a material's own normal map.
            let n = bump.filter(|_| m.texture("bumpTexture").is_some());
            if b.is_none() && n.is_none() && !reshaded {
                return def.clone();
            }
            made.entry(mi)
                .or_insert_with(|| {
                    let def = mats.reshade(data, def, m, asset.mesh, ov, textures, images);
                    mats.retexture(data, &def, b, n, textures, images)
                })
                .clone()
        };
        let parts =
            crate::model::spawn_model_with(commands, e, models, model, |mi, def| choose(mi, def));
        (e, parts)
    }
}

/// A texture name trimmed and interned; `None` when empty.
fn texture_sym(s: Option<&str>) -> Option<Sym> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(Sym::new)
}

/// A per-material texture list (`baseTextures` / `bumpTextures` / `glowTextures`): entry i is msh material i, an
/// empty or non-string one keeps the material's own texture.
fn texture_syms(r: &Record, key: &str) -> &'static [Option<Sym>] {
    let list: Box<[Option<Sym>]> = r
        .get(key)
        .unwrap_or(&[])
        .iter()
        .map(|v| match v {
            RawValue::Str(s) => texture_sym(Some(s)),
            _ => None,
        })
        .collect();
    Box::leak(list)
}

/// The record's texture / shader overrides, baked once per record (the lists are leaked with it: they live as long as
/// the database does).
#[derive(Default, Debug, Clone, Copy)]
pub struct TexOverride {
    pub base: Option<Sym>,
    pub bump: Option<Sym>,
    base_per_material: &'static [Option<Sym>],
    bump_per_material: &'static [Option<Sym>],
    /// `shader`, `glowTexture`, `glowTextures`
    /// ([`crate::render::material::Reshade`]).
    pub shader: Option<Sym>,
    pub glow: Option<Sym>,
    glow_per_material: &'static [Option<Sym>],
}

/// `make`'s value for `rec`, kept for the process in `side` (a record without a database slot, never one a game
/// system holds, leaks its value).
fn baked<T: Send + Sync>(
    side: &'static gd_formats::arz::Side<T>,
    rec: &Record,
    make: impl FnOnce() -> T,
) -> &'static T {
    match side.get_or_fresh(rec, make) {
        gd_formats::arz::Derived::Cached(v) => v,
        gd_formats::arz::Derived::Fresh(v) => Box::leak(Box::new(v)),
    }
}

impl TexOverride {
    pub fn from_record(r: &Record) -> Self {
        static BAKED: gd_formats::arz::Side<TexOverride> = gd_formats::arz::Side::new();
        *baked(&BAKED, r, || Self {
            base: texture_sym(r.str("baseTexture")),
            bump: texture_sym(r.str("bumpTexture")),
            base_per_material: texture_syms(r, "baseTextures"),
            bump_per_material: texture_syms(r, "bumpTextures"),
            shader: texture_sym(r.str("shader")),
            glow: texture_sym(r.str("glowTexture")),
            glow_per_material: texture_syms(r, "glowTextures"),
        })
    }

    /// Whether the record overrides anything.
    pub fn any(&self) -> bool {
        self.base.is_some()
            || self.bump.is_some()
            || self.shader.is_some()
            || self.glow.is_some()
            || self.base_per_material.iter().any(Option::is_some)
            || self.bump_per_material.iter().any(Option::is_some)
            || self.glow_per_material.iter().any(Option::is_some)
    }

    /// The textures [`player_body_ready`] and friends wait for (the per-material bump list is the record
    /// loader's: [`CharAssets::record_ready`]).
    fn paths(&self) -> impl Iterator<Item = Sym> {
        [self.base, self.bump, self.glow]
            .into_iter()
            .flatten()
            .chain(self.base_per_material.iter().flatten().copied())
            .chain(self.glow_per_material.iter().flatten().copied())
    }

    /// Material `i`'s base texture: the global override, else its own entry.
    pub fn base_at(&self, i: usize) -> Option<Sym> {
        self.base
            .or_else(|| self.base_per_material.get(i).copied().flatten())
    }

    /// Material `i`'s base and bump replacements.
    pub fn textures(&self, i: usize) -> (Option<Sym>, Option<Sym>) {
        (
            self.base_at(i),
            self.bump
                .or_else(|| self.bump_per_material.get(i).copied().flatten()),
        )
    }

    pub fn reshade(&self, i: usize) -> crate::render::material::Reshade {
        crate::render::material::Reshade {
            shader: self.shader,
            glow: self
                .glow
                .or_else(|| self.glow_per_material.get(i).copied().flatten()),
        }
    }
}

pub use gd_game_core::creature::{Slot, slot_of};

/// Item mesh + textures for a gender (`Armor::SetArmorGender` →
/// `ChangeArmorMesh`): the gendered mesh with its textures, each texture
/// falling back to the record's; no gendered mesh → the item's own `mesh`
/// and record textures.
fn item_visual(r: &Record, female: bool) -> Option<(&'static str, TexOverride)> {
    static BAKED: gd_formats::arz::Side<[Option<(&'static str, TexOverride)>; 2]> =
        gd_formats::arz::Side::new();
    baked(&BAKED, r, || {
        [false, true].map(|female| gendered_visual(r, female))
    })[female as usize]
}

fn gendered_visual(r: &Record, female: bool) -> Option<(&'static str, TexOverride)> {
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
        let base = texture_sym(r.str(base)).or(rec_tex.base);
        let bump = texture_sym(r.str(bump)).or(rec_tex.bump);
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
    equipment: &[WornLook],
) -> Option<Entity> {
    player_body(
        commands, a, None, transform, female, equipment, [false; 2], None,
    )
}

/// Gives the existing player entity `root` a new body for `equipment` (after
/// [`despawn_body`]); its gameplay components stay, `character` keeps its animation state and only takes the new
/// hand state. `hands_hidden` (right, left) carries a `Hide…Hand` callback over to the new weapons. A caller in game
/// waits for [`player_body_ready`] first.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
pub fn rebuild_player_body(
    commands: &mut Commands,
    a: &mut CharAssets,
    root: Entity,
    transform: Transform,
    female: bool,
    equipment: &[WornLook],
    hands_hidden: [bool; 2],
    character: (&mut Character, &mut CharCold),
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
    equipment: &[WornLook],
    held: &mut Waiting,
) -> bool {
    let db = a.data.db;
    let Some(look) = player_look(db, female, equipment) else {
        return true;
    };
    let items: Vec<(&str, TexOverride)> = look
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
                if let Some(sh) = tex.shader {
                    let skinned = a.models.get(&m).is_some_and(|x| x.mesh.skinned);
                    ready &= a.mats.cache.shader_ready(&a.data, sh, skinned);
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
    tex: TexOverride,
    hands: [Option<WeaponType>; 2],
    by_slot: HashMap<Slot, String>,
}

fn player_look<'d>(
    db: &'d gd_formats::vfs::Database,
    female: bool,
    equipment: &[WornLook],
) -> Option<PlayerLook<'d>> {
    let path = player_record(female);
    let rec = db.get(path)?;
    let mut tex = TexOverride::from_record(rec);
    // Player::PickNewTexture(0) → SetBaseTexture(playerTextures[0]).
    if let Some(t) = rec.strs_iter("playerTextures").next() {
        tex.base = Some(Sym::new(t));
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
    let mut hands = [None; 2];
    for look in equipment {
        let Some(r) = db.get(&look.base) else {
            continue;
        };
        let slot = match look.slot {
            EquipSlot::MainHand => Slot::RightHand,
            // A two-hander has no left-hand type; use the equipped item, never its illusion.
            EquipSlot::OffHand if hand_types(r.class).1 != 0 => Slot::LeftHand,
            EquipSlot::OffHand => continue,
            _ => match slot_of(r.class) {
                Some(s) => s,
                None => continue,
            },
        };
        match slot {
            // `EquipManager::GetHandState`: the right hand takes its transmute's weapon type.
            Slot::RightHand => {
                hands[0] = db
                    .get(&look.illusion)
                    .and_then(|i| WeaponType::from_class(i.class))
                    .or_else(|| WeaponType::from_class(r.class))
            }
            Slot::LeftHand => hands[1] = WeaponType::from_class(r.class),
            _ => {}
        }
        let visual = if !look.illusion.is_empty() && db.get(&look.illusion).is_some() {
            &look.illusion
        } else {
            &look.base
        };
        by_slot.insert(slot, visual.as_str().to_owned());
    }
    Some(PlayerLook {
        path,
        rec,
        mesh,
        tex,
        hands,
        by_slot,
    })
}

#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn player_body(
    commands: &mut Commands,
    a: &mut CharAssets,
    root: Option<Entity>,
    transform: Transform,
    female: bool,
    equipment: &[WornLook],
    hands_hidden: [bool; 2],
    existing: Option<(&mut Character, &mut CharCold)>,
) -> Option<Entity> {
    // The database by its own handle: the record stays borrowed while `a` spawns.
    let db = a.data.db;
    let look = player_look(db, female, equipment)?;
    spawn_character(
        commands,
        a,
        root,
        transform,
        look.path,
        look.rec,
        &look.mesh,
        look.tex,
        &look
            .by_slot
            .iter()
            .map(|(s, i)| (*s, i.as_str()))
            .collect::<Vec<_>>(),
        look.hands,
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
    mut waiting: Local<HashMap<Entity, Wait>>,
    mut taken: Local<Waiting>,
) {
    if new.is_empty() {
        waiting.clear();
        return;
    }
    waiting.retain(|e, _| new.contains(*e));
    let db = a.data.db;
    for (e, req, ch) in &new {
        let Some(rec) = db.get_sym(req.record) else {
            commands
                .entity(e)
                .try_strip::<gd_game_core::creature::BodyRequest>();
            continue;
        };
        let w = waiting.entry(e).or_insert_with(|| Wait::of(db, rec, req));
        // This frame's holds go into `taken` and swap with last frame's, which are dropped only after: a part the
        // caches already let go of stays alive in between.
        let mut models = true;
        for mesh in core::iter::once(req.look.mesh).chain(w.look.items.iter().map(|(m, _)| *m)) {
            match a.model_ready(mesh) {
                crate::model::Ready::Done(m) => taken.models.push(m),
                crate::model::Ready::Loading => models = false,
                crate::model::Ready::Failed => {}
            }
        }
        let mut textures = true;
        for &p in &w.look.textures {
            textures &= a.textures.ready_held(&a.data, p, &mut taken.textures);
        }
        core::mem::swap(&mut w.held.models, &mut taken.models);
        core::mem::swap(&mut w.held.textures, &mut taken.textures);
        taken.models.clear();
        taken.textures.clear();
        // A record shader override is analysed in the background too.
        let mut shaders = true;
        for &(mesh, sh) in &w.look.shaders {
            let skinned = matches!(a.model_ready(mesh), crate::model::Ready::Done(m)
                if a.models.get(&m).is_some_and(|x| x.mesh.skinned));
            shaders &= a.mats.cache.shader_ready(&a.data, sh, skinned);
        }
        if !(models && textures && shaders) {
            continue;
        }
        commands
            .entity(e)
            .try_strip::<gd_game_core::creature::BodyRequest>();
        let tex = w.look.tex;
        let body = dress(
            &mut commands,
            &mut a,
            e,
            req.record.as_str(),
            rec,
            req.look.mesh,
            tex,
            &req.look.worn().collect::<Vec<_>>(),
            false,
            [false; 2],
        );
        waiting.remove(&e);
        let Some(body) = body else {
            continue;
        };
        log_body(req.record.as_str(), req.look.mesh, ch, &body);
        commands.entity(e).put(body);
    }
}

/// What a waiting creature needs, resolved from its records once: the record's texture overrides, the worn
/// items' meshes and overrides, every texture to be loaded and the shader overrides to analyse (mesh, shader).
struct Look {
    tex: TexOverride,
    items: Vec<(&'static str, TexOverride)>,
    textures: Vec<Sym>,
    shaders: Vec<(&'static str, Sym)>,
}

/// A creature waiting in [`dress_bodies`]: its [`Look`] and the parts already in.
struct Wait {
    look: Look,
    held: Waiting,
}

impl Wait {
    fn of(
        db: &'static gd_formats::vfs::Database,
        rec: &'static Record,
        req: &gd_game_core::creature::BodyRequest,
    ) -> Self {
        let mut tex = TexOverride::from_record(rec);
        if let Some(t) = req.look.base_texture {
            tex.base = Some(Sym::new(t));
        }
        if let Some(t) = req.look.bump_texture {
            tex.bump = Some(Sym::new(t));
        }
        let items: Vec<(&'static str, TexOverride)> = req
            .look
            .worn()
            .filter_map(|(_, item)| item_visual(db.get(item)?, false))
            .collect();
        let textures = tex
            .paths()
            .chain(items.iter().flat_map(|(_, t)| t.paths()))
            .collect();
        let shaders = core::iter::once((req.look.mesh, &tex))
            .chain(items.iter().map(|(m, t)| (*m, t)))
            .filter_map(|(m, t)| Some((m, t.shader?)))
            .collect();
        Self {
            look: Look {
                tex,
                items,
                textures,
                shaders,
            },
            held: Waiting::default(),
        }
    }
}

/// What [`dress_bodies`] holds for a creature still waiting: the models and textures already in (also the player's
/// body rebuild, [`player_body_ready`]).
#[derive(Default)]
pub struct Waiting {
    models: Vec<Handle<crate::model::ModelAsset>>,
    textures: Vec<Handle<Image>>,
}

#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn spawn_character(
    commands: &mut Commands,
    a: &mut CharAssets,
    root: Option<Entity>,
    transform: Transform,
    path: &str,
    rec: &Record,
    mesh: &str,
    tex: TexOverride,
    items: &[(Slot, &str)],
    [right, left]: [Option<WeaponType>; 2],
    female: bool,
    is_player: bool,
    hands_hidden: [bool; 2],
    existing: Option<(&mut Character, &mut CharCold)>,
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
    match existing {
        None => {
            let character = gd_game_core::character::character_for(
                &a.data,
                rec,
                &a.msh,
                a.models.get(&body)?.msh.clone(),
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
            log_body(path, mesh, &character.0, &parts);
            commands.entity(root).insert((character, parts));
        }
        Some((c, cold)) => {
            let hand = HandState::from_weapons(right, left);
            if hand != c.hand {
                let set = gd_game_core::character::anim_set_for(&a.data, rec, hand);
                c.rearm(cold, hand, set);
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
    debug!(
        "{path}: mesh {mesh}, scale {}, hand {:?}, {} parts, {} weapons, idle {:?} run {:?} attack {:?}",
        character.scale,
        character.hand,
        body.parts.len(),
        body.weapons.len(),
        set.slot(AnimType::AttackIdle)
            .entries
            .iter()
            .map(|e| e.path.as_str())
            .collect::<Vec<_>>(),
        set.slot(AnimType::Run)
            .entries
            .first()
            .map(|e| e.path.as_str()),
        set.slot(AnimType::Attack)
            .entries
            .iter()
            .map(|e| (e.path.as_str(), e.weight))
            .collect::<Vec<_>>()
    );
}

/// Spawns `root`'s body: the `mesh` with `tex`, armour pieces posed with its
/// skeleton and weapons at its hand attach points.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn dress(
    commands: &mut Commands,
    a: &mut CharAssets,
    root: Entity,
    path: &str,
    rec: &Record,
    mesh: &str,
    tex: TexOverride,
    items: &[(Slot, &str)],
    female: bool,
    hands_hidden: [bool; 2],
) -> Option<Body> {
    let body = a.model(mesh)?;
    let body_msh = a.models.get(&body)?.msh.clone();
    let mut parts = Vec::new();
    let mut armour = Vec::new();
    let (e, _) = a.spawn_textured(commands, root, &body, &tex);
    commands.entity(e).put(ExternalPose);
    // The body mesh's own `CreateEntity` effects (`Actor::CreateAttachmentsFromMesh`, every actor), on its bones
    // (the whole look of a wisp). They go with the part (a shapeshift form hides them).
    crate::fx::items::attach_armour(commands, a.models.get(&body)?, &a.msh, &body_msh, root, e);
    parts.push(e);
    let weapon_scale = rec.f32("weaponScale").filter(|s| *s > 0.0).unwrap_or(1.0);
    let mut weapons = Vec::new();
    let mut slots = items.to_vec();
    slots.sort_by_key(|(s, _)| s.name());
    // The database by its own handle: a record stays borrowed while `a` spawns.
    let db = a.data.db;
    for (slot, item) in &slots {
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
                let Some(point) = a.msh.get(&body_msh)?.attach_point(name).cloned() else {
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
                crate::fx::items::attach_weapon(commands, a.models.get(&model)?, root, w);
                let item_scale = r.f32("scale").filter(|s| *s > 0.0).unwrap_or(1.0);
                weapons.push(AttachedWeapon {
                    root: w,
                    parts: [vec![e], wparts].concat(),
                    point,
                    scale: weapon_scale * item_scale,
                    right: *slot == Slot::RightHand,
                    item: (*item).to_owned(),
                    msh: a.models.get(&model)?.msh.clone(),
                    hand_hidden: hidden,
                });
            }
            _ => {
                let asset = a.models.get(&model)?;
                if asset.inverse_bindposes.is_none() {
                    warn!("{path}: armour mesh {m} is not skinned");
                    continue;
                }
                let model_msh = asset.msh.clone();
                let (e, _) = a.spawn_textured(commands, root, &model, &t);
                let asset = a.models.get(&model)?;
                crate::fx::items::attach_armour(commands, asset, &a.msh, &model_msh, root, e);
                debug!(
                    "{path}: part {m} ({} bones)",
                    a.msh.get(&model_msh).map_or(0, |x| x.bones.len())
                );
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
/// (`CharPose::posed`). Runs after transform propagation. The characters are posed in parallel: each one
/// writes only its own parts' joints and its own weapons (see the SAFETY notes).
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
pub(crate) fn pose_bodies(
    mut chars: Query<(
        &GlobalTransform,
        &Character,
        &CharPose,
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
    meshes: Res<Assets<gd_formats::msh::Mesh>>,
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
        let Ok((_, _, _, mut body, _, _, actor_hidden)) = chars.get_mut(cb.entity) else {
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
            |part_abs, (root_tf, c, pose, body, doll, player, _)| {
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
                let body_abs = pose.posed(c.mesh(&meshes));
                for &p in &body.parts {
                    let Ok(skel) = skels.get(p) else { continue };
                    let abs = if skel.msh == c.body {
                        body_abs
                    } else {
                        anim::pose_abs_attached_into(
                            gd_game_core::character::mesh_of(&meshes, &skel.msh),
                            &pose.pose,
                            c.mesh(&meshes),
                            body_abs,
                            part_abs,
                        );
                        &part_abs[..]
                    };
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
                        let world = root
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
