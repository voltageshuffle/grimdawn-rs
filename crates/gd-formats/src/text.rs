//! Localisation tag files (`Text_XX.arc` → `tags*.txt`), as loaded by
//! `LocalizationManager::LoadTags` (Engine.dll) and
//! `LocalizationManager::AddTagToMap`:
//! - only `.txt` files whose name starts with `tags` (case-insensitive) are
//!   loaded, except `tags_console.txt` (`IsConsoleTagsFilename`);
//! - optional UTF-8 BOM is skipped; text is UTF-8 (converted to UTF-16);
//! - per line: empty → skip, first char `#` → comment, split at the first
//!   `=` (no `=` → warning, skipped); key and value are not trimmed;
//! - a duplicate key is reported and the *first* definition is kept;
//! - every `{` and `}` is removed from the value (`{%s0}` → `%s0`).
//!
//! Inline markup is interpreted at draw time (`GraphicsFont2::ProcessCharacter`):
//! `^X` sets colour X (see [`color_code`]), `^^` is a literal
//! `^`, `^-` restores the previous colour; `&b`/`&i`/`&s` switch to bold /
//! italic / normal style, `&&` is a literal `&`.
//!
//! The language list ([`LANGUAGES`]) is the engine's (`LocalizationManager::Load`,
//! `GetLanguageName` / `GetLanguageTag`; Grim Dawn.exe `OptionsWindow::Load` builds the
//! options dropdown from it): the `language` option's stored string, the archive code
//! (`Text_<CODE>.arc`, mounted as `text_<code>/`) and the display name. Which languages
//! an install offers follows its mounted `Text_*.arc`, not this static list.
//!
//! Quest / conversation text and the language's paging settings live here too:
//! non-English quest / dialog text is a line-ordered override file
//! `text_<code>/<basename>.txt` of the `.qst` / `.cnv` source
//! (`load_text_override`, Engine.dll `PortableLocalization::Read`, invoked by
//! `Quest2::Load` / `Conversation::Build`); expansion overrides take precedence
//! foa > fg > aom > root. `text_<code>/language.def` holds the language's
//! settings ([`LanguageDef`], `LocalizationManager::InitializeLanguage`).
use anvil_platform::slice::SliceExt;
use anvil_platform::{borrow::ToOwned, format, string::String, vec::Vec};
use core::ops::Range;

use crate::vfs::Vfs;
use anvil_platform::collections::{Entry, HashMap};
use anvil_platform::text;

/// One language of the engine's list: the `language` option's stored string, the archive
/// code (`Text_<CODE>.arc` → `text_<code>/` in the VFS) and the dropdown's display name
/// (`LocalizationManager::Load` / `GetLanguageName`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Language {
    pub option: &'static str,
    pub code: &'static str,
    pub name: &'static str,
}

/// The engine's 13 languages in table order (`tagLanguage01`…`tagLanguage14`, 02 absent).
/// Availability follows the install's mounted `Text_*.arc`, not this list.
pub const LANGUAGES: &[Language] = &[
    Language {
        option: "English",
        code: "en",
        name: "English (US)",
    },
    Language {
        option: "Spanish",
        code: "es",
        name: "Spanish",
    },
    Language {
        option: "French",
        code: "fr",
        name: "French",
    },
    Language {
        option: "German",
        code: "de",
        name: "German",
    },
    Language {
        option: "Italian",
        code: "it",
        name: "Italian",
    },
    Language {
        option: "Czech",
        code: "cs",
        name: "Czech",
    },
    Language {
        option: "Japanese",
        code: "ja",
        name: "Japanese",
    },
    Language {
        option: "Korean",
        code: "ko",
        name: "Korean",
    },
    Language {
        option: "Polish",
        code: "pl",
        name: "Polish",
    },
    Language {
        option: "Portuguese",
        code: "pt",
        name: "Portuguese",
    },
    Language {
        option: "Russian",
        code: "ru",
        name: "Russian",
    },
    Language {
        option: "Vietnamese",
        code: "vi",
        name: "Vietnamese",
    },
    Language {
        option: "Chinese",
        code: "zh",
        name: "Chinese",
    },
];

/// The language's settings from `text_<code>/language.def`
/// (`LocalizationManager::InitializeLanguage`): keys match case-insensitively, a non-empty
/// `separators` replaces the default `.?!` (zh ships `。`; ja/ko none), `wordmode=false` clears
/// [`Self::word_mode`]. PORT: `word_mode` (CJK font word-wrap) is not applied.
#[derive(Clone, PartialEq, Eq)]
pub struct LanguageDef {
    pub separators: String,
    pub word_mode: bool,
    pub fonts: String,
    pub locale: String,
}

