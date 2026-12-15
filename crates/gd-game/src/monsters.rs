//! Monsters as gameplay: who they are (record, level, proxy slot), their
//! faction pack, worn gear, what each proxy spawned this session, and what a
//! dying monster leaves ([`death_actors`], `Skill_OnDeathSpawnActor`).
use crate::prelude::*;
use anvil_platform::collections::HashMap;
use gd_formats::options::Opt;
use gd_game_core::monsters::{FactionPack, Monster};
use gd_rules::Rng;

/// Items a monster wears (`Character::LoadLoot`): they count in its combat profile and drop on
/// death unless Broken.
#[derive(Component)]
pub struct Worn {
    pub items: Vec<gd_formats::save::item::Item>,
    pub resolved: Vec<gd_sim::items::ResolvedItem>,
}

/// The `charLevel` of a character placed straight in a level file (a `Turret`, a town guard):
/// `ExperienceLevelControl::ApplyLevel` truncates the result to an integer, then clamps its low
/// 32 bits as an unsigned level (both bounds default to 1). Without an equation it takes `minLevel`.
/// `ExperienceLevelControl::GetCharLevelVariable` reads the players' average for `charLevel`;
/// `playerLevel` reads the control's own field, still zero at placed-character load.
/// `Monster::RestoreState` keeps the level when the region reloads ([`ProxyStates`]).
pub fn placed_char_level(db: &gd_formats::vfs::Database, record: &str, player_level: i32) -> i32 {
    let Some(r) = db.get(record) else {
        return 1;
    };
    let min = r.i32("minLevel").unwrap_or(1).max(0);
    let max = r.i32("maxLevel").unwrap_or(1).max(0);
    let Some(eq) = r.str("charLevel").filter(|e| !e.is_empty()).and_then(|e| {
        gd_sim::stats::record_expr_slots(r, "charLevel", e, &|n| {
            n.eq_ignore_ascii_case("charLevel").then_some(0)
        })
    }) else {
        return min;
    };
    let v = eq.eval_slots(&[player_level as f32]) as i64 as u32;
    v.max(min as u32).min(max as u32) as i32
}

/// `record`'s [`gd_game_core::monsters::MonsterInfo::class`] (Common without the record).
pub fn class_of(db: &gd_formats::vfs::Database, record: Sym) -> gd_game_core::monsters::Class {
    db.get_sym(record).map_or_else(Default::default, |r| {
        gd_game_core::monsters::MonsterInfo::of(db, r).class
    })
}

/// A placed NPC of a level (despawned with it; `usize::MAX`: a story monster's, left to the story).
#[derive(Component)]
pub struct LevelNpc(pub usize);

#[derive(Clone, Debug)]
pub struct MonsterState {
    pub record: Sym,
    /// The record's classification ([`class_of`]), resolved when the state is made.
    pub class: gd_game_core::monsters::Class,
    pub level: i32,
    pub position: Vec3,
    pub yaw: f32,
    pub variant: u32,
    pub alive: bool,
    /// Held back by an ambush proxy until it releases it.
    pub pending: bool,
    /// A level placement's scale; None: the record's.
    pub scale: Option<f32>,
    /// `Character.inEndlessDungeon`: the monster's level (region) is in the Shattered Realm dungeon when its level
    /// populates (`Monster::InitialUpdate`; a pool's `ProxyPool::CreateEntry` sets it too). Kept with the state like
    /// `Monster::RestoreState` keeps it.
    pub in_dungeon: bool,
}

/// A monster flagged `Character.inEndlessDungeon`: its game balance reads the dungeon's adjustment pak instead of
/// the altar's Ascendant paks ([`gd_sim::actor::monster_full`]). Spawned from [`MonsterState::in_dungeon`]; a summon
/// and a death actor inherit it from the monster that made them (the engine tests the region at
/// `Monster::InitialUpdate`, where they appear). A story-spawned monster (`spawn_story_proxy`) is tested the same
/// way, by the map region holding its position ([`in_dungeon_at`]).
#[derive(Component)]
pub struct InEndlessDungeon;

/// `Monster::InitialUpdate`: `IsRegionInDungeon` for the region the monster stands in, whatever made it (a level's
/// proxy, a script's proxy, a summon). PORT: the region is the first map region holding `p`
/// ([`gd_game_core::levels::region_at`]); `dungeon` is the story's dungeon state and the world map, `None` without
/// a dungeon.
pub fn in_dungeon_at(
    dungeon: Option<(&gd_story::story::Endless, &gd_formats::map::MapFile)>,
    p: Vec3,
) -> bool {
    dungeon.is_some_and(|(e, map)| {
        gd_game_core::levels::region_at(map, p).is_some_and(|r| e.in_dungeon(r, false))
    })
}

/// The pool each "Unified Entities" group chose this session (`GameEngine.unifiedEntityChoices`):
/// its proxies and set pieces share the choice.
#[derive(Resource, Default)]
pub struct UnifiedPools(pub gd_formats::sym::SymMap<usize>);

/// What each proxy (level, entity index) spawned this session.
#[derive(Resource, Default)]
pub struct ProxyStates(pub HashMap<(usize, u32), Vec<MonsterState>>);

/// The session's hero-boss registry (`GameEngine::RegisterProxyHeroBoss`): the interned records
/// of the Hero / Boss / SuperBoss monsters the proxies spawned; a pool entry in it never spawns
/// again this session. A proxy that ignores the restriction (`ProxyEndless`) does not register.
/// Nothing unregisters.
#[derive(Resource, Default)]
pub struct HeroBosses(pub gd_formats::sym::SymSet);

pub const PLAYER_PACK: &str = "records/controllers/factions/faction_player.dbr";

/// Whether the player treats `record` as a foe (`FactionManager::IsFoe`): the creature's faction
/// is its `factions` pack's `myFaction` (no pack: never a foe); the player's own value for that
/// faction decides when non-zero (foe below 0), else the creature pack's `factionPlayer` does.
pub fn is_foe(
    db: &gd_formats::vfs::Database,
    factions: Option<&crate::factions::PlayerFactions>,
    record: &str,
) -> bool {
    let Some(pack) = db.get(record).and_then(|r| {
        r.str("factions")
            .filter(|p| !p.is_empty())
            .and_then(|p| db.get(p))
    }) else {
        return false;
    };
    let Some(t) = pack.str("myFaction").and_then(gd_rules::faction::type_of) else {
        return false;
    };
    let mine = player_value(db, factions, t);
    if mine != 0.0 {
        return mine < 0.0;
    }
    pack.f32("factionPlayer").unwrap_or(0.0) < 0.0
}

/// `Proxy::RunProxy`'s faction gate: a proxy with a `factionRequired` runs only when the main player's value in
/// it compares right with the `factionStanding` rank ([`gd_sim::proxy::FactionGate`]).
pub fn proxy_faction_allows(
    db: &gd_formats::vfs::Database,
    factions: Option<&crate::factions::PlayerFactions>,
    record: &str,
) -> bool {
    gd_sim::proxy::proxy_info(db, record)
        .and_then(|i| i.faction)
        .is_none_or(|g| g.allows(player_value(db, factions, g.faction)))
}

/// The player's value for faction `t`: the session's, else the player record's pack.
pub fn player_value(
    db: &gd_formats::vfs::Database,
    factions: Option<&crate::factions::PlayerFactions>,
    t: usize,
) -> f32 {
    let saved = factions.and_then(|f| f.list.get(t).map(|x| x.value));
    saved.unwrap_or_else(|| {
        let key = gd_rules::faction::KEYS.get(t).copied().unwrap_or_default();
        db.get(PLAYER_PACK).and_then(|p| p.f32(key)).unwrap_or(0.0)
    })
}

/// The player's faction pack as `Monster::JoinMe` copies it onto a monster joining him: the
/// player record pack's `myFaction` and the player's values.
pub fn player_pack(
    db: &gd_formats::vfs::Database,
    factions: Option<&crate::factions::PlayerFactions>,
) -> FactionPack {
    FactionPack::new(
        db.get(PLAYER_PACK)
            .and_then(|p| p.str("myFaction").and_then(gd_rules::faction::type_of))
            .unwrap_or(0),
        |t| player_value(db, factions, t),
    )
}

/// Creatures that are not the player's foes: plain NPCs that cannot be attacked, unless they
/// fight ([`is_fighter`]).
pub fn is_friendly(
    db: &gd_formats::vfs::Database,
    factions: Option<&crate::factions::PlayerFactions>,
    record: &str,
) -> bool {
    !is_foe(db, factions, record)
}

/// Whether a creature record is a fighting monster: class `Monster` with a `controller`. A
/// friendly one is `combat::Allied` and fights its faction foes (`ControllerMonster::AngerUpdate`
/// targets whatever `FactionManager::IsFoe` calls foes; the engine has no ally flag).
pub fn is_fighter(db: &gd_formats::vfs::Database, record: &str) -> bool {
    db.get(record)
        .is_some_and(|r| r.class == "Monster" && r.str("controller").is_some_and(|c| !c.is_empty()))
}

/// Whether a creature record is of the engine's `Npc*` class family. Such a character never
/// fights nor takes a skill hit, whatever its faction (`ControllerNpc2` has no anger state;
/// `GameEngine::FilterInvalidTargets` drops every `Npc`).
pub fn is_npc(db: &gd_formats::vfs::Database, record: &str) -> bool {
    db.get(record).is_some_and(|r| r.class.starts_with("Npc"))
}

/// Whether a spawned creature stands as a plain NPC (no `Monster`, no AI): an [`is_npc`] record,
/// or a friendly one that does not fight.
pub fn stands_as_npc(
    db: &gd_formats::vfs::Database,
    factions: Option<&crate::factions::PlayerFactions>,
    record: &str,
) -> bool {
    is_npc(db, record) || (is_friendly(db, factions, record) && !is_fighter(db, record))
}

