//! Character animation state (players and creatures), following the engine: `gd_sim::anim` sets by hand
//! state, one channel with 200 ms cross-fades, root motion and callback points.
//!
//! The per-frame pipeline is the engine's one-tick action loop (`CharacterHandlerUpdate`: finish ended
//! actions → run pending → animate): `advance_animations` advances every clip and sends its callback points
//! ([`AnimCallback`]) and root-motion velocity before the gameplay readers; `finish_actions` drains the
//! "End"s so the frame's requesters see finished actions; `drive_characters` then plays the animation for
//! every [`CharState`] set this frame. A request mid-action waits in the one pending slot
//! ([`CharCold::queued`], last wins) until the clip's `AllowInterrupt` point or "End"; a move's cancel
//! leaves the remainder as [`Character::attack_delay`] so the cadence is kept.
//!
//! Cast cadence: a spell plays its slot at `GetSpellCastSpeed` (bio `characterSpellCastSpeed` × the sheet's
//! cast-speed multiplier, capped; `AnimEntry::Play` multiplies the record speed), and a held skill re-casts
//! only after the clip's "End" (never cancelled at `AllowInterrupt`): one cast per (frames − 1) ÷ fps ÷ speed.
//! The pose's bone frames are computed once ([`CharPose::posed`]) for hit bounds, body parts, weapons,
//! attach points and effects.
//!
//! Facing turns via [`Character::turn`]; [`Character::begin_cast`] / [`Character::begin_swing`] also pick the
//! `AttTurn*` clip a turning weapon attack starts with. A weapon-pool proc plays the picked skill's special
//! animation ([`Character::swing_special`]; `SkillActivatedWeaponPool::StartAction`) with that clip's hit
//! point. Other states: channel pairs ([`CharState::Channel`] / [`CharState::Channel2`]: `*Start` once, then
//! the loop until released), [`CharState::Spin`], [`CharState::Pickup`], [`CharState::TakeHit`] (slots
//! 40–46 of the 52-slot table, `GetAnimTypeAsText`), [`CharState::Alert`] (slot 33), and
//! [`CharState::KnockedDown`] → [`CharState::GettingUp`] (slots 38 / 39).
//!
//! The Run / Walk / Charge slots' own root-motion speed ([`Character::move_motion`]) is what a mover runs at
//! before its clip produces root motion. A move clip plays at its mover's caller speed
//! ([`Character::move_rate`]) so the ground speed is the clip's own motion. A profile speed change reaches
//! the playing clip in place ([`Character::force_speed_update`], `Character::ForceSpeedUpdate` →
//! `AnimationSet::AdjustAnimation`); the clip's [`SpeedKind`] picks which debuff slow scales it.
//!
//! An idle character plays its [`IdleMode`] (Game.dll controller states pick the idle action):
//! - Combat (`IdleAction`): `AttackIdle`, re-picked at each "End". The default.
//! - Long (`LongIdleAction`): `IdleTransition` once, then `LongIdle` looped; at a `LongIdle` "End" once the
//!   transition timer (random 3000..20000 ms, `ResetTransitionTimer`) is up, one `Fidget`, then `LongIdle`
//!   with a new timer. No transition clip: `LongIdle` at once. `ControllerPlayerStateIdle::OnUpdate` enters
//!   it after 2000 ms idle out of combat (restarting while `Character::IsUnderAttack`); any other state
//!   leaves it.
//! - Chat (`ChatAction::Execute`): an NPC with an open conversation plays `Chat` once (else `Fidget`, else
//!   `LongIdle`), then `LongIdle` and `Fidget` in turn (no timer check).
//! - PORT: a long or chat idle without any of its clips plays `AttackIdle` (the engine keeps the last
//!   animation); `LongIdle` loops in the channel.
//! - Menu (`MenuIdleAction`): the `LongIdleAction` twin on `MenuIdle` / `MenuFidget` (no fidget clip: the
//!   timer restarts). Every switch happens at an "End", so the clip never restarts mid-loop.
//!
//! Deviation: [`AnimCache`] owns the clips' `Assets<Animation>` (not a separate resource), so the `play` chains need no extra parameter.
use crate::data::GameData;
use crate::prelude::*;
use anvil_scene::assets::{AssetId, Assets, Handle};
use gd_formats::anm::Animation;
use gd_formats::arz::Record;
use gd_formats::msh::{Coords, Mesh as Msh};
use gd_formats::sym::Sym;
use gd_sim::anim::{self, AnimChannel, AnimSet, AnimType, Pose, SpeedKind};
use gd_sim::equip::{HandState, WeaponType};

/// The way a character or object faces, a unit vector. Characters face +Z (the engine's yaw), while
/// the engine's `Transform::forward()` is -Z; every gameplay facing goes through here.
pub fn facing(tf: &Transform) -> Vec3 {
    tf.rotation * Vec3::Z
}

/// [`facing`] on the ground plane (+Z when it points straight up or down).
pub fn facing_flat(tf: &Transform) -> Vec3 {
    facing(tf).with_y(0.0).normalize_or(Vec3::Z)
}

/// A clip's path and its parse (`None`: it failed).
pub type ParsedAnim = (Sym, Option<Animation>);

