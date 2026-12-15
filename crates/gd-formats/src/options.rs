//! The game's settings files: `options.txt` ([`Options`]) and `keybindings.txt` /
//! `alternate_keybindings.txt` ([`parse_keybindings`]).
//!
//! Engine.dll `Options::Options`: the option table
//! (name → index in the bool / int / float / quality / vector / string
//! arrays, [`Opt`]) and the defaults. The constructor fills the arrays
//! first — floats all 0.5, ints all 1, int2 all (0, 0), qualities all 1
//! (Medium; the enum is 0 Low, 1 Medium, 2 High, 3 Very High, 4 Ultra), bools
//! a 77-bit `vector<bool>` resized with `true` (`Options::ResizeBools` →
//! `resize(77, true)`) — then writes single entries: the six volumes 1.0,
//! corpse persistence 0.5, inactive update rate 0.0, auto loot radius 0.5,
//! network MTU 1400, anti-aliasing / anisotropic filtering / max resource
//! threads 1, screen mode / device / colorblind / sound device / capture
//! device / main menu / movement type 0, speaker type 1, and clears or sets
//! single bool bits (a bool it does not touch stays on; `rockOn` is cleared,
//! `blood` is int 4, left at the fill's 1). So map zoom, brightness, contrast,
//! gamma and UI scale are 0.5, resolution (0, 0), and all seven qualities
//! Medium, straight from the fills.
//! PORT: `showFPS` (default off) and `maxFPS` (default 0, uncapped) are the port's own options — the FPS overlay
//! and the frame limiter; the engine's table has neither.
//! PORT: `mapZoom` is stored as the engine's 0.5; the local map reads it in
//! its own 40..135 zoom units. The Default button's per-group overrides
//! (`Options::SetToDefaults`: corpse persistence 0.0 on Gameplay, music
//! volume 0.6 on Audio) are not part of these factory defaults.
//!
//! `options.txt` lines are `name = value`, names padded to 26 columns, bools `true` / `false`, vectors as two
//! numbers, strings quoted. [`Opt`] holds every option the engine's constructor sets (including some the port
//! does not act on, e.g. `networkAdapter`, `UPnPEnable`); every other line of a read file (the game's
//! `antiAliasing`, `tripleBuffer`, `alphatocoverage`, `deferredrendering`, `refreshRate`,
//! `windowPosition`, ...) is kept verbatim and written back, so a shared `options.txt` loses nothing.
//!
//! The key binding files map an action to two key codes: lines `action: primary secondary` (0 = none), read into a
//! [`KeyMap`] (dense over the engine's [`KEY_ACTIONS`] actions; a file's line for any other action number is kept and
//! written back) and written in action order.
use alloc::{
    borrow::ToOwned,
    format,
    string::{String, ToString},
    vec::Vec,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i32),
    Float(f32),
    /// `textureQuality = high` etc.
    Quality(String),
    Vec2(i32, i32),
    Str(String),
}

impl Value {
    fn parse_like(&self, s: &str) -> Option<Value> {
        let s = s.trim();
        Some(match self {
            Value::Bool(_) => Value::Bool(match s {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => return None,
            }),
            Value::Int(_) => Value::Int(s.split_whitespace().next()?.parse().ok()?),
            Value::Float(_) => Value::Float(s.parse().ok()?),
            Value::Quality(_) => Value::Quality(s.to_owned()),
            Value::Vec2(..) => {
                let mut it = s.split_whitespace().map(|v| v.parse::<i32>().ok());
                Value::Vec2(it.next()??, it.next().flatten().unwrap_or(0))
            }
            Value::Str(_) => Value::Str(s.trim_matches('"').to_owned()),
        })
    }

    fn write(&self) -> String {
        match self {
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => format!("{f}"),
            Value::Quality(q) => q.clone(),
            Value::Vec2(a, b) => format!("{a} {b}"),
            Value::Str(s) => format!("\"{s}\""),
        }
    }
}

use Value::{Bool as B, Float as F, Int as I};

fn q(s: &str) -> Value {
    Value::Quality(s.to_owned())
}

