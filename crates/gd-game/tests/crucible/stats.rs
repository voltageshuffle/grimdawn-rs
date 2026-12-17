//! The Crucible's saved play stats.
use super::*;

/// Every grant of `SURVIVALMODE_DEFENSEBUILT` / `SURVIVALMODE_POWERUPACTIVE` counts (`PlayStats::TokenGranted`,
/// a token already held included), and the counts are saved in `player.gdc` block 12.
#[test_case]
fn defenses_built_and_power_ups_count_and_save() {
    let Some((mut g, _, _)) = setup() else {
        return;
    };
    let base = {
        let rt = g.app.world().non_send::<StoryRuntime>();
        let sv = &rt.story.game.survival;
        (sv.defenses_built, sv.power_ups)
    };
    g.with_story(|rt| {
        rt.host.with_lua(&mut rt.story, |lua| {
            lua.load(
                r#"local p = Game.GetLocalPlayer()
                p:GiveToken("SURVIVALMODE_DEFENSEBUILT")
                p:GiveToken("SURVIVALMODE_DEFENSEBUILT")
                p:GiveToken("SURVIVALMODE_POWERUPACTIVE")
                p:GiveToken("SURVIVALMODE_OTHER")"#,
            )
            .exec()
            .ok()
            .unwrap();
        });
    });
    g.steps(2);
    let now = {
        let rt = g.app.world().non_send::<StoryRuntime>();
        let sv = &rt.story.game.survival;
        (sv.defenses_built, sv.power_ups)
    };
    assert!(now == (base.0 + 2, base.1 + 1));
    let gdc = anvil_platform::fs::read(&g.save_now()).ok().unwrap();
    let gdc = gd_formats::save::gdc::Gdc::parse(&gdc).ok().unwrap();
    assert!(
        (
            gdc.stats.survival_defenses_built,
            gdc.stats.survival_powerups_activated
        ) == now
    );
}