/// A new character waiting for background clip parses: the character, its set, the [`AnimSet::paths`] indices it lacks.
pub type Preload = (Entity, &'static AnimSet, Vec<u16>);

/// The parsed `.anm` animations by path: the clips live in its [`Assets<Animation>`] (`store`, flushed by
/// [`AnimCache::flush`]), referenced by [`Handle`]. A clip lives while a holder does ([`crate::weak_cache`]); the
/// last [`RECENT_ANIMS`] clips used stay parsed. A clip parses in the background once ([`AnimCache::start_parse`]).
pub struct AnimCache {
    pub store: Assets<Animation>,
    pub clips: crate::weak_cache::WeakCache<Animation>,
    pub preloads: Vec<Preload>,
    pub loading: Vec<anvil_tasks::Job<ParsedAnim>>,
    pub in_flight: anvil_platform::collections::IdSet<Sym>,
}
anvil_ecs::resources!(AnimCache);

const RECENT_ANIMS: usize = 1024;

impl Default for AnimCache {
    fn default() -> Self {
        Self {
            store: Assets::default(),
            clips: crate::weak_cache::WeakCache::with_recent(RECENT_ANIMS),
            preloads: Vec::new(),
            loading: Vec::new(),
            in_flight: Default::default(),
        }
    }
}

impl AnimCache {
    pub fn count(&self) -> usize {
        self.clips.live()
    }

    /// Forgets every clip and load (a mod swap); the clips free once their holders drop.
    pub fn clear(&mut self) {
        self.clips.clear();
        self.preloads.clear();
        self.loading.clear();
        self.in_flight.clear();
    }

    /// Frees the clips whose last handle dropped.
    pub fn flush(&mut self) {
        self.store.flush();
    }

    /// The clip at `path`, parsed on the spot when it is not alive.
    pub fn anim(&mut self, data: &GameData, path: Sym) -> Option<Handle<Animation>> {
        self.clips.get_or_load(&mut self.store, path, || {
            data.vfs
                .read(path.as_str())
                .and_then(|b| Animation::parse(&b))
                .inspect_err(|e| warn!("animation ", path, ": ", e))
                .ok()
        })
    }

    /// Whether the clip at `path` is parsed (or failed); otherwise its background parse starts and this
    /// is false, so a waiting spawn never parses a clip on the game thread.
    pub fn ready(&mut self, data: &GameData, path: Sym) -> bool {
        if self.clips.get_kept(path).is_some() {
            return true;
        }
        self.start_parse(data, path);
        false
    }

    /// Starts the background parse of the clip at `path` unless it is already parsing; the result is filed by the
    /// `loading` poll.
    pub fn start_parse(&mut self, data: &GameData, path: Sym) {
        if self.in_flight.insert(path) {
            let data = *data;
            self.loading.push(anvil_tasks::Job::spawn(move || {
                let a = data
                    .vfs
                    .read(path.as_str())
                    .and_then(|b| Animation::parse(&b))
                    .inspect_err(|e| warn!("animation ", path, ": ", e))
                    .ok();
                (path, a)
            }));
        }
    }
}

/// The clip paths a creature of `record` plays (the distinct paths of its animation set).
pub fn creature_clips(data: &GameData, record: &str, variant: u32) -> Vec<gd_formats::sym::Sym> {
    let Some(rec) = data.db.get(record) else {
        return Vec::new();
    };
    let (right, left) = crate::creature::creature_look(data.db, record, variant)
        .map(|l| l.weapons(data.db))
        .unwrap_or_default();
    anim_set_for(data, rec, HandState::from_weapons(right, left))
        .paths
        .clone()
}

/// An animation callback point crossed this frame (e.g. "RightHandHit", "End").
/// `cast`: the character was casting when the point crossed (the same step's "End" may already have
/// left [`CharState::Cast`]).
#[derive(Clone)]
pub struct AnimCallback {
    pub entity: Entity,
    pub anim: AnimType,
    pub name: gd_formats::anm::Callback,
    pub cast: bool,
}
anvil_ecs::messages!(AnimCallback);

/// A plain move request queued while busy ([`CharCold::queued`]).
#[derive(Clone, Copy)]
pub struct MoveOrder {
    pub to: Option<Vec3>,
    pub ground: Option<Vec3>,
    pub camera: Vec3,
}

/// The single pending-action slot (`ControllerBaseCharacter.queuedAction`): the last request while busy
/// runs at the current action's `AllowInterrupt` point or "End" (`AttackAction::QueryActionPermission`).
/// PORT: the player's requests only.
#[derive(Clone)]
pub enum QueuedAction {
    Cast(crate::casting::CastRequest),
    Move(MoveOrder),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CharState {
    Idle,
    Run,
    /// A `WalkAction` (`Character::WalkTo` sets animation state 6).
    Walk,
    /// A charge skill's approach (`ControllerMonsterStatePursue::OnBegin`: animation type 7): the Charge
    /// slot, looped.
    Charge,
    Attack,
    /// `cast_anim` names the special animation (`skillSpecialAnimationName`), else `cast_type` plays.
    Cast,
    /// A channelled skill (`SkillChanneled`): `ChannelStart` once, then the `Channel` loop until the
    /// skill stops.
    Channel,
    /// The second channel pair (`Channel2Start` / `Channel2`).
    Channel2,
    /// A whirlwind (`Skill_AttackRadiusSpin`): `SpinStart` once, then `Spin` at the attack speed until
    /// released.
    Spin,
    /// Stunned / asleep / knocked down: the stun loop.
    Stunned,
    /// A flinch (CC type 49 → `Character::ExecuteTakeHit`, animation type 46): `TakeHit` once; ends with
    /// its "End".
    TakeHit,
    /// The `Pickup` slot (animation type 8) once; ends with its "End".
    Pickup,
    Death,
    /// The Evade slot (animation type 48, `Skill_Evade::StartAction`).
    Evade,
    /// The flee roar: the Flee slot (animation type 37) once; ends with its "End".
    Roar,
    /// `ControllerMonsterStateAlertBeforePursue::OnBegin`: the Alert slot (33) once; ends with its "End".
    Alert,
    /// `Character::ExecuteKnockdown`: the first frame of the get-up clip, held while down.
    KnockedDown,
    /// `ControllerMonsterStateGettingUp::OnUpdate`: `GetUpFaceDown` (38) or `GetUpFaceUp` (39) once;
    /// ends with its "End".
    GettingUp,
    /// A quest `ControllerState` action ([`Character::play_scripted`]): the [`Character::scripted`] slot
    /// once, then idle.
    Scripted,
    /// `Character.PlayAnimation(anim, hold=true, allow)`: the [`Character::scripted`] slot once, its last
    /// frame held until another action takes over; the monster AI stays off unless `allow`.
    ScriptedHold,
}

/// The controller's idle action.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum IdleMode {
    /// `IdleAction`.
    #[default]
    Combat,
    /// `LongIdleAction`.
    Long,
    /// `ChatAction`.
    Chat,
    /// `MenuIdleAction`.
    Menu,
}

/// `ControllerPlayerStateIdle`: ms idle out of combat before the long idle.
pub const LONG_IDLE_AFTER_MS: f32 = 2000.0;
/// `LongIdleAction` / `ChatAction` transition timer range (ms).
const FIDGET_WAIT_MS: (f32, f32) = (3000.0, 20000.0);

/// A character's animation state machine, the hot half of its components: what the per-frame passes
/// (`advance_animations`, `finish_actions`, `drive_characters`, the movers and the turn) read and write.
/// `#[repr(C)]` with the fields in the order the passes touch them: the first cache lines carry the flags,
/// timers, speeds and the pending "End"s, the playback channel and the once-per-cast state follow.
/// [`CharPose`] holds the pose and its derived bone frames, [`CharCold`] the clip table, the random stream
/// and the rarely touched requests.
#[repr(C)]
pub struct Character {
    pub state: CharState,
    pub playing: AnimType,
    /// What the character plays while [`CharState::Idle`]; any other state resets it to
    /// [`IdleMode::Combat`].
    pub idle: IdleMode,
    /// The idle mode whose cycle is playing (a change restarts the idle).
    pub idle_playing: IdleMode,
    pub scripted: AnimType,
    /// The playing clip's speed kind (`None`: no debuff slow scales it).
    pub speed_kind: Option<SpeedKind>,
    pub frozen: bool,
    /// The clip plays at a fixed caller speed ([`Self::move_rate`]), unaffected by profile speed changes.
    /// PORT: `Character::ForceSpeedUpdate` re-adjusts a playing move clip to `GetRunSpeed` until the
    /// mover's next `MoveTo`; the port keeps the mover's factor.
    pub fixed_speed: bool,
    /// The playing clip's `AllowInterrupt` callback crossed (`AttackAction::AnimationCallback`): a new or
    /// queued action may cancel its recovery. Cleared when a clip starts; an evade arms it at `StopJump`.
    pub allow_interrupt: bool,
    /// The evade's dash is up: skill / move requests are refused only while it is
    /// (`ControllerPlayerStateJumpToUseSkill::RequestSkillAction`). Cleared at the clip's `StopJump`.
    pub evade_warmup: bool,
    /// `Actor.fellFaceDown`: picks the get-up clip.
    pub fell_face_down: bool,
    pub is_player: bool,
    pub hand: HandState,
    /// The cast's animation without a special one (`gd_sim::skills::SkillClassInfo::anim`), its speed and kind.
    pub cast_type: AnimType,
    pub cast_kind: SpeedKind,
    /// The cast turns into its attack (`gd_sim::skills::SkillClassInfo::attack_turns`).
    pub cast_turns: bool,
    /// The move state whose own clip would not play (unreadable `.anm`) and the move clip played instead,
    /// until the state is entered again.
    pub move_fallback: Option<(CharState, AnimType)>,
    /// `ControllerPlayer.attackDelay`: the cancelled remainder (ms) of a swing / cast a move interrupted;
    /// a new skill use waits for it, so recovery-cancelling does not raise the attack speed.
    pub attack_delay: f32,
    /// The playing clip's record speed; with the caller speed it re-derives the channel rate.
    pub record_speed: f32,
    /// The transition timer of a long / chat idle: ms elapsed, ms due.
    pub idle_timer: (f32, f32),
    /// This frame's caller speed of the move clip (`Character::MoveTo` → `PlayAnimationIfAvailable`; a
    /// different factor re-plays the clip): `None` is the run speed; unit pace and a charge pass 1.0, a walk
    /// `walkSpeed` × the run speed, a warmed-up charge the warm-up run speed. Reset each frame by
    /// `finish_actions`.
    pub move_rate: Option<f32>,
    /// Debuff slows as time scales: run, attack, cast (1 = normal).
    pub slow: [f32; 3],
    /// World-space root-motion velocity of the last frame (m/s).
    pub root_velocity: Vec3,
    pub plays: u32,
    pub sent_play: u32,
    /// A weapon-pool proc's special animation (`skillSpecialAnimationName` of the picked skill): the
    /// [`CharState::Attack`] plays it instead of the plain clip, with its `RightHandHit` as the hit point.
    /// Cleared when the attack ends.
    pub swing_special: Option<&'static str>,
    pub anims: &'static AnimSet,
    pub body: Handle<Msh>,
    pub motion: MoveMotion,
    /// The clips' `End`s crossed since `finish_actions`, by the clip's animation type.
    pub pending: Vec<AnimType>,
    pub channel: AnimChannel,
    pub cast_after: u32,
    pub idle_ms: f32,
    pub record: Sym,
    pub cast_anim: Option<&'static str>,
    /// The `AttTurn*` slots an attack tries first ([`Character::begin_attack`]).
    pub turn_types: &'static [AnimType],
    pub cast_speed: f32,
    /// Run animation rate: the record's `characterRunSpeed` (`CharAttributeStore_Bio::Load`) at spawn,
    /// then the capped profile speed (`combat::sync_speeds`; `Character::MoveTo` plays at `GetRunSpeed`).
    pub run_speed: f32,
    /// The run speed's inputs to a skill warm-up (`gd_sim::actor::SpeedCap::warm`, set with [`Self::run_speed`]):
    /// [`gd_sim::actor::warm_run_speed`] re-evaluates `Character::GetRunSpeed` with the skill's run bonus.
    pub run_warm: [f32; 5],
    pub attack_speed: f32,
    pub spell_speed: f32,
    pub scale: f32,
    /// The record's `actorHeight` and [`Self::body`]'s bind-pose bounding-box centre (refreshed with the body):
    /// the terms of [`Self::center`].
    actor_height: f32,
    bbox_center: Vec3,
    /// A worn replacement look ([`Character::set_form`]); `body` and `anims` are the form's while on. Boxed: rare.
    form: Option<Box<FormLook>>,
    pub turn: crate::turning::Turn,
}
anvil_ecs::components!(Character);

/// A character's pose and what the pose derives: written by `advance_animations` for every playing clip,
/// read by the bodies, hit bounds, attach points and effects.
#[repr(C)]
pub struct CharPose {
    /// This frame's advance: the callback points crossed (until sent), the entity events (until gd-render
    /// clears them; refilled each advance, so a headless game does not accumulate them) and the root motion.
    /// First: the callback dispatch pass reads only its length.
    pub events: anim::ChannelEvents,
    pub pose: Pose,
    /// The body's bone frames in [`Self::pose`] (mesh space). PORT: refreshed lazily — the animation advance
    /// invalidates it ([`Self::mark_stale`]) and the first reader of the frame rebuilds it
    /// ([`Self::posed`]); a character nothing reads (off-screen in a crowd) never pays the absolute-pose
    /// walk. The lock keeps every reader immutable (parallel queries included).
    posed: anvil_platform::sync::Once<Vec<Coords>>,
    posed_spare: anvil_platform::sync::Mutex<Vec<Coords>>,
    /// The body's `BN_LToe` / `BN_RToe` bone indices (`GetFootCoords`), refreshed with the body.
    toes: [Option<u16>; 2],
}
anvil_ecs::components!(CharPose);

/// The parts of a character touched on a play, a request or a record change only.
pub struct CharCold {
    /// The set's clips by [`AnimSet::paths`] index, resolved on first play or when the background load lands;
    /// holding them keeps the weak anim cache from dropping them. Reset with the set ([`Character::set_anims`]).
    pub clips: Vec<Option<Handle<Animation>>>,
    pub rng: crate::rng::Rng,
    pub queued: Option<QueuedAction>,
}
anvil_ecs::components!(CharCold);

/// Freezes attacks at this fraction of their length (test hook, `GD_CHAR_HOLD`).
#[cfg(feature = "dev")]
pub struct AttackHold(pub f32);
#[cfg(feature = "dev")]
anvil_ecs::components!(AttackHold);

/// A new character's components.
pub type CharacterParts = (Character, CharPose, CharCold);

/// The ground speed (m/s at caller speed 1, world scale included) the root motion of the Run, Walk and
/// Charge slots carries: the mean over the slot's variants of root displacement over length × record speed.
/// Lets a mover have the clip's speed before the clip played a frame.
#[derive(Clone, Copy, Default)]
pub struct MoveMotion {
    pub set: usize,
    pub body: AssetId<Msh>,
    pub run: f32,
    pub walk: f32,
    pub charge: f32,
    scale: f32,
}

impl Character {
    /// `seed` seeds its animation picks.
    #[allow(
        clippy::too_many_arguments,
        reason = "flat scalar args beat a params struct on this path"
    )]
    pub fn new(
        rec: &Record,
        is_player: bool,
        hand: HandState,
        anims: &'static AnimSet,
        scale: f32,
        meshes: &Assets<Msh>,
        body: Handle<Msh>,
        state: CharState,
        seed: u64,
    ) -> CharacterParts {
        let mesh = mesh_of(meshes, &body);
        let character = Character {
            record: Sym::new(rec.name),
            is_player,
            hand,
            anims,
            channel: AnimChannel::default(),
            playing: AnimType::None,
            move_fallback: None,
            state,
            idle: IdleMode::Combat,
            idle_playing: IdleMode::Combat,
            idle_timer: (0.0, 0.0),
            idle_ms: 0.0,
            cast_anim: None,
            scripted: AnimType::None,
            cast_type: AnimType::SpellCast,
            cast_speed: 1.0,
            cast_kind: SpeedKind::Cast,
            cast_turns: false,
            swing_special: None,
            turn_types: &[],
            turn: crate::turning::Turn::from_record(rec),
            run_speed: rec.f32("characterRunSpeed").unwrap_or(1.0)
                * (1.0 + rec.f32("characterRunSpeedModifier").unwrap_or(0.0) / 100.0),
            run_warm: {
                let base = rec.f32("characterRunSpeed").unwrap_or(1.0);
                [
                    base,
                    rec.f32("characterRunSpeedModifier").unwrap_or(0.0),
                    100.0,
                    base,
                    0.0,
                ]
            },
            attack_speed: rec.f32("characterAttackSpeed").unwrap_or(1.0)
                * (1.0 + rec.f32("characterAttackSpeedModifier").unwrap_or(0.0) / 100.0),
            spell_speed: rec
                .f32("characterSpellCastSpeed")
                .filter(|s| *s > 0.0)
                .unwrap_or(1.0)
                * (1.0 + rec.f32("characterSpellCastSpeedModifier").unwrap_or(0.0) / 100.0),
            scale,
            actor_height: rec.f32("actorHeight").unwrap_or(0.0),
            bbox_center: bbox_center(mesh),
            body,
            root_velocity: Vec3::ZERO,
            slow: [1.0; 3],
            frozen: false,
            form: None,
            speed_kind: None,
            record_speed: 1.0,
            fixed_speed: false,
            move_rate: None,
            pending: Vec::new(),
            allow_interrupt: false,
            attack_delay: 0.0,
            evade_warmup: false,
            fell_face_down: false,
            motion: MoveMotion::default(),
            plays: 0,
            cast_after: 0,
            sent_play: 0,
        };
        let pose = CharPose {
            posed: anvil_platform::sync::Once::initialized(anim::pose_abs(mesh, &Pose::default())),
            pose: Pose::default(),
            events: anim::ChannelEvents::default(),
            posed_spare: anvil_platform::sync::Mutex::new(Vec::new()),
            toes: toe_bones(mesh),
        };
        let cold = CharCold {
            clips: anvil_platform::vec![None; anims.paths.len()],
            rng: crate::rng::Rng::with_seed(seed),
            queued: None,
        };
        (character, pose, cold)
    }
}