/// Declares [`Opt`]: one id per option the engine's `Options::Options` constructor sets, in that order (the order
/// of the file's lines and of an [`Options`]'s value array). Fields: variant, file name, default. Bool / int / float
/// indices (`Options::GetBool(n)` in the exe) in the comments where code cites them.
macro_rules! options {
    ($($v:ident $name:literal $def:expr,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Opt {
            $($v,)*
        }

        impl Opt {
            pub const ALL: &[Opt] = &[$(Opt::$v),*];

            /// The name in `options.txt`.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Opt::$v => $name,)*
                }
            }

            /// The option a file line names; `None` for names the port does not know.
            pub fn from_name(name: &str) -> Option<Opt> {
                match name {
                    $($name => Some(Opt::$v),)*
                    _ => None,
                }
            }

            fn default_value(self) -> Value {
                match self {
                    $(Opt::$v => $def,)*
                }
            }
        }
    };
}

options! {
    QuickBuy "quickBuy" B(true), // bool 0
    LockItemPickup "lockItemPickup" B(true), // bool 17
    MapZoom "mapZoom" F(0.5), // float 5
    ImportedCharacters "importedCharacters" B(false), // bool 18
    LockMapRotation "lockMapRotation" B(false), // bool 23
    CameraShake "cameraShake" B(true), // bool 8
    Gore "gore" B(true), // bool 24
    Questwidgetopen "questwidgetopen" B(true), // bool 25
    CorpsePersistence "corpsePersistence" F(0.5), // float 9
    Blood "blood" I(1), // int 4
    ReportStats "reportStats" I(0), // int 6
    TargetLock "targetLock" B(false), // bool 27
    InactiveUpdateRate "inactiveUpdateRate" F(0.0), // float 10
    CloudSaving "cloudSaving" B(true), // bool 29
    GamepadSupport "gamepadSupport" B(true), // bool 32
    BreakingMoveTo "breakingMoveTo" B(true), // bool 33
    ClassicCasting "classicCasting" B(false), // bool 34
    GamepadTargetLock "gamepadTargetLock" B(true), // bool 38
    AutoLootRadius "autoLootRadius" F(0.5), // float 13
    CritFeedback "critFeedback" B(true), // bool 53
    DayNightCycle "dayNightCycle" B(true), // bool 60
    ToggledAurasSelf "toggledAurasSelf" B(true), // bool 62
    ToggledAurasOther "toggledAurasOther" B(true), // bool 63
    ToggledWeaponEffects "toggledWeaponEffects" B(true), // bool 64
    DetailItemTooltips "detailItemTooltips" B(false), // bool 68
    EvadeFollowCursor "evadeFollowCursor" B(true), // bool 75
    ShowMonsterLevelOnRollover "showMonsterLevelOnRollover" B(true), // bool 5
    DisplayDamage "displayDamage" B(true), // bool 2
    CritMultipliers "critMultipliers" B(false), // bool 3
    TargetOutline "targetOutline" B(true), // bool 22
    TutorialTips "tutorialTips" B(true), // bool 26
    ErrorMessages "errorMessages" B(true), // bool 37
    AutoItemTooltips "autoItemTooltips" B(true), // bool 1
    ExtraRollovers "extraRollovers" B(true), // bool 4
    SortConfirmBypass "sortConfirmBypass" B(false), // bool 47
    HotbarCooldownCounter "hotbarCooldownCounter" B(false), // bool 59
    ShowTime "showTime" B(false), // bool 65
    MainMenu "mainMenu" I(0), // int 12
    ScreenEffects "screenEffects" B(true), // bool 66
    NewItemHighlight "newItemHighlight" B(true), // bool 67
    StandardHUD "standardHUD" B(false), // bool 71
    TransferConfirmBypass "transferConfirmBypass" B(true), // bool 73
    MovementType "movementType" I(0), // int 13
    LargeCursor "largeCursor" B(false), // bool 76
    MonsterBars "monsterBars" B(true), // bool 41
    PlayerBars "playerBars" B(true), // bool 39
    PlayerLocalBar "playerLocalBar" B(false), // bool 45
    PetBars "petBars" B(false), // bool 46
    PlayerHealth "playerHealth" B(true), // bool 40
    PlayerBarsLarge "playerBarsLarge" B(false), // bool 54
    MonsterHealth "monsterHealth" B(true), // bool 42
    MonsterIcons "monsterIcons" B(true), // bool 43
    MonsterBarsUndamaged "monsterBarsUndamaged" B(false), // bool 44
    MonsterBarsLarge "monsterBarsLarge" B(false), // bool 55
    BossBarsLarge "bossBarsLarge" B(false), // bool 56
    HealthBarsPercent "healthBarsPercent" B(false), // bool 57
    MonsterBarsDebuffs "monsterBarsDebuffs" B(false), // bool 58
    TextureQuality "textureQuality" q("medium"),
    ShadowQuality "shadowQuality" q("medium"),
    ReflectionQuality "reflectionQuality" q("medium"),
    Shadows "shadows" B(true), // bool 16
    WeatherQuality "weatherQuality" q("medium"),
    WeatherEnabled "weatherEnabled" B(true), // bool 21
    DepthOfField "depthOfField" B(true), // bool 19
    SoftParticles "softParticles" B(true), // bool 20
    HdrLighting "hdrLighting" B(false), // bool 70
    DetailLevel "detailLevel" q("medium"),
    Resolution "resolution" Value::Vec2(0, 0), // int2 0; (0, 0) auto-detects the monitor size
    AnisotropicFiltering "anisotropicFiltering" I(1), // int 2
    ScreenMode "screenMode" I(0), // int 5
    Device "device" I(0), // int 7; the Vulkan adapter index, applied at next launch
    SyncToRefresh "syncToRefresh" B(true), // bool 6
    ShowFPS "showFPS" B(false),
    MaxFPS "maxFPS" I(0),
    DetailObjects "detailObjects" B(true), // bool 9
    AdvancedEffects "advancedEffects" B(true), // bool 10
    FxQuality "fxQuality" q("medium"),
    LightingQuality "lightingQuality" q("medium"),
    UiScale "uiScale" F(0.5), // float 11
    Brightness "brightness" F(0.5), // float 6 (the fullscreen gamma ramp)
    Contrast "contrast" F(0.5), // float 7
    Gamma "gamma" F(0.5), // float 8, "Fullscreen Gamma"
    Colorblind "colorblind" I(0),
    Ambientocclusion "ambientocclusion" B(true), // bool 30
    Fxaa "fxaa" B(true), // bool 52
    Fog "fog" B(true), // bool 61
    MasterVolume "masterVolume" F(1.0), // float 0
    MusicVolume "musicVolume" F(1.0), // float 1
    EffectsVolume "effectsVolume" F(1.0), // float 2
    AmbientVolume "ambientVolume" F(1.0), // float 3
    DialogVolume "dialogVolume" F(1.0), // float 4
    RockOn "rockOn" B(false), // bool 13 (cleared by the ctor)
    SpeakerType "speakerType" I(1), // int 9
    SoundDevice "soundDevice" I(0),
    ErrorSpeech "errorSpeech" B(true), // bool 36
    CaptureDevice "captureDevice" I(0),
    MicLoopback "micLoopback" B(false), // bool 48
    VoiceVolume "voiceVolume" F(1.0), // float 12
    VoicechatEnabled "voicechatEnabled" B(false), // bool 49
    VoicechatPushToTalk "voicechatPushToTalk" B(false), // bool 50
    NetworkAdapter "networkAdapter" Value::Str(String::new()),
    NetworkMTU "networkMTU" I(1400),
    UPnPEnable "UPnPEnable" B(true), // bool 28
    Language "language" Value::Str("English".into()),
    Datapath "datapath" Value::Str(String::new()),
    Developer "developer" B(false), // bool 12
    ForceSingleProcessorMode "forceSingleProcessorMode" B(false), // bool 11
    MaxResourceThreads "maxResourceThreads" I(1),
    SkipCompatibilityChecks "skipCompatibilityChecks" B(false), // bool 14
    UseArchives "useArchives" B(true), // bool 15
    SetupComplete "setupComplete" B(false), // bool 35
    V1200FirstRun "v1200FirstRun" B(false), // bool 69
    V1300FirstRun "v1300FirstRun" B(false), // bool 72
    Gdx3FirstRun "gdx3FirstRun" B(false), // bool 74
}

