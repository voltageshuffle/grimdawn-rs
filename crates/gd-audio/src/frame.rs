//! The sound modules' per-frame steps grouped into a few systems: the steps in one group run in the order they
//! had as separate systems and share the `Sounds` / `Ambience` borrows, so the schedule holds a handful of
//! systems instead of one per step.
use crate::prelude::*;
use crate::{Ambience, Sounds};

/// Pause on focus, device switch, listener, landed files, awaited and pending starts, area tracking,
/// the monster music cache and the fades: the first sound steps of the frame, one system.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
#[inline(never)]
pub(crate) fn start_of_frame(
    mut sounds: ResMut<Sounds>,
    a: (
        MessageReader<anvil_scene::window::WindowFocused>,
        Res<gd_game_core::options::GameOptions>,
        ResMut<gd_game_core::pause::GamePause>,
    ),
    b: (
        Res<gd_game_core::options::GameOptions>,
        Res<crate::devices::AudioDevices>,
    ),
    c: (
        Res<gd_game_core::options::GameOptions>,
        Query<(
            &anvil_scene::primitives::Frustum,
            &gd_game_core::camera::GameCamera,
        )>,
        Query<&GlobalTransform, With<gd_game_core::camera::CameraFocus>>,
        Query<&crate::listener::SoundClass, With<crate::mixer::Voice>>,
    ),
    d: (Commands, Query<(), With<crate::cache::HeldSounds>>),
    e: (
        Commands,
        Res<gd_game_core::data::GameData>,
        gd_game_core::session::NewSession,
    ),
    f: (
        Commands,
        Res<gd_game_core::data::GameData>,
        Query<(
            Entity,
            &crate::cache::AwaitedFile,
            &mut crate::mixer::VoiceStart,
        )>,
    ),
    g: (
        Option<Res<gd_game_core::save::MapLayout>>,
        Res<gd_game_core::levels::Levels>,
        Query<&GlobalTransform, With<gd_game_core::camera::CameraFocus>>,
        Res<gd_game_core::day_clock::TimeOfDay>,
        Option<Res<gd_game_core::day_clock::IsDay>>,
        Option<Res<gd_game_core::backdrop::MenuBackdrop>>,
        Option<NonSend<gd_game_core::story::StoryRuntime>>,
        ResMut<crate::sessions::Ambience>,
    ),
    h: (
        Commands,
        Res<gd_game_core::data::GameData>,
        Query<(Entity, &gd_game_core::monsters::Monster), Added<gd_game_core::monsters::Monster>>,
    ),
    i: (
        Commands,
        Res<Time>,
        Query<(
            Entity,
            &mut crate::mixer::Fade,
            &mut crate::listener::BaseVolume,
        )>,
    ),
) {
    crate::mixer::focus_pause(a.0, a.1, a.2);
    crate::mixer::switch_device(b.0, b.1, &mut sounds);
    crate::listener::listen(&mut sounds, c.0, c.1, c.2, c.3);
    crate::cache::collect_preload(d.0, &mut sounds, &d.1);
    crate::pak::replay_pending(e.0, e.1, &mut sounds, e.2);
    crate::cache::start_awaited(f.0, f.1, &mut sounds, f.2);
    crate::sessions::track_area(g.0, g.1, g.2, g.3, g.4, g.5, g.6, g.7);
    crate::sessions::cache_monster_music(h.0, h.1, h.2);
    crate::mixer::fade_sounds(i.0, i.1, i.2);
}