/// A replacement look: the engine's override slot 0 (`Character::SetOverrideMesh` /
/// `SetOverrideAnimations`). The own body and set are kept to come back to.
struct FormLook {
    mesh: String,
    records: FormRecords,
    own_body: Handle<Msh>,
    own_anims: &'static AnimSet,
}

/// The rest of a form's look (`Skill_Shapeshift::SetShapeshifted`): `replacementSounds`
/// (`Character::SetOverrideSounds`), `replacementFootsteps` (`SetOverrideFootsteps`) and `attackTrail`
/// (`SetUnarmedWeaponTrail`). Empty: none (the own entries apply).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct FormRecords {
    pub sounds: Option<gd_formats::sym::Sym>,
    pub footsteps: Option<gd_formats::sym::Sym>,
    pub trail: String,
}

impl Character {
    /// Wears `mesh` (`body`) with the animation set `anims` (`Character::SetOverrideMesh` /
    /// `SetOverrideAnimations`); the old animation's pending callbacks are dropped
    /// (`Actor::ClearAnimationCallbacks`) and the state's animation restarts. `None`: the own set plays.
    pub fn set_form(
        &mut self,
        (cold, pose): (&mut CharCold, &mut CharPose),
        meshes: &Assets<Msh>,
        mesh: &str,
        body: Handle<Msh>,
        anims: Option<&'static AnimSet>,
        records: FormRecords,
    ) {
        let (own_body, own_anims) = match self.form.take().map(Box::into_inner) {
            Some(f) => (f.own_body, f.own_anims),
            None => (self.body.clone(), self.anims),
        };
        self.set_anims(cold, anims.unwrap_or(own_anims));
        self.form = Some(Box::new(FormLook {
            mesh: mesh.to_owned(),
            records,
            own_body,
            own_anims,
        }));
        self.body = body;
        self.repose(pose, meshes);
        self.pending.clear();
        self.playing = AnimType::None;
    }

