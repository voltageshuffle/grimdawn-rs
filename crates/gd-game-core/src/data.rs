//! Game data access: the layered archive VFS and merged database, with the session's mod mounted
//! over them ([`GameData::set_mod`]), and the rules derived from the records, built on first use per
//! mount ([`GameData::skill_trees`], [`GameData::engine`]).
//!
//! The localisation language ([`GameData::set_language`]) selects the tags' `text_<code>/` archive
//! ([`GameData::tags`]); the UI follows it live, the story snapshots its text once per session.
//! PORT: the `wordmode` flag is not honoured; CJK break-at-character wrapping is always on.
use crate::prelude::*;
use anvil_platform::boxed::Box;
use anvil_platform::sync::Mutex;
use anvil_platform::sync::Once;
use gd_formats::text::{LANGUAGES, Language, TagTable};
use gd_formats::vfs::{Database, Vfs};
use gd_sim::skills::SkillTrees;

/// `First`: the mounted-mod change is applied and the data-derived caches dropped. Readers of
/// [`ModChanged`] run after this set so they see the new mod in the same frame.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DataReloadSet;
anvil_ecs::system_sets!(DataReloadSet);

/// The mounted mod changed and the data-derived caches were dropped (gd-render's `drop_on_mod_change`).
pub struct ModChanged;
anvil_ecs::messages!(ModChanged);
/// The data of the process: the archives and database are opened once and kept (`&'static`), so a copy
/// of this handle is what jobs capture.
#[derive(Clone, Copy)]
pub struct GameData {
    pub vfs: &'static Vfs,
    pub db: &'static Database,
    tags: &'static Memo<TagTable>,
    language: &'static str,
    trees: &'static Memo<SkillTrees>,
    engine: &'static Memo<crate::rules::GameEngineRules>,
    /// Animation sets by (record name, hand state), shared by every character of a record; dropped on a mod change.
    pub(crate) anim_sets: &'static Mutex<AnimSets>,
    /// Frame count and frame rate of the `.anm` files asked for ([`Self::clip_len`]); dropped on a mod change.
    clip_lens: &'static Mutex<gd_formats::sym::SymMap<Option<(u32, u32)>>>,
}
anvil_ecs::resources!(GameData);

pub(crate) type AnimSets = anvil_platform::collections::HashMap<
    (&'static str, gd_sim::equip::HandState),
    &'static gd_sim::anim::AnimSet,
>;

/// A value derived from the data of one mount (the install or a mod) and language, built on first use and
/// leaked: the mounts' records stay loaded for the process, so the value stays right. Reads walk a short
/// chain, one link per mount and language ever used, without a lock.
struct Memo<T: 'static> {
    head: Once<&'static Node<T>>,
}

struct Node<T: 'static> {
    mount: Option<String>,
    language: &'static str,
    value: T,
    next: Once<&'static Node<T>>,
}

impl<T> Default for Memo<T> {
    fn default() -> Self {
        Self { head: Once::new() }
    }
}

impl<T> Memo<T> {
    fn get(
        &self,
        mount: Option<&str>,
        language: &'static str,
        make: impl FnOnce() -> T,
    ) -> &'static T {
        let mut make = Some(make);
        let mut link = &self.head;
        loop {
            match link.get() {
                Some(n) if n.mount.as_deref() == mount && n.language == language => {
                    return &n.value;
                }
                Some(n) => link = &n.next,
                None => {
                    link.call_once(|| {
                        Box::leak(Box::new(Node {
                            mount: mount.map(str::to_owned),
                            language,
                            value: make.take().expect("made once")(),
                            next: Once::new(),
                        }))
                    });
                }
            }
        }
    }
}

