//! `GD_TESTWORLD`: a flat test arena for checking skills and effects.
//!
//! No level is streamed; a 96 m square of walkable ground (grid texture, a flat
//! terrain heightfield for collision and decals) lies at [`CENTER`], far from
//! every real level. The player starts in the middle (any `GD_START` is
//! ignored) and training dummies stand in front of them: three rows at 6,
//! 12 and 18 m, plus one ring of eight at 4 m. Dummies are hostile
//! monsters (`GD_DUMMY=<record>`, default `zombie_a01`) that never move or
//! attack (no AI runs on a [`Dummy`]) and refill their life every frame.
//! `GD_TESTWORLD=far` leaves out the ring. `GD_ARENA_MONSTERS` adds real
//! monsters 10 m to the player's right. `GD_TESTWORLD=bench` (set by `GD_BENCH`) is the
//! bare arena: no dummies, the benchmark scene fills it.
use crate::combat::MonsterAi;
use crate::prelude::*;
use anvil_gfx::material::MeshMaterial3d;
use gd_game_actors::nav::Nav;
use gd_game_core::combat::Combatant;
use gd_game_core::rules::CombatRules;
use gd_game_core::session::PlayerStart;
pub use gd_game_core::world::Dummy;

pub struct TestWorldPlugin;

/// Far from the real map (around 0..3000).
pub const CENTER: Vec3 = Vec3::new(6000.0, 0.0, 6000.0);
/// 3 × 3 nav tiles of 32 m.
const HALF: f32 = 48.0;
const DEFAULT_DUMMY: &str = "records/creatures/enemies/zombie_a01.dbr";

impl Plugin for TestWorldPlugin {
    fn build(&self, app: &mut App) {
        let Some(mode) = app
            .world()
            .resource::<gd_game_core::hooks::Hooks>()
            .session
            .testworld
            .clone()
        else {
            return;
        };
        app.insert_resource(PlayerStart(CENTER + Vec3::Y))
            .add_systems(Startup, setup);
        if mode != "bench" {
            app.add_systems(Update, (spawn_dummies, heal_dummies));
        }
    }
}

fn setup(
    mut commands: Commands,
    mut nav: ResMut<Nav>,
    mut coll: ResMut<crate::collision::WorldCollision>,
    body_meshes: Res<Assets<gd_formats::msh::Mesh>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: gd_render::render::material::MaterialAssets,
    mut images: ResMut<Assets<Image>>,
) {
    let t0 = ((CENTER.x - HALF) / gd_sim::nav::TILE).floor() as i32;
    let n = (2.0 * HALF / gd_sim::nav::TILE).ceil() as i32;
    let (cs, cells) = (0.5f32, (gd_sim::nav::TILE / 0.5) as u32);
    let mut layers = Vec::new();
    for tx in t0..t0 + n {
        for tz in t0..t0 + n {
            let count = (cells * cells) as usize;
            layers.push(gd_sim::nav::NavLayer {
                tile: (tx, tz),
                bmin: [
                    tx as f32 * gd_sim::nav::TILE,
                    CENTER.y,
                    tz as f32 * gd_sim::nav::TILE,
                ],
                cs,
                ch: 0.1,
                w: cells,
                h: cells,
                heights: vec![0; count],
                areas: vec![1; count],
                cons: vec![0x0f; count],
            });
        }
    }
    nav.0.add(u64::MAX - 7, layers);
    let side = n as f32 * gd_sim::nav::TILE;
    let origin = Vec3::new(
        t0 as f32 * gd_sim::nav::TILE,
        CENTER.y,
        t0 as f32 * gd_sim::nav::TILE,
    );
    let verts = side as u32 + 1;
    coll.add_level(
        usize::MAX - 7,
        origin,
        Some((verts, verts, vec![0.0; (verts * verts) as usize])),
        &body_meshes,
        core::iter::empty(),
    );
    let px = 64u32;
    let mut data = vec![0u8; (px * px * 4) as usize];
    for y in 0..px {
        for x in 0..px {
            let line = x % 16 == 0 || y % 16 == 0;
            let major = x == 0 || y == 0;
            let v = if major {
                150
            } else if line {
                110
            } else {
                82
            };
            let i = ((y * px + x) * 4) as usize;
            data[i..i + 4].copy_from_slice(&[v, v, (v as f32 * 0.95) as u8, 255]);
        }
    }
    let mut img = Image::new(px, px, anvil_scene::image::TextureFormat::Rgba8Unorm, data);
    img.sampler = anvil_scene::image::ImageSampler::REPEAT;
    let mut mesh = Mesh::plane(side, side);
    for u in &mut mesh.uv0 {
        u[0] *= side / 4.0;
        u[1] *= side / 4.0;
    }
    commands.spawn((
        Mesh3d(meshes.add(mesh)),
        MeshMaterial3d(mats.flat(Some(images.add(img)))),
        Transform::from_translation(origin + Vec3::new(side * 0.5, 0.0, side * 0.5)),
    ));
    info!(
        "test world: ",
        side, " m arena at ", CENTER.x, ",", CENTER.y, ",", CENTER.z
    );
}