    /// New weapons (`EquipManager::GetHandState` changed): the hand state's animation set replaces the own one.
    /// A looping idle / run / walk clip restarts from the new set; any other playing clip finishes and the next one
    /// comes from the new set. A worn form keeps its set and gets the new own set back when it ends.
    pub fn rearm(&mut self, cold: &mut CharCold, hand: HandState, anims: &'static AnimSet) {
        if hand == self.hand {
            return;
        }
        self.hand = hand;
        match &mut self.form {
            Some(f) => f.own_anims = anims,
            None => {
                self.set_anims(cold, anims);
                if matches!(
                    self.state,
                    CharState::Idle | CharState::Run | CharState::Walk
                ) {
                    self.playing = AnimType::None;
                }
            }
        }
    }

    /// Takes the form off: the own body and set come back, and a cast in progress ends
    /// (`SetOverrideAnimations` restarts the run or idle animation).
    pub fn clear_form(
        &mut self,
        (cold, pose): (&mut CharCold, &mut CharPose),
        meshes: &Assets<Msh>,
    ) {
        let Some(f) = self.form.take().map(Box::into_inner) else {
            return;
        };
        self.body = f.own_body;
        self.repose(pose, meshes);
        self.set_anims(cold, f.own_anims);
        self.pending.clear();
        if self.state == CharState::Cast {
            self.state = CharState::Idle;
            self.cast_anim = None;
        }
        self.playing = AnimType::None;
    }

    /// The body mesh in `meshes`.
    pub fn mesh<'a>(&self, meshes: &'a Assets<Msh>) -> &'a Msh {
        mesh_of(meshes, &self.body)
    }

    /// The body changed: its bone frames, toes and bounding-box centre follow.
    pub fn repose(&mut self, pose: &mut CharPose, meshes: &Assets<Msh>) {
        let body = mesh_of(meshes, &self.body);
        pose.repose(body);
        self.bbox_center = bbox_center(body);
    }

    /// The centre of mass in the character's own frame (`Actor::GetCenterOfMass`): half the scaled actor height
    /// up for a player, else the body's bind-pose bounding-box centre.
    pub fn center(&self) -> Vec3 {
        if self.is_player {
            Vec3::Y * (self.actor_height * self.scale * 0.5)
        } else {
            self.bbox_center
        }
    }

    pub fn form_mesh(&self) -> Option<&str> {
        self.form.as_ref().map(|f| f.mesh.as_str())
    }

    pub fn form_records(&self) -> Option<&FormRecords> {
        self.form.as_ref().map(|f| &f.records)
    }

    /// Plays the Transform slot once as a cast (`Skill::StartNormalAnimation`, type 49 at the spell-cast
    /// speed, right after the swap).
    pub fn play_transform(&mut self) {
        self.cast_anim = None;
        self.cast_type = AnimType::Transform;
        self.cast_speed = self.spell_speed;
        self.cast_kind = SpeedKind::Cast;
        self.state = CharState::Cast;
        self.playing = AnimType::None;
    }

    /// Wears the animation set `set`: its clips resolve anew.
    fn set_anims(&mut self, cold: &mut CharCold, set: &'static AnimSet) {
        cold.clips.clear();
        cold.clips.resize(set.paths.len(), None);
        self.anims = set;
    }
}

impl CharPose {
    /// The bone frames of the body mesh `body` in the pose.
    pub fn posed(&self, body: &Msh) -> &[Coords] {
        self.posed.call_once(|| {
            let mut abs = core::mem::take(&mut *self.posed_spare.lock());
            anim::pose_abs_into(body, &self.pose, &mut abs);
            abs
        })
    }

    /// The attach point `name` of `body` in its pose, in model space (`Actor::GetAttachPointCoords`).
    pub fn posed_point(&self, body: &Msh, name: &str) -> Option<Vec3> {
        let p = body.attach_point(name)?;
        Some(Vec3::from(p.coords_in(self.posed(body)).origin))
    }

    /// Marks the bone frames behind the pose: the next [`Self::posed`] / [`Self::posed_point`] rebuilds them.
    pub fn mark_stale(&mut self) {
        if let Some(abs) = self.posed.get_mut() {
            *self.posed_spare.get_mut() = core::mem::take(abs);
            self.posed = Default::default();
        }
    }

    /// The body mesh changed to `body`: the frames are rebuilt at once.
    fn repose(&mut self, body: &Msh) {
        let mut abs = self
            .posed
            .get_mut()
            .map(core::mem::take)
            .unwrap_or_default();
        anim::pose_abs_into(body, &self.pose, &mut abs);
        self.posed = anvil_platform::sync::Once::initialized(abs);
        self.toes = toe_bones(body);
    }

    pub fn toe(&self, left: bool) -> Option<usize> {
        self.toes[usize::from(!left)].map(usize::from)
    }
}

/// The mesh `body` names in `meshes`: a held handle always names a stored mesh.
pub fn mesh_of<'a>(meshes: &'a Assets<Msh>, body: &Handle<Msh>) -> &'a Msh {
    meshes.get(body).expect("a held body is stored")
}

/// The centre of `body`'s bind-pose bounding box, the origin without one.
fn bbox_center(body: &Msh) -> Vec3 {
    body.bounding_box.map_or(Vec3::ZERO, |(min, max)| {
        (Vec3::from(min) + Vec3::from(max)) * 0.5
    })
}