/// Spawns one proxy monster with its combat profile and AI (friendly fighters are
/// `combat::Allied`, other friendlies plain NPCs).
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn spawn_state(
    commands: &mut Commands,
    data: &gd_game_core::data::GameData,
    bodies: &mut gd_game_core::creature::BodyCache,
    meshes: &mut anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
    rules: &gd_game_core::rules::CombatRules,
    factions: Option<&crate::factions::PlayerFactions>,
    profiles: &mut Profiles,
    m: &MonsterState,
    slot: (usize, u32, usize),
    patrol: &[[u32; 4]],
) -> Option<Entity> {
    let tf = Transform::from_translation(m.position).with_rotation(Quat::from_rotation_y(m.yaw));
    let name = m.record.as_str();
    let e = crate::creature::spawn_creature(
        commands, data, bodies, meshes, tf, name, m.variant, m.scale,
    )?
    .0;
    let record = m.record;
    // [`stands_as_npc`] with the friendliness kept for the `Allied` mark.
    let friendly = is_friendly(data.db, factions, name);
    if is_npc(data.db, name) || (friendly && !is_fighter(data.db, name)) {
        return Some(e);
    }
    if friendly {
        commands.entity(e).put(crate::combat::Allied);
    }
    commands.entity(e).put(Monster {
        record,
        level: m.level,
        slot,
    });
    if m.in_dungeon {
        commands.entity(e).put(InEndlessDungeon);
    }
    let prof = profiles.monster((record, m.level, m.in_dungeon), || {
        let p = gd_sim::actor::monster_full(
            data.db,
            &rules.0,
            record,
            m.level,
            gd_sim::actor::Side::Monster,
            m.in_dungeon,
            &[],
            &[],
        )?;
        let radius = gd_game_core::combat::get_radius(data.db.get_sym(record), 0.5);
        Some((p, radius))
    });
    if let Some((p, radius)) = prof {
        let mut ai = crate::combat::MonsterAi::from_record(data, name, m.position);
        ai.patrol.replace(patrol.to_vec());
        commands.entity(e).insert((
            gd_game_core::combat::Combatant::new(profiles, p, radius),
            ai,
        ));
    }
    Some(e)
}

/// A `Proxy` entity of a level (collected by the world streamer).
#[derive(Clone, Debug)]
pub struct ProxyCpu {
    pub entity: u32,
    pub record: Sym,
    pub position: Vec3,
    /// The level entity's uid (its instance-group membership).
    pub uid: Option<[u32; 4]>,
}

#[derive(Component)]
pub struct LevelProxies {
    pub level: usize,
    pub proxies: Vec<ProxyCpu>,
    /// NPCs and `Monster`s (town guards) without story hooks: (entity index, record, transform
    /// with the placement's scale).
    pub npcs: Vec<(u32, Sym, Transform)>,
    /// Loot containers without story hooks: (entity index, record, transform).
    pub chests: Vec<(u32, Sym, Transform)>,
    /// Set pieces: (entity index, record, position, yaw, uid).
    pub set_pieces: Vec<(u32, Sym, Vec3, f32, Option<[u32; 4]>)>,
    /// Doors and dungeon entrances without story hooks: (record, transform, uid).
    pub doors: Vec<(Sym, Transform, Option<[u32; 4]>)>,
    /// Breakable objects: (entity index, record, transform).
    pub breakables: Vec<(u32, Sym, Transform)>,
    /// `NavBlocker`s without story hooks: (record, position).
    pub blockers: Vec<(Sym, Vec3)>,
    /// Riftgates and respawn points: (record, position, uid).
    pub waypoints: Vec<(Sym, Vec3, [u32; 4])>,
    pub shrines: Vec<(Sym, Transform, [u32; 4])>,
    pub sounds: Vec<(Sym, Vec3)>,
    /// `PatrolPoint` objects: (record, position, uid).
    pub patrol_points: Vec<(Sym, Vec3, [u32; 4])>,
    /// Gameplay objects placed straight in the level ([`placed_class`]): (entity index, record,
    /// transform).
    pub placed: Vec<(u32, Sym, Transform)>,
}

/// Whether a level entity of record class `class` is one of the [`LevelProxies::placed`] objects.
pub fn placed_class(class: &str) -> bool {
    matches!(class, "CharonGeyserMarker" | "Turret")
}

/// An entity of a level outside its root, despawned with the level ([`cull_monsters`]): a set
/// piece's static object, or a loose world entity.
#[derive(Component)]
pub struct LevelProp(pub usize);

#[derive(Clone, Copy, Debug)]
pub struct SetObject {
    pub record: Sym,
    /// The record's class (empty until the set piece's objects are classified).
    pub class: &'static str,
    pub position: Vec3,
    /// Heading of `rot` (for creatures).
    pub yaw: f32,
    pub rot: Quat,
    pub scale: f32,
    /// `blockPathingN`: blocks the nav mesh with its hit boxes.
    pub block: bool,
}

#[derive(Resource, Default)]
pub struct SetPieceStates(pub HashMap<(usize, u32), Vec<SetObject>>);

/// The engine's "request and block" points while one set piece is placed
/// (`NavManager::RequestBlockedPoint`): a point is blocked when its xz distance to a kept one is
/// at most the two clearances.
struct Blocks<'a> {
    nav: &'a gd_sim::nav::NavWorld,
    y: f32,
    kept: Vec<(Vec3, f32)>,
}

impl Blocks<'_> {
    fn blocked(&self, p: Vec3, r: f32) -> bool {
        self.kept
            .iter()
            .any(|(q, qr)| (p - *q).with_y(0.0).length() <= r + qr)
    }

    /// The navmesh point under (x, z) (Detour's nearest point must be the candidate itself).
    fn on_mesh(&self, x: f32, z: f32) -> Option<Vec3> {
        self.nav
            .ground([x, self.y + 2.0, z])
            .map(|g| Vec3::new(x, g, z))
    }

    fn take(&mut self, p: Vec3, r: f32) -> Option<Vec3> {
        if self.blocked(p, r) {
            return None;
        }
        self.kept.push((p, r));
        Some(p)
    }

    /// `RequestAndBlockRandomPointInRadius`: 100 tries at a random angle and distance.
    fn in_radius(&mut self, c: Vec3, radius: f32, r: f32) -> Option<Vec3> {
        for _ in 0..100 {
            let (a, d) = (
                gd_game_core::rng::f32() * core::f32::consts::TAU,
                gd_game_core::rng::f32() * radius,
            );
            if let Some(p) = self
                .on_mesh(c.x + a.cos() * d, c.z + a.sin() * d)
                .filter(|p| !self.blocked(*p, r))
            {
                return self.take(p, r);
            }
        }
        None
    }

    /// `RequestAndBlockRandomPointOnRadius`: 100 tries on the circle.
    fn on_radius(&mut self, c: Vec3, radius: f32, r: f32) -> Option<Vec3> {
        for _ in 0..100 {
            let a = gd_game_core::rng::f32() * core::f32::consts::TAU;
            if let Some(p) = self
                .on_mesh(c.x + a.cos() * radius, c.z + a.sin() * radius)
                .filter(|p| !self.blocked(*p, r))
            {
                return self.take(p, r);
            }
        }
        None
    }

    /// `RequestAndBlockNearPoint`: rings 2r + 0.1 apart out to `max`, as many samples per ring as
    /// fit, from a random start angle that keeps turning.
    fn near(&mut self, c: Vec3, max: f32, r: f32) -> Option<Vec3> {
        if max <= 0.0 {
            return None;
        }
        let step = 2.0 * r + 0.1;
        let (mut ring, mut n, mut da) = (0.0f32, 1i32, 0.0f32);
        let mut a = gd_game_core::rng::f32() * core::f32::consts::TAU;
        loop {
            for _ in 0..n {
                if let Some(p) = self
                    .on_mesh(c.x + a.sin() * ring, c.z + a.cos() * ring)
                    .filter(|p| !self.blocked(*p, r))
                {
                    return self.take(p, r);
                }
                a += da;
            }
            ring += step;
            n = (ring * core::f32::consts::TAU / step) as i32;
            da = core::f32::consts::TAU / n.max(1) as f32;
            if ring >= max {
                return None;
            }
        }
    }
}

/// An ambush proxy holding back monsters (`ProxyAmbush::UpdateSelf`): once the player is inside
/// `alertArea`, after `rand[minDelayTime, maxDelayTime]` it places `rand[minGroupSize,
/// maxGroupSize]` of them every `rand[minSpawnTime, maxSpawnTime]`, waiting `minSpawnTime` while
/// more than `spawnThreshold` of its monsters are alive. Each placed monster plays its Spawn
/// animation.
#[derive(Component)]
pub struct Ambush {
    key: (usize, u32),
    position: Vec3,
    alert: f32,
    spawn_ms: (i32, i32),
    delay_ms: (i32, i32),
    group: (i32, i32),
    threshold: usize,
    alerted: bool,
    timer: i32,
}

/// A Shattered Realm proxy (`ProxyEndless`): its monsters are held (`pending`) in [`ProxyStates`]
/// until the generator activates the proxy. `LevelProp` of its level.
#[derive(Component)]
pub struct EndlessProxy {
    pub key: (usize, u32),
    pub record: Sym,
    pub uid: Option<[u32; 4]>,
    /// The patrol points the monsters take on activation.
    pub patrol: Vec<[u32; 4]>,
}

/// Key of the n-th object of a level's set piece `ei` (level entity indices stay below 2^24).
pub fn set_key(ei: u32, n: usize) -> u32 {
    0x8000_0000 | (ei << 6) | n as u32 & 63
}