/// An `options.txt`: the [`Opt`] options' values and the lines the port does not know.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// Indexed by [`Opt`].
    values: Vec<Value>,
    /// Lines of a read file whose name is not an [`Opt`] (e.g. `tripleBuffer`, `refreshRate`), kept verbatim
    /// and written back after the known ones.
    unknown: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            values: Opt::ALL.iter().map(|o| o.default_value()).collect(),
            unknown: Vec::new(),
        }
    }
}

impl Options {
    /// Defaults overridden by the `name = value` lines of `text` (unparsable values are skipped; lines with a name
    /// the port does not know are kept verbatim for [`Self::write`]).
    pub fn parse(text: &str) -> Self {
        let mut o = Self::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            if let Some(opt) = Opt::from_name(k) {
                let old = &mut o.values[opt as usize];
                if let Some(nv) = old.parse_like(v) {
                    *old = nv;
                }
            } else if !k.is_empty() {
                o.unknown.push(line.trim_end().to_owned());
            }
        }
        o
    }

    pub fn write(&self) -> String {
        use core::fmt::Write;
        let mut s = String::new();
        for (opt, v) in Opt::ALL.iter().zip(&self.values) {
            writeln!(s, "{:<26}= {}", opt.name(), v.write()).unwrap();
        }
        for line in &self.unknown {
            s.push_str(line);
            s.push('\n');
        }
        s
    }

    pub fn get(&self, opt: Opt) -> &Value {
        &self.values[opt as usize]
    }

    /// The text of a quality option (`""` for any other kind of value).
    pub fn quality(&self, opt: Opt) -> &str {
        match self.get(opt) {
            Value::Quality(q) => q,
            _ => "",
        }
    }

    pub fn flag(&self, opt: Opt) -> bool {
        matches!(self.get(opt), Value::Bool(true))
    }

    pub fn float(&self, opt: Opt) -> f32 {
        match self.get(opt) {
            Value::Float(f) => *f,
            Value::Int(i) => *i as f32,
            _ => 0.0,
        }
    }

    pub fn int(&self, opt: Opt) -> i32 {
        match self.get(opt) {
            Value::Int(i) => *i,
            Value::Float(f) => *f as i32,
            _ => 0,
        }
    }

    /// Stores `v` unless it is a different kind of value than the option holds.
    pub fn set(&mut self, opt: Opt, v: Value) -> bool {
        let old = &mut self.values[opt as usize];
        if core::mem::discriminant(old) != core::mem::discriminant(&v) {
            return false;
        }
        *old = v;
        true
    }
}

