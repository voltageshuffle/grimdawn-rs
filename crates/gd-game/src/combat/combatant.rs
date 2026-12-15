use super::*;

/// The record's `hiddenFromCombat` (`Character::IsHiding`): `GameEngine::FilterInvalidTargets` drops hiding
/// characters from every skill target query unless asked for. Stock: totems, runes, traps, pets that cause no
/// anger, quest / flavour NPCs. Ported at query time ([`Side::hits`]); the attack itself does not test it.
#[derive(Component)]
pub struct HiddenFromCombat;

/// The record's `invincible` (`Character::IsInvincible` / `IsInvincibleInDbr`): `Character::SubtractLife` loses
/// no life (unless forced), `DurationDamageManager::AddDamage` adds no damage over time, `Character::DebufTarget`
/// applies nothing and `Monster::IsTargetable` is false. `Character::TakeAttack` never reads it: hits still
/// resolve (block, hit reactions) and only `SubtractLife` is gated, so the port undoes the life loss. (The
/// player also counts as invincible while a video plays: `Player::IsInvincible`, not ported.) `SetInvincible` /
/// Lua `ToggleInvincible` insert and remove it.
#[derive(Component)]
pub struct Invincible;

#[derive(Message, Clone, Debug)]
pub struct MonsterKilled {
    pub record: Sym,
    pub level: i32,
    /// The record's `monsterClassification`.
    pub class: gd_game_core::monsters::Class,
    /// `Monster::GiveExperience`: the record's `giveXP` (missing: true).
    pub give_xp: bool,
    /// `Monster::GetExperienceReward` for the player's level when it died (0 without `giveXP`).
    pub xp: u32,
    pub position: Vec3,
    /// Its `Worn` gear drops.
    pub entity: Entity,
    /// The killing blow's dealer and skill (None: a plain attack), when known.
    pub killer: Option<(Entity, Option<Sym>)>,
}

impl MonsterKilled {
    /// The kill of a level `level` monster of `record`: its baked class and the experience reward, for the
    /// player level `player_level` in `mode`.
    #[allow(clippy::too_many_arguments)] // every field of the message
    pub fn new(
        db: &gd_formats::vfs::Database,
        mode: gd_rules::mode::Mode,
        player_level: i32,
        record: Sym,
        level: i32,
        entity: Entity,
        position: Vec3,
        killer: Option<(Entity, Option<Sym>)>,
    ) -> Self {
        let (class, give_xp, xp) = match db.get_sym(record) {
            Some(rec) => {
                let info = gd_game_core::monsters::MonsterInfo::of(db, rec);
                let xp = gd_sim::progress::experience_reward(
                    db,
                    info.give_xp,
                    info.xp_points,
                    level,
                    player_level,
                    mode,
                );
                (info.class, info.give_xp, xp)
            }
            None => (Default::default(), true, 0),
        };
        Self {
            record,
            level,
            class,
            give_xp,
            xp,
            position,
            entity,
            killer,
        }
    }
}

/// The [`MonsterKilled`] writer: builds the message with the baked class and the experience reward, which every
/// consumer then reads instead of recomputing it.
#[derive(anvil_ecs::system::SystemParam)]
pub struct KillWriter<'w> {
    out: MessageWriter<'w, MonsterKilled>,
    data: Res<'w, GameData>,
    mode: Res<'w, gd_game_core::session::GameMode>,
    progress: Option<Res<'w, gd_game_core::progress::PlayerProgress>>,
}

impl KillWriter<'_> {
    /// The monster's death log line and its [`MonsterKilled`]; the player's death logs only.
    pub(super) fn death_notice(
        &mut self,
        target: Entity,
        at: Vec3,
        monster: Option<&Monster>,
        is_player: bool,
        killer: Option<(Entity, Option<Sym>)>,
    ) {
        let level = self.progress.as_ref().map_or(1, |p| p.progress.level);
        if let Some(n) = death_notice(
            self.data.db,
            self.mode.0,
            level,
            target,
            at,
            monster,
            is_player,
            killer,
        ) {
            self.out.write(n);
        }
    }
}

/// Whose kill a [`MonsterKilled`] is: the main player's when the killer is the player or one of his pets (a
/// DoT's kill is its applier's; a reflected hit's the reflecting defender's). `Player::OnCreatureDeath`
/// (`IncrementKills`) and `GameEngine::OnCreatureDeath` (`HandleBonus`, `HandleFaction`, Dread) credit only a
/// killer whose master (`GetMasterAttacker` / `GetLeader`) is the player. So nothing for a death without a
/// killer (a [`super::Suicide`]'s is its [`Attackers::last`]), a killer that no longer exists, a leaderless
/// monster (stock `trap_*` creatures are plain `Monster`s) or a hostile monster killing an ally.
#[derive(anvil_ecs::system::SystemParam)]
pub struct KillCredit<'w, 's> {
    players: Query<'w, 's, Entity, With<Player>>,
    pets: Query<'w, 's, &'static crate::pets::Pet>,
}

