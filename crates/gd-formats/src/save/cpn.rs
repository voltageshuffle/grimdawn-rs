//! `playmenu.cpn`: the main menu's "last played" settings (plain, unencrypted).
//!
//! `Grim Dawn.exe` writer `MainMenu::WritePlayMenu` (on menu state changes and on menu destruction) and reader
//! `MainMenu::ReadPlayMenu` (called from the menu's init `MainMenu::Initialize`), both through
//! `GameEngine::GetSharedSavePath` case 2
//! (SaveManager::DirectWrite, optionally cloud-synced). Little endian:
//! `u32 0xFFFFFFFF` marker (a file whose first dword is not -1 is version 0: no marker or version, the game name is
//! a `string`), `u32 version` (the writer always writes 3), `u32` word 0 and `u32` word 1 (the writer stores the
//! menu's `MainMenu.savedWord0` / `savedWord1`, which are only ever 0 and 1; the reader skips both), then
//! `wstring player name`, `string` (version 0) or `wstring` (version >= 1) `game name`, `wstring host name`
//! (version >= 2), `string level name`,
//! `u32 max players` (the reader clamps to [2, global max]), `u32 level range` (>= 0), `u32 difficulty` (clamped 0..2),
//! `u32 challenge` (> 0 is true), `u32 mode` (0 campaign, 1 Crucible, 2 Custom, clamped 0..2; 2 becomes 0 when there is
//! no custom-mod list), `string mod name`, `string level name 2`, `u32 auto party`, `u32 pvp`, `u32 instanced loot`,
//! `wstring password`, `u32 is backup`, `u32 survival index`. `wstring` = `u32 char count` + UTF-16 units, `string` =
//! `u32 byte count` + bytes (a count over 1 MiB or past the file's end is read as an empty string and consumes only the
//! count). The reader starts every field after the player name only while bytes are left (shorter old files load; the
//! missing fields keep [`PlayMenu::default`]'s values, which are the reader's pre-read defaults); the player name is
//! read when two dwords follow the words. Integer fields are read signed for the clamps and the booleans are `!= 0`.
//! What it remembers: the mode, the difficulty, Veteran (`challenge`), the Crucible arena (`survival_index`: the
//! position in the menu's arena list, -1 for Random, which `MainMenu::SetMapData` resolves by `rand()`), the Custom mod
//! (matched by `mod name` and `level name 2` in the menu's mod list; not found keeps mode 2 without a selection),
//! the selected character and the multiplayer settings. The writer stores `GameInfo`'s names, which
//! `MainMenu::SetMapData` sets to the campaign (`""`, `levels/world001.map`), the Crucible (`survivalmode`, the arena
//! map) or the Custom mod (its module and level); `level name` and `level name 2` are both that level.
//! Not ported: a Crucible file without a `survival index` selects the arena by `level name 2`; max players is not
//! clamped above (the global maximum is a runtime value).
use super::cipher::{bytes_to_string, string_to_bytes};
use crate::util::Reader;
use alloc::{string::String, vec::Vec};
use anyhow::Result;

#[derive(Debug, Clone, PartialEq)]
pub struct PlayMenu {
    pub character: String,
    pub game_name: String,
    pub host_name: String,
    pub level_name: String,
    pub max_players: u32,
    pub level_range: u32,
    pub difficulty: u32,
    pub challenge: u32,
    pub mode: u32,
    pub mod_name: String,
    pub level_name2: String,
    pub auto_party: u32,
    pub pvp: u32,
    pub instanced_loot: u32,
    pub password: String,
    pub is_backup: u32,
    /// The Crucible arena's index in the menu's arena list (-1 = none).
    pub survival_index: u32,
}

impl Default for PlayMenu {
    /// The reader's values before it reads (difficulty 0, level range 200, mode 0, auto party, instanced loot;
    /// max players the engine's global maximum, 4 here).
    fn default() -> Self {
        Self {
            character: String::new(),
            game_name: String::new(),
            host_name: String::new(),
            level_name: String::new(),
            max_players: 4,
            level_range: 200,
            difficulty: 0,
            challenge: 0,
            mode: 0,
            mod_name: String::new(),
            level_name2: String::new(),
            auto_party: 1,
            pvp: 0,
            instanced_loot: 1,
            password: String::new(),
            is_backup: 0,
            survival_index: 0xFFFF_FFFF,
        }
    }
}

/// A UTF-16 string (the engine keeps lone surrogates; a `String` cannot, so they become U+FFFD).
fn wstr(r: &mut Reader) -> Result<String> {
    let n = r.u32()? as usize;
    let b = r.bytes(n.saturating_mul(2))?;
    let u: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Ok(String::from_utf16_lossy(&u))
}

