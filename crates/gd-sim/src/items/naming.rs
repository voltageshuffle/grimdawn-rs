//! Display names. `Armor/Weapon::GetGameDescription` (Game.dll) localises
//! `tagItemNameOrder`
//! (`{%_s0}{%_s1}{%_s2}{%_s3}{%_s4}`) with prefix name, quality tag, style
//! tag, base name tag and suffix name. The `_` flag makes
//! `LocalizationManager::BuildFinalString` (Engine) insert a
//! space before a non-empty parameter when the output is already non-empty;
//! string parameters are tag names resolved through the tag
//! table; a missing tag shows the raw string (`LocalizationManager::
//! GetText` Engine: the tag text itself, prefixed "Tag not
//! found: " only with the `ShowTagErrors` debug switch). Stackable items use
//! `tagItemNameAndStack` when the stack is > 1.
use super::resolve::{NameTags, ResolvedItem};
use crate::prelude::*;
use gd_formats::text::{TagTable, gender, strip_markup};

fn lookup<'a>(tags: &'a TagTable, tag: &'a str) -> &'a str {
    if tag.is_empty() {
        ""
    } else {
        tags.get(tag).unwrap_or(tag)
    }
}

const DEFAULT_ORDER: &str = "{%_s0}{%_s1}{%_s2}{%_s3}{%_s4}";

/// Joins the localised parts as `tagItemNameOrder` says (`LocalizationManager::BuildFinalString`).
///
/// The format lists parameters 0..=4 (prefix, quality, style, base name, suffix) in the
/// language's order (Korean and Chinese put the suffix first, French the base name first). `%_sN`
/// is the part's text with its leading gender marker dropped; `%_Mai` is part `i` as an
/// adjective, in the form of part `M`'s gender (the base name's `[fs]` / `[ms]`…, masculine
/// singular when it has none). The `_` flag writes a space before a non-empty part when
/// something precedes it. A `$` and the braces of the tag file are not output.
pub(crate) fn compose(tags: &TagTable, n: &NameTags) -> String {
    let parts: [&str; 5] =
        [n.prefix, n.quality, n.style, n.base, n.suffix].map(|t| lookup(tags, t));
    let genders = parts.map(gender::marker);
    let order = tags.get("tagItemNameOrder").unwrap_or(DEFAULT_ORDER);
    let mut out = String::new();
    let mut chars = order.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if matches!(c, '{' | '}' | '$') {
            continue;
        }
        if c != '%' {
            out.push(c);
            continue;
        }
        // Modifiers (`_`, the adjective's dependency digits), the type letter, the part index.
        let mut spaced = false;
        let mut dependency = None;
        while let Some(&(_, m)) = chars.peek() {
            match m {
                '_' => spaced = true,
                '0'..='9' => {
                    let d = u32::from(m as u8 - b'0');
                    dependency = Some(dependency.map_or(d, |v: u32| v * 10 + d));
                }
                '+' | '.' => {}
                _ => break,
            }
            chars.next();
        }
        let Some((_, kind)) = chars.next() else { break };
        let mut index = None;
        while let Some(&(_, d)) = chars.peek() {
            let Some(d) = d.to_digit(10) else { break };
            index = Some(index.map_or(d, |v: u32| v * 10 + d));
            chars.next();
        }
        let Some(&part) = index.and_then(|i| parts.get(i as usize)) else {
            continue;
        };
        let text = match kind {
            'a' => {
                let gender = dependency
                    .and_then(|d| genders.get(d as usize).copied().flatten())
                    .unwrap_or(gender::MALE);
                gender::adjective(part, gender)
            }
            _ => gender::noun(part),
        };
        if text.is_empty() {
            continue;
        }
        if spaced && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(text);
    }
    out.truncate(out.trim_end().len());
    let lead = out.len() - out.trim_start().len();
    out.drain(..lead);
    out
}

pub fn item_name(tags: &TagTable, item: &ResolvedItem) -> String {
    let base = compose(tags, &item.name);
    let base = strip_markup(&base);
    if item.item.stack_count > 1 && item.max_stack > 1 {
        format!(base, " (", item.item.stack_count, ")")
    } else {
        base
    }
}

/// Names for non-equipment records (relics, components, potions, notes):
/// `Item::GetGameDescription` uses the record's `description` tag.
pub fn record_name(tags: &TagTable, rec: &gd_formats::arz::Record) -> String {
    for key in ["itemNameTag", "description"] {
        if let Some(t) = rec.str(key) {
            return strip_markup(gender::noun(lookup(tags, t)));
        }
    }
    String::new()
}

/// `GetGameDescription` of a bare record (no affixes), markup stripped: the
/// equipment name (quality, style and base tag, `tagItemNameOrder`), else
/// [`record_name`].
pub fn record_description(tags: &TagTable, rec: &gd_formats::arz::Record) -> String {
    if !super::resolve::is_equipment_class(rec.class) {
        return record_name(tags, rec);
    }
    let n = NameTags {
        quality: rec.str("itemQualityTag").unwrap_or(""),
        style: rec.str("itemStyleTag").unwrap_or(""),
        base: rec.str("itemNameTag").unwrap_or(""),
        ..Default::default()
    };
    strip_markup(&compose(tags, &n))
}

/// A gold pile's name and its colour (`OneShot_Gold::GetGameDescription` /
/// `GetUIGameDescription`): `tagMoneyFormat` localised with the amount and `name_tag`,
/// spacing kept; only `^n`, line breaks and the outer spaces / braces are removed
/// (`Game::StripTextFormatting`, `Game::TrimTextBraces`). The colour is the format's own
/// colour code (`None`: it has none and the classification's colour shows).
pub fn money_label(tags: &TagTable, name_tag: &str, amount: u32) -> (String, Option<[f32; 4]>) {
    use super::tooltip::{Arg, format_spaced};
    let fmt = tags.get("tagMoneyFormat").unwrap_or("tagMoneyFormat");
    let name = tags.get(name_tag).unwrap_or(name_tag);
    let color = fmt
        .split('^')
        .nth(1)
        .and_then(|s| s.chars().next())
        .and_then(gd_formats::text::color_code);
    (
        format_spaced(fmt, &[Arg::Num(amount as f32), Arg::Str(name)]),
        color,
    )
}
