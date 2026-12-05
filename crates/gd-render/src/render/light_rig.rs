//! Character light rigs (`GAME::LightRig`) and the `lightingQuality` option's character side.
//!
//! From Engine.dll / Game.dll:
//! - Load (`LightRig::LightRig(string)`): up to 3 lights, `radius1..3` (a light is kept when its
//!   radius > 0.0001), `position1..3.x/y/z`, `color1..3.r/g/b`; `cameraRelative` (default 0), `heightRelative`
//!   (default 1), `useSpecular` (default 0). Every character reads its record's `lightRig` (`Character::Load`,
//!   Game.dll: none when empty) and `lqLightingHighlight`.
//! - Use (`Character::AddToScene`, scenes of type 0 only; no menu-character test): with
//!   `Options::GetQuality(6)` (`lightingQuality`) >= 1 and a rig with lights, the rig gets a scene light group
//!   (`AssignLightGroup`) and the character's mesh is put in it; at `GetVisibility` 3 (shown) its attached
//!   entities' meshes too (armour, weapons, the mesh's own effects), at 1 the body only, otherwise nothing.
//! - The lights (`LightRig::AddToScene`): a point light per rig light, colour = the record colour
//!   (no intensity), radius = the record radius, the rig's light group, skipped when no channel > 0.03. Its
//!   position is the character's origin plus the offset turned by the camera's axes (`cameraRelative`; the
//!   scene camera's `LookAt` frame, `Math::LookAtMatrix`: z = toward the target, x = up × z, y = z × x) or by the
//!   character's own axes; without `heightRelative` the offset's y is added untouched. Specular (the light's
//!   `GraphicsLight.specular`, `pointSpecular` instead of `point`) = `useSpecular` when `lightingQuality` >= 2 and
//!   `Engine::AllowLightrigSpec` (`Engine.allowLightrigSpec`, 1 from the Engine ctor; only a console command clears
//!   it), else off.
//! - Drawing (`GraphicsDeferredRenderer::RenderDeferredPointLight`): a grouped light is the
//!   `pointGrouped` / `pointSpecularGrouped` technique, the same `pointPS` / `pointSpecularPS` maths as a level
//!   light under a stencil test against the group, which only the group's meshes write: a rig lights its own
//!   character's pixels only. Colour × the HDR factor with `hdrLighting`.
//! - The ambient highlight (`Character::GetAmbientHighlight`, the mesh's `GraphicsMeshInstance.ambientHighlight` that
//!   `GraphicsMeshInstance::SetShaderParameters` sends as `diffuseColor.w`, the ambient add): 0 for a character
//!   with a rig at `lightingQuality` >= 1, else its `lqLightingHighlight` (0.3 on most monsters, 0.5 on the
//!   player). Its underground clause never applies (`Region::IsUnderground` = a grid level; none in stock).
//! - The hover highlight (`Actor::AddToScene` Engine.dll): the mesh's `ambientHighlight` is
//!   `GetAmbientHighlight()` + 0.25 while the actor's highlight flag (`Actor.highlight`) is on. `Actor::SetHighlight`
//!   sets it and passes it on to the attached actors (weapons, armour); Grim Dawn.exe sets it with the
//!   hover outline (`InGameUI::SetHoverTarget` → `InGameUI::OutlineHoverTarget`, which ends in the virtual
//!   `SetHighlight(true)` even with `targetOutline` off; `InGameUI::ClearHoverTarget` / `InGameUI::SetHoverTarget`
//!   clear it). A hovered NPC that is not `IsOfInterest` skips that call (`InGameUI::HandleMouseEvent`): named,
//!   neither outlined nor highlighted.
//!   So on the hover target that has an outline colour. Shaded as deferred.ssh `ambientPS` /
//!   `directionalAmbientPS` do (the `deferredPS` writes `diffuseColor.w` to the material target's z): albedo ×
//!   (hemisphere ambient + it). A non-character actor's base is 0
//!   (`Actor::GetAmbientHighlight`: its attach parent's, else 0). The ground label manager
//!   (`UIWorldDescManager`) sets it too: on every item whose label it lists (`UIWorldDescManager::ListLabel`
//!   from the frustum scan `UIWorldDescManager::ScanFrustum`, with `EnableOutline(true)`), again on the selected
//!   label's item (`UIWorldDescManager::Update`), and clears both on the last frame's list before the next scan
//!   (`UIWorldDescManager::ClearHighlights`), so on the listed items.
//! - The rest of `lightingQuality`: 0 sets `GraphicsEngine::UseLowQualityLighting`
//!   (`GraphicsEngine.lowQualityLighting`, `UpdateFromOptions`), which draws level lights without specular
//!   (`Light::AddToScene`: `GraphicsLight.specular` = !low quality); 3 gives the player light a shadow.
//!
//! - Scene types (Engine.dll `GraphicsMTRenderer::CreateScene` callers): 0 = the world scene
//!   (`CreateBuildSceneJob`, so the main menu's world too: the menu hero gets `playerlightrig.dbr`) and
//!   `GetCustomScene`; 1 = shadow, 2 = reflection scenes.
//!
//! - The paper dolls (`DollView::Character` / `Illusionist`, own camera and layer) get no rig (Game.dll
//!   `Paperdoll` (`Paperdoll::vftable`): an `Actor`, so `Actor::AddToScene` / `Actor::GetAmbientHighlight`, no
//!   rig and highlight 0); the window's `UISceneView` record lights them. NPCs and monsters share
//!   `Character::AddToScene` (their own `lightRig`, e.g. `npclightrig.dbr`).
//!
//! PORT: the rig's lights are not drawn in the world view; a rig only decides the character's ambient highlight
//! (0 with a rig, else `lqLightingHighlight`). The mesh's `MeshTag` carries the ambient highlight (bits 16-30, × 1000)
//! and the actor-highlight flag (bit 31); every Grim Dawn mesh under the character (or a weapon of it) carries it.
use crate::character::{Body, WeaponOf};
use crate::hover::{HoverGlow, LabelGlow};
use crate::prelude::*;
use anvil_scene::mesh::MeshTag;
use gd_game_core::character::Character;
use gd_game_core::character::DollBody;