impl Default for LanguageDef {
    fn default() -> Self {
        Self {
            separators: ".?!".to_owned(),
            word_mode: true,
            fonts: String::new(),
            locale: String::new(),
        }
    }
}

impl LanguageDef {
    pub fn parse(data: &[u8]) -> Self {
        let mut def = Self::default();
        let text = String::from_utf8_lossy(data);
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if key.eq_ignore_ascii_case("separators") {
                if !value.is_empty() {
                    def.separators = value.to_owned();
                }
            } else if key.eq_ignore_ascii_case("wordmode") {
                def.word_mode = value != "false";
            } else if key.eq_ignore_ascii_case("fonts") {
                def.fonts = value.to_owned();
            } else if key.eq_ignore_ascii_case("locale") {
                def.locale = value.to_owned();
            }
        }
        def
    }

    /// Read `text_<code>/language.def` from the VFS; the default when absent
    /// (the English archive ships none).
    pub fn load(vfs: &Vfs, code: &str) -> Self {
        match vfs.read(&text!("text_", code, "/language.def")) {
            Ok(data) => Self::parse(&data),
            Err(_) => Self::default(),
        }
    }
}

/// The quest / conversation text override of `source_path` in language `code`:
/// `text_<code>/<basename>.txt` (basename between the last `/` and last `.`). Line i = text index
/// i of the embedded enUS table; UTF-8, empty lines kept (no trim, no BOM strip). Engine.dll
/// `PortableLocalization::Read` replaces the whole table; expansion overrides win foa > fg > aom >
/// root. `None` when no override exists: PORT: the caller keeps the embedded English (the engine
/// fails the load).
pub fn load_text_override(vfs: &Vfs, code: &str, source_path: &str) -> Option<Vec<String>> {
    let base = &source_path[source_path.rfind('/').map_or(0, |i| i + 1)..];
    let stem = &base[..base.rfind('.').unwrap_or(base.len())];
    let dir = format!("text_", code);
    for candidate in [
        format!(dir, "/foa/", stem, ".txt"),
        format!(dir, "/fg/", stem, ".txt"),
        format!(dir, "/aom/", stem, ".txt"),
        format!(dir, "/", stem, ".txt"),
    ] {
        if let Ok(data) = vfs.read(&candidate) {
            return Some(
                String::from_utf8_lossy(&data)
                    .split('\n')
                    .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
                    .collect(),
            );
        }
    }
    None
}

/// Tag → text. Each loaded file's keys and values live in one block of `blocks`; `tags` borrows from them
/// (the `'static` is a lie bounded by `self`: blocks are never mutated or dropped before the table, and
/// [`TagTable::get`] ties results to `&self`). Tables are rebuilt per mount and language, so the blocks are freed
/// with the table.
#[derive(Default)]
pub struct TagTable {
    tags: HashMap<&'static str, &'static str>,
    blocks: Vec<String>,
    /// Count of keys seen again after their first definition (first one wins).
    pub duplicates: usize,
    /// Count of non-comment lines without `=`.
    pub malformed: usize,
}

/// No tags: what a cache holds before the session's tags load.
pub static NO_TAGS: TagTable = TagTable {
    tags: HashMap::with_hasher(anvil_platform::hash::FixedState),
    blocks: Vec::new(),
    duplicates: 0,
    malformed: 0,
};

impl TagTable {
    /// Should a file with this (base) name be loaded as a tag file?
    /// Per `LoadTags`: the `txt` files of the localisation path whose
    /// name starts with `tags`, skipping `tags_console.txt`.
    pub fn is_tag_file(file_name: &str) -> bool {
        let base = file_name.rsplit('/').next().unwrap_or(file_name);
        let b = base.as_bytes();
        b.len() >= 4
            && b[..4].eq_ignore_ascii_case(b"tags")
            && b[b.len() - 4..].eq_ignore_ascii_case(b".txt")
            && !base.eq_ignore_ascii_case("tags_console.txt")
    }

    /// Tag files load newest expansion first (`tagsgdx3_*` … `tagsgdx1_*`, then base `tags_*`) and
    /// earlier files win (base ships "?" placeholders for the expansion classes' names): the
    /// engine adds sources gdx3, gdx2, gdx1, base (`Game::Initialize`) and `LoadTags` takes
    /// `FileSystem::GetMatchingFiles` order. Within a layer the port sorts by name, equivalent as
    /// no base tag file repeats another's key.
    pub fn sort_files(paths: &mut [&str]) {
        let layer = |p: &str| {
            let b = p.rsplit('/').next().unwrap_or(p).as_bytes();
            if b.len() > 7 && b[..7].eq_ignore_ascii_case(b"tagsgdx") && b[7].is_ascii_digit() {
                u32::from(b[7] - b'0')
            } else {
                0
            }
        };
        paths.sort_by(|a, b| layer(b).cmp(&layer(a)).then(a.cmp(b)));
    }