/// The engine's key actions are 0 to 67 (`KeyBindings::GetActionTag`'s table).
pub const KEY_ACTIONS: usize = 68;
const _: () = assert!(KEY_ACTIONS <= 128, "KeyMap::present is a u128");

/// Action → [primary, secondary] key code (0 = none), and which actions have a line in the file (written back even
/// when both codes are 0). An action without a line holds `[0, 0]`.
#[derive(Clone, PartialEq, Debug)]
pub struct KeyMap {
    codes: [[u32; 2]; KEY_ACTIONS],
    /// Bit `a`: action `a` has a line.
    present: u128,
    /// Lines for action numbers past [`KEY_ACTIONS`], sorted by action.
    extra: Vec<(u32, [u32; 2])>,
}

impl Default for KeyMap {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> From<[(u32, [u32; 2]); N]> for KeyMap {
    fn from(lines: [(u32, [u32; 2]); N]) -> Self {
        let mut m = Self::new();
        for (a, v) in lines {
            m.insert(a, v);
        }
        m
    }
}

impl KeyMap {
    pub const fn new() -> Self {
        Self {
            codes: [[0; 2]; KEY_ACTIONS],
            present: 0,
            extra: Vec::new(),
        }
    }

    /// `action`'s codes; `[0, 0]` without a line.
    #[inline]
    pub fn get(&self, action: u32) -> [u32; 2] {
        match self.codes.get(action as usize) {
            Some(v) => *v,
            None => self.get_extra(action),
        }
    }