impl KillCredit<'_, '_> {
    pub fn by_player(&self, killer: Option<Entity>) -> bool {
        let Some(k) = killer else { return false };
        self.players.contains(k)
            || self
                .pets
                .get(k)
                .is_ok_and(|p| self.players.contains(p.owner))
    }

    pub fn of(&self, kill: &MonsterKilled) -> bool {
        self.by_player(kill.killer.as_ref().map(|k| k.0))
    }
}

#[derive(Component, Clone, Copy)]
pub struct KilledBy(pub Entity);

/// The killing blow overkilled the creature (`Character::SubtractLife`, [`gd_sim::actor::Hit::overkills`]): its
/// death may gib (`gibEffect`, with the `gore` option). Also a pet expiring with `overkillOnDismiss`.
#[derive(Component)]
pub struct Overkill;

/// `ControllerCombat::KillMe`: the character dies with no killing blow, as [`kill`] does. Queued, so a marker
/// inserted before it (`Overkill`, `pets::SuppressDyingSkill`) is on the entity when the death systems see `Dead`.
pub fn kill_me(commands: &mut Commands, target: Entity) {
    commands.queue(move |world: &mut World| {
        let db = world.resource::<GameData>().db;
        let mode = world.resource::<gd_game_core::session::GameMode>().0;
        let level = world
            .get_resource::<gd_game_core::progress::PlayerProgress>()
            .map_or(1, |p| p.progress.level);
        let Ok(mut e) = world.get_entity_mut(target) else {
            return;
        };
        if e.contains::<Dead>() {
            return;
        }
        let Some(at) = e.get::<Transform>().map(|t| t.translation) else {
            return;
        };
        let Some(mut cb) = e.get_mut::<Combatant>() else {
            return;
        };
        cb.life = 0.0;
        cb.target = None;
        if let Some(mut ch) = e.get_mut::<Character>() {
            ch.state = CharState::Death;
        }
        let is_player = e.contains::<Player>();
        let notice = death_notice(
            db,
            mode,
            level,
            target,
            at,
            e.get::<Monster>(),
            is_player,
            None,
        );
        e.insert(Dead {
            timer: dissolve_secs(is_player),
        });
        if let Some(slot) = e.get::<Monster>().map(|m| m.slot) {
            mark_proxy_dead(&mut world.resource_mut::<ProxyStates>(), slot);
        }
        if let Some(notice) = notice {
            world.write_message(notice);
        }
    });
}

fn body_bounds(
    ch: &Character,
    pose: &CharPose,
    meshes: &anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
) -> gd_sim::bounds::Aabb {
    let body = ch.mesh(meshes);
    if body.bones.is_empty() || body.hit_boxes.is_empty() {
        return gd_sim::bounds::Aabb::object(body, ch.scale);
    }
    gd_sim::bounds::Aabb::posed(body, ch.scale, pose.posed(body))
}

pub(super) fn body_bounds_on_insert(
    ev: On<Insert<(Combatant, Character)>>,
    meshes: Res<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    mut q: Query<(&mut Combatant, &Character, &CharPose)>,
) {
    if let Ok((mut cb, ch, pose)) = q.get_mut(ev.entity) {
        cb.bounds = body_bounds(ch, pose, &meshes);
    }
}

/// `GraphicsMeshInstance::UpdateBoundingBox` each frame: the box around the hit boxes in the current pose; a
/// settled clip or a skeleton without hit boxes keeps its box. The write bypasses change detection: the
/// `Changed<Combatant>` readers watch life / profile changes, not the pose box.
pub(super) fn posed_bounds(
    meshes: Res<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    mut q: Query<(&mut Combatant, &Character, &CharPose)>,
) {
    q.par_iter_mut().for_each(|(mut cb, ch, pose)| {
        if ch.channel.settled() {
            return;
        }
        let body = ch.mesh(&meshes);
        if body.bones.is_empty() || body.hit_boxes.is_empty() {
            return;
        }
        cb.bypass_change_detection().bounds =
            gd_sim::bounds::Aabb::posed(body, ch.scale, pose.posed(body));
    });
}