/// Positions for a set piece's objects (`SetPiece::Place`): parts stand at their offset (world
/// axes, floored when the offset has no height) and block their spot; Random puts each object
/// at a free point within `placementRadius`, Ring on the circle; both first roll the scale (own
/// stream). Camp places the parts, then one random main object near the centre, the other main
/// and secondary ones on the circle, then the rest: each entry's first object at a free point,
/// the later ones near the entry's last placed one (which moves on while inside the radius).
/// Grid puts each object on a random free cell (2 × the mean radius, at least 2 m), nudged along
/// x by up to half a cell. Clearance is `actorRadius` × the scale vector's length + `buffer`; a
/// forced object that finds no room takes the set piece's position, any other is dropped. Then
/// `ApplyRotation` (own stream).
pub fn place_set_piece(
    nav: &gd_sim::nav::NavWorld,
    centre: Vec3,
    yaw: f32,
    run: &gd_sim::setpiece::SetPieceRun,
) -> Vec<SetObject> {
    use gd_sim::setpiece::{Scheme, TAG_MAIN, TAG_SECONDARY};
    let mut own = run.stream;
    let mut blocks = Blocks {
        nav,
        y: centre.y,
        kept: Vec::new(),
    };
    let radius = run.radius;
    let n = run.objects.len();
    let mut placed: Vec<Option<(Vec3, f32)>> = vec![None; n];
    let floor = |p: Vec3| {
        nav.ground([p.x, p.y + 2.0, p.z])
            .map_or(p, |g| Vec3::new(p.x, g, p.z))
    };
    let clearance = |o: &gd_sim::setpiece::Placement, s: f32| o.radius * s * 3f32.sqrt() + o.buffer;
    let roll_scale = |own: &mut Rng, o: &gd_sim::setpiece::Placement| {
        if o.scale.1 <= o.scale.0 {
            o.scale.0
        } else {
            o.scale.0 + own.unit() * (o.scale.1 - o.scale.0)
        }
    };
    let part = |blocks: &mut Blocks, o: &gd_sim::setpiece::Placement, s: f32| -> Vec3 {
        let off = o.offset.unwrap_or_default();
        let p = centre + Vec3::from(off);
        let p = if off[1] == 0.0 { floor(p) } else { p };
        blocks.take(p, clearance(o, s));
        p
    };
    let forced =
        |o: &gd_sim::setpiece::Placement, p: Option<Vec3>| p.or(o.force.then_some(floor(centre)));
    match run.scheme {
        Scheme::Random | Scheme::Ring => {
            for (i, o) in run.objects.iter().enumerate() {
                let s = roll_scale(&mut own, o);
                let p = if o.offset.is_some() {
                    Some(part(&mut blocks, o, s))
                } else if run.scheme == Scheme::Ring {
                    forced(o, blocks.on_radius(centre, radius, clearance(o, s)))
                } else {
                    forced(o, blocks.in_radius(centre, radius, clearance(o, s)))
                };
                placed[i] = p.map(|p| (p, s));
            }
        }
        Scheme::Camp => {
            let (mut main, mut second, mut rest) = (Vec::new(), Vec::new(), Vec::new());
            for (i, o) in run.objects.iter().enumerate() {
                if o.offset.is_some() {
                    placed[i] = Some((part(&mut blocks, o, o.scale.0), o.scale.0));
                } else if o.tags & TAG_MAIN != 0 {
                    main.push(i);
                } else if o.tags & TAG_SECONDARY != 0 {
                    second.push(i);
                } else {
                    rest.push(i);
                }
            }
            if !main.is_empty() {
                let k = (own.next() % main.len() as u32) as usize;
                let i = main[k];
                let o = &run.objects[i];
                placed[i] = forced(o, blocks.near(centre, radius, clearance(o, o.scale.0)))
                    .map(|p| (p, o.scale.0));
                let last = main.len() - 1;
                main[k] = main[last];
                main.pop();
            }
            for &i in main.iter().chain(&second) {
                let o = &run.objects[i];
                placed[i] = forced(o, blocks.on_radius(centre, radius, clearance(o, o.scale.0)))
                    .map(|p| (p, o.scale.0));
            }
            let mut anchors: HashMap<usize, Vec3> = HashMap::default();
            for &i in &rest {
                let o = &run.objects[i];
                let c = clearance(o, o.scale.0);
                let p = match (o.entry, anchors.get(&o.entry).copied()) {
                    (0, _) => forced(o, blocks.in_radius(centre, radius, c)),
                    (e, None) => {
                        let p = forced(o, blocks.in_radius(centre, radius, c));
                        if let Some(p) = p {
                            anchors.insert(e, p);
                        }
                        p
                    }
                    (e, Some(a)) => {
                        let p = blocks.near(a, radius, c).or(o.force.then_some(a));
                        if let Some(p) = p
                            && (p - centre).length() < radius
                        {
                            anchors.insert(e, p);
                        }
                        p
                    }
                };
                placed[i] = p.map(|p| (p, o.scale.0));
            }
        }
        Scheme::Grid => {
            let objs: Vec<&gd_sim::setpiece::Placement> =
                run.objects.iter().filter(|o| o.offset.is_none()).collect();
            let mean = if objs.is_empty() {
                0.0
            } else {
                objs.iter()
                    .map(|o| o.radius * o.scale.0 * 3f32.sqrt())
                    .sum::<f32>()
                    / objs.len() as f32
            };
            let cell = (mean * 2.0).max(2.0);
            let mut cells = Vec::new();
            let mut z = -radius;
            while z <= radius {
                let mut x = -radius;
                while x <= radius {
                    if x * x + z * z <= radius * radius {
                        cells.push((x, z));
                    }
                    x += cell;
                }
                z += cell;
            }
            for (i, o) in run.objects.iter().enumerate() {
                if cells.is_empty() {
                    break;
                }
                if o.offset.is_some() {
                    placed[i] = Some((part(&mut blocks, o, o.scale.0), o.scale.0));
                    continue;
                }
                let k = (own.next() % cells.len() as u32) as usize;
                let (mut x, z) = cells.swap_remove(k);
                let a = own.unit() * core::f32::consts::TAU;
                let d = own.unit() * cell * 0.5;
                x += a.cos() * d;
                let _height = a.sin();
                let p = floor(centre + Vec3::new(x, 0.0, z));
                let p = blocks.take(p, clearance(o, o.scale.0));
                placed[i] = forced(o, p).map(|p| (p, o.scale.0));
            }
        }
    }
    let mut out = Vec::new();
    for (o, at) in run.objects.iter().zip(placed) {
        let Some((p, s)) = at else { continue };
        let rot = if o.offset.is_some() {
            Quat::from_rotation_y(yaw)
        } else {
            set_rotation(&mut own, o.rotation, p, centre, yaw)
        };
        let fwd = rot * Vec3::Z;
        out.push(SetObject {
            record: o.record,
            class: "",
            position: p,
            yaw: fwd.x.atan2(fwd.z),
            rot,
            scale: s,
            block: o.block_pathing,
        });
    }
    out
}

/// `SetPiece::ApplyRotation` (forward = +Z): None keeps the set piece's facing; Y a random
/// heading; XYZ a random up vector; Aligned along the line from the centre, turned a quarter on an
/// odd roll; FaceOut / FaceIn away from / towards the centre; within 0.1 m of the centre, random.
pub fn set_rotation(
    own: &mut Rng,
    r: gd_sim::setpiece::Rotation,
    p: Vec3,
    centre: Vec3,
    yaw: f32,
) -> Quat {
    use gd_sim::setpiece::Rotation;
    let heading = |f: Vec3| Quat::from_rotation_y(f.x.atan2(f.z));
    let random = |own: &mut Rng| {
        let a = own.unit() * core::f32::consts::TAU;
        heading(Vec3::new(a.cos(), 0.0, a.sin()))
    };
    let out = p - centre;
    match r {
        Rotation::None => Quat::from_rotation_y(yaw),
        Rotation::Y => random(own),
        Rotation::Xyz => {
            let v = Vec3::new(
                own.unit() * 2.0 - 1.0,
                own.unit() * 2.0 - 1.0,
                own.unit() * 2.0 - 1.0,
            );
            let up = if v.length_squared() > 0.1 {
                v.normalize()
            } else {
                Vec3::Y
            };
            Quat::from_rotation_arc(Vec3::Y, up)
        }
        Rotation::Aligned => {
            let base = if out.length() < 0.1 {
                random(own)
            } else {
                heading(out.normalize())
            };
            if own.next() & 1 != 0 {
                base * Quat::from_rotation_y(core::f32::consts::FRAC_PI_2)
            } else {
                base
            }
        }
        Rotation::FaceOut if out.length() >= 0.1 => heading(out.normalize()),
        Rotation::FaceIn if out.length() >= 0.1 => heading(-out.normalize()),
        Rotation::FaceOut | Rotation::FaceIn => random(own),
    }
}

pub fn irand(lo: i32, hi: i32) -> i32 {
    if hi <= lo {
        lo
    } else {
        gd_game_core::rng::i32(lo..=hi)
    }
}