    #[cold]
    fn get_extra(&self, action: u32) -> [u32; 2] {
        self.extra
            .binary_search_by_key(&action, |e| e.0)
            .map_or([0, 0], |i| self.extra[i].1)
    }

    pub fn insert(&mut self, action: u32, codes: [u32; 2]) {
        *self.entry(action) = codes;
    }

    /// `action`'s codes, giving it a line (`[0, 0]`) if it has none.
    pub fn entry(&mut self, action: u32) -> &mut [u32; 2] {
        if let Some(v) = self.codes.get_mut(action as usize) {
            self.present |= 1u128 << action;
            return v;
        }
        let i = match self.extra.binary_search_by_key(&action, |e| e.0) {
            Ok(i) => i,
            Err(i) => {
                self.extra.insert(i, (action, [0, 0]));
                i
            }
        };
        &mut self.extra[i].1
    }

    /// Clears `code` from every action that holds it.
    pub fn unbind(&mut self, code: u32) {
        // A line-less action's `[0, 0]` stays so: a match writes 0 over 0.
        for v in self
            .codes
            .iter_mut()
            .chain(self.extra.iter_mut().map(|e| &mut e.1))
        {
            for c in v.iter_mut() {
                if *c == code {
                    *c = 0;
                }
            }
        }
    }
}

/// Reads `action: primary secondary` lines into `map` (over its defaults; a missing or unparsable code is 0, a
/// line without an action number is skipped).
pub fn parse_keybindings(text: &str, map: &mut KeyMap) {
    for line in text.lines() {
        let Some((a, rest)) = line.split_once(':') else {
            continue;
        };
        let Ok(a) = a.trim().parse::<u32>() else {
            continue;
        };
        let mut it = rest
            .split_whitespace()
            .map(|v| v.parse::<u32>().unwrap_or(0));
        map.insert(a, [it.next().unwrap_or(0), it.next().unwrap_or(0)]);
    }
}

pub fn write_keybindings(map: &KeyMap) -> String {
    use core::fmt::Write;
    let mut s = String::new();
    let dense = map
        .codes
        .iter()
        .enumerate()
        .filter(|&(a, _)| (map.present >> a) & 1 != 0)
        .map(|(a, v)| (a as u32, v));
    for (a, [p, c]) in dense.chain(map.extra.iter().map(|(a, v)| (*a, v))) {
        writeln!(s, "{a}: {p} {c}").unwrap();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_lines_survive_a_round_trip() {
        let text = "gamma                     = 0.37\nmasterVolume              = 0.5\ntripleBuffer              = true\ndeferredrendering         = false\nresolution                = 1280 720\nrefreshRate               = 144 1\nbrightness                = 0.61\nantiAliasing              = 4\nfutureOption              = \"x y\"\n";
        let mut o = Options::parse(text);
        assert!(o.set(Opt::MasterVolume, Value::Float(0.25)));
        let out = o.write();
        for l in text
            .lines()
            .filter(|l| !l.starts_with("masterVolume") && !l.starts_with("resolution"))
        {
            assert!(out.lines().any(|x| x == l), "lost {l}");
        }
        assert!(out.contains("masterVolume              = 0.25\n"));
        let back = Options::parse(&out);
        assert!(back == o && back.write() == out);
        assert!(!Options::default().write().contains("tripleBuffer"));
    }

    #[test]
    fn keybindings_round_trip() {
        let mut map = KeyMap::from([(1, [46, 0]), (2, [31, 0])]);
        parse_keybindings("2: 49 7\n9:2\nnot a line\nx: 4 5\n63: 17 junk\n", &mut map);
        assert_eq!(
            map,
            KeyMap::from([(1, [46, 0]), (2, [49, 7]), (9, [2, 0]), (63, [17, 0])])
        );
        let text = write_keybindings(&map);
        assert_eq!(text, "1: 46 0\n2: 49 7\n9: 2 0\n63: 17 0\n");
        let mut back = KeyMap::new();
        parse_keybindings(&text, &mut back);
        assert_eq!(back, map);
    }
}