/// `BN_LToe` and `BN_RToe` (case-insensitive) in `body`'s bones.
fn toe_bones(body: &Msh) -> [Option<u16>; 2] {
    let find = |name: &str| {
        body.bones
            .iter()
            .position(|b| b.name.eq_ignore_ascii_case(name))
            .map(|i| i as u16)
    };
    [find("BN_LToe"), find("BN_RToe")]
}

/// A character record's animation set (`charAnimationTableName`, else the record) for a hand state.
pub fn anim_set_for(data: &GameData, rec: &Record, hand: HandState) -> &'static AnimSet {
    let table = rec
        .str("charAnimationTableName")
        .and_then(|t| data.db.get(t));
    anim_set_of(data, table.unwrap_or(rec), hand)
}

/// The set of the animation-table record `table` for `hand`: loaded once per mount, then shared by every
/// character of the record.
pub fn anim_set_of(data: &GameData, table: &Record, hand: HandState) -> &'static AnimSet {
    let mut sets = data.anim_sets.lock();
    sets.entry((table.name, hand))
        .or_insert_with(|| Box::leak(Box::new(AnimSet::load(table, hand, |p| data.vfs.exists(p)))))
}

/// The clip of `e` among a character's resolved `clips`, parsed through `cache` the first time.
pub fn resolve_clip(
    clips: &mut [Option<Handle<Animation>>],
    data: &GameData,
    cache: &mut AnimCache,
    e: &anim::AnimEntry,
) -> Option<Handle<Animation>> {
    let slot = &mut clips[e.clip as usize];
    if slot.is_none() {
        *slot = cache.anim(data, e.path);
    }
    slot.clone()
}

/// The animation state of a character of `record` (`rec`) with body mesh `body`, for the hand state of
/// its weapons (`EquipManager::GetHandState`). It starts idle.
#[allow(
    clippy::too_many_arguments,
    reason = "flat scalar args beat a params struct on this path"
)]
pub fn character_for(
    data: &GameData,
    rec: &Record,
    meshes: &Assets<Msh>,
    body: Handle<Msh>,
    right: Option<WeaponType>,
    left: Option<WeaponType>,
    is_player: bool,
    scale: f32,
    seed: u64,
) -> CharacterParts {
    let hand = HandState::from_weapons(right, left);
    let set = anim_set_for(data, rec, hand);
    Character::new(
        rec,
        is_player,
        hand,
        set,
        scale,
        meshes,
        body,
        CharState::Idle,
        seed,
    )
}

impl Character {
    pub fn time_scale(&self) -> f32 {
        if self.frozen {
            return 0.0;
        }
        match self.speed_kind {
            Some(SpeedKind::Run) => self.slow[0],
            Some(SpeedKind::Attack) => self.slow[1],
            Some(SpeedKind::Cast) => self.slow[2],
            None => 1.0,
        }
    }

    /// `Character::ForceSpeedUpdate` → `AnimationSet::AdjustAnimation`: the playing clip's rate follows a
    /// changed profile speed in place (caller speed × record speed).
    pub fn force_speed_update(&mut self) {
        let Some(kind) = self.speed_kind else {
            return;
        };
        if self.fixed_speed {
            return;
        }
        let caller = match kind {
            SpeedKind::Run => self.run_speed,
            SpeedKind::Attack => self.attack_speed,
            SpeedKind::Cast => self.spell_speed,
        };
        if let Some(cur) = &mut self.channel.current {
            cur.speed = caller * self.record_speed;
        }
    }

    /// Whether a new action may start now (`CheckAction` permission 0 / 4): idle or moving, or the
    /// playing action's `AllowInterrupt` crossed (an evade: its dash over).
    pub fn can_act(&self) -> bool {
        match self.state {
            CharState::Attack | CharState::Cast => self.allow_interrupt,
            CharState::Evade => !self.evade_warmup && self.allow_interrupt,
            CharState::Death
            | CharState::Stunned
            | CharState::TakeHit
            | CharState::KnockedDown
            | CharState::GettingUp => false,
            _ => true,
        }
    }

    /// The playing clip's remaining real ms (`AnimChannel::GetRemainingAnimationTime`: (frame count ÷ fps ×
    /// 1000 − clip time) ÷ channel speed): the attack-delay a move's recovery cancel carries
    /// (`AttackAction::QueryActionPermission`). A held clip leaves none.
    pub fn remaining_ms(&self) -> f32 {
        self.channel.current.as_ref().map_or(0.0, |c| {
            let fps = c.frame_rate as f32;
            let rate = c.speed * self.time_scale();
            if fps <= 0.0 || rate <= 0.0 {
                return 0.0;
            }
            let len = c.num_frames as f32 * 1000.0 / fps;
            (len - c.time_ms).max(0.0) / rate
        })
    }

    /// Starts casting a skill of class `class` (`gd_sim::skills::skill_class`) with the special animation
    /// `special`. False for classes that do not animate.
    pub fn start_cast(
        &mut self,
        class: &gd_sim::skills::SkillClassInfo,
        special: Option<&'static str>,
    ) -> bool {
        let Some((ty, weapon)) = class.anim else {
            return false;
        };
        self.cast_anim = special;
        self.cast_type = ty;
        self.cast_turns = class.attack_turns;
        self.turn_types = &[];
        self.cast_speed = if weapon {
            self.attack_speed
        } else {
            self.spell_speed
        };
        self.cast_kind = if weapon {
            SpeedKind::Attack
        } else {
            SpeedKind::Cast
        };
        self.state = CharState::Cast;
        self.cast_after = self.plays;
        // Restart even when the same type is already playing.
        self.playing = AnimType::None;
        true
    }

    /// Whether this frame's callbacks come from a clip started after the current cast began; only those
    /// fire its pending cast. The ended action's "End" belongs to the old clip even when a new cast started
    /// on it the same frame.
    pub fn callbacks_after_cast(&self) -> bool {
        self.sent_play > self.cast_after
    }

    /// A cast started at `point` on `target` (`tf`: the facing before any turn): `AttackAction::Execute`
    /// turns the character to it, and a turning weapon class picks its `AttTurn*` clip from the angle.
    pub fn begin_cast(&mut self, tf: &Transform, target: Option<(Entity, Vec3)>, point: Vec3) {
        let turns = self.cast_turns;
        self.begin_attack(tf, target, point, turns);
    }

    pub fn begin_swing(&mut self, tf: &Transform, target: Option<(Entity, Vec3)>, point: Vec3) {
        self.begin_attack(tf, target, point, true);
    }

    /// A channelled skill starts ([`CharState::Channel2`] for `second`): the pair's `*Start` clip once, then
    /// its loop until [`Character::end_channel`]. At the spell-cast speed.
    pub fn begin_channel(&mut self, second: bool) {
        self.state = if second {
            CharState::Channel2
        } else {
            CharState::Channel
        };
        // Restart even when the same pair is already playing.
        self.playing = AnimType::None;
    }

    /// A whirlwind starts: `SpinStart` once, then `Spin` at the attack speed until
    /// [`Character::end_channel`].
    pub fn begin_spin(&mut self) {
        self.state = CharState::Spin;
        self.playing = AnimType::None;
    }

    /// The channel / whirlwind is over: back to idle (the loop's "End" only wraps).
    pub fn end_channel(&mut self) {
        if matches!(
            self.state,
            CharState::Channel | CharState::Channel2 | CharState::Spin
        ) {
            self.state = CharState::Idle;
            self.playing = AnimType::None;
        }
    }

    pub fn begin_attack(
        &mut self,
        tf: &Transform,
        target: Option<(Entity, Vec3)>,
        point: Vec3,
        turns: bool,
    ) {
        self.turn.attack(target.map(|t| t.0), point);
        let at = target.map_or(point, |t| t.1);
        let yaw = crate::turning::yaw(tf.rotation);
        self.turn_types = match anim::attack_turn_angle(yaw, (at - tf.translation).to_array()) {
            Some((angle, right)) if turns => anim::attack_turn(self.is_player, angle, right),
            _ => &[],
        };
    }