/// Music and ambient sessions, their one-shots, periodic and story sounds and the dialog and NPC voices,
/// one system.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
#[inline(never)]
pub(crate) fn sessions_and_voices(
    mut sounds: ResMut<Sounds>,
    mut amb: ResMut<Ambience>,
    a: (
        Commands,
        Res<Time>,
        Res<gd_game_core::data::GameData>,
        Res<gd_game_core::day_clock::TimeOfDay>,
        Option<Res<gd_game_core::day_clock::IsDay>>,
        Query<(
            Entity,
            &crate::sessions::SessionSound,
            &mut crate::listener::BaseVolume,
        )>,
    ),
    b: (
        Commands,
        Res<Time>,
        Res<gd_game_core::data::GameData>,
        Query<(), With<crate::listener::SoundClass>>,
    ),
    c: (
        Commands,
        Res<Time>,
        Res<gd_game_core::data::GameData>,
        Query<(&GlobalTransform, &mut gd_game_core::world::PeriodicSound)>,
        Query<()>,
    ),
    d: (
        Commands,
        MessageReader<gd_game_core::story::StoryEffect>,
        Res<gd_game_core::data::GameData>,
        Query<(&gd_game_core::story::StoryActor, &GlobalTransform)>,
    ),
    e: (
        Commands,
        Res<gd_game::conversation::Conversation>,
        Res<gd_game_core::data::GameData>,
        Query<Entity, With<crate::dialog::DialogVoice>>,
        Local<u64>,
    ),
    f: (
        Commands,
        MessageReader<gd_game::trade::NpcVoice>,
        Res<gd_game_core::data::GameData>,
        Query<&crate::dialog::NpcVoicePlaying>,
        Query<()>,
        Local<Vec<(gd_game::trade::NpcVoice, u8)>>,
        gd_game_core::session::NewSession,
    ),
) {
    crate::sessions::drive_sessions(a.0, a.1, a.2, &mut sounds, a.3, a.4, &mut amb, a.5);
    crate::sessions::ambient_oneshots(b.0, b.1, b.2, &mut sounds, &mut amb, b.3);
    crate::pak::periodic_sounds(c.0, c.1, c.2, &mut sounds, c.3, c.4);
    crate::pak::story_sounds(d.0, d.1, d.2, &mut sounds, d.3);
    crate::dialog::dialog_voice(e.0, e.1, e.2, &mut sounds, e.3, e.4);
    crate::dialog::npc_voices(f.0, f.1, f.2, &mut sounds, f.3, f.4, f.5, f.6);
}

pub(crate) fn requests_and_loops(
    mut sounds: ResMut<Sounds>,
    a: (
        Commands,
        MessageReader<gd_game_core::visuals::PlaySound>,
        MessageReader<gd_game_core::visuals::PlaySoundOn>,
        Res<gd_game_core::data::GameData>,
    ),
    b: (
        Query<(&mut crate::pak::Positioned, Option<&crate::mixer::Voice>)>,
        Query<&GlobalTransform>,
    ),
    c: (
        Commands,
        Res<gd_game_core::data::GameData>,
        Query<(Entity, &gd_game_core::visuals::SoundLoop), Added<gd_game_core::visuals::SoundLoop>>,
        Query<(), With<gd_game_core::visuals::SoundLoop>>,
        Query<&GlobalTransform, Without<crate::emitters::LoopOf>>,
        Query<(
            Entity,
            &mut crate::emitters::LoopOf,
            &mut Transform,
            &mut crate::emitters::Emitter,
        )>,
    ),
) {
    crate::pak::play_requests(a.0, a.1, a.2, a.3, &mut sounds);
    crate::pak::positioned_sounds(b.0, b.1, &sounds);
    crate::emitters::skill_loops(c.0, c.1, c.2, c.3, c.4, c.5);
}

pub(crate) fn emitters_and_preload(
    mut sounds: ResMut<Sounds>,
    a: (
        Commands,
        Res<gd_game_core::data::GameData>,
        Res<Time>,
        Query<(
            Entity,
            &GlobalTransform,
            &Transform,
            &mut crate::emitters::Emitter,
            Option<&crate::emitters::LoopOf>,
            Option<&crate::mixer::Voice>,
        )>,
    ),
    b: (
        Res<gd_game_core::data::GameData>,
        Query<Entity, Added<gd_game_core::character::Character>>,
        Query<&gd_game_core::character::Character>,
        gd_game::combat_sounds::Holdings,
        MessageReader<gd_game_core::inventory::EquipmentChanged>,
        Query<&gd_game_core::player::Loadout>,
    ),
) {
    crate::emitters::emitters(a.0, a.1, a.2, &mut sounds, a.3);
    crate::cache::preload_sounds(b.0, &mut sounds, b.1, b.2, b.3, b.4, b.5);
}
pub(crate) fn start_audio(
    mut devices: ResMut<crate::devices::AudioDevices>,
    mut sounds: ResMut<Sounds>,
    b: Res<gd_game_core::options::GameOptions>,
) {
    crate::devices::init_devices(&mut devices);
    crate::mixer::start_bus(&mut sounds, b, &devices);
}