/// A byte string as the reader takes it: a length over 1 MiB or past the end of the file leaves the string
/// empty and consumes only the length.
fn bstr_guarded(r: &mut Reader) -> Result<String> {
    let n = r.u32()? as usize;
    if n <= 0x10_0000 && n <= r.remaining() {
        Ok(bytes_to_string(r.bytes(n)?))
    } else {
        Ok(String::new())
    }
}

fn put_w(o: &mut Vec<u8>, s: &str) {
    let u: Vec<u16> = s.encode_utf16().collect();
    o.extend_from_slice(&(u.len() as u32).to_le_bytes());
    for c in u {
        o.extend_from_slice(&c.to_le_bytes());
    }
}

fn put_b(o: &mut Vec<u8>, s: &str) -> Result<()> {
    let m = string_to_bytes(s)?;
    o.extend_from_slice(&(m.len() as u32).to_le_bytes());
    o.extend_from_slice(&m);
    Ok(())
}

impl PlayMenu {
    /// `MainMenu::ReadPlayMenu`. Never fails on a short file: every field is read only while bytes are left and
    /// the rest keep [`PlayMenu::default`]; an empty file is the default. Only a count that runs past the end of
    /// the file (where the engine reads out of bounds) is an error.
    pub fn parse(d: &[u8]) -> Result<Self> {
        let mut m = Self::default();
        if d.is_empty() {
            return Ok(m);
        }
        let mut r = Reader::new(d);
        // Version 0 has no marker and starts at the two words.
        let version = if d.len() >= 8 && d[..4] == [0xFF; 4] {
            r.u32()?;
            r.u32()?
        } else {
            0
        };
        // The two menu words are skipped (the reader resets them to 0 / 1), each only while bytes are left after it.
        for _ in 0..2 {
            if r.remaining() < 4 {
                return Ok(m);
            }
            r.u32()?;
            if r.remaining() == 0 {
                return Ok(m);
            }
        }
        m.character = wstr(&mut r)?;
        if r.remaining() == 0 {
            return Ok(m);
        }
        // Version 0's game name is a byte string (kept as the level name when that one is not read).
        if version != 0 {
            m.game_name = wstr(&mut r)?;
        } else {
            m.game_name = bstr_guarded(&mut r)?;
            m.level_name.clone_from(&m.game_name);
        }
        if version >= 2 {
            m.host_name = wstr(&mut r)?;
        }
        // Each field is read only while bytes are left (the engine's guard).
        macro_rules! field {
            ($f:ident, $read:expr) => {
                if r.remaining() == 0 {
                    return Ok(m);
                }
                m.$f = $read;
            };
        }
        field!(level_name, {
            let s = bstr_guarded(&mut r)?;
            if s.is_empty() {
                core::mem::take(&mut m.level_name)
            } else {
                s
            }
        });
        field!(max_players, (r.u32()? as i32).max(2) as u32);
        field!(level_range, (r.u32()? as i32).max(0) as u32);
        field!(difficulty, (r.u32()? as i32).clamp(0, 2) as u32);
        field!(challenge, (r.u32()? as i32 > 0) as u32);
        field!(mode, (r.u32()? as i32).clamp(0, 2) as u32);
        field!(mod_name, bstr_guarded(&mut r)?);
        field!(level_name2, bstr_guarded(&mut r)?);
        field!(auto_party, (r.u32()? != 0) as u32);
        field!(pvp, (r.u32()? != 0) as u32);
        field!(instanced_loot, (r.u32()? != 0) as u32);
        field!(password, wstr(&mut r)?);
        field!(is_backup, (r.u32()? != 0) as u32);
        field!(survival_index, r.u32()?);
        Ok(m)
    }

    /// `MainMenu::WritePlayMenu`: always the current layout (marker, version 3, the words 0 and 1).
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut o = Vec::new();
        for v in [0xFFFF_FFFF_u32, 3, 0, 1] {
            o.extend_from_slice(&v.to_le_bytes());
        }
        put_w(&mut o, &self.character);
        put_w(&mut o, &self.game_name);
        put_w(&mut o, &self.host_name);
        put_b(&mut o, &self.level_name)?;
        for v in [
            self.max_players,
            self.level_range,
            self.difficulty,
            self.challenge,
            self.mode,
        ] {
            o.extend_from_slice(&v.to_le_bytes());
        }
        put_b(&mut o, &self.mod_name)?;
        put_b(&mut o, &self.level_name2)?;
        for v in [self.auto_party, self.pvp, self.instanced_loot] {
            o.extend_from_slice(&v.to_le_bytes());
        }
        put_w(&mut o, &self.password);
        o.extend_from_slice(&self.is_backup.to_le_bytes());
        o.extend_from_slice(&self.survival_index.to_le_bytes());
        Ok(o)
    }
}