    pub fn play_first(
        &mut self,
        cold: &mut CharCold,
        data: &GameData,
        cache: &mut AnimCache,
        types: &[AnimType],
        speed: f32,
        kind: Option<SpeedKind>,
    ) -> bool {
        types
            .iter()
            .any(|t| self.play(cold, data, cache, *t, speed, kind, false))
    }

    /// `face_down`: how the body fell.
    pub fn knock_down(&mut self, face_down: bool) {
        self.fell_face_down = face_down;
        self.state = CharState::KnockedDown;
        self.cast_anim = None;
        self.playing = AnimType::None;
    }

    pub fn get_up(&mut self) {
        self.state = CharState::GettingUp;
        self.playing = AnimType::None;
    }

    /// The world ground speed (m/s) the move `state`'s slot carries at caller speed 1; 0 before it is
    /// derived, without the slot, or for a non-move state.
    pub fn move_motion(&self, state: CharState) -> f32 {
        let m = &self.motion;
        let v = match state {
            CharState::Run => m.run,
            CharState::Walk => m.walk,
            CharState::Charge => m.charge,
            _ => 0.0,
        };
        v * m.scale
    }

    /// The caller speed the move `state`'s clip plays at this frame and whether it is fixed.
    pub fn move_caller(&self, state: CharState) -> (f32, bool) {
        match (self.move_rate, state) {
            (Some(r), _) => (r, true),
            (None, CharState::Charge) => (1.0, true),
            (None, _) => (self.run_speed, false),
        }
    }

    /// The caller speed of the playing move clip, if it is the state's own clip: what its root motion was
    /// produced at.
    pub fn move_clip_rate(&self) -> Option<f32> {
        if !matches!(
            self.state,
            CharState::Run | CharState::Walk | CharState::Charge
        ) || !self.plays_own_clip()
            || self.record_speed <= 0.0
        {
            return None;
        }
        let cur = self.channel.current.as_ref()?;
        Some(cur.speed / self.record_speed)
    }

    pub fn plays_own_clip(&self) -> bool {
        // A held scripted clip stays its own past the "End".
        if self.state == CharState::ScriptedHold {
            return self.playing == self.scripted;
        }
        wanted_type(self.state, self.anims).contains(&self.playing)
            || self.move_fallback == Some((self.state, self.playing))
    }

    /// Sets the world scale of the move motion; whether [`Self::derive_motion`] already ran for the current
    /// animation set and body.
    pub fn motion_ready(&mut self, scale: f32) -> bool {
        self.motion.scale = scale;
        self.motion.set == core::ptr::from_ref(self.anims) as usize
            && self.motion.body == self.body.id()
    }

    pub fn derive_motion(
        &mut self,
        cold: &mut CharCold,
        data: &GameData,
        cache: &mut AnimCache,
        meshes: &Assets<Msh>,
    ) {
        let set = core::ptr::from_ref(self.anims) as usize;
        let body = self.body.id();
        let scale = self.motion.scale;
        let mesh = mesh_of(meshes, &self.body);
        let root = anim::root_motion_bone(mesh).unwrap_or("");
        let mut slot_speed = |ty: AnimType, cache: &mut AnimCache| -> f32 {
            let entries = &self.anims.slot(ty).entries;
            if entries.is_empty() {
                return 0.0;
            }
            let sum: f32 = entries
                .iter()
                .map(|e| {
                    let Some(h) = resolve_clip(&mut cold.clips, data, cache, e) else {
                        return 0.0;
                    };
                    let a = cache.store.get(&h).expect("a held clip is stored");
                    let (n, fps) = (a.num_frames as f32, a.frame_rate as f32);
                    let track = a.tracks.iter().find(|t| t.bone.eq_ignore_ascii_case(root));
                    match track.and_then(|t| Some((t.keys.first()?, t.keys.last()?))) {
                        Some((k0, k1)) if n > 1.0 && fps > 0.0 => {
                            let secs = (n - 1.0) / fps;
                            let v = [0, 1, 2]
                                .map(|i| (k1.translation[i] - k0.translation[i]) / secs * e.speed);
                            let o = anim::root_velocity_object(mesh, v, 1.0);
                            (o[0] * o[0] + o[2] * o[2]).sqrt()
                        }
                        _ => 0.0,
                    }
                })
                .sum();
            sum / entries.len() as f32
        };
        let run = slot_speed(AnimType::Run, cache);
        let walk = slot_speed(AnimType::Walk, cache);
        let charge = slot_speed(AnimType::Charge, cache);
        self.motion = MoveMotion {
            set,
            body,
            run: if run > 0.0 { run } else { walk },
            walk: if walk > 0.0 { walk } else { run },
            charge,
            scale,
        };
    }

    /// `AnimationSet::PlayAnimationIfAvailable` for `ScriptableAction_ControllerState::Execute`: plays the
    /// slot once if the set has it. PORT: a dead character ignores it (the engine does not check).
    pub fn play_scripted(&mut self, ty: AnimType) -> bool {
        self.play_scripted_with(ty, false)
    }

    /// `hold` (`PlayAnimation`'s arg) keeps the pose past the clip's end.
    pub fn play_scripted_with(&mut self, ty: AnimType, hold: bool) -> bool {
        if ty == AnimType::None || self.state == CharState::Death || !self.anims.has(ty) {
            return false;
        }
        self.state = if hold {
            CharState::ScriptedHold
        } else {
            CharState::Scripted
        };
        self.scripted = ty;
        // Restart even when the same type is already playing.
        self.playing = AnimType::None;
        true
    }