#[allow(clippy::too_many_arguments)] // the engine system params
pub fn ambushes(
    mut commands: Commands,
    time: Res<Time>,
    mut q: Query<&mut Ambush>,
    players: Query<&Transform, With<gd_game_core::player::Player>>,
    monsters: Query<&Monster, Without<gd_game_core::combat::Dead>>,
    mut states: ResMut<ProxyStates>,
    mut profiles: ResMut<Profiles>,
    rules: Res<gd_game_core::rules::CombatRules>,
    mut assets: crate::creature::Spawner,
    factions: Option<Res<crate::factions::PlayerFactions>>,
    mut carry: Local<f32>,
    (mut anims, mut clips, mut new): (
        ResMut<gd_game_core::character::AnimCache>,
        Local<crate::creature::ClipLists>,
        gd_game_core::session::NewSession,
    ),
) {
    if new.begun() {
        clips.clear();
    }
    let Some(ptf) = players.single() else {
        return;
    };
    let dt = gd_game_core::session::frame_ms(&mut carry, &time);
    let deadline = anvil_platform::time::Instant::now() + crate::creature::CLIPS_BUDGET;
    for mut a in &mut q {
        if !a.alerted {
            if ptf.translation.distance(a.position) > a.alert {
                continue;
            }
            a.alerted = true;
            a.timer = irand(a.delay_ms.0, a.delay_ms.1);
            info!("ambush {:?} alerted at {:?}", a.key, a.position);
            if let Some(list) = states.0.get(&a.key) {
                for m in list.iter().filter(|m| m.pending) {
                    crate::creature::ready_to_spawn(
                        &mut assets,
                        &mut anims,
                        &mut clips,
                        m.record.as_str(),
                        m.variant,
                        deadline,
                    );
                }
            }
            continue;
        }
        a.timer -= dt;
        if a.timer > 0 {
            continue;
        }
        let key = a.key;
        let alive = monsters
            .iter()
            .filter(|m| (m.slot.0, m.slot.1) == key)
            .count();
        if alive > a.threshold {
            a.timer = a.spawn_ms.0;
            continue;
        }
        let Some(list) = states.0.get_mut(&key) else {
            continue;
        };
        let mut ready = true;
        for m in list.iter().filter(|m| m.pending) {
            ready &= crate::creature::ready_to_spawn(
                &mut assets,
                &mut anims,
                &mut clips,
                m.record.as_str(),
                m.variant,
                deadline,
            );
        }
        if !ready {
            continue;
        }
        let mut n = irand(a.group.0, a.group.1);
        for (i, m) in list.iter_mut().enumerate() {
            if n <= 0 {
                break;
            }
            if m.pending {
                m.pending = false;
                let placed = spawn_state(
                    &mut commands,
                    &assets.data,
                    &mut assets.bodies,
                    &mut assets.meshes,
                    &rules,
                    factions.as_deref(),
                    &mut profiles,
                    m,
                    (key.0, key.1, i),
                    &[],
                );
                // `PlaceNextObject`: `EnableSpawnAnimation` (a hidden monster's Startup is its
                // Hidden state instead).
                if let Some(e) = placed {
                    commands.entity(e).queue_silenced(|mut w: EntityWorldMut| {
                        if let Some(mut ai) = w.get_mut::<crate::combat::MonsterAi>() {
                            ai.enable_spawn_animation();
                        }
                    });
                }
                n -= 1;
            }
        }
        a.timer = irand(a.spawn_ms.0, a.spawn_ms.1);
    }
}

/// A level monster [`run_proxies`] queued: its [`ProxyStates`] (key, index) and patrol points.
struct PendingSpawn {
    key: (usize, u32),
    index: usize,
    /// `(start, len)` in [`PendingMonsters::patrols`].
    patrol: (u32, u32),
}

/// On a populated level root: its monsters still to spawn.
#[derive(Component)]
pub struct PendingMonsters {
    spawns: Vec<PendingSpawn>,
    /// The spawns' patrol points, by range.
    patrols: Vec<[u32; 4]>,
}

/// Spawns the monsters [`run_proxies`] queued ([`PendingMonsters`]), each once its mesh and clips
/// are parsed, at most [`crate::creature::SPAWNS_PER_FRAME`] a frame. The engine's `Proxy::UpdateSelf` runs a proxy
/// (`Proxy::RunProxy`, never on a network client) from its first update once its region's navigation data is
/// loaded (its spawn chance, difficulty, faction and treasure-trove gates, then `Proxy::SelectPoolLocations`; how the
/// monsters are then created was not traced further). PORT: the creation is spread over frames
/// and waits for each monster's mesh and clips (asset parsing is asynchronous here), so a monster may appear
/// frames later than the engine's. A monster whose state died or turned pending is dropped.
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn spawn_level_monsters(
    mut commands: Commands,
    mut levels: Query<&mut PendingMonsters>,
    states: Res<ProxyStates>,
    mut profiles: ResMut<Profiles>,
    rules: Res<gd_game_core::rules::CombatRules>,
    mut assets: crate::creature::Spawner,
    factions: Option<Res<crate::factions::PlayerFactions>>,
    mut anims: ResMut<gd_game_core::character::AnimCache>,
    mut clips: Local<crate::creature::ClipLists>,
    mut new: gd_game_core::session::NewSession,
) {
    if new.begun() {
        clips.clear();
    }
    let mut budget = crate::creature::SPAWNS_PER_FRAME;
    let deadline = anvil_platform::time::Instant::now() + crate::creature::CLIPS_BUDGET;
    for mut queue in &mut levels {
        let PendingMonsters { spawns, patrols } = &mut *queue;
        spawns.retain(|s| {
            let Some(m) = states.0.get(&s.key).and_then(|l| l.get(s.index)) else {
                return false;
            };
            if !m.alive || m.pending {
                return false;
            }
            let ready = crate::creature::ready_to_spawn(
                &mut assets,
                &mut anims,
                &mut clips,
                m.record.as_str(),
                m.variant,
                deadline,
            );
            if !ready || budget == 0 {
                return true;
            }
            budget -= 1;
            spawn_state(
                &mut commands,
                &assets.data,
                &mut assets.bodies,
                &mut assets.meshes,
                &rules,
                factions.as_deref(),
                &mut profiles,
                m,
                (s.key.0, s.key.1, s.index),
                &patrols[s.patrol.0 as usize..(s.patrol.0 + s.patrol.1) as usize],
            );
            false
        });
    }
}

/// Scatters `n` points on the nav mesh around `center`, at least 1.2 m apart (stand-in for
/// `NavManager::FillPointSet`).
pub fn place(nav: &gd_sim::nav::NavWorld, center: Vec3, extents: f32, n: usize) -> Vec<Vec3> {
    let mut out: Vec<Vec3> = Vec::new();
    let base = nav
        .nearest(center.to_array(), 4.0)
        .map(|c| Vec3::from(nav.pos(c)))
        .unwrap_or(center);
    for i in 0..n {
        let mut chosen = None;
        for attempt in 0..24 {
            let r = extents.max(1.0) * (0.3 + 0.7 * (attempt as f32 / 24.0));
            let p = base
                + Vec3::new(
                    (gd_game_core::rng::f32() * 2.0 - 1.0) * r,
                    2.0,
                    (gd_game_core::rng::f32() * 2.0 - 1.0) * r,
                );
            let Some(c) = nav.nearest(p.to_array(), 1.5) else {
                continue;
            };
            let q = Vec3::from(nav.pos(c));
            if (q.y - base.y).abs() < 4.0 && out.iter().all(|o| o.distance(q) > 1.2) {
                chosen = Some(q);
                break;
            }
        }
        out.push(chosen.unwrap_or(base + Vec3::new(i as f32 * 0.8, 0.0, 0.0)));
    }
    out
}

/// Monsters are not parented to their level (streaming may despawn a level in the frame they are
/// added); they go when their level is unloaded: marked [`gd_game_core::levels::Unload`],
/// despawned in `Last`.
pub fn cull_monsters(
    mut commands: Commands,
    world: Res<gd_game_core::levels::Levels>,
    q: Query<(Entity, Ref<Monster>)>,
    npcs: Query<(Entity, Ref<LevelNpc>)>,
    props: Query<(Entity, Ref<LevelProp>), Without<crate::loot::GroundItem>>,
) {
    let all = world.is_changed();
    let gone = |level: usize| !world.loaded.contains_key(&level);
    for (e, m) in &q {
        if (all || m.is_added()) && m.slot.0 != usize::MAX && gone(m.slot.0) {
            commands.entity(e).try_put(gd_game_core::levels::Unload);
        }
    }
    for (e, n) in &npcs {
        if (all || n.is_added()) && n.0 != usize::MAX && gone(n.0) {
            commands.entity(e).try_put(gd_game_core::levels::Unload);
        }
    }
    for (e, n) in &props {
        if (all || n.is_added()) && gone(n.0) {
            commands.entity(e).try_put(gd_game_core::levels::Unload);
        }
    }
}

/// The player's level now, for what spawns: [`gd_game_core::progress::PlayerProgress`]; before
/// it exists, the level that resource starts from (`PlayerProgress::from_save`).
pub fn current_player_level(
    progress: Option<&gd_game_core::progress::PlayerProgress>,
    loaded: Option<&gd_game_core::session::LoadedCharacter>,
) -> i32 {
    progress
        .map_or_else(
            || {
                gd_game_core::progress::PlayerProgress::from_save(loaded)
                    .progress
                    .level
            },
            |p| p.progress.level,
        )
        .max(1)
}