pub struct LightRigPlugin;

impl Plugin for LightRigPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (load_rigs, update_tags, tag_meshes, highlight_objects)
                .chain()
                .after(TransformSystems::Propagate)
                .after(crate::character::CharacterRenderStage::Pose),
        );
    }
}

/// Whether a `lightRig` record has a light (`LightRig::LightRig(string)`: a light per `radiusN` > 0.0001, up to 3).
fn rig_has_lights(r: &gd_formats::arz::Record) -> bool {
    ["radius1", "radius2", "radius3"]
        .into_iter()
        .any(|k| r.f32(k).unwrap_or(0.0) > 0.0001)
}

/// `lightingQuality` as `Options::GetQuality(6)` (0 low .. 3 very high).
pub fn lighting_quality(options: &gd_game_core::options::GameOptions) -> u32 {
    match options.get("lightingQuality") {
        Some(gd_formats::options::Value::Quality(q)) => super::shadow::quality_index(q),
        _ => 1,
    }
}

#[derive(Component)]
pub struct CharacterLighting {
    rig: bool,
    lq_highlight: f32,
    tag: u32,
}

/// The `MeshTag` of a character's meshes: the base ambient highlight (bits 16-30, × 1000) and the actor's
/// highlight flag (bit 31: `Actor::AddToScene`'s + 0.25, world view only).
pub fn mesh_tag(highlight: f32, hovered: bool) -> u32 {
    (((highlight * 1000.0).round().clamp(0.0, 32767.0) as u32) << 16) | (u32::from(hovered) << 31)
}

fn in_world_scene(doll: Option<&DollBody>) -> bool {
    doll.is_none_or(|d| crate::character::doll_own_layer(d.0).is_none())
}

fn load_rigs(
    mut commands: Commands,
    data: Res<gd_game_core::data::GameData>,
    chars: Query<(Entity, &Character, Option<&DollBody>), Without<CharacterLighting>>,
) {
    for (e, c, doll) in &chars {
        if !in_world_scene(doll) {
            continue;
        }
        let rec = data.db.get(&c.record);
        let rig = rec
            .as_ref()
            .and_then(|r| r.str("lightRig"))
            .filter(|p| !p.is_empty())
            .and_then(|p| data.db.get(p))
            .is_some_and(rig_has_lights);
        let lq_highlight = rec
            .as_ref()
            .and_then(|r| r.f32("lqLightingHighlight"))
            .unwrap_or(0.0);
        commands.entity(e).try_put(CharacterLighting {
            rig,
            lq_highlight,
            tag: u32::MAX,
        });
    }
}

