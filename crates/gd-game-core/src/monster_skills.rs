//! Monster skill data: the `specialAttackN` slots ([`Special`]) and the
//! mirage skill-class name ([`MIRAGE`]).
use crate::casting::Kind;
use gd_formats::sym::Sym;

#[derive(Clone, Debug)]
pub struct Special {
    /// 0 = `specialAttack`, 1 = `specialAttack2`, … (`ControllerMonster.specialAttacks[n]`).
    pub slot: usize,
    pub skill: Sym,
    pub level_index: usize,
    pub kind: Kind,
    pub chance: f32,
    pub delay: f32,
    pub band: usize,
    pub range: f32,
    /// `specialAttackNTimeout` (s).
    pub timeout: f32,
}

/// `Skill_AktaiosMirage` (Lagothak's, the Gazer hero's and the Dreeg mindreaper's copies), a
/// `Skill_SpawnPet` (Game.dll) with `UseLargerRadius`: spawn-point radius 2 x (copy `GetExtents` + 2).
/// `Skill_SpawnPet::ActivateNow` fills the point set (caster's slot first,
/// `pets::placement::spawn_pet_set`); `GetNewCasterCoords` draws `IGenerate(0, n)` (inclusive):
/// below n the caster takes that point, at n it stays and the set is kept whole. A summon spawns on
/// every point left, then `SetCasterCoords` teleports the caster (animation type 19 `Spawn`, no
/// controller state). PORT: no stock record has a `casterHintEffect`. `PostPetSpawned` sets
/// the copy's `Monster.mirageCaster` (read by `Monster::GetUIActorDescriptionRedirectId`) to the caster; its only reader is
/// `UIActorDescription::Update` (the target / hover frame), which draws the caster's life bars (`Character::GetUpperHealthDisplayPercentage` / `Character::GetLowerHealthDisplayPercentage`) instead of the copy's. PORT: not kept, so a copy's frame shows its own life. `SkillSpawnObject` is never sent for this class: not ported.
pub const MIRAGE: &str = "Skill_AktaiosMirage";