#[allow(clippy::too_many_arguments)] // the engine system params
pub fn equip_monsters(
    mut profiles: ResMut<Profiles>,
    mut commands: Commands,
    mut q: Query<
        (
            Entity,
            &Monster,
            &mut gd_game_core::combat::Combatant,
            Has<InEndlessDungeon>,
        ),
        Added<Monster>,
    >,
    data: Res<gd_game_core::data::GameData>,
    rules: Res<gd_game_core::rules::CombatRules>,
    progress: Option<Res<gd_game_core::progress::PlayerProgress>>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
    session: crate::session::Session,
) {
    let idb = data.db;
    let player_level = current_player_level(progress.as_deref(), loaded.as_deref()) as u32;
    for (e, m, mut cb, in_dungeon) in &mut q {
        let params = session.loot(m.level.max(1) as u32, player_level);
        // `Character::CreateItemFromLootTable`: a dungeon monster (`Character.inEndlessDungeon`) has the altar off
        // (no `doubleRareWeightModifier`) and takes no `equippedItemDropModifier`.
        let params = if in_dungeon {
            gd_sim::items::LootParams {
                double_rare: 0.0,
                equipped_drop: 0.0,
                ..params
            }
        } else {
            params
        };
        let mut rng = Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
        let (items, resolved): (Vec<_>, Vec<_>) =
            gd_sim::items::loot::monster_worn(idb, m.record, &params, &mut rng)
                .iter()
                .map(|r| r.to_item())
                .filter_map(|i| gd_sim::items::resolve(idb, &i).map(|r| (i, r)))
                .unzip();
        if items.is_empty() {
            continue;
        }
        debug!(
            "{} wears {:?}",
            m.record.as_str().rsplit('/').next().unwrap_or(""),
            items
                .iter()
                .map(|i| i.base_name.rsplit('/').next().unwrap_or(""))
                .collect::<Vec<_>>()
        );
        if let Some(p) = gd_sim::actor::monster_full(
            data.db,
            &rules.0,
            m.record,
            m.level,
            gd_sim::actor::Side::Monster,
            in_dungeon,
            &[],
            &resolved,
        ) {
            cb.life = p.sheet.life;
            profiles.replace(&mut cb.profile, p);
        }
        commands.entity(e).try_put(Worn { items, resolved });
    }
}

/// On a level root whose gameplay content [`run_proxies`] spawned.
#[derive(Component)]
pub struct LevelPopulated;

