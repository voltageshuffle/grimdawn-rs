//! The data the scripts read: resources, database records and tags. Two kinds: the layered install, and an in-memory
//! script set with no records (the host's tests).
use crate::prelude::*;
use crate::story::ObjClass;
use crate::story::Story;
use crate::story::quest::{LuaCall, LuaValue};
use core::fmt::Write;
use gd_formats::arz::{RawValue, Record, Side};
use gd_formats::inventory::Footprint;
use gd_formats::sym::{Sym, SymMap};
use gd_formats::text::TagTable;
use gd_formats::vfs::{Database, Vfs};

pub enum ScriptEnv {
    Data(DataEnv),
    /// Script files by lower-case `/` path.
    Files(SymMap<&'static str>),
}

/// What the host reads of a placed object's record when it appears, baked once per record.
#[derive(Clone, Copy)]
pub struct ScriptRecord {
    pub class: ObjClass,
    /// The `conversation` field, when set.
    pub conversation: Option<&'static str>,
    pub locked: bool,
    /// `open`; a `FixedItemDoor` reads none.
    pub open: bool,
    /// A proxy's `delayedRun`.
    pub delayed: bool,
}

/// The layered install (VFS + merged database + tags), all process-lifetime data.
///
/// Non-English quest / dialog text replaces each file's embedded text block with the line-ordered
/// `text_<code>/<basename>.txt` override (`PortableLocalization::Read`).
pub struct DataEnv {
    vfs: &'static Vfs,
    db: &'static Database,
    tags: &'static TagTable,
    language: &'static str,
    /// The bag footprint of a new item of a record: needs the item rules, which this crate does not depend on.
    footprint: fn(&Database, &Vfs, &str) -> Option<Footprint>,
}

impl DataEnv {
    pub fn new(
        vfs: &'static Vfs,
        db: &'static Database,
        tags: &'static TagTable,
        language: &'static str,
        footprint: fn(&Database, &Vfs, &str) -> Option<Footprint>,
    ) -> Self {
        Self {
            vfs,
            db,
            tags,
            language,
            footprint,
        }
    }

    pub fn quest_defs(&self) -> super::super::quest::QuestDefs {
        super::super::load::quest_defs(self.vfs, self.language)
    }

    pub fn dialogs(&self) -> super::super::dialog::Dialogs {
        super::super::load::dialogs(self.vfs, self.language)
    }

    fn script_record(&self, record: Sym) -> Option<ScriptRecord> {
        static BAKED: Side<ScriptRecord> = Side::new();
        let r = self.db.get_sym(record)?;
        let text = |k: &str| Self::field_text(r, k);
        let make = || {
            let class = r.class;
            let flag = |k: &str| text(k).is_some_and(|v| v.trim() == "1");
            ScriptRecord {
                class: ObjClass::from_record_class(class),
                conversation: r.str("conversation"),
                locked: flag("locked"),
                open: class != "FixedItemDoor" && flag("open"),
                delayed: text("delayedRun").is_some_and(|v| v != "0" && !v.is_empty()),
            }
        };
        Some(*BAKED.get_or_fresh(r, make))
    }

    fn record_field(&self, record: &str, field: &str) -> Option<String> {
        Self::field_text(self.db.get(record)?, field)
    }

    /// A record field as text: the values joined by `;`, `Class` the record's class.
    fn field_text(r: &Record, field: &str) -> Option<String> {
        if field.eq_ignore_ascii_case("Class") {
            return Some(r.class.to_owned());
        }
        let mut out = String::new();
        for (i, v) in r.get(field)?.iter().enumerate() {
            if i > 0 {
                out.push(';');
            }
            match v {
                RawValue::Str(s) => out.push_str(s),
                RawValue::Int(i) => write!(out, "{i}").expect("a String takes any text"),
                RawValue::Float(f) => write!(out, "{f}").expect("a String takes any text"),
                RawValue::Bool(b) => out.push(if *b { '1' } else { '0' }),
            }
        }
        Some(out)
    }
}

impl ScriptEnv {
    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        match self {
            Self::Data(d) => d.vfs.read(path).ok(),
            Self::Files(f) => Sym::get(path)
                .and_then(|p| f.get(&p))
                .map(|s| s.as_bytes().to_vec()),
        }
    }

    /// The record's facts the host reads of a placed object ([`ScriptRecord`]); the defaults without data.
    pub fn script_record(&self, record: Sym) -> ScriptRecord {
        match self {
            Self::Data(d) => d.script_record(record),
            Self::Files(_) => None,
        }
        .unwrap_or(ScriptRecord {
            class: ObjClass::Entity,
            conversation: None,
            locked: false,
            open: false,
            delayed: false,
        })
    }

    /// A string field of the record (`Class`, `onAddToWorld`, ...); `None` when unset or empty.
    pub fn record_str(&self, record: Sym, field: &str) -> Option<&'static str> {
        match self {
            Self::Data(d) => {
                let r = d.db.get_sym(record)?;
                if field.eq_ignore_ascii_case("Class") {
                    Some(r.class)
                } else {
                    r.str(field)
                }
            }
            Self::Files(_) => None,
        }
    }

    /// A database record field (`Class`, `onAddToWorld`, `extentsX`, ...).
    pub fn record_field(&self, record: &str, field: &str) -> Option<String> {
        match self {
            Self::Data(d) => d.record_field(record, field),
            Self::Files(_) => None,
        }
    }

    /// Queues the record's non-empty hook functions `hooks`, each called with the object `id`.
    pub fn queue_hooks(&self, s: &mut Story, record: Sym, id: u32, hooks: &[&str]) {
        for hook in hooks {
            if let Some(function) = self.record_str(record, hook) {
                s.lua_calls.push(LuaCall {
                    function: function.to_owned(),
                    args: vec![LuaValue::Number(id as f64)],
                });
            }
        }
    }

    pub fn localize(&self, tag: &str) -> Option<String> {
        match self {
            Self::Data(d) => d.tags.get(tag).map(str::to_string),
            Self::Files(_) => None,
        }
    }

    /// The game database (the Shattered Realm generator reads its rulesets and floors).
    pub fn database(&self) -> Option<&Database> {
        match self {
            Self::Data(d) => Some(d.db),
            Self::Files(_) => None,
        }
    }

    /// The bag footprint of a new item of `record`; None when no item can be made of the record.
    pub fn item_footprint(&self, record: &str) -> Option<Footprint> {
        match self {
            Self::Data(d) => (d.footprint)(d.db, d.vfs, record),
            Self::Files(_) => None,
        }
    }
}