/// Sets each character's [`mesh_tag`] (`Character::AddToScene`): no base highlight with a rig at `lightingQuality`
/// >= 1, else `lqLightingHighlight`; the hover flag on the hovered actor.
fn update_tags(
    options: Res<gd_game_core::options::GameOptions>,
    mut chars: Query<(Entity, &mut CharacterLighting)>,
    glow: Query<Entity, With<HoverGlow>>,
) {
    let q = lighting_quality(&options);
    let hovered = glow.iter().next();
    for (owner, mut cl) in &mut chars {
        let hl = hovered == Some(owner);
        let tag = if q >= 1 && cl.rig {
            mesh_tag(0.0, hl)
        } else {
            mesh_tag(cl.lq_highlight, hl)
        };
        if cl.tag != tag {
            cl.tag = tag;
        }
    }
}

/// Puts each character's [`mesh_tag`] on its meshes: all of them when the tag changes, a new mesh when it
/// appears under a character (or one of its weapons).
#[allow(clippy::too_many_arguments)]
fn tag_meshes(
    mut commands: Commands,
    chars: Query<(Entity, Ref<CharacterLighting>, Option<Ref<Body>>)>,
    new_meshes: Query<Entity, Added<Mesh3d>>,
    meshes: Query<Option<&MeshTag>, With<Mesh3d>>,
    children: Query<&Children>,
    parents: Query<&ChildOf>,
    weapons: Query<&WeaponOf>,
) {
    let set = |e: Entity, tag: u32, commands: &mut Commands| {
        if let Ok(cur) = meshes.get(e)
            && cur.map(|t| t.value) != Some(tag)
        {
            commands.entity(e).try_insert(MeshTag::new(tag));
        }
    };
    for (root, cl, body) in &chars {
        if !(cl.is_changed() && cl.tag != u32::MAX)
            && !body.as_ref().is_some_and(|b| b.is_changed())
        {
            continue;
        }
        let tops = core::iter::once(root)
            .chain(body.iter().flat_map(|b| b.weapons.iter().map(|w| w.root)));
        for top in tops {
            set(top, cl.tag, &mut commands);
            for d in children.iter_descendants(top) {
                set(d, cl.tag, &mut commands);
            }
        }
    }
    for m in &new_meshes {
        // Up to the top entity; a weapon stands for its holder.
        let mut top = m;
        while let Ok(p) = parents.get(top) {
            top = p.parent();
        }
        let owner = weapons.get(top).map_or(top, |w| w.0);
        if let Ok((_, cl, _)) = chars.get(owner) {
            set(m, cl.tag, &mut commands);
        }
    }
}

/// The hover highlight of the objects that are not characters (`Actor::GetAmbientHighlight` is 0 for them, so the
/// tag is the highlight alone): the hovered one and the ground items with a listed label. Characters take it in
/// their own tag ([`update_tags`]). Applied every frame, as meshes may appear after the highlight.
fn highlight_objects(
    mut commands: Commands,
    glow: Query<Entity, Or<(With<HoverGlow>, With<LabelGlow>)>>,
    chars: Query<(), With<CharacterLighting>>,
    meshes: Query<Option<&MeshTag>, With<Mesh3d>>,
    children: Query<&Children>,
    // Last frame's highlighted objects, then this frame's.
    mut lists: Local<[Vec<Entity>; 2]>,
) {
    let [last, now] = &mut *lists;
    now.clear();
    now.extend(glow.iter().filter(|e| !chars.contains(*e)));
    now.sort_unstable();
    let on = mesh_tag(0.0, true);
    let mut set = |root: Entity, from: u32, to: u32| {
        for e in core::iter::once(root).chain(children.iter_descendants(root)) {
            if let Ok(cur) = meshes.get(e)
                && cur.map_or(0, |t| t.value) == from
            {
                commands.entity(e).try_insert(MeshTag::new(to));
            }
        }
    };
    // Only meshes still carrying the highlight are cleared (an old entity may be gone or reused).
    for old in last.iter().filter(|e| now.binary_search(e).is_err()) {
        set(*old, on, 0);
    }
    for new in now.iter() {
        set(*new, 0, on);
    }
    core::mem::swap(last, now);
}