impl GameData {
    pub fn skill_trees(&self) -> &'static SkillTrees {
        self.trees
            .get(self.active_mod(), "", || SkillTrees::load(self.db))
    }

    pub fn engine(&self) -> &'static crate::rules::GameEngineRules {
        self.engine.get(self.active_mod(), "", || {
            crate::rules::GameEngineRules::load(self.db)
        })
    }

    /// The frame count and frame rate of the animation at `path` (`None`: unreadable), read once per mount from the
    /// file's header; the parsed clips themselves live in [`crate::character::AnimCache`].
    pub fn clip_len(&self, path: &str) -> Option<(u32, u32)> {
        let key = gd_formats::sym::Sym::new(path);
        if let Some(&hit) = self.clip_lens.lock().get(&key) {
            return hit;
        }
        let len = self
            .vfs
            .read(key.as_str())
            .and_then(|b| gd_formats::anm::Animation::header(&b))
            .inspect_err(|e| anvil_platform::warn!("animation ", key, ": ", e))
            .ok();
        self.clip_lens.lock().insert(key, len);
        len
    }

    pub fn open(root: &str) -> anvil_platform::error::Result<Self> {
        Ok(Self {
            vfs: Box::leak(Box::new(Vfs::open(root)?)),
            db: Box::leak(Box::new(Database::open(root)?)),
            tags: Box::leak(Box::default()),
            language: "en",
            trees: Box::leak(Box::default()),
            engine: Box::leak(Box::default()),
            anim_sets: Box::leak(Box::default()),
            clip_lens: Box::leak(Box::default()),
        })
    }

    /// Mounts the mod `name` over the install (`Engine::InitializeMod`), or with `None` goes back to
    /// the install (`Engine::RemoveModDirectory`). A mod that fails to mount leaves the install. Only
    /// `<name>.arz` of the mod's database folder is loaded, as in the engine.
    pub fn set_mod(&self, name: Option<&str>) -> anvil_platform::error::Result<()> {
        let mounted = match name {
            None => {
                self.vfs.remove_mod();
                self.db.remove_mod();
                Ok(())
            }
            Some(name) => self
                .vfs
                .initialize_mod(name)
                .and_then(|()| self.db.initialize_mod(&self.vfs.root, name))
                .map(|skipped| {
                    for p in skipped {
                        anvil_platform::warn!(
                            "mod ",
                            name,
                            ": ",
                            p,
                            " is not loaded (only ",
                            name,
                            ".arz is)"
                        );
                    }
                })
                .inspect_err(|_| {
                    self.vfs.remove_mod();
                    self.db.remove_mod();
                }),
        };
        self.anim_sets.lock().clear();
        self.clip_lens.lock().clear();
        mounted
    }

    pub fn active_mod(&self) -> Option<&str> {
        self.vfs.active_mod()
    }

    pub fn root(&self) -> &str {
        &self.vfs.root
    }

    pub fn language(&self) -> &'static str {
        self.language
    }

    /// Sets the localisation language from its archive code; an unknown or unmounted code falls back
    /// to "en" (`LocalizationManager::Load`).
    pub fn set_language(&mut self, code: &str) {
        let code = LANGUAGES
            .iter()
            .find(|l| l.code == code)
            .map_or("en", |l| l.code);
        self.language = if self.text_mounted(code) { code } else { "en" };
    }

    fn text_mounted(&self, code: &str) -> bool {
        let prefix = format!("text_", code, "/");
        self.vfs
            .paths()
            .any(|p| p.starts_with(&prefix) && TagTable::is_tag_file(p))
    }

    /// The [`LANGUAGES`] whose `text_<code>/` tag files are mounted (`OptionsWindow::Load` via
    /// `IsLanguageSupported`).
    pub fn available_languages(&self) -> Vec<&'static Language> {
        let mut mounted = [false; LANGUAGES.len()];
        for p in self.vfs.paths() {
            if let Some(rest) = p.strip_prefix("text_")
                && let Some((code, _)) = rest.split_once('/')
                && let Some(i) = LANGUAGES.iter().position(|l| l.code == code)
                && TagTable::is_tag_file(p)
            {
                mounted[i] = true;
            }
        }
        LANGUAGES
            .iter()
            .zip(mounted)
            .filter_map(|(l, on)| on.then_some(l))
            .collect()
    }

    /// The localisation tags (`text_<language>/`) of the mounted data, loaded once per mount and
    /// language. An unmounted language reads "en" ([`Self::set_language`]).
    pub fn tags(&self) -> &'static TagTable {
        self.tags
            .get(self.active_mod(), self.language, || self.load_tags())
    }

    fn load_tags(&self) -> TagTable {
        let prefix = format!("text_", self.language, "/");
        let mut paths: Vec<&str> = self
            .vfs
            .paths()
            .filter(|p| p.starts_with(&prefix) && TagTable::is_tag_file(p))
            .collect();
        if paths.is_empty() && self.language != "en" {
            paths = self
                .vfs
                .paths()
                .filter(|p| p.starts_with("text_en/") && TagTable::is_tag_file(p))
                .collect();
        }
        TagTable::sort_files(&mut paths);
        let mut tags = TagTable::default();
        for p in paths {
            if let Ok(b) = self.vfs.read(p) {
                tags.add_file(&b);
            }
        }
        tags
    }
}

/// The render caches' synchronous drop on a mod swap: gd-render registers its function here and
/// `gd_game::session::set_mod_data` calls it in the same call (gd-game cannot depend on gd-render).
pub struct ModCacheDrop(pub fn(&mut World));
anvil_ecs::resources!(ModCacheDrop);

pub const INSTALL_MARKER: &str = "database/database.arz";

/// The first of `candidates` that holds a Grim Dawn install ([`INSTALL_MARKER`]), else every
/// candidate tried, in order.
pub fn find_install(candidates: impl IntoIterator<Item = String>) -> Result<String, Vec<String>> {
    let mut tried = Vec::new();
    for dir in candidates {
        if anvil_platform::fs::is_file(&anvil_platform::path::join(&dir, INSTALL_MARKER)) {
            return Ok(dir);
        }
        tried.push(dir);
    }
    Err(tried)
}
