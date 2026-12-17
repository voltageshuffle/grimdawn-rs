//! The Lua bindings' engine behaviour (see `story/lua/`), on a
//! small in-memory script set: `Script.Load` runs a file once, update
//! registrations fire on the next update and every period; and the PORT
//! sandbox (no `os`/`io`/file loading, instruction budget).
use gd_formats::sym::{Sym, SymMap};
use gd_story::story::lua::{ScriptEnv, ScriptHost};
use gd_story::story::{Dialogs, Player, QuestDefs, Story};

const MAIN: &str = r#"
loads = (loads or 0) + 1
Script.Load("scripts/b.lua")
Script.Load("Scripts\\B.lua")
ticks = 0
function tick(id) ticks = ticks + 1 end
"#;

fn host() -> (Story, ScriptHost) {
    let env = ScriptEnv::Files(SymMap::from_iter([
        (Sym::new("scripts/main.lua"), MAIN),
        (Sym::new("scripts/b.lua"), "bloads = (bloads or 0) + 1"),
    ]));
    let mut story = Story::new(
        QuestDefs::default(),
        Dialogs::default(),
        Player::new_character(1, "Bot"),
    );
    let host = ScriptHost::new(&mut story, env).ok().unwrap();
    (story, host)
}

fn eval<T: gd_story::vm::FromLua>(h: &ScriptHost, story: &mut Story, src: &str) -> T {
    h.with_lua(story, |lua| lua.load(src).eval().ok().unwrap())
}

#[test_case]
fn script_load_runs_once() {
    let (mut story, h) = host();
    let s = &mut story;
    assert!((eval::<i64>(&h, s, "return bloads")) == 1);
    assert!(eval::<bool>(&h, s, "return Script.Load('scripts/b.lua')"));
    assert!((eval::<i64>(&h, s, "return bloads")) == 1);
    assert!(!eval::<bool>(
        &h,
        s,
        "return Script.Load('scripts/missing.lua')"
    ));
}

#[test_case]
fn update_registrations() {
    let (mut story, h) = host();
    let s = &mut story;
    h.with_lua(s, |lua| {
        lua.load(
            "Script.RegisterForUpdate(7, 'tick', 100) Script.RegisterForUpdate(7, 'nope', 100)",
        )
        .exec()
        .ok()
        .unwrap();
    });
    assert!(
        s.take_log()
            .iter()
            .any(|l| l.contains("function 'nope' does not exist"))
    );
    h.update(s, 16); // countdown starts at 0: runs on the first update
    assert!((eval::<i64>(&h, s, "return ticks")) == 1);
    for _ in 0..6 {
        h.update(s, 16);
    }
    assert!((eval::<i64>(&h, s, "return ticks")) == 1);
    h.update(s, 16); // 7 * 16 > 100
    assert!((eval::<i64>(&h, s, "return ticks")) == 2);
    h.with_lua(s, |lua| {
        lua.load("Script.UnregisterForUpdate(7, 'tick')")
            .exec()
            .ok()
            .unwrap();
    });
    for _ in 0..20 {
        h.update(s, 16);
    }
    assert!((eval::<i64>(&h, s, "return ticks")) == 2);
}

/// PORT: a runaway script raises a Lua error at the instruction budget
/// instead of freezing the game; the VM keeps working afterwards.
#[test_case]
fn a_runaway_call_errors_at_the_instruction_budget() {
    let (mut story, h) = host();
    let s = &mut story;
    h.with_lua(s, |lua| {
        lua.load("function spin() while true do end end")
            .exec()
            .ok()
            .unwrap();
    });
    assert!(h.call(s, "spin", ()).is_none());
    assert!(
        s.take_log()
            .iter()
            .any(|l| l.contains("instruction budget"))
    );
    assert!((eval::<i64>(&h, s, "return 1 + 1")) == 2);
}

/// PORT sandbox: no `os`, `io` or `package` library, no file loading and no `loadstring`.
#[test_case]
fn the_vm_has_no_os_io_or_file_loading() {
    let (mut story, h) = host();
    let s = &mut story;
    assert!(eval::<bool>(
        &h,
        s,
        "return os == nil and io == nil and package == nil \
         and dofile == nil and loadfile == nil and require == nil and loadstring == nil"
    ));
    assert!(h.with_lua(s, |lua| lua.load("os.execute('true')").exec().is_err()));
}