/// Populates newly loaded levels ([`LevelProxies`]): set pieces roll their objects once a session
/// ([`SetPieceStates`]; their creatures and proxies join the level's proxies), proxies roll their
/// monsters and accessory chests once a session ([`ProxyStates`]), ambushes wait for the player,
/// the living monsters queue on the root ([`PendingMonsters`]); patrol points, nav blockers and
/// plain NPCs spawn. Ordinary proxies use the current area's day/night cycle when first rolled;
/// their session composition is retained when the level reloads.
#[allow(clippy::too_many_arguments)] // the engine system params
#[inline(never)]
pub fn run_proxies(
    mut commands: Commands,
    levels: Query<(Entity, &LevelProxies), Without<LevelPopulated>>,
    progress: Option<Res<gd_game_core::progress::PlayerProgress>>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
    nav: Res<crate::nav::Nav>,
    mut states: ResMut<ProxyStates>,
    mut chests: ResMut<gd_game_core::world::ChestStates>,
    mut set_states: ResMut<SetPieceStates>,
    mut assets: crate::creature::Spawner,
    world: Res<gd_game_core::levels::Levels>,
    groups: Res<crate::patrol::PatrolGroups>,
    (session, mut unified, mut unique): (
        crate::session::Session,
        ResMut<UnifiedPools>,
        crate::unique::UniqueEntities,
    ),
    (is_day, tod, clock, options): (
        Option<Res<gd_game_core::day_clock::IsDay>>,
        Option<Res<gd_game_core::day_clock::TimeOfDay>>,
        Res<gd_game_core::day_clock::DayClock>,
        Res<gd_game_core::options::GameOptions>,
    ),
    (mut bosses, factions): (
        ResMut<HeroBosses>,
        Option<Res<crate::factions::PlayerFactions>>,
    ),
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
) {
    let player_level = current_player_level(progress.as_deref(), loaded.as_deref());
    let (mode, asc) = (session.mode(), session.ascendant());
    let difficulty = mode.difficulty;
    if levels.is_empty() {
        return;
    }
    let is_day = is_day.as_ref().map_or_else(
        || {
            let hour = tod.as_ref().map_or_else(
                || {
                    if options.flag(Opt::DayNightCycle) {
                        clock.0
                    } else {
                        12.0
                    }
                },
                |tod| tod.0,
            );
            gd_game_core::day_clock::DayNightCycle::default().is_day(hour)
        },
        |day| day.day,
    );
    for (root, lp) in &levels {
        commands.entity(root).put(LevelPopulated);
        // `Monster::InitialUpdate`: `IsRegionInDungeon`, once for the level (a level is a map region).
        let in_dungeon = rt
            .as_ref()
            .is_some_and(|rt| rt.story.endless.in_dungeon(lp.level, false));
        let mut pending: Vec<PendingSpawn> = Vec::new();
        let mut patrols: Vec<[u32; 4]> = Vec::new();
        let mut extra = Vec::new();
        for (ei, rec, pos, yaw, uid) in &lp.set_pieces {
            let objs = set_states.0.entry((lp.level, *ei)).or_insert_with(|| {
                if !unique.loads(*uid, crate::unique::Loader::SetPiece) {
                    debug!("set piece {rec} {uid:?}: not chosen in its unique group");
                    return Vec::new();
                }
                let mut rng = Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
                // One "Unified Entities" group shares the pool choice with its proxies
                // ([`UnifiedPools`]); the engine stores the index after every choice, overwriting.
                let group = uid
                    .and_then(|u| groups.groups.unified_group(u))
                    .map(Sym::new);
                let mut pick = group.and_then(|g| unified.0.get(&g).copied());
                let Some(run) = gd_sim::setpiece::run_set_piece_shared(
                    assets.data.db,
                    rec.as_str(),
                    gd_sim::ascendant::totem_chance(assets.data.db, asc, mode),
                    &mut pick,
                    &mut rng,
                ) else {
                    return Vec::new();
                };
                if let (Some(g), Some(i)) = (group, pick) {
                    unified.0.insert(g, i);
                }
                let mut objs = place_set_piece(&nav.0, *pos, *yaw, &run);
                for o in &mut objs {
                    o.class = assets.data.db.get_sym(o.record).map_or("", |r| r.class);
                }
                debug!(
                    "set piece {rec}: {:?}",
                    objs.iter()
                        .map(|o| (o.record.as_str().rsplit('/').next().unwrap_or(""), o.class))
                        .collect::<Vec<_>>()
                );
                objs
            });
            for (n, o) in objs.iter().enumerate() {
                let key = set_key(*ei, n);
                match o.class {
                    "Proxy" | "ProxyAmbush" => extra.push(ProxyCpu {
                        entity: key,
                        record: o.record,
                        position: o.position,
                        uid: None,
                    }),
                    "Monster" => {
                        states.0.entry((lp.level, key)).or_insert_with(|| {
                            let limits = world.level_limits(Some(lp.level), o.position, difficulty);
                            let level = gd_sim::proxy::area_level(player_level, limits);
                            vec![MonsterState {
                                record: o.record,
                                class: class_of(assets.data.db, o.record),
                                level,
                                position: o.position,
                                yaw: o.yaw,
                                variant: gd_game_core::rng::u32(..),
                                alive: true,
                                pending: false,
                                scale: None,
                                in_dungeon,
                            }]
                        });
                        extra.push(ProxyCpu {
                            entity: key,
                            record: o.record,
                            position: o.position,
                            uid: None,
                        });
                    }
                    "NavBlocker"
                        if assets
                            .data
                            .db
                            .get_sym(o.record)
                            .is_some_and(|r| r.str("mesh").is_none()) =>
                    {
                        if let Some(r) = assets.data.db.get_sym(o.record) {
                            let tf = Transform::from_translation(o.position)
                                .with_rotation(o.rot)
                                .with_scale(Vec3::splat(o.scale));
                            commands.spawn((
                                tf,
                                crate::nav::NavObstacle(vec![crate::obstacles::nav_blocker(
                                    r, o.position,
                                )]),
                                LevelProp(lp.level),
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        for p in lp.proxies.iter().chain(&extra) {
            let key = (lp.level, p.entity);
            let mut gated = false;
            let list = states.0.entry(key).or_insert_with(|| {
                if !unique.loads(p.uid, crate::unique::Loader::Proxy) {
                    debug!(
                        "proxy {} {:?}: not chosen in its unique group",
                        p.record, p.uid
                    );
                    return Vec::new();
                }
                // `Proxy::RunProxy`: the gate is tested each time the proxy runs (every level load), so a gated
                // proxy leaves no state behind.
                if !proxy_faction_allows(assets.data.db, factions.as_deref(), p.record.as_str()) {
                    debug!("proxy {}: faction gate", p.record);
                    gated = true;
                    return Vec::new();
                }
                let mut rng = Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
                let limits = world.level_limits(Some(lp.level), p.position, difficulty);
                let area = gd_sim::proxy::area_level(player_level, limits);
                debug!("proxy {} limits {limits:?}: area level {area}", p.record);
                let endless = assets
                    .data
                    .db
                    .get_sym(p.record)
                    .is_some_and(|r| r.class == "ProxyEndless");
                // Proxies of one "Unified Entities" group share the pool choice
                // (`Proxy::InitializePools`, [`UnifiedPools`]).
                let group = p
                    .uid
                    .and_then(|u| groups.groups.unified_group(u))
                    .map(Sym::new);
                let mut pick = group.and_then(|g| unified.0.get(&g).copied());
                let run = if endless {
                    gd_sim::proxy::ProxyRun {
                        monsters: gd_sim::proxy::run_endless_proxy(
                            assets.data.db,
                            p.record.as_str(),
                            player_level,
                            area,
                            mode,
                            &mut pick,
                            &bosses.0,
                            &mut rng,
                        ),
                        accessories: gd_sim::proxy::run_endless_accessory(
                            assets.data.db,
                            p.record.as_str(),
                            mode.difficulty,
                            &mut rng,
                        )
                        .into_iter()
                        .collect(),
                        register_bosses: Vec::new(),
                    }
                } else {
                    gd_sim::proxy::run_proxy_shared(
                        assets.data.db,
                        p.record.as_str(),
                        player_level,
                        area,
                        mode,
                        gd_sim::ascendant::trove_chance(assets.data.db, asc, mode),
                        is_day,
                        &mut pick,
                        &bosses.0,
                        false,
                        &mut rng,
                    )
                };
                bosses.0.extend(run.register_bosses.iter().cloned());
                if let (Some(g), Some(i)) = (group, pick) {
                    unified.0.entry(g).or_insert(i);
                }
                let extents = gd_sim::proxy::proxy_info(assets.data.db, p.record.as_str())
                    .map(|i| i.placement_extents)
                    .unwrap_or(5.0);
                let points = place(
                    &nav.0,
                    p.position,
                    extents,
                    run.monsters.len() + run.accessories.len(),
                );
                let (points, extra) = points.split_at(run.monsters.len());
                let acc = run
                    .accessories
                    .into_iter()
                    .zip(extra)
                    .map(|(r, p)| (r, *p, gd_game_core::rng::f32() * core::f32::consts::TAU))
                    .collect();
                chests.accessories.insert(key, acc);
                let spawns = run.monsters;
                let points = points.to_vec();
                let ambush = assets
                    .data
                    .db
                    .get_sym(p.record)
                    .is_some_and(|r| r.class == "ProxyAmbush");
                spawns
                    .into_iter()
                    .zip(points)
                    .map(|(s, pos)| MonsterState {
                        record: s.record,
                        class: class_of(assets.data.db, s.record),
                        level: s.level,
                        position: pos,
                        yaw: gd_game_core::rng::f32() * core::f32::consts::TAU,
                        variant: gd_game_core::rng::u32(..),
                        alive: true,
                        pending: ambush || endless,
                        scale: None,
                        in_dungeon: endless || in_dungeon,
                    })
                    .collect()
            });
            if gated {
                states.0.remove(&key);
                continue;
            }
            let is_endless = assets
                .data
                .db
                .get_sym(p.record)
                .is_some_and(|r| r.class == "ProxyEndless");
            if is_endless {
                commands.spawn((
                    EndlessProxy {
                        key,
                        record: p.record,
                        uid: p.uid,
                        patrol: p
                            .uid
                            .map(|u| groups.groups.for_proxy(u))
                            .unwrap_or_default(),
                    },
                    LevelProp(lp.level),
                ));
            } else if list.iter().any(|m| m.alive && m.pending)
                && let Some(r) = assets.data.db.get_sym(p.record)
            {
                let ms = |k: &str| (r.f32(k).unwrap_or(0.0) * 1000.0) as i32;
                debug!(
                    "ambush {} at {:?}: {} held",
                    p.record,
                    p.position,
                    list.len()
                );
                commands.spawn((
                    Ambush {
                        key,
                        position: p.position,
                        alert: r.f32("alertArea").unwrap_or(10.0),
                        spawn_ms: (ms("minSpawnTime"), ms("maxSpawnTime")),
                        delay_ms: (ms("minDelayTime"), ms("maxDelayTime")),
                        group: (
                            r.i32("minGroupSize").unwrap_or(1),
                            r.i32("maxGroupSize").unwrap_or(1),
                        ),
                        threshold: r.i32("spawnThreshold").unwrap_or(10000).max(0) as usize,
                        alerted: false,
                        timer: 0,
                    },
                    LevelProp(lp.level),
                ));
            }
            // `ControllerMonster::PostParentAttached`: the patrol points of the groups holding
            // the proxy.
            let start = patrols.len() as u32;
            patrols.extend(
                p.uid
                    .map(|u| groups.groups.for_proxy(u))
                    .unwrap_or_default(),
            );
            let patrol = (start, patrols.len() as u32 - start);
            pending.extend(
                list.iter()
                    .enumerate()
                    .filter(|(_, m)| m.alive && !m.pending)
                    .map(|(index, _)| PendingSpawn { key, index, patrol }),
            );
        }
        for (ei, rec, tf) in &lp.placed {
            let Some(r) = assets.data.db.get_sym(*rec) else {
                continue;
            };
            match r.class {
                "CharonGeyserMarker" => {
                    commands.spawn((*tf, crate::geysers::GeyserMarker, LevelProp(lp.level)));
                }
                "Turret" => {
                    let key = (lp.level, *ei);
                    let list = states.0.entry(key).or_insert_with(|| {
                        let z = gd_game_core::character::facing(tf);
                        vec![MonsterState {
                            record: *rec,
                            class: class_of(assets.data.db, *rec),
                            level: placed_char_level(assets.data.db, rec.as_str(), player_level),
                            position: tf.translation,
                            yaw: z.x.atan2(z.z),
                            variant: gd_game_core::rng::u32(..),
                            alive: true,
                            pending: false,
                            scale: None,
                            in_dungeon,
                        }]
                    });
                    pending.extend(list.iter().enumerate().filter(|(_, m)| m.alive).map(
                        |(index, _)| PendingSpawn {
                            key,
                            index,
                            patrol: (0, 0),
                        },
                    ));
                }
                _ => {}
            }
        }
        for (rec, pos, uid) in &lp.patrol_points {
            let Some(r) = assets.data.db.get_sym(*rec) else {
                continue;
            };
            commands.spawn((
                Transform::from_translation(*pos),
                crate::patrol::PatrolPoint {
                    uid: *uid,
                    radius: r.f32("radius").unwrap_or(0.0),
                    run: r.bool("shouldRun"),
                },
                LevelProp(lp.level),
            ));
        }
        for (rec, pos) in &lp.blockers {
            if let Some(r) = assets.data.db.get_sym(*rec) {
                commands.spawn((
                    Transform::from_translation(*pos),
                    crate::nav::NavObstacle(vec![crate::obstacles::nav_blocker(r, *pos)]),
                    LevelProp(lp.level),
                ));
            }
        }
        for (ei, rec, tf) in &lp.npcs {
            let mut tf = *tf;
            let placed = Some(tf.scale.y);
            if let Some(cell) = nav
                .0
                .nearest((tf.translation + Vec3::Y * 2.0).to_array(), 3.0)
            {
                tf.translation.y = nav.0.pos(cell)[1];
            }
            // A placed `Monster` (a town guard) fights by faction at [`placed_char_level`] and
            // stays dead for the session once killed.
            if is_fighter(assets.data.db, rec.as_str()) {
                let key = (lp.level, *ei);
                let list = states.0.entry(key).or_insert_with(|| {
                    let z = gd_game_core::character::facing(&tf);
                    vec![MonsterState {
                        record: *rec,
                        class: class_of(assets.data.db, *rec),
                        level: placed_char_level(assets.data.db, rec.as_str(), player_level),
                        position: tf.translation,
                        yaw: z.x.atan2(z.z),
                        variant: *ei,
                        alive: true,
                        pending: false,
                        scale: placed,
                        in_dungeon,
                    }]
                });
                pending.extend(list.iter().enumerate().filter(|(_, m)| m.alive).map(
                    |(index, _)| PendingSpawn {
                        key,
                        index,
                        patrol: (0, 0),
                    },
                ));
                continue;
            }
            if let Some(e) = crate::creature::spawn_placed(
                &mut commands,
                &mut assets,
                tf,
                rec.as_str(),
                *ei,
                placed,
            ) {
                commands.entity(e).insert(LevelNpc(lp.level));
            }
        }
        if !pending.is_empty() {
            info!(
                "level {}: {} proxies, {} monsters to spawn",
                lp.level,
                lp.proxies.len(),
                pending.len()
            );
            commands.entity(root).put(PendingMonsters {
                spawns: pending,
                patrols,
            });
        }
    }
}

/// Things a dying monster leaves (`Skill_OnDeathSpawnActor::ActivateOnDeathNow`): its
/// `spawnObjects` actor appears where the monster died, on the floor, at the owner's level —
/// containers, destructibles, monsters and NPCs alike. The drops are keyed by [`DropSeq`].
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn death_actors(
    mut profiles: ResMut<Profiles>,
    mut commands: Commands,
    mut spawner: crate::creature::Spawner,
    mut fresh: gd_game_core::session::NewSession,
    mut seq: Local<DropSeq>,
    rules: Res<gd_game_core::rules::CombatRules>,
    broken: Res<gd_game_core::world::Broken>,
    nav: Res<crate::nav::Nav>,
    q: Query<
        (
            &Transform,
            &crate::monster_skills::MonsterSkills,
            &Monster,
            Has<InEndlessDungeon>,
        ),
        Added<gd_game_core::combat::Dead>,
    >,
) {
    if fresh.begun() {
        *seq = DropSeq::default();
    }
    let db = spawner.data.db;
    for (tf, ms, m, in_dungeon) in &q {
        for (skill, li) in ms.on_death() {
            let Some(rec) = db.get_sym(*skill) else {
                continue;
            };
            let Some(obj) = rec
                .strs_iter("spawnObjects")
                .nth(*li)
                .or_else(|| rec.strs_iter("spawnObjects").last())
            else {
                continue;
            };
            let at = tf.translation;
            let floor = nav.0.ground([at.x, at.y + 1.0, at.z]).unwrap_or(at.y);
            let t = Transform::from_translation(at.with_y(floor)).with_rotation(tf.rotation);
            let orec = db.get(obj);
            if orec.is_some_and(|r| r.class.contains("Container")) {
                let key = gd_game_core::world::ChestKey::Accessory(usize::MAX, seq.next(), 0);
                crate::chests::spawn_chest(&mut commands, db, t, obj, key, m.level, false);
                info!(
                    "{} dropped {}",
                    m.record.as_str().rsplit('/').next().unwrap_or(""),
                    obj.rsplit('/').next().unwrap_or("")
                );
            } else if orec.is_some_and(|r| r.class == "Destructible") {
                crate::breakables::spawn_breakable(
                    &mut profiles,
                    &mut commands,
                    &spawner.data,
                    &mut spawner.bodies,
                    &mut spawner.meshes,
                    &rules,
                    &broken,
                    t,
                    obj,
                    (usize::MAX, seq.next()),
                    m.level,
                );
                info!(
                    "{} dropped {}",
                    m.record.as_str().rsplit('/').next().unwrap_or(""),
                    obj.rsplit('/').next().unwrap_or("")
                );
            } else if let Some((npc, radius)) = orec
                .filter(|r| r.class == "Monster" || r.class == "Npc")
                .map(|r| {
                    (
                        r.class == "Npc",
                        gd_game_core::combat::get_radius(Some(r), 0.5),
                    )
                })
            {
                let Some(ne) = crate::creature::spawn(
                    &mut commands,
                    &mut spawner,
                    t,
                    obj,
                    gd_game_core::rng::u32(..),
                ) else {
                    continue;
                };
                if npc {
                    commands.entity(ne).insert(LevelNpc(m.slot.0));
                } else {
                    let sym = Sym::new(obj);
                    if let Some(profile) = gd_sim::actor::monster_full(
                        db,
                        &rules.0,
                        sym,
                        m.level,
                        gd_sim::actor::Side::Monster,
                        in_dungeon,
                        &[],
                        &[],
                    ) {
                        commands.entity(ne).insert((
                            Monster {
                                record: sym,
                                level: m.level,
                                slot: (m.slot.0, u32::MAX, usize::MAX),
                            },
                            profiles.combatant(profile, radius),
                            crate::combat::MonsterAi::from_record(
                                &spawner.data,
                                obj,
                                t.translation,
                            ),
                        ));
                        if in_dungeon {
                            commands.entity(ne).put(InEndlessDungeon);
                        }
                    }
                }
                info!(
                    "{} spawned {}",
                    m.record.as_str().rsplit('/').next().unwrap_or(""),
                    obj.rsplit('/').next().unwrap_or("")
                );
            } else {
                debug!("on-death actor {obj} not spawned");
            }
        }
    }
}

/// Keys for on-death drops: a session counter, not the dead monster's entity index (the engine recycles
/// indices, and a later monster must not inherit a broken or opened drop).
#[derive(Default)]
pub struct DropSeq(u32);

impl DropSeq {
    fn next(&mut self) -> u32 {
        self.0 += 1;
        self.0
    }
}

pub struct MonstersPlugin;

impl Plugin for MonstersPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<SetPieceStates>()
            .init_default::<HeroBosses>()
            .init_default::<gd_game_core::world::ChestStates>()
            .add_systems(
                Update,
                (
                    run_proxies
                        .in_set(MonsterStage::Proxies)
                        .run_if(resource_exists::<gd_game_core::rules::CombatRules>)
                        .after(crate::factions::FactionStage::Story),
                    spawn_level_monsters
                        .in_set(MonsterStage::Proxies)
                        .run_if(resource_exists::<gd_game_core::rules::CombatRules>)
                        .after(run_proxies),
                    spawn_level_objects
                        .in_set(MonsterStage::LevelObjects)
                        .run_if(resource_exists::<gd_game_core::rules::CombatRules>)
                        .run_if(resource_exists::<crate::lore::LoreCodex>)
                        .after(run_proxies),
                    ambushes.run_if(resource_exists::<gd_game_core::rules::CombatRules>),
                    cull_monsters,
                    // Its fresh profile must land before the auras and the monster profile
                    // rebuild of its first frame, or it wipes the buffs they added.
                    equip_monsters
                        .run_if(resource_exists::<gd_game_core::rules::CombatRules>)
                        .before(crate::auras::AurasSet)
                        .before(crate::monster_skills::MonsterSkillStage::Rebuild),
                    death_actors
                        .run_if(resource_exists::<gd_game_core::rules::CombatRules>)
                        .after(crate::monster_skills::MonsterSkillStage::Dying)
                        .before(crate::monster_skills::MonsterSkillStage::Generators),
                ),
            );
    }
}

/// Runs a script-placed proxy (`LuaProxy::Create` + `SetCoords`) at `position` and spawns its
/// monsters as story monsters of `id` (slot level `usize::MAX`), without per-session memory.
/// `limits_at` is `Proxy.Create`'s vec (`Proxy::SetLimitsLocation`): the area limits are read
/// there, the monsters still place at `position`; `ignore_boss`: the bosses spawn without
/// registering in [`HeroBosses`]; `dungeon`: the story's dungeon state and the world map ([`in_dungeon_at`]).
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn spawn_story_proxy(
    profiles: &mut Profiles,
    commands: &mut Commands,
    data: &gd_game_core::data::GameData,
    bodies: &mut gd_game_core::creature::BodyCache,
    meshes: &mut anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
    nav: &crate::nav::Nav,
    rules: &gd_game_core::rules::CombatRules,
    world: Option<&gd_game_core::levels::Levels>,
    record: &str,
    position: Vec3,
    player_level: i32,
    session: &crate::session::Session,
    factions: Option<&crate::factions::PlayerFactions>,
    id: u32,
    patrol: &[[u32; 4]],
    limits_at: Option<Vec3>,
    ignore_boss: bool,
    bosses: &mut HeroBosses,
    dungeon: Option<(&gd_story::story::Endless, &gd_formats::map::MapFile)>,
) -> Vec<Entity> {
    if !proxy_faction_allows(data.db, factions, record) {
        return Vec::new();
    }
    let mut rng = Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
    let mode = session.mode();
    // PORT: a script-placed proxy's region (not traced): by position (`limits_at` when given).
    let limits =
        world.and_then(|w| w.level_limits(None, limits_at.unwrap_or(position), mode.difficulty));
    let area = gd_sim::proxy::area_level(player_level, limits);
    let trove = gd_sim::ascendant::trove_chance(data.db, session.ascendant(), mode);
    let run = gd_sim::proxy::run_proxy(
        data.db,
        record,
        player_level,
        area,
        mode,
        trove,
        true,
        &bosses.0,
        ignore_boss,
        &mut rng,
    );
    bosses.0.extend(run.register_bosses.iter().cloned());
    let spawns = run.monsters;
    let extents = gd_sim::proxy::proxy_info(data.db, record)
        .map(|i| i.placement_extents)
        .unwrap_or(5.0);
    let mut points = place(
        &nav.0,
        position,
        extents,
        spawns.len() + run.accessories.len(),
    );
    let extra = points.split_off(spawns.len().min(points.len()));
    for (n, (rec, p)) in run.accessories.iter().zip(extra).enumerate() {
        let tf = Transform::from_translation(p).with_rotation(Quat::from_rotation_y(
            gd_game_core::rng::f32() * core::f32::consts::TAU,
        ));
        crate::chests::spawn_chest(
            commands,
            data.db,
            tf,
            rec,
            gd_game_core::world::ChestKey::Accessory(usize::MAX, id, n),
            player_level,
            false,
        );
    }
    let mut out = Vec::new();
    for (i, (m, pos)) in spawns.into_iter().zip(points).enumerate() {
        let name = m.record.as_str();
        let tf = Transform::from_translation(pos).with_rotation(Quat::from_rotation_y(
            gd_game_core::rng::f32() * core::f32::consts::TAU,
        ));
        let Some((e, _)) = crate::creature::spawn_creature(
            commands,
            data,
            bodies,
            meshes,
            tf,
            name,
            gd_game_core::rng::u32(..),
            None,
        ) else {
            continue;
        };
        // [`stands_as_npc`] with the friendliness kept for the `Allied` mark.
        let friendly = is_friendly(data.db, factions, name);
        if is_npc(data.db, name) || (friendly && !is_fighter(data.db, name)) {
            out.push(e);
            continue;
        }
        if friendly {
            commands.entity(e).put(crate::combat::Allied);
        }
        commands.entity(e).put(Monster {
            record: m.record,
            level: m.level,
            slot: (usize::MAX, id, i),
        });
        let in_dungeon = in_dungeon_at(dungeon, pos);
        if in_dungeon {
            commands.entity(e).put(InEndlessDungeon);
        }
        if let Some(p) = gd_sim::actor::monster_full(
            data.db,
            &rules.0,
            m.record,
            m.level,
            gd_sim::actor::Side::Monster,
            in_dungeon,
            &[],
            &[],
        ) {
            let radius = gd_game_core::combat::get_radius(data.db.get_sym(m.record), 0.5);
            let mut ai = crate::combat::MonsterAi::from_record(data, name, pos);
            ai.patrol.replace(patrol.to_vec());
            commands
                .entity(e)
                .insert((profiles.combatant(p, radius), ai));
        }
        out.push(e);
    }
    info!(
        "story proxy {id} {}: {} monsters",
        record.rsplit('/').next().unwrap_or(""),
        out.len()
    );
    out
}

#[derive(Component)]
pub struct LevelObjectsSpawned;

/// A newly populated level's gameplay objects, after [`run_proxies`]: set-piece breakables and
/// chests, the nav obstacles of the other set-piece objects (like
/// `FixedItem::CreatePathObstacle`), proxy accessory chests, riftgates and respawn points,
/// devotion shrines and the ascendant altar, breakables, doors and level chests.
///
/// Spawns once every mesh and door animation they read is parsed ([`level_objects_ready`]); while
/// it waits the level holds the meshes already parsed, since `BodyCache` only keeps its last
/// `RECENT` meshes warm.
#[allow(clippy::too_many_arguments)] // the engine system params
#[inline(never)]
pub fn spawn_level_objects(
    mut profiles: ResMut<Profiles>,
    mut commands: Commands,
    levels: Query<(Entity, &LevelProxies), (With<LevelPopulated>, Without<LevelObjectsSpawned>)>,
    progress: Option<Res<gd_game_core::progress::PlayerProgress>>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
    nav: Res<crate::nav::Nav>,
    chests: Res<gd_game_core::world::ChestStates>,
    codex: Res<crate::lore::LoreCodex>,
    set_states: Res<SetPieceStates>,
    broken: Res<gd_game_core::world::Broken>,
    (data, mut bodies, mut anims, mut meshes): (
        Res<gd_game_core::data::GameData>,
        ResMut<gd_game_core::creature::BodyCache>,
        ResMut<gd_game_core::character::AnimCache>,
        ResMut<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    ),
    rules: Res<gd_game_core::rules::CombatRules>,
    mode: Res<gd_game_core::session::GameMode>,
    mut waiting: Local<HashMap<Entity, Vec<anvil_scene::assets::Handle<gd_formats::msh::Mesh>>>>,
) {
    waiting.retain(|e, _| levels.contains(*e));
    let player_level = current_player_level(progress.as_deref(), loaded.as_deref());
    for (root, lp) in &levels {
        let mut held = Vec::new();
        if !level_objects_ready(&data, &mut bodies, &mut anims, lp, &set_states, &mut held) {
            waiting.insert(root, held);
            continue;
        }
        waiting.remove(&root);
        commands.entity(root).put(LevelObjectsSpawned);
        for (ei, ..) in &lp.set_pieces {
            let Some(objs) = set_states.0.get(&(lp.level, *ei)) else {
                continue;
            };
            for (n, o) in objs.iter().enumerate() {
                let key = set_key(*ei, n);
                let tf = Transform::from_translation(o.position)
                    .with_rotation(o.rot)
                    .with_scale(Vec3::splat(o.scale));
                match o.class {
                    "Destructible" => {
                        crate::breakables::spawn_breakable(
                            &mut profiles,
                            &mut commands,
                            &data,
                            &mut bodies,
                            &mut meshes,
                            &rules,
                            &broken,
                            tf,
                            o.record.as_str(),
                            (lp.level, key),
                            player_level,
                        );
                    }
                    "FixedItemContainer" => {
                        let ck = gd_game_core::world::ChestKey::Accessory(lp.level, key, 0);
                        crate::chests::spawn_chest(
                            &mut commands,
                            data.db,
                            tf,
                            o.record.as_str(),
                            ck,
                            player_level,
                            chests.opened.contains(&ck),
                        );
                    }
                    "Proxy" | "ProxyAmbush" => spawn_accessories(
                        &mut commands,
                        data.db,
                        &chests,
                        (lp.level, key),
                        player_level,
                    ),
                    "Monster" => {}
                    _ => {
                        let Some(r) = data.db.get_sym(o.record) else {
                            continue;
                        };
                        let Some(mesh) = r.str("mesh") else { continue };
                        let obstacles = match bodies.get(&mut meshes, &data, mesh) {
                            Some(msh)
                                if o.block
                                    || (r.class == "Decoration" && !r.bool("allowPathing")) =>
                            {
                                crate::obstacles::hit_box_obstacles(
                                    gd_game_core::character::mesh_of(&meshes, &msh),
                                    &tf,
                                )
                            }
                            Some(_) => Vec::new(),
                            None if o.class == "NavBlocker" => {
                                vec![crate::obstacles::nav_blocker(r, o.position)]
                            }
                            None => Vec::new(),
                        };
                        if !obstacles.is_empty() {
                            commands.spawn((
                                tf,
                                crate::nav::NavObstacle(obstacles),
                                LevelProp(lp.level),
                            ));
                        }
                    }
                }
            }
        }
        for p in &lp.proxies {
            spawn_accessories(
                &mut commands,
                data.db,
                &chests,
                (lp.level, p.entity),
                player_level,
            );
        }
        for (rec, pos, uid) in &lp.waypoints {
            let Some(r) = data.db.get_sym(*rec) else {
                continue;
            };
            if r.class == "DynamicTeleporter" {
                let e = crate::riftgates::spawn_dynamic_rift(
                    &mut commands,
                    r,
                    rec.as_str(),
                    *pos,
                    *uid,
                );
                commands.entity(e).put(LevelProp(lp.level));
                continue;
            }
            let Some(kind) = crate::riftgates::waypoint_kind(r.class) else {
                continue;
            };
            let radius = match kind {
                crate::riftgates::WaypointKind::Riftgate => r.f32("radius").unwrap_or(5.0),
                crate::riftgates::WaypointKind::Respawner => r.f32("bindRadius").unwrap_or(8.0),
            };
            let mut e = commands.spawn((
                Transform::from_translation(*pos),
                crate::riftgates::Waypoint {
                    kind,
                    uid: *uid,
                    record: Sym::new(r.name),
                    radius,
                    bind_radius: r.f32("bindRadius").unwrap_or(5.0),
                    locked: r.bool("locked"),
                },
                LevelProp(lp.level),
            ));
            if kind == crate::riftgates::WaypointKind::Riftgate {
                e.put(crate::player_orders::Interactable::fixed(radius.min(2.0)));
            }
        }
        for (rec, tf, uid) in &lp.shrines {
            if data
                .db
                .get_sym(*rec)
                .is_some_and(|r| r.class == "AscendantAltar")
            {
                if let Some(e) =
                    crate::ascendant::spawn_altar(&mut commands, data.db, *tf, rec.as_str())
                {
                    commands.entity(e).put(LevelProp(lp.level));
                }
                continue;
            }
            if let Some(e) = crate::devotion::spawn_shrine(
                &mut commands,
                data.db,
                *tf,
                rec.as_str(),
                *uid,
                mode.0,
            ) {
                commands.entity(e).put(LevelProp(lp.level));
            }
        }
        for (ei, rec, tf) in &lp.breakables {
            crate::breakables::spawn_breakable(
                &mut profiles,
                &mut commands,
                &data,
                &mut bodies,
                &mut meshes,
                &rules,
                &broken,
                *tf,
                rec.as_str(),
                (lp.level, *ei),
                player_level,
            );
        }
        for (rec, tf, uid) in &lp.doors {
            crate::doors::spawn_door(
                &mut commands,
                &data,
                &mut bodies,
                &mut meshes,
                &mut anims,
                *tf,
                rec.as_str(),
                *uid,
                Some(lp.level),
                None,
            );
        }
        for (ei, rec, tf) in &lp.chests {
            let key = gd_game_core::world::ChestKey::Level(lp.level, *ei);
            if data.db.get_sym(*rec).is_some_and(|r| r.class == "ItemNote") {
                let at = nav
                    .0
                    .ground(tf.translation.to_array())
                    .map_or(tf.translation, |y| tf.translation.with_y(y));
                if let Some(e) = crate::lore::spawn_placed_note(
                    &mut commands,
                    rec.as_str(),
                    at,
                    key,
                    chests.opened.contains(&key) || codex.knows(rec.as_str()),
                ) {
                    commands.entity(e).put(LevelProp(lp.level));
                }
                continue;
            }
            let mut tf = *tf;
            if let Some(cell) = nav
                .0
                .nearest((tf.translation + Vec3::Y * 2.0).to_array(), 3.0)
            {
                tf.translation.y = tf.translation.y.max(nav.0.pos(cell)[1] - 0.5);
            }
            crate::chests::spawn_chest(
                &mut commands,
                data.db,
                tf,
                rec.as_str(),
                key,
                0,
                chests.opened.contains(&key),
            );
        }
    }
}

/// Spawns the accessory chests [`run_proxies`] rolled for the proxy `(level, entity)`.
fn spawn_accessories(
    commands: &mut Commands,
    db: &gd_formats::vfs::Database,
    chests: &gd_game_core::world::ChestStates,
    (level, entity): (usize, u32),
    player_level: i32,
) {
    for (i, (rec, pos, yaw)) in chests
        .accessories
        .get(&(level, entity))
        .into_iter()
        .flatten()
        .enumerate()
    {
        // A buff shrine is not a chest (`crate::endless::spawn_activated_shrines`).
        if db.get(rec).is_some_and(|r| r.class == "EndlessBuffShrine") {
            continue;
        }
        let key = gd_game_core::world::ChestKey::Accessory(level, entity, i);
        let tf = Transform::from_translation(*pos).with_rotation(Quat::from_rotation_y(*yaw));
        crate::chests::spawn_chest(
            commands,
            db,
            tf,
            rec,
            key,
            player_level,
            chests.opened.contains(&key),
        );
    }
}

/// Whether every mesh and door animation [`spawn_level_objects`] reads for the level is parsed
/// (starting background loads for the rest). The object meshes already parsed go into `held`.
fn level_objects_ready(
    data: &gd_game_core::data::GameData,
    bodies: &mut gd_game_core::creature::BodyCache,
    anims: &mut gd_game_core::character::AnimCache,
    lp: &LevelProxies,
    set_states: &SetPieceStates,
    held: &mut Vec<anvil_scene::assets::Handle<gd_formats::msh::Mesh>>,
) -> bool {
    let mut mesh = |bodies: &mut gd_game_core::creature::BodyCache, rec: Sym| {
        let Some(m) = data.db.get_sym(rec).and_then(|r| r.str("mesh")) else {
            return true;
        };
        if !bodies.ready(data, m) {
            return false;
        }
        held.extend(bodies.loaded(gd_formats::sym::Sym::new(m)).flatten());
        true
    };
    let mut ready = true;
    for (ei, ..) in &lp.set_pieces {
        for o in set_states.0.get(&(lp.level, *ei)).into_iter().flatten() {
            if !matches!(
                o.class,
                "Proxy" | "ProxyAmbush" | "Monster" | "FixedItemContainer"
            ) {
                ready &= mesh(&mut *bodies, o.record);
            }
        }
    }
    for (_, rec, _) in &lp.breakables {
        ready &= mesh(&mut *bodies, *rec);
    }
    for (rec, ..) in &lp.doors {
        ready &= crate::doors::door_ready(data, bodies, anims, rec.as_str());
    }
    ready
}

/// Level population: `Proxies` populates a new level, `LevelObjects` spawns its gameplay objects.
#[derive(crate::prelude::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MonsterStage {
    Proxies,
    LevelObjects,
}