    pub fn add_file(&mut self, bytes: &[u8]) {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let text = String::from_utf8_lossy(bytes);
        let mut block = String::with_capacity(text.len());
        // Each tag's key range and value range in `block`.
        let mut spans: Vec<(Range<usize>, Range<usize>)> = Vec::new();
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                self.malformed += 1;
                continue;
            };
            let key = block.len();
            block.push_str(k);
            let value = block.len();
            block.extend(v.chars().filter(|&c| c != '{' && c != '}'));
            spans.push((key..value, value..block.len()));
        }
        // SAFETY: the block's heap buffer is stable and `self.blocks` keeps it alive as long as `self.tags`.
        let view: &'static str = unsafe { &*core::ptr::from_ref::<str>(block.as_str()) };
        self.blocks.push(block);
        for (k, v) in spans {
            match self.tags.entry(&view[k]) {
                Entry::Occupied(_) => self.duplicates += 1,
                Entry::Vacant(e) => {
                    e.insert(&view[v]);
                }
            }
        }
    }

    pub fn len(&self) -> usize {
        self.tags.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }

    pub fn get(&self, tag: &str) -> Option<&str> {
        self.tags.get(tag).copied()
    }
}

/// Default RGBA for a `^X` colour code (case-insensitive), from the engine's
/// letter→index table (`Ui::ColorCodeIndices`) and colour table (`Ui::ColorCodeColors`).
/// Letters J, N, U, V map to no colour (`None`).
pub fn color_code(c: char) -> Option<[f32; 4]> {
    const IDX: [u8; 26] = [
        11, 0, 9, 14, 17, 8, 1, 18, 10, 22, 13, 16, 12, 22, 6, 5, 19, 2, 7, 15, 22, 22, 3, 20, 4,
        21,
    ];
    const COLORS: [[f32; 3]; 22] = [
        [0.224, 0.667, 0.808], // 0  ^b blue
        [0.063, 0.918, 0.365], // 1  ^g green
        [1.0, 0.258, 0.0],     // 2  ^r red
        [1.0, 1.0, 1.0],       // 3  ^w white
        [1.0, 0.871, 0.271],   // 4  ^y yellow
        [0.738, 0.579, 0.776], // 5  ^p purple
        [0.95, 0.64, 0.3],     // 6  ^o orange
        [0.6, 0.6, 0.6],       // 7  ^s silver/grey
        [1.0, 0.411, 0.705],   // 8  ^f fuchsia
        [0.0, 1.0, 1.0],       // 9  ^c cyan
        [0.65, 0.22, 1.0],     // 10 ^i indigo
        [0.5, 1.0, 0.831],     // 11 ^a aqua
        [0.5, 0.0, 0.0],       // 12 ^m maroon
        [0.941, 0.901, 0.549], // 13 ^k khaki
        [0.1, 0.1, 0.1],       // 14 ^d dark
        [0.0, 1.0, 0.82],      // 15 ^t teal
        [0.57, 0.797, 0.0],    // 16 ^l lime
        [0.592, 0.506, 0.373], // 17 ^e (tan; common in item text)
        [0.83, 0.8, 0.675],    // 18 ^h
        [0.761, 0.69, 0.777],  // 19 ^q
        [0.216, 0.369, 0.161], // 20 ^x
        [0.4, 0.6, 1.0],       // 21 ^z
    ];
    let u = c.to_ascii_uppercase();
    if !u.is_ascii_uppercase() {
        return None;
    }
    let i = IDX[(u as u8 - b'A') as usize] as usize;
    COLORS.get(i).map(|c| [c[0], c[1], c[2], 1.0])
}

