//! The defenses (`survival/defenses.lua`).
use super::*;

/// Building a Fire Turret at site 1 spawns `turret_fire` (level `avg + avg / 50 + 1`), swaps the site NPC for
/// its upgrade NPC and grants `SURVIVALMODE_DEFENSEBUILT`; the upgrades replace it by `turret_fire02`, then
/// `turret_fire03` with no NPC left, granting no token.
#[test_case]
fn a_defense_is_built_and_upgraded_twice() {
    let Some((mut g, _, _)) = setup() else {
        return;
    };
    let objs = super::arenas::arena_objects(&g, ARENA);
    g.with_story(|rt| {
        for (id, rec, c) in &objs {
            rt.host
                .add_object(&mut rt.story, *id, gd_formats::sym::Sym::new(rec), *c);
        }
        rt.host.run_queued(&mut rt.story);
        let point = objs
            .iter()
            .find(|o| o.1.ends_with("defensepoint_01.dbr"))
            .expect("defense point 1")
            .2
            .origin;
        let npcs = |rt: &StoryRuntime| -> Vec<String> {
            let mut v: Vec<String> = rt
                .story
                .entities
                .iter()
                .filter(|o| {
                    o.record.as_str().contains("npc_defensesite_01") && o.alive && o.in_world
                })
                .map(|o| o.record.as_str().rsplit('/').next().unwrap().to_owned())
                .collect();
            v.sort();
            v
        };
        assert!(npcs(rt) == ["npc_defensesite_01.dbr"]);
        rt.story.take_effects();
        let step = |rt: &mut StoryRuntime, code: &str| -> Vec<(String, [f32; 3])> {
            rt.host
                .with_lua(&mut rt.story, |lua| lua.load(code).exec().ok().unwrap());
            rt.host.run_queued(&mut rt.story);
            rt.story
                .take_effects()
                .into_iter()
                .filter_map(|e| match e {
                    gd_story::story::Effect::Spawn { record, coords, .. }
                        if record.contains("/creatures/defenses/") =>
                    {
                        Some((record, coords.origin))
                    }
                    _ => None,
                })
                .collect()
        };
        let built = rt.story.game.survival.defenses_built;
        let spawned = step(rt, "gd.survival.defenses.setDefensePoint01_TurretFire()");
        assert!(
            spawned
                == [(
                    "records/creatures/defenses/turret_fire.dbr".to_owned(),
                    point
                )]
        );
        assert!(npcs(rt) == ["npc_defensesite_01b.dbr"]);
        assert!(rt.story.game.survival.defenses_built == built + 1);
        let spawned = step(rt, "gd.survival.defenses.upgradeDefensePoint01()");
        assert!(spawned[0].0 == "records/creatures/defenses/turret_fire02.dbr");
        assert!(npcs(rt) == ["npc_defensesite_01c.dbr"]);
        let spawned = step(rt, "gd.survival.defenses.upgradeDefensePoint01()");
        assert!(spawned[0].0 == "records/creatures/defenses/turret_fire03.dbr");
        assert!(npcs(rt).is_empty());
        assert!(rt.story.game.survival.defenses_built == built + 1);
    });
}