    /// Plays a slot: weighted variant pick, channel speed = caller speed × record speed, engine blend
    /// rules. `kind`: the profile speed the clip runs at (`None`: none).
    #[allow(
        clippy::too_many_arguments,
        reason = "flat scalar args beat a params struct on this path"
    )]
    pub fn play(
        &mut self,
        cold: &mut CharCold,
        data: &GameData,
        cache: &mut AnimCache,
        ty: AnimType,
        caller_speed: f32,
        kind: Option<SpeedKind>,
        looped: bool,
    ) -> bool {
        let r = cold.rng.f32();
        let Some(e) = self.anims.pick(ty, r) else {
            return false;
        };
        let Some(anim) = resolve_clip(&mut cold.clips, data, cache, e) else {
            return false;
        };
        let record_speed = e.speed;
        let slot_ms = self.anims.slot(ty).blend_ms;
        self.launch(
            &cache.store,
            anim,
            ty,
            looped,
            (caller_speed, record_speed),
            slot_ms,
            kind,
        );
        true
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "flat scalar args beat a params struct on this path"
    )]
    fn launch(
        &mut self,
        anims: &Assets<Animation>,
        anim: Handle<Animation>,
        ty: AnimType,
        looped: bool,
        (caller_speed, record_speed): (f32, f32),
        slot_ms: f32,
        kind: Option<SpeedKind>,
    ) {
        let blend = anim::blend_ms(self.playing, ty, slot_ms, self.is_player);
        self.channel
            .play(anims, anim, looped, caller_speed * record_speed, blend);
        self.plays = self.plays.wrapping_add(1);
        self.playing = ty;
        self.speed_kind = kind;
        self.record_speed = record_speed;
        self.fixed_speed = false;
        self.allow_interrupt = false;
    }

    pub fn play_special(
        &mut self,
        cold: &mut CharCold,
        data: &GameData,
        cache: &mut AnimCache,
        caller_speed: f32,
    ) -> bool {
        let Some(name) = self.cast_anim else {
            return false;
        };
        self.play_special_named(cold, data, cache, name, caller_speed, self.cast_kind)
    }

    /// A special animation by reference name (`AnimSet::specials`), once at `caller_speed` × record speed.
    pub fn play_special_named(
        &mut self,
        cold: &mut CharCold,
        data: &GameData,
        cache: &mut AnimCache,
        name: &str,
        caller_speed: f32,
        kind: SpeedKind,
    ) -> bool {
        let r = cold.rng.f32();
        let Some(e) = self
            .anims
            .specials
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .and_then(|(_, slot)| slot.pick(r))
        else {
            return false;
        };
        let Some(anim) = resolve_clip(&mut cold.clips, data, cache, e) else {
            return false;
        };
        let record_speed = e.speed;
        self.launch(
            &cache.store,
            anim,
            AnimType::Special,
            false,
            (caller_speed, record_speed),
            200.0,
            Some(kind),
        );
        true
    }

    pub fn enter_state(&mut self, cold: &mut CharCold, data: &GameData, cache: &mut AnimCache) {
        self.move_fallback = None;
        let ok = match self.state {
            CharState::Idle => {
                self.idle_playing = self.idle;
                let first = match self.idle {
                    IdleMode::Combat => false,
                    IdleMode::Long => {
                        self.play(
                            cold,
                            data,
                            cache,
                            AnimType::IdleTransition,
                            1.0,
                            None,
                            false,
                        ) || self.play_long_idle(cold, data, cache)
                    }
                    IdleMode::Chat => {
                        self.play(cold, data, cache, AnimType::Chat, 1.0, None, false)
                            || self.play(cold, data, cache, AnimType::Fidget, 1.0, None, false)
                            || self.play_long_idle(cold, data, cache)
                    }
                    IdleMode::Menu => self.play_menu_idle(cold, data, cache),
                };
                first
                    || self.play(cold, data, cache, AnimType::AttackIdle, 1.0, None, true)
                    || self.play(cold, data, cache, AnimType::LongIdle, 1.0, None, true)
            }
            CharState::Run | CharState::Walk => {
                let (s, fixed) = self.move_caller(self.state);
                let kind = Some(SpeedKind::Run);
                let (a, b) = if self.state == CharState::Run {
                    (AnimType::Run, AnimType::Walk)
                } else {
                    (AnimType::Walk, AnimType::Run)
                };
                let own = self.play(cold, data, cache, a, s, kind, true);
                let ok = own || self.play(cold, data, cache, b, s, kind, true);
                // The other clip stands in when the own one would not play (an unreadable `.anm`).
                if ok && !own {
                    self.move_fallback = Some((self.state, b));
                }
                self.fixed_speed = ok && fixed;
                ok
            }
            // `Character::MoveTo`: `PlayAnimationIfAvailable`, no fallback. The run slow scales it.
            CharState::Charge => {
                let (s, fixed) = self.move_caller(CharState::Charge);
                let ok = self.play(
                    cold,
                    data,
                    cache,
                    AnimType::Charge,
                    s,
                    Some(SpeedKind::Run),
                    true,
                );
                self.fixed_speed = ok && fixed;
                ok
            }
            // A weapon-pool proc plays the picked skill's special animation (no turn); else the plain
            // swing (`SkillActivatedWeapon::StartAction`), the turn clip first.
            CharState::Attack => {
                let s = self.attack_speed;
                let kind = Some(SpeedKind::Attack);
                let name = self.swing_special;
                match name {
                    Some(name) => {
                        self.play_special_named(cold, data, cache, name, s, SpeedKind::Attack)
                            || self.play(cold, data, cache, AnimType::Attack, s, kind, false)
                    }
                    None => {
                        let turns = self.turn_types;
                        self.play_first(cold, data, cache, turns, s, kind)
                            || self.play(cold, data, cache, AnimType::Attack, s, kind, false)
                    }
                }
            }
            // `Skill::StartAction`: the special animation, else the class's type (turn clip first);
            // SpellCast/Attack only as a creature fallback. PORT: a player's missing turn clip falls back to
            // the type (the engine's attack fails; no stock table lacks one).
            CharState::Cast => {
                let (s, ty, kind) = (self.cast_speed, self.cast_type, Some(self.cast_kind));
                let turns = if self.cast_turns {
                    self.turn_types
                } else {
                    &[]
                };
                self.play_special(cold, data, cache, s)
                    || self.play_first(cold, data, cache, turns, s, kind)
                    || self.play(cold, data, cache, ty, s, kind, false)
                    || self.play(cold, data, cache, AnimType::SpellCast, s, kind, false)
                    || self.play(cold, data, cache, AnimType::Attack, s, kind, false)
            }
            // The `*Start` clip once, its "End" starts the loop; no start clip: the loop at once.
            CharState::Channel => {
                let s = self.spell_speed;
                let kind = Some(SpeedKind::Cast);
                self.play(cold, data, cache, AnimType::ChannelStart, s, kind, false)
                    || self.play(cold, data, cache, AnimType::Channel, s, kind, true)
            }
            CharState::Channel2 => {
                let s = self.spell_speed;
                let kind = Some(SpeedKind::Cast);
                self.play(cold, data, cache, AnimType::Channel2Start, s, kind, false)
                    || self.play(cold, data, cache, AnimType::Channel2, s, kind, true)
            }
            CharState::Spin => {
                let s = self.attack_speed;
                let kind = Some(SpeedKind::Attack);
                self.play(cold, data, cache, AnimType::SpinStart, s, kind, false)
                    || self.play(cold, data, cache, AnimType::Spin, s, kind, true)
            }
            CharState::Stunned => {
                self.play(cold, data, cache, AnimType::Stun, 1.0, None, true)
                    || self.play(cold, data, cache, AnimType::AttackIdle, 1.0, None, true)
            }
            CharState::TakeHit => self.play(cold, data, cache, AnimType::TakeHit, 1.0, None, false),
            CharState::Pickup => self.play(cold, data, cache, AnimType::Pickup, 1.0, None, false),
            CharState::Death => self.play(cold, data, cache, AnimType::Die, 1.0, None, false),
            // The evade action's playback rate is not traced.
            CharState::Evade => self.play(cold, data, cache, AnimType::Evade, 1.0, None, false),
            // `ControllerMonsterStateFlee::OnBegin`: `PlayAnimationAction` (type 37, speed 1.0).
            CharState::Roar => self.play(cold, data, cache, AnimType::Flee, 1.0, None, false),
            CharState::Alert => self.play(cold, data, cache, AnimType::Alert, 1.0, None, false),
            CharState::KnockedDown | CharState::GettingUp => {
                let ty = if self.fell_face_down {
                    AnimType::GetUpFaceDown
                } else {
                    AnimType::GetUpFaceUp
                };
                let down = self.state == CharState::KnockedDown;
                self.play(
                    cold,
                    data,
                    cache,
                    ty,
                    if down { 0.0 } else { 1.0 },
                    None,
                    false,
                ) || (down
                    && (self.play(cold, data, cache, AnimType::Stun, 1.0, None, true)
                        || self.play(cold, data, cache, AnimType::AttackIdle, 1.0, None, true)))
            }
            CharState::Scripted | CharState::ScriptedHold => {
                let ty = self.scripted;
                self.play(cold, data, cache, ty, 1.0, None, false)
            }
        };
        if ok && self.state == CharState::Attack && self.playing != AnimType::Attack {
            debug!(self.record, ": swing turns: ", self.playing.name());
        }
        if ok && self.state == CharState::Cast {
            debug!(self.record, ": cast -> ", self.playing.name());
        }
        if !ok && self.state == CharState::Evade {
            warn!(self.record, ": no evade animation");
            self.state = CharState::Idle;
            return;
        }
        if !ok && matches!(self.state, CharState::Scripted | CharState::ScriptedHold) {
            self.state = CharState::Idle;
            return;
        }
        if !ok
            && matches!(
                self.state,
                CharState::Channel
                    | CharState::Channel2
                    | CharState::Spin
                    | CharState::TakeHit
                    | CharState::Pickup
                    | CharState::GettingUp
            )
        {
            // No "End" would leave it: over at once.
            self.state = CharState::Idle;
            return;
        }
        if !ok && matches!(self.state, CharState::Roar | CharState::Alert) {
            self.state = CharState::Idle;
            return;
        }
        if !ok && matches!(self.state, CharState::Attack | CharState::Cast) {
            // No "End" would ever leave the state: over at once. The engine's skill action without an
            // animation: `SkillActivatedSpell::StartAction` gets false from the action
            // state's start, `SkillManager::StartSkill` logs "Animation failed to start" and returns false, so the
            // skill does not begin and the character stays as it was.
            warn!(self.record, ": no animation for state ", self.state as u8);
            self.state = CharState::Idle;
            self.cast_anim = None;
            return;
        }
        if !ok {
            // A record with no idle clip at all (e.g. the Crucible turrets) stands still in its pose.
            if self.state == CharState::Idle {
                debug!(self.record, ": no idle animation");
            } else {
                warn!(self.record, ": no animation for state ", self.state as u8);
            }
            // Mark the state as entered so it is not retried every frame.
            self.playing = wanted_type(self.state, self.anims)[0];
        }
    }
}