/// A ring of eight at 4 m, then rows of five at 6, 12 and 18 m towards -z, 2.5 m apart.
fn dummy_spots(far: bool) -> Vec<Vec3> {
    let mut v: Vec<Vec3> = (0..8)
        .map(|i| {
            let a = i as f32 * core::f32::consts::FRAC_PI_4;
            CENTER + Vec3::new(a.cos() * 4.0, 0.0, a.sin() * 4.0)
        })
        .filter(|p| p.z > CENTER.z - 1.0 && !far)
        .collect();
    for d in [6.0, 12.0, 18.0] {
        for k in -2..=2 {
            v.push(CENTER + Vec3::new(k as f32 * 2.5, 0.0, -d));
        }
    }
    v
}

fn spawn_dummies(
    hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    mut profiles: ResMut<gd_game_core::combat::Profiles>,
    mut done: Local<bool>,
    rules: Option<Res<CombatRules>>,
    players: Query<(), With<gd_game_core::player::Player>>,
    mut assets: gd_game_actors::creature::Spawner,
) {
    if *done || players.is_empty() {
        return;
    }
    let Some(rules) = rules else { return };
    *done = true;
    let record = hooks
        .session
        .dummy
        .clone()
        .unwrap_or_else(|| DEFAULT_DUMMY.into());
    let level = 54;
    let Some(profile) = gd_sim::actor::monster(
        assets.data.db,
        &rules.0,
        gd_formats::sym::Sym::new(&record),
        level,
        gd_sim::actor::Side::Monster,
    ) else {
        error!("test world: no monster profile for ", record);
        return;
    };
    let mut profile = profile;
    profile.sheet.life = 1.0e9;
    let radius = gd_game_core::combat::get_radius(assets.data.db.get(&record), 0.5);
    let spots = dummy_spots(hooks.session.testworld.as_deref() == Some("far"));
    for (i, p) in spots.iter().enumerate() {
        let tf = Transform::from_translation(*p)
            .looking_to(*p - Vec3::new(CENTER.x, p.y, CENTER.z), Vec3::Y);
        let Some(e) =
            gd_game_actors::creature::spawn(&mut commands, &mut assets, tf, &record, i as u32)
        else {
            continue;
        };
        let mut ai = MonsterAi::from_record(&assets.data, &record, *p);
        ai.view = 0.0;
        commands
            .entity(e)
            .insert((profiles.combatant(profile.clone(), radius), ai, Dummy));
    }
    info!("test world: ", spots.len(), " dummies (", record, ")");
    let mut n = 0;
    for (rec, count) in &hooks.session.arena_monsters {
        for _ in 0..*count {
            let p = CENTER + Vec3::new(10.0 + (n % 3) as f32 * 1.5, 0.0, (n / 3) as f32 * 1.5);
            n += 1;
            let tf = Transform::from_translation(p);
            let Some(e) =
                gd_game_actors::creature::spawn(&mut commands, &mut assets, tf, rec, 1000 + n)
            else {
                continue;
            };
            let Some(prof) = gd_sim::actor::monster(
                assets.data.db,
                &rules.0,
                gd_formats::sym::Sym::new(rec),
                level,
                gd_sim::actor::Side::Monster,
            ) else {
                continue;
            };
            let radius = gd_game_core::combat::get_radius(assets.data.db.get(rec), 0.5);
            commands.entity(e).insert((
                gd_game_core::monsters::Monster {
                    record: gd_formats::sym::Sym::new(rec),
                    level,
                    slot: (usize::MAX, 0, n as usize),
                },
                profiles.combatant(prof, radius),
                MonsterAi::from_record(&assets.data, rec, p),
            ));
        }
    }
    if n > 0 {
        info!("test world: ", n, " arena monsters");
    }
}

fn heal_dummies(
    profiles: Res<gd_game_core::combat::Profiles>,
    mut q: Query<(&mut Combatant, &mut MonsterAi), With<Dummy>>,
) {
    for (mut c, mut ai) in &mut q {
        c.life = profiles[c.profile].sheet.life;
        ai.aggro = false;
    }
}