/// Remove `^X` colour codes and `&b/&i/&s` style codes, unescaping `^^`/`&&`.
pub fn strip_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if (c == '^' || c == '&') && it.peek().is_some() {
            let n = *it.peek().unwrap();
            if n == c {
                out.push(c);
                it.next();
                continue;
            }
            let code = n.to_ascii_lowercase();
            let is_code = if c == '^' {
                code.is_ascii_alphabetic() || code == '-'
            } else {
                matches!(code, 'b' | 'i' | 's')
            };
            if is_code {
                it.next();
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// The grammatical forms a localised string can carry: `[xx]` markers in front of a variant
/// (`InternalParam::StringToGender`: `ms`, `mp`, `fs`, `fp`, `ns`, `np` = 0..=5), used two ways:
/// - a *noun* (item base name) starts with its own marker, `[fs]Hose`: it gives the gender and is
///   not shown (`noun`, `marker`);
/// - an *adjective* (prefix / quality / style) lists one variant per form,
///   `[ms]Abgenutzter[fs]Abgenutzte[ns]Abgenutztes[mp]…`, and the noun's gender picks one
///   (`adjective`, `LocalizationManager::BuildFinalString`'s `%Na<i>`).
///
/// Player-sex strings use only `[ms]` / `[fs]`, as `[ms]Soldat[fs]Soldatin` or the bracketed
/// `[[ms]Sterblicher[fs]Sterbliche]` (`genderize`, `LocalizationManager::GenderizeText`).
pub mod gender {
    use anvil_platform::borrow::Cow;
    use anvil_platform::string::String;

    const MARKERS: [&str; 6] = ["ms", "mp", "fs", "fp", "ns", "np"];
    /// Index of masculine singular, the default gender (a missing dependency reads as 0).
    pub const MALE: u8 = 0;
    /// Index of feminine singular.
    pub const FEMALE: u8 = 2;

    /// The marker at the start of `s` (`[ms]`..`[np]`, 4 bytes): its gender index.
    pub fn marker(s: &str) -> Option<u8> {
        let b = s.as_bytes();
        if b.len() < 4 || b[0] != b'[' || b[3] != b']' {
            return None;
        }
        MARKERS
            .iter()
            .position(|m| m.as_bytes() == &b[1..3])
            .map(|i| i as u8)
    }

    /// The variants of `s`: each marker's gender and its text up to the next `[` or `]`
    /// (the engine's variant end), outer spaces trimmed.
    fn variants(s: &str) -> impl Iterator<Item = (u8, &str)> {
        let mut at = 0;
        core::iter::from_fn(move || {
            while let Some(p) = s[at..].find('[') {
                let start = at + p;
                at = start + 1;
                let Some(g) = marker(&s[start..]) else {
                    continue;
                };
                let from = start + 4;
                let end = s[from..].find(['[', ']']).map_or(s.len(), |e| from + e);
                at = end;
                return Some((g, s[from..end].trim()));
            }
            None
        })
    }

    /// A noun's display text: its leading marker and the spaces after it dropped (the text up to
    /// the next marker when there are several). Text without a marker is returned as is.
    pub fn noun(s: &str) -> &str {
        if marker(s).is_some() {
            variants(s).next().map_or(s, |(_, v)| v)
        } else {
            s
        }
    }

    /// An adjective's variant for `gender` (`%Na<i>`): the variant with that marker, the first
    /// one when the string has none for it, the whole text when it has no markers at all.
    pub fn adjective(s: &str, gender: u8) -> &str {
        if !s.starts_with('[') {
            return s;
        }
        let mut first = None;
        for (g, v) in variants(s) {
            if g == gender {
                return v;
            }
            first.get_or_insert(v);
        }
        first.unwrap_or(s)
    }

    /// Resolves the player-sex forms of `text` for a male or female player: a bracketed group
    /// `[[ms]a[fs]b]` becomes the variant for the sex (the brackets go), a marker run
    /// `[ms]a[fs]b` likewise, other text is kept. A group without the sex's marker keeps its
    /// first variant. Text with no marker is returned unchanged.
    pub fn genderize(text: &str, male: bool) -> Cow<'_, str> {
        if !text.contains("[ms]") && !text.contains("[fs]") {
            return Cow::Borrowed(text);
        }
        let want = if male { MALE } else { FEMALE };
        let mut out = String::with_capacity(text.len());
        let mut i = 0;
        while i < text.len() {
            let rest = &text[i..];
            // `[[ms]…]`: an outer bracket directly in front of a marker run, closed by a `]`.
            if rest.starts_with('[') && marker(&rest[1..]).is_some() {
                let pos = run_end(rest, 1);
                if rest[pos..].starts_with(']') {
                    out.push_str(pick(&rest[1..pos], want));
                    i += pos + 1;
                    continue;
                }
            }
            // A bare marker run, up to the first `]` or non-marker `[`, or the end of the text.
            if marker(rest).is_some() {
                let end = run_end(rest, 0);
                out.push_str(pick(&rest[..end], want));
                i += end;
                continue;
            }
            let c = rest.chars().next().unwrap_or(' ');
            out.push(c);
            i += c.len_utf8();
        }
        Cow::Owned(out)
    }

    /// The end of the marker run starting at byte `from` of `s`: each variant lasts to the next
    /// `[` or `]`, and the run goes on while a marker follows.
    fn run_end(s: &str, from: usize) -> usize {
        let mut end = from;
        while marker(&s[end..]).is_some() {
            let start = end + 4;
            end = s[start..].find(['[', ']']).map_or(s.len(), |e| start + e);
        }
        end
    }

    /// The variant for `want` in a marker group, the first when it has none for it.
    fn pick(group: &str, want: u8) -> &str {
        let mut first = None;
        for (g, v) in variants(group) {
            if g == want {
                return v;
            }
            first.get_or_insert(v);
        }
        first.unwrap_or("")
    }
}