impl Character {
    pub fn play_long_idle(
        &mut self,
        cold: &mut CharCold,
        data: &GameData,
        cache: &mut AnimCache,
    ) -> bool {
        self.reset_transition_timer(cold);
        self.play(cold, data, cache, AnimType::LongIdle, 1.0, None, true)
    }

    pub fn play_menu_idle(
        &mut self,
        cold: &mut CharCold,
        data: &GameData,
        cache: &mut AnimCache,
    ) -> bool {
        self.reset_transition_timer(cold);
        self.play(cold, data, cache, AnimType::MenuIdle, 1.0, None, true)
    }

    pub fn reset_transition_timer(&mut self, cold: &mut CharCold) {
        let (lo, hi) = FIDGET_WAIT_MS;
        self.idle_timer = (0.0, lo + cold.rng.f32() * (hi - lo));
    }

    /// An idle animation's "End": the idle action's `AnimationCallback`.
    pub fn idle_end(
        &mut self,
        cold: &mut CharCold,
        data: &GameData,
        cache: &mut AnimCache,
        t: AnimType,
    ) {
        match (self.idle_playing, t) {
            (IdleMode::Combat, AnimType::AttackIdle) => {
                self.play(cold, data, cache, AnimType::AttackIdle, 1.0, None, true);
            }
            (
                IdleMode::Long | IdleMode::Chat,
                AnimType::IdleTransition | AnimType::Fidget | AnimType::Chat,
            ) => {
                if !self.play_long_idle(cold, data, cache) {
                    self.play(cold, data, cache, AnimType::AttackIdle, 1.0, None, true);
                }
            }
            (IdleMode::Long, AnimType::LongIdle) if self.idle_timer.0 >= self.idle_timer.1 => {
                if !self.play(cold, data, cache, AnimType::Fidget, 1.0, None, false) {
                    self.play_long_idle(cold, data, cache);
                }
            }
            (IdleMode::Chat, AnimType::LongIdle) => {
                self.play(cold, data, cache, AnimType::Fidget, 1.0, None, false);
            }
            // `MenuIdleAction::AnimationCallback`.
            (IdleMode::Menu, AnimType::MenuIdle) if self.idle_timer.0 >= self.idle_timer.1 => {
                if !self.play(cold, data, cache, AnimType::MenuFidget, 1.0, None, false) {
                    self.reset_transition_timer(cold);
                }
            }
            (IdleMode::Menu, AnimType::MenuFidget) => {
                self.play_menu_idle(cold, data, cache);
            }
            _ => {}
        }
    }
}

/// The clips that are `s`'s own animation. A move state's other move clip counts only when `anims` lacks
/// its own slot: a Run → Walk switch must start the Walk clip.
fn wanted_type(s: CharState, anims: &AnimSet) -> &'static [AnimType] {
    match s {
        CharState::Idle => &[
            AnimType::AttackIdle,
            AnimType::LongIdle,
            AnimType::IdleTransition,
            AnimType::Fidget,
            AnimType::Chat,
            AnimType::MenuIdle,
            AnimType::MenuFidget,
        ],
        CharState::Run if anims.has(AnimType::Run) => &[AnimType::Run],
        CharState::Run => &[AnimType::Walk],
        CharState::Walk if anims.has(AnimType::Walk) => &[AnimType::Walk],
        CharState::Walk => &[AnimType::Run],
        CharState::Charge => &[AnimType::Charge],
        CharState::Attack => &[
            AnimType::Attack,
            AnimType::AttTurnRight90,
            AnimType::AttTurnLeft90,
            AnimType::AttTurnRight180,
            AnimType::AttTurnLeft180,
        ],
        CharState::Cast => &[
            AnimType::Special,
            AnimType::AttTurnRight90,
            AnimType::AttTurnLeft90,
            AnimType::AttTurnRight180,
            AnimType::AttTurnLeft180,
            AnimType::BuffSelf,
            AnimType::BuffOther,
            AnimType::SpellCast,
            AnimType::Attack,
            AnimType::Kick,
            AnimType::Transform,
        ],
        CharState::Channel => &[AnimType::ChannelStart, AnimType::Channel],
        CharState::Channel2 => &[AnimType::Channel2Start, AnimType::Channel2],
        CharState::Spin => &[AnimType::SpinStart, AnimType::Spin],
        CharState::Stunned => &[AnimType::Stun, AnimType::AttackIdle],
        CharState::TakeHit => &[AnimType::TakeHit],
        CharState::Pickup => &[AnimType::Pickup],
        CharState::Death => &[AnimType::Die],
        // Only Evade: its jump callbacks drive the evade, so a playing Run must not count.
        CharState::Evade => &[AnimType::Evade],
        CharState::Roar => &[AnimType::Flee],
        CharState::Alert => &[AnimType::Alert],
        CharState::KnockedDown => &[
            AnimType::GetUpFaceDown,
            AnimType::GetUpFaceUp,
            AnimType::Stun,
            AnimType::AttackIdle,
        ],
        CharState::GettingUp => &[AnimType::GetUpFaceDown, AnimType::GetUpFaceUp],
        CharState::Scripted | CharState::ScriptedHold => &[],
    }
}

/// `Animate` advances the animations and dispatches their callbacks before the gameplay readers (hit point
/// → damage in one tick); `Drive` runs after the frame's requesters.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum CharacterStage {
    Drive,
    Animate,
}
anvil_ecs::system_sets!(CharacterStage { Drive, Animate });

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum DollView {
    Character,
    Illusionist,
    /// The main menu's selected character: not a view but a body standing in the menu's 3D scene (the record's
    /// place, scale and rotation; the world's layers, lights and shadows).
    Menu,
}

impl DollView {
    pub fn name(self) -> &'static str {
        match self {
            DollView::Character => "Character",
            DollView::Illusionist => "Illusionist",
            DollView::Menu => "Menu",
        }
    }

    pub fn layer(self) -> usize {
        match self {
            DollView::Character => 21,
            DollView::Illusionist => 22,
            DollView::Menu => 23,
        }
    }

    pub fn origin(self) -> Vec3 {
        match self {
            DollView::Character => Vec3::new(-20000.0, 3000.0, -20000.0),
            DollView::Illusionist => Vec3::new(-20200.0, 3000.0, -20000.0),
            DollView::Menu => Vec3::new(-20400.0, 3000.0, -20000.0),
        }
    }
}

pub struct DollBody(pub DollView);
anvil_ecs::components!(DollBody);
