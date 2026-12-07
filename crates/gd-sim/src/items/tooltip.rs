//! Item tooltip text from the game's format tags.
//!
//! Each attribute class has a display tag ([`DISPLAY_TAGS`]);
//! ranges use the tag + `R` with (min, max); requirements use
//! `MeetsRequirement` / `FailsRequirement[WithReduction]` ([`requirement_lines_reduced`]).
//! The base classes build their text in code (`DamageBasePhysical[R]` +
//! `DamageBasePierceRatio`, `DefenseAbsorptionProtection`); the weapon's
//! base attack speed (base + the modifier table's affix) is the
//! attacks-per-second line ([`attack_speed_line`], the player's speed and
//! the weapon animation's rate passed in).
//! Duration damage (`DamageAttributeDur::GetText`, `DamageAttributeAbs::
//! GetText`) shows the total (per-second value
//! × duration, `DamageSingleFormat` / `DamageRangeFormat`), then the type tag,
//! then `tagPerSecond` for a 1 s duration, else `DamageSingleFormatTime` /
//! `DamageRangeFormatTime`; nothing without both damage and duration. Fixed
//! duration effects (`DamageAttributeDurFixed::GetText`: slows, reductions,
//! OA / DA, fumble) show the value itself, the tag right after it and the
//! `DamageFixed*` time ("30% Slow target for 3 Seconds"); reflexes and
//! influences (stun, freeze, confusion...) pass that time as the tag's `%t0`
//! (`DamageFixed*` / `RetaliationFixed*`). Any chance > 0 prefixes the class's
//! chance tag (`tagChanceOf`, `tagChanceTo` for freeze reflexes).
//! Line order (`Armor` / `Weapon` / `WeaponArmor::CreateUIAttributeText`):
//! each store's attributes write into its text
//! lists in creation order; base lines come first (armour: base protection;
//! weapons: base damage then base attack speed; shields / off-hands: base
//! damage then base protection), then damage, conversion, character,
//! defense, retaliation, skill and requirement-reduction attributes. A
//! store's second and third lists are kept in creation order here.
//! Armour (`DefenseAttribute_BaseProtectionAbsorption::CreateText`): the base record's
//! `defensiveProtection` alone is the base line (`DefenseAbsorptionProtection`); the affixes'
//! protection and bonus protection and the base's bonus protection are `DefenseAbsorptionProtectionPlus`
//! ("+N Armor"), the defense store's first bonus line ([`armor_lines`]).
//! Requirements ([`requirement_lines`]): every item class takes the level reduction (attribute 54,
//! `Item::GetUIRequirementText`); the attribute lines take the class's reduction
//! (`ItemEquipment::GetUIRequirementText`) or, for a component, relic or augment, only the global one
//! (`ItemRelic::GetUIRequirementText` and its siblings). [`requirements_met`] is
//! `AreRequirementsMet` (the component / augment hint lines).
//! The details (Ctrl) view appends each attribute's `_Min` / `_Max` range
//! numbers to its line ([`range_numbers`], [`stat_lines_ranged_speed`]).
use super::display_tags::DISPLAY_TAGS;
use super::resolve::{Attr, ResolvedItem, StoreKind};
use crate::attributes::AttrFamily;
use crate::prelude::*;
use gd_formats::text::TagTable;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Name,
    Base,
    Bonus,
    Requirement { met: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    pub kind: LineKind,
    pub class: u8,
    /// The `GameTextLine` bitmap drawn before the text: (texture path, scale; width =
    /// texture size × scale × UI scale, `GameTextString::GetIconWidth`).
    pub icon: Option<(String, f32)>,
}

#[derive(Debug, Clone, Copy)]
pub enum Arg<'a> {
    Num(f32),
    Str(&'a str),
}

/// Formats a tag text: `%[+][.p](f|d|t|s|g)N` arguments and `^c` colour
/// codes (dropped) anywhere; `{`/`}` grouping (kept in raw tag files, removed
/// by the tag loader) is ignored. A `%` not starting a spec is literal, as is
/// a `%[+][.p]` not followed by a conversion letter. Whitespace runs collapse
/// to one space and the ends are trimmed. Numbers follow the engine's params
/// (`LocalizationManager::FindParamTypes` picks them, `BuildFinalString` joins them): `f`
/// and `g` are the one float param (`LocalizationManager::FloatParamToString`), printed as C
/// `%.Nf` (`%+.Nf` with `+`) with only a final `.0` dropped, so `%.1f` of 3 is `3` but
/// `%.2f` of 1.5 is `1.50`; `d` an int (`LocalizationManager::IntParamToString`), with a `+`
/// only above 0.
pub fn format(fmt: &str, args: &[Arg]) -> String {
    render(fmt, args, false)
}

pub fn format_rich(fmt: &str, args: &[Arg]) -> String {
    render(fmt, args, true)
}

/// [`format`] keeping the text's own spacing (a tag's double spaces; only the ends are trimmed).
pub fn format_spaced(fmt: &str, args: &[Arg]) -> String {
    let mut s = expand(fmt, args, false, false);
    trim_in_place(&mut s);
    s
}

fn render(fmt: &str, args: &[Arg], rich: bool) -> String {
    expand(fmt, args, rich, true)
}

/// Longest `%.p` precision (bad-data guard: an unbounded `%.999999999f` would allocate a
/// gigabyte).
const MAX_PRECISION: usize = 20;

/// The text being expanded: with `collapse`, whitespace runs are written as one
/// space and the ends are trimmed as the text is written.
struct Text {
    s: String,
    collapse: bool,
    space: bool,
}

impl Text {
    fn push(&mut self, c: char) {
        if self.collapse && c.is_whitespace() {
            self.space = !self.s.is_empty();
        } else {
            self.flush();
            self.s.push(c);
        }
    }

    fn flush(&mut self) -> usize {
        if core::mem::take(&mut self.space) {
            self.s.push(' ');
        }
        self.s.len()
    }
}

impl core::fmt::Write for Text {
    fn write_str(&mut self, t: &str) -> core::fmt::Result {
        if self.collapse {
            t.chars().for_each(|c| self.push(c));
        } else {
            self.s.push_str(t);
        }
        Ok(())
    }
}

fn trim_in_place(s: &mut String) {
    s.truncate(s.trim_end().len());
    let lead = s.len() - s.trim_start().len();
    s.drain(..lead);
}

fn expand(fmt: &str, args: &[Arg], rich: bool, collapse: bool) -> String {
    use core::fmt::Write as _;
    let mut out = Text {
        s: String::with_capacity(fmt.len()),
        collapse,
        space: false,
    };
    let mut b = fmt.char_indices().peekable();
    while let Some((at, x)) = b.next() {
        match x {
            '{' | '}' => {}
            '^' => {
                let c = b.next();
                if rich && let Some((_, c)) = c {
                    out.push('^');
                    out.push(c);
                }
            }
            '%' => {
                let digit = |&(_, c): &(usize, char)| c.is_ascii_digit();
                let value = |d: char| usize::from(d as u8 - b'0');
                let plus = b.next_if(|&(_, c)| c == '+').is_some();
                let mut prec = 0;
                if b.next_if(|&(_, c)| c == '.').is_some() {
                    while let Some((_, d)) = b.next_if(digit) {
                        prec = (prec * 10 + value(d)).min(MAX_PRECISION);
                    }
                }
                let conv = b.next_if(|&(_, c)| matches!(c, 'f' | 'd' | 't' | 's' | 'g'));
                let Some((_, conv)) = conv else {
                    let end = b.peek().map_or(fmt.len(), |&(i, _)| i);
                    out.write_str(&fmt[at..end]).unwrap();
                    continue;
                };
                // An index past `usize` reads argument 0.
                let mut idx = Some(0usize);
                while let Some((_, d)) = b.next_if(digit) {
                    idx = idx.and_then(|i| i.checked_mul(10)?.checked_add(value(d)));
                }
                let v = match args.get(idx.unwrap_or(0)) {
                    Some(Arg::Str(s)) => {
                        if plus && !s.starts_with('-') {
                            out.push('+');
                        }
                        out.write_str(s).unwrap();
                        continue;
                    }
                    Some(Arg::Num(v)) => *v,
                    None => {
                        if plus {
                            out.push('+');
                        }
                        continue;
                    }
                };
                // Numbers have no whitespace.
                out.flush();
                out.s.push_str(&number(conv, plus, prec, v));
            }
            other => out.push(other),
        }
    }
    out.s
}

/// One numeric argument as the engine's param prints it (`conv` the tag's letter, `plus` its `+`,
/// `prec` its `.N`): `f`, `g` (and `s`) the float param, printed as C `%.Nf` (`%+.Nf`) with only a
/// final `.0` dropped (`LocalizationManager::FloatParamToString`: `%.1f` of 3 is `3`, `%.2f` of
/// 1.5 is `1.50`); `d` the int param, with a `+` only above 0 (`LocalizationManager::IntParamToString`);
/// `t` (a text param the game never feeds a number) a whole number or one decimal.
/// Ties: `FloatParamToString` prints through `__stdio_common_vswprintf_s` of the UCRT (imported as `api-ms-win-crt-stdio`,
/// default printf options: no legacy flag changes rounding), which since Windows 10 2004 rounds an exactly
/// representable tie to even (12.5 → "12", 0.125 → `%.2f` "0.12"; an f32 widens to f64 exactly): the same as Rust's
/// `{:.N}`. The ucrtbase 10.0.10240 the install bundles (apiset names resolve to the system's on Windows 10+) rounded ties up.
pub(crate) fn number(conv: char, plus: bool, prec: usize, v: f32) -> String {
    use core::fmt::Write as _;
    let mut s = String::new();
    match conv {
        'd' => write!(s, "{}", v as i64),
        't' => write!(s, "{}", Num(v)),
        _ => write!(s, "{v:.prec$}"),
    }
    .unwrap();
    if conv != 'd' && conv != 't' && s.len() > 2 && s.ends_with(".0") {
        s.truncate(s.len() - 2);
    }
    let positive = if conv == 'd' {
        v as i64 > 0
    } else {
        !s.starts_with('-')
    };
    if plus && positive {
        s.insert(0, '+');
    }
    s
}

struct Num(f32);

impl core::fmt::Display for Num {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let v = self.0;
        if (v - v.round()).abs() < 0.05 {
            write!(f, "{}", v.round() as i64)
        } else {
            write!(f, "{v:.1}")
        }
    }
}

fn class_tag(class: &str) -> Option<&'static str> {
    DISPLAY_TAGS
        .binary_search_by(|(c, _)| (*c).cmp(class))
        .ok()
        .map(|i| DISPLAY_TAGS[i].1)
}

/// What the lines of an attribute read besides the attribute itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct LineCtx {
    /// The [`attack_speed_line`] player context (player base attack speed, weapon animation
    /// rate); `None` leaves that line out.
    pub speed: Option<(f32, f32)>,
    /// An item's own armour attribute sums the base record's `defensiveProtection` with the
    /// affixes' shares: this is the base record's part ([`armor_lines`]). `None`: the
    /// attribute holds one record's values (a component's, an augment's), its
    /// `defensiveProtection` is the base.
    pub base_protection: Option<f32>,
}

pub fn attribute_line(tags: &TagTable, a: &Attr) -> Option<String> {
    attr_text(tags, a, LineCtx::default(), false)
}

pub fn attribute_line_rich(tags: &TagTable, a: &Attr) -> Option<String> {
    attr_text(tags, a, LineCtx::default(), true)
}

const BASE_PROTECTION: &str = "DefenseAttribute_BaseProtectionAbsorption";

/// The two lines of `DefenseAttribute_BaseProtectionAbsorption::CreateText`: the base protection
/// (`DefenseAbsorptionProtection`, first list; nothing at 0) and, for the rest (the affixes'
/// protection and bonus protection and the base's bonus protection, `DefenseAbsorptionProtectionPlus`,
/// second list; nothing at 0).
fn armor_lines(tags: &TagTable, a: &Attr, base: Option<f32>, rich: bool) -> [Option<String>; 2] {
    let prot = a.get("defensiveProtection").unwrap_or(0.0);
    let bonus = a.get("defensiveBonusProtection").unwrap_or(0.0);
    let base = base.unwrap_or(prot);
    let one = |key: &str, v: f32| {
        let f = tags.get(key)?;
        (v != 0.0).then(|| render(f, &[Arg::Num(v)], rich))
    };
    [
        one("DefenseAbsorptionProtection", base),
        one("DefenseAbsorptionProtectionPlus", (prot - base) + bonus),
    ]
}

/// The weapon's base attack speed line (`CharAttributeVal_BaseAttackSpeed::CreateText`):
/// (`value` + 1) × `player_speed` × `anim_rate`, localised with `tagAttackSpeed`. Nothing
/// when not positive (without a main player `GameEngine::GetPlayerBaseAttackSpeed` is 0).
///
/// `player_speed` is that getter: the player's accumulated `AttackSpeed` value × (1 + its
/// modifier %) × (1 + its multiplier); `anim_rate` the weapon animation's
/// `GetFrameRate / GetLength`, 1 without one.
pub fn attack_speed_line(
    tags: &TagTable,
    value: f32,
    player_speed: f32,
    anim_rate: f32,
    rich: bool,
) -> Option<String> {
    let speed = (value + 1.0) * player_speed * anim_rate;
    if speed <= 0.0 {
        return None;
    }
    let f = tags.get("tagAttackSpeed")?;
    Some(render(f, &[Arg::Num(speed)], rich))
}

/// The fixed-duration tag stem of a reflex / influence class (`DamageFixed` /
/// `RetaliationFixed`, the `DamageAttributeReflex` / `DamageAttributeInfluence`
/// constructors and their retaliation subclasses'), `None` for other classes.
fn fixed_time_stem(class: &str) -> Option<&'static str> {
    let (kind, stem) = if let Some(k) = class.strip_prefix("DamageAttribute") {
        (k, "DamageFixed")
    } else {
        (
            class.strip_prefix("RetaliationAttribute")?,
            "RetaliationFixed",
        )
    };
    let influence = kind
        .strip_prefix("Abs_")
        .is_some_and(|k| matches!(k, "Confusion" | "Convert" | "Disruption" | "Fear" | "Taunt"));
    (kind.starts_with("Reflex_") || influence).then_some(stem)
}

/// A `DamageAttributeDurFixed` class (its `GetText` / `CreateRangeNumbers`): the
/// `DamageAttributeDur_*` / `RetaliationAttributeDur_*` effects that are no damage
/// over time (slows, reductions, OA / DA, fumble, damage multiplier).
fn is_dur_fixed(class: &str) -> bool {
    let Some(ty) = class
        .strip_prefix("DamageAttributeDur_")
        .or_else(|| class.strip_prefix("RetaliationAttributeDur_"))
    else {
        return false;
    };
    !matches!(
        ty,
        "Physical"
            | "Bleeding"
            | "Cold"
            | "Fire"
            | "Lightning"
            | "Poison"
            | "Chaos"
            | "Life"
            | "Aether"
            | "LifeLeach"
            | "ManaLeach"
    )
}

fn attr_text(tags: &TagTable, a: &Attr, ctx: LineCtx, rich: bool) -> Option<String> {
    let t = |k: &str| tags.get(k);
    // `ConversionAttribute::GetText`: `tagDamageConversion` (percent, `tagConversion<in>`,
    // `tagConversion<out>`), or `tagDamageRemoval` (percent, in) when the out type has no
    // name; nothing at 0 %.
    if a.class == "ConversionAttribute" {
        let pct = a
            .values
            .iter()
            .find(|(k, _)| k.starts_with("conversionPercentage"))
            .map(|x| x.1)?;
        if pct * 0.01 <= 0.0 {
            return None;
        }
        let ty = |p: &str| {
            a.values
                .iter()
                .find_map(|(k, _)| {
                    k.strip_prefix(p)
                        .and_then(|r| r.split_once(':'))
                        .map(|(_, n)| n)
                })
                .filter(|n| !n.is_empty())
                .and_then(|n| t(&format!("tagConversion{n}")))
        };
        let inp = ty("conversionInType")?;
        return Some(match ty("conversionOutType") {
            Some(out) => render(
                t("tagDamageConversion")?,
                &[Arg::Num(pct), Arg::Str(inp), Arg::Str(out)],
                rich,
            ),
            None => render(
                t("tagDamageRemoval")?,
                &[Arg::Num(pct), Arg::Str(inp)],
                rich,
            ),
        });
    }
    // By field: merged stores use a generic class (`CharAttribute`) and one
    // class can cover several fields.
    let (f0, first) = a.values.first().map(|(k, v)| (&**k, *v))?;
    let def = crate::attributes::lookup(f0).or_else(|| crate::attributes::class_def(a.class))?;
    let v = |f: Option<&str>| f.and_then(|f| a.get(f)).unwrap_or(0.0);
    match a.class {
        "DamageAttribute_BasePhysical" => {
            let (min, max) = (v(def.min), v(def.max));
            if max <= 0.0 {
                return None;
            }
            let mut s = if max > min + 0.5 {
                let f = t("DamageBasePhysicalR")?;
                render(f, &[Arg::Num(min), Arg::Num(max)], rich)
            } else {
                render(t("DamageBasePhysical")?, &[Arg::Num(min)], rich)
            };
            let ratio = a.get("offensivePierceRatioMin").unwrap_or(0.0);
            if ratio > 0.0
                && let Some(f) = t("DamageBasePierceRatio")
            {
                s.push('\n');
                s.push_str(&render(f, &[Arg::Num(ratio)], rich));
            }
            return Some(s);
        }
        BASE_PROTECTION => {
            let [base, plus] = armor_lines(tags, a, ctx.base_protection, rich);
            return match (base, plus) {
                (Some(b), Some(p)) => Some(format!("{b}\n{p}")),
                (b, p) => b.or(p),
            };
        }
        // No player context, no line (the engine's `GetPlayerBaseAttackSpeed` is 0
        // without a main player).
        "CharAttributeVal_BaseAttackSpeed" => {
            return ctx
                .speed
                .and_then(|(p, r)| attack_speed_line(tags, first, p, r, rich));
        }
        _ => {}
    }
    let tag = class_tag(def.class).or_else(|| class_tag(a.class))?;
    let chance = v(def.chance);
    let mut s = match def.family {
        AttrFamily::OffenseDuration | AttrFamily::RetaliationDuration => {
            let (min, dmin) = (v(def.min), v(def.duration_min));
            let (max, dmax) = (v(def.max).max(min), v(def.duration_max).max(dmin));
            if (min == 0.0 && max == 0.0) || (dmin == 0.0 && dmax == 0.0) {
                return None;
            }
            // `DamageAttributeDurFixed::GetText`: the value itself, the type tag right
            // after it ("30" + "% Slow target"), then `DamageFixedSingleFormatSecond` (1 s) /
            // `DamageFixedSingleFormatTime` / `DamageFixedRangeFormatTime`.
            let fixed = is_dur_fixed(def.class) || is_dur_fixed(a.class);
            let (lo, hi) = if fixed {
                (min, max)
            } else {
                (min * dmin, max * dmax)
            };
            let total = if lo == hi {
                let f = t("DamageSingleFormat").unwrap_or("%.0f0");
                render(f, &[Arg::Num(lo)], rich)
            } else {
                let f = t("DamageRangeFormat").unwrap_or("%.0f0-%.0f1");
                render(f, &[Arg::Num(lo), Arg::Num(hi)], rich)
            };
            let raw_tag = t(tag)?;
            let body = render(raw_tag, &[], rich);
            let time = if fixed {
                let key = if dmin != dmax {
                    "DamageFixedRangeFormatTime"
                } else if dmin == 1.0 {
                    "DamageFixedSingleFormatSecond"
                } else {
                    "DamageFixedSingleFormatTime"
                };
                render(
                    t(key).unwrap_or(""),
                    &[Arg::Num(dmin), Arg::Num(dmax)],
                    rich,
                )
            } else if dmin != dmax {
                let f = t("DamageRangeFormatTime").unwrap_or("");
                render(f, &[Arg::Num(dmin), Arg::Num(dmax)], rich)
            } else if dmin == 1.0 {
                render(t("tagPerSecond").unwrap_or(""), &[], rich)
            } else {
                let f = t("DamageSingleFormatTime").unwrap_or("");
                render(f, &[Arg::Num(dmin)], rich)
            };
            let mut s = total;
            if !fixed || raw_tag.starts_with(char::is_whitespace) {
                s.push(' ');
            }
            s.push_str(&body);
            s.push(' ');
            s.push_str(&time);
            trim_in_place(&mut s);
            s
        }
        // `DamageAttributeDurMod::GetText`: no value but a duration modifier, on a class
        // with a `GetDamageTypeTag` virtual (only `DamageAttributeDurMod_Poison`):
        // `IncreasedDuration` (modifier, type text) instead of the value tag.
        AttrFamily::OffenseDurationModifier | AttrFamily::RetaliationDurationModifier
            if a.class == "DamageAttributeDurMod_Poison"
                && v(def.modifier) <= 0.0
                && v(def.duration_modifier) > 0.0 =>
        {
            render(
                t("IncreasedDuration")?,
                &[
                    Arg::Num(v(def.duration_modifier)),
                    Arg::Str(t("DamageDurationPoison")?),
                ],
                rich,
            )
        }
        _ => {
            let min = if def.min.is_some() { v(def.min) } else { first };
            let max = def
                .max
                .and_then(|f| a.get(f))
                .or_else(|| {
                    def.min
                        .and_then(|f| f.strip_suffix("Min"))
                        .and_then(|b| a.get(&format!("{b}Max")))
                })
                .unwrap_or(0.0);
            if min == 0.0 && max == 0.0 {
                return None;
            }
            // A reflex or influence passes its duration as `%t0` text
            // (`DamageAttributeAbs::GetText`): the constructors' `DamageFixed*` /
            // `RetaliationFixed*` tags, `...SingleFormatSecond` when min == max == 1,
            // `...SingleFormatTime` when min == max, else `...RangeFormatTime`.
            if let Some(stem) = fixed_time_stem(def.class).or_else(|| fixed_time_stem(a.class)) {
                let max = max.max(min);
                let key = if max != min {
                    "RangeFormatTime"
                } else if min == 1.0 {
                    "SingleFormatSecond"
                } else {
                    "SingleFormatTime"
                };
                let f = t(&format!("{stem}{key}")).unwrap_or("");
                let when = render(f, &[Arg::Num(min), Arg::Num(max)], rich);
                render(
                    t(tag)?,
                    &[Arg::Str(&format!(" {}", when.trim_start()))],
                    rich,
                )
            } else {
                // A negative value without a max field is no range (a curse's
                // "-50% Movement Speed").
                let ranged = max > min + 0.5 && max > 0.0;
                match t(&format!("{tag}R")) {
                    Some(fr) if ranged => render(fr, &[Arg::Num(min), Arg::Num(max)], rich),
                    // No range tag: `%t0` takes the `DamageRangeFormat` text.
                    None if ranged => {
                        let f = t("DamageRangeFormat").unwrap_or("%.0f0-%.0f1");
                        let range = render(f, &[Arg::Num(min), Arg::Num(max)], rich);
                        render(t(tag)?, &[Arg::Str(&range)], rich)
                    }
                    _ => render(t(tag)?, &[Arg::Num(min)], rich),
                }
            }
        }
    };
    // `DamageAttributeDurMod::GetText`: after the value text, a positive duration
    // modifier appends `ImprovedTimeFormat` (" with +30% Increased Duration").
    if matches!(
        def.family,
        AttrFamily::OffenseDurationModifier | AttrFamily::RetaliationDurationModifier
    ) && !(a.class == "DamageAttributeDurMod_Poison" && v(def.modifier) <= 0.0)
    {
        let d = v(def.duration_modifier);
        if d > 0.0
            && let Some(f) = t("ImprovedTimeFormat")
        {
            s.push(' ');
            s.push_str(render(f, &[Arg::Num(d)], rich).trim());
        }
    }
    if chance > 0.0 {
        let key = if a.class == "DamageAttributeReflex_Freeze" {
            "tagChanceTo"
        } else {
            "tagChanceOf"
        };
        let prefix = t(key).map_or_else(
            || format!("{}% Chance of", Num(chance)),
            |f| render(f, &[Arg::Num(chance)], rich),
        );
        s = format!("{prefix} {s}");
    }
    Some(s)
}

/// The details (Ctrl) view's range numbers of one attribute, appended to its own line
/// (`ItemEquipment::Create*RangeText`: per slot of the store's non-global list, the `_Min`
/// attribute's `CreateRangeNumbers(_Max attribute)` in `DamageRangeFormatAppend`,
/// " [min-max]"). `min` / `max` are the slot's attributes of
/// [`super::resolve::AttrBounds`]. Per class (`CreateRangeNumbers` / `GetRangeNumbers`):
/// - character (`CharAttribute::CreateRangeNumbers`): the format `CharAttribute.format`
///   (`DamageSingleFormat`, `Float1Format` for life / energy regeneration) of
///   both values, unless both are 0; skill (`SkillAttribute`),
///   defense (`DefenseAttribute_Typical`): `DamageSingleFormat`,
///   same rule; conversion (`ConversionAttribute::CreateRangeNumbers`): the percentages;
/// - flat damage / reflexes (`DamageAttributeAbs`): per store its
///   single format `DamageAttributeAbs.singleFormat` when min == max, else `(` range format
///   `DamageAttributeAbs.rangeFormat` `)`
///   (`DamageSingleFormat` / `DamageRangeFormat`; the reflexes
///   `DamageInfluence*Format`), nothing when all four are 0;
/// - `DamageAttribute_Physical`: as flat damage, then the pierce
///   ratios when either is above 0;
/// - modifiers (`DamageAttributeAbsMod`): always the two modifiers;
///   duration modifiers (`DamageAttributeDurMod`): the modifiers
///   when either is not 0, then the duration modifiers when either is above 0;
/// - DoTs (`DamageAttributeDur`): the totals (per-second value
///   times duration, single or `(range)` per store), then the durations;
///   fixed-value effects (`DamageAttributeDurFixed`: slows,
///   reductions, OA / DA, fumble...): the values when any is not 0, then the
///   durations;
/// - base damage / armour / attack speed (`...AbsBase`, `_BasePhysical`,
///   `_BaseProtectionAbsorption`, `CharAttributeVal_BaseAttackSpeed`) and the
///   mana burn defenses: an empty `CreateRangeNumbers`.
///
/// `rich` keeps the `^X` colour codes ([`format_rich`]).
pub fn range_numbers(tags: &TagTable, min: &Attr, max: &Attr, rich: bool) -> Option<String> {
    fn t<'a>(tags: &'a TagTable, k: &'a str) -> &'a str {
        tags.get(k).unwrap_or(k)
    }
    let t = |k: &'static str| t(tags, k);
    let single = |f: &'static str, v: f32| render(t(f), &[Arg::Num(v)], rich);
    let append = |a: &str, b: &str| {
        render(
            t("DamageRangeFormatAppend"),
            &[Arg::Str(a), Arg::Str(b)],
            rich,
        )
    };
    // `(lo-hi)` or the single value, per store.
    let span = |sf: &'static str, rf: &'static str, lo: f32, hi: f32| {
        if lo == hi {
            single(sf, lo)
        } else {
            format!("({})", render(t(rf), &[Arg::Num(lo), Arg::Num(hi)], rich))
        }
    };
    let join = |parts: Vec<String>| {
        let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
        (!parts.is_empty()).then(|| format!(" {}", parts.join(" ")))
    };
    let pair = |f: &'static str, a: f32, b: f32| append(&single(f, a), &single(f, b));
    let first = |a: &Attr| a.values.first().map_or(0.0, |(_, v)| *v);
    let class = min.class;
    match class {
        "CharAttributeVal_BaseAttackSpeed"
        | "DamageAttribute_BasePhysical"
        | "DefenseAttribute_BaseProtectionAbsorption"
        | "DefenseAttribute_SkillProtectionAbsorption"
        | "DefenseAttributeAbs_ManaBurn"
        | "DefenseAttributeAbs_ManaBurnRatio" => return None,
        c if c.starts_with("DamageAttributeAbsBase") => return None,
        "CharAttribute" | "SkillAttribute" => {
            let (a, b) = (first(min), first(max));
            if a == 0.0 && b == 0.0 {
                return None;
            }
            let regen = min.values.first().is_some_and(|(k, _)| {
                k.eq_ignore_ascii_case("characterLifeRegen")
                    || k.eq_ignore_ascii_case("characterManaRegen")
            });
            let f = if regen {
                "Float1Format"
            } else {
                "DamageSingleFormat"
            };
            return join(vec![pair(f, a, b)]);
        }
        "ConversionAttribute" => {
            let pct = |a: &Attr| {
                a.values
                    .iter()
                    .find(|(k, _)| k.starts_with("conversionPercentage"))
                    .map_or(0.0, |x| x.1)
            };
            let (a, b) = (pct(min), pct(max));
            if a == 0.0 && b == 0.0 {
                return None;
            }
            return join(vec![pair("DamageSingleFormat", a, b)]);
        }
        _ => {}
    }
    let def = crate::attributes::class_def(class)?;
    let g = |a: &Attr, f: Option<&str>| f.and_then(|f| a.get(f)).unwrap_or(0.0);
    if class.starts_with("DefenseAttribute") {
        let (a, b) = (g(min, def.value), g(max, def.value));
        if a == 0.0 && b == 0.0 {
            return None;
        }
        return join(vec![pair("DamageSingleFormat", a, b)]);
    }
    match () {
        _ if class.contains("AbsMod_") => join(vec![pair(
            "DamageSingleFormat",
            g(min, def.modifier),
            g(max, def.modifier),
        )]),
        _ if class.contains("DurMod_") => {
            let (m0, m1) = (g(min, def.modifier), g(max, def.modifier));
            let (d0, d1) = (g(min, def.duration_modifier), g(max, def.duration_modifier));
            let mut parts = Vec::new();
            if m0 != 0.0 || m1 != 0.0 {
                parts.push(pair("DamageSingleFormat", m0, m1));
            }
            if d0 > 0.0 || d1 > 0.0 {
                parts.push(pair("DamageSingleFormat", d0, d1));
            }
            join(parts)
        }
        _ if class.contains("AttributeDur_") => {
            let v = |a: &Attr| {
                (
                    g(a, def.min),
                    g(a, def.max),
                    g(a, def.duration_min),
                    g(a, def.duration_max),
                )
            };
            let ((a0, a1, ad0, ad1), (b0, b1, bd0, bd1)) = (v(min), v(max));
            let (sf, rf) = ("DamageSingleFormat", "DamageRangeFormat");
            let mut parts = Vec::new();
            if is_dur_fixed(class) {
                if a0 != 0.0 || a1 != 0.0 || b0 != 0.0 || b1 != 0.0 {
                    parts.push(append(&span(sf, rf, a0, a1), &span(sf, rf, b0, b1)));
                }
            } else {
                parts.push(append(
                    &span(sf, rf, ad0 * a0, ad1 * a1),
                    &span(sf, rf, bd0 * b0, bd1 * b1),
                ));
            }
            parts.push(append(&span(sf, rf, ad0, ad1), &span(sf, rf, bd0, bd1)));
            join(parts)
        }
        _ => {
            let physical = class == "DamageAttribute_Physical";
            let (lo, hi) = if physical {
                (Some("offensivePhysicalMin"), Some("offensivePhysicalMax"))
            } else {
                (def.min, def.max)
            };
            let (a0, a1, b0, b1) = (g(min, lo), g(min, hi), g(max, lo), g(max, hi));
            if a0 == 0.0 && a1 == 0.0 && b0 == 0.0 && b1 == 0.0 {
                return None;
            }
            let reflex = class.contains("AttributeReflex_");
            let (sf, rf) = if reflex {
                ("DamageInfluenceSingleFormat", "DamageInfluenceRangeFormat")
            } else {
                ("DamageSingleFormat", "DamageRangeFormat")
            };
            let mut parts = vec![append(&span(sf, rf, a0, a1), &span(sf, rf, b0, b1))];
            if physical {
                let (r0, r1) = (
                    g(min, Some("offensivePierceRatio")),
                    g(max, Some("offensivePierceRatio")),
                );
                if r0 > 0.0 || r1 > 0.0 {
                    parts.push(pair("DamageSingleFormat", r0, r1));
                }
            }
            join(parts)
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Have {
    pub level: f32,
    pub physique: f32,
    pub cunning: f32,
    pub spirit: f32,
    /// The character's requirement reductions ([`super::req_reduction`]).
    pub reduction: super::req_reduction::Reduction,
}

/// `GameTextClass` values (the order of `GameEngine::LoadGameTextStyles`:
/// `Default` = 0 and each following key's `...Indent`
/// read in sequence; `ItemNameCommon` = 3 matches `GetItemTextClass`'s
/// fallback). The key is the `records/game/gameengine.dbr` field holding the
/// style record (`{key}Indent` the indent).
pub const CLASS_KEYS: [&str; 85] = [
    "Default",
    "DefaultShort",
    "ItemBanner",
    "ItemNameCommon",
    "ItemNameMagical",
    "ItemNameRare",
    "ItemNameEpic",
    "ItemNameLegendary",
    "ItemNameBroken",
    "ItemNamePotion",
    "ItemNameRelic",
    "ItemNameEnchantment",
    "ItemNameQuest",
    "ItemNameArtifactFormula",
    "ItemNameArtifact",
    "ItemNameScroll",
    "ItemNameLore",
    "ItemDescription",
    "ItemBaseStats",
    "ItemBonuses",
    "ItemRequirements",
    "ItemSetName",
    "ItemSetDescription",
    "ItemSetComponentNotAvailable",
    "ItemSetComponentAvailable",
    "ItemSetComponentTitle",
    "ItemSetBonuses",
    "ItemSetBonusesSkill",
    "ItemSetBonusesNotAvailable",
    "ItemRelicName",
    "ItemRelicNameDisabled",
    "ItemRelicNumber",
    "ItemRelicDescription",
    "ItemRelicBonus",
    "ItemRelicCompleteTitle",
    "ItemDirections",
    "ItemSkillHeading",
    "ItemSkillName",
    "ItemSkillNameSet",
    "ItemSkillDescription",
    "ItemSkillDescriptionSet",
    "ItemSkillStats",
    "ItemPetSkillStats",
    "ItemEnchantmentName",
    "ItemEnchantmentStats",
    "ItemEnchantmentStatsNotAvailable",
    "SkillName",
    "SkillDescription",
    "SkillLevelTitles",
    "SkillStatsCurrent",
    "SkillStatsNext",
    "SkillRequirements",
    "SkillRequirementsNotMet",
    "PetSkillNameCurrent",
    "PetSkillNameNext",
    "PetSkillStatsCurrent",
    "PetSkillStatsNext",
    "ArtifactFormulaTitle",
    "ArtifactFormulaDescription",
    "ArtifactFormulaReagents",
    "ArtifactFormulaReagentAvailable",
    "ArtifactFormulaReagentNotAvailable",
    "ArtifactFormulaCostAvailable",
    "ArtifactFormulaCostNotAvailable",
    "ArtifactTitle",
    "ArtifactDescription",
    "ArtifactClass",
    "ArtifactBonusTitle",
    "ArtifactBonus",
    "ArtifactCraft",
    "PetBonusTitle",
    "PetBonus",
    "PetBonusNextTitle",
    "PetBonusNext",
    "EffectHeading",
    "EffectName",
    "EffectDescription",
    "EffectStatsCurrent",
    "EffectStatsNext",
    "Debug",
    "GrayStats1",
    "GrayStats2",
    "GrayStats3",
    "GrayStats4",
    "ItemUpgrade",
];

pub mod tc {
    pub const DEFAULT: u8 = 0;
    pub const ITEM_BANNER: u8 = 2;
    pub const DESCRIPTION: u8 = 17;
    pub const BASE_STATS: u8 = 18;
    pub const BONUSES: u8 = 19;
    pub const REQUIREMENTS: u8 = 20;
    pub const SET_NAME: u8 = 21;
    pub const SET_DESCRIPTION: u8 = 22;
    pub const SET_COMPONENT_MISSING: u8 = 23;
    pub const SET_COMPONENT_HAVE: u8 = 24;
    pub const SET_BONUSES: u8 = 26;
    pub const SET_BONUSES_OFF: u8 = 28;
    pub const RELIC_NAME: u8 = 29;
    pub const RELIC_NUMBER: u8 = 31;
    pub const RELIC_DESCRIPTION: u8 = 32;
    pub const RELIC_BONUS: u8 = 33;
    pub const DIRECTIONS: u8 = 35;
    pub const SKILL_HEADING: u8 = 36;
    pub const SKILL_NAME: u8 = 37;
    pub const SKILL_DESCRIPTION: u8 = 39;
    pub const ENCHANTMENT_NAME: u8 = 43;
    pub const ENCHANTMENT_NAME_LINE: u8 = 11;
    pub const FORMULA_DESCRIPTION: u8 = 58;
    pub const FORMULA_REAGENTS: u8 = 59;
    pub const FORMULA_REAGENT_HAVE: u8 = 60;
    pub const ARTIFACT_CLASS: u8 = 66;
    pub const ARTIFACT_BONUS_TITLE: u8 = 67;
    pub const ARTIFACT_CRAFT: u8 = 69;
}

pub fn blank() -> Line {
    Line {
        text: String::new(),
        kind: LineKind::Base,
        class: tc::DEFAULT,
        icon: None,
    }
}

/// Requirement lines of an item of `class` (`GetUIRequirementText` →
/// `Item::GenerateRequirementText`, class 20): Player Level, Physique, Cunning,
/// Spirit; a requirement of 0 shows nothing. Every item class takes the character's level
/// reduction (attribute 54, `Item::GetUIRequirementText`); the attributes' is
/// `Reduction::for_class` (`ItemEquipment::GetUIRequirementText`; a component, relic
/// or augment: only the global one, `ItemRelic` / `ItemArtifact` / `ItemEnchantment`).
/// Met without the reduction = `MeetsRequirement`;
/// met with it = `MeetsRequirementWithReduction` (label, reduced need, need,
/// percent); else `FailsRequirementWithReduction` when the percent is above 0,
/// else `FailsRequirement`.
pub fn requirement_lines(
    tags: &TagTable,
    r: &super::resolve::Requirements,
    have: Have,
    class: &str,
) -> Vec<Line> {
    let mut out = Vec::new();
    let pct = have.reduction.for_class(class);
    let level_pct = have.reduction.level();
    for (need, have, label, pct) in [
        (
            r.level as f32,
            have.level,
            tags.get("LevelRequirement").unwrap_or("Player Level"),
            level_pct,
        ),
        (
            r.physique as f32,
            have.physique,
            tags.get("Strength").unwrap_or("Physique"),
            pct[0],
        ),
        (
            r.cunning as f32,
            have.cunning,
            tags.get("Dexterity").unwrap_or("Cunning"),
            pct[1],
        ),
        (
            r.spirit as f32,
            have.spirit,
            tags.get("Intelligence").unwrap_or("Spirit"),
            pct[2],
        ),
    ] {
        if need <= 0.0 {
            continue;
        }
        let reduced = super::req_reduction::reduced(need, pct);
        let (key, met) = if have >= need {
            ("MeetsRequirement", true)
        } else if have >= reduced {
            ("MeetsRequirementWithReduction", true)
        } else if pct > 0.0 {
            ("FailsRequirementWithReduction", false)
        } else {
            ("FailsRequirement", false)
        };
        let f = tags.get(key).unwrap_or("Required {%s0}: {%.0f1}");
        let args = [
            Arg::Str(label),
            Arg::Num(if key == "MeetsRequirement" || key == "FailsRequirement" {
                need
            } else {
                reduced
            }),
            Arg::Num(need),
            Arg::Num(pct),
        ];
        out.push(Line {
            text: format(f, &args),
            kind: LineKind::Requirement { met },
            class: tc::REQUIREMENTS,
            icon: None,
        });
    }
    out
}

/// `AreRequirementsMet` of an item of `class` for the character's [`Have`]
/// (`ItemEquipment::AreRequirementsMet`, `ItemRelic::AreRequirementsMet` shared by
/// `ItemArtifact` / `ItemEnchantment`): the level against attribute 54's reduction, each
/// attribute against its [`super::req_reduction::Reduction::for_class`] one.
pub fn requirements_met(r: &super::resolve::Requirements, have: Have, class: &str) -> bool {
    use super::req_reduction::met;
    let pct = have.reduction.for_class(class);
    met(have.level, r.level as f32, have.reduction.level())
        && met(have.physique, r.physique as f32, pct[0])
        && met(have.cunning, r.cunning as f32, pct[1])
        && met(have.spirit, r.spirit as f32, pct[2])
}

pub fn store_rank(a: &Attr) -> u8 {
    let reduction = a.store == StoreKind::Char
        && a.values
            .first()
            .is_some_and(|(k, _)| k.ends_with("ReqReduction"));
    match a.store {
        StoreKind::Damage => 0,
        StoreKind::Conversion => 1,
        StoreKind::Char if reduction => 6,
        StoreKind::Char => 2,
        StoreKind::Defense => 3,
        StoreKind::Retaliation => 4,
        StoreKind::Skill => 5,
    }
}

pub fn stat_lines(tags: &TagTable, item: &ResolvedItem, keep: impl Fn(&Attr) -> bool) -> Vec<Line> {
    stat_lines_ranged_speed(tags, item, keep, true, None, LineCtx::default())
}

/// [`stat_lines`] with or without the `^X` colour codes (`colors`); with `bounds` (the
/// details view) each non-global attribute of the item's own stores gets its
/// [`range_numbers`] appended. The armour attribute writes two lines ([`armor_lines`]): the base
/// protection with the base lines, the rest first among the defense store's bonus lines.
pub fn stat_lines_ranged_speed(
    tags: &TagTable,
    item: &ResolvedItem,
    keep: impl Fn(&Attr) -> bool,
    colors: bool,
    bounds: Option<&super::resolve::AttrBounds>,
    ctx: LineCtx,
) -> Vec<Line> {
    let mut out = Vec::new();
    // (section, store, base-first) per attribute; `None` = not shown.
    let weapon_armor = item.class.starts_with("WeaponArmor");
    let weapon = !weapon_armor && item.class.starts_with("Weapon");
    let rank = |a: &Attr| -> Option<(u8, u8, u8)> {
        let dmg_base = a.class == "DamageAttribute_BasePhysical"
            || a.class.starts_with("DamageAttributeAbsBase");
        let def_base = a.class == "DefenseAttribute_BaseProtectionAbsorption";
        let speed_base = a.class == "CharAttributeVal_BaseAttackSpeed";
        let store = store_rank(a);
        Some(match () {
            _ if weapon && dmg_base => (0, 0, 0),
            _ if weapon && speed_base => (0, 1, 0),
            _ if weapon_armor && dmg_base => (0, 0, 0),
            _ if weapon_armor && def_base => (0, 1, 0),
            _ if weapon_armor && speed_base => return None,
            _ if !weapon && !weapon_armor && def_base => (0, 0, 0),
            _ => (1, store, u8::from(!(dmg_base || def_base || speed_base))),
        })
    };
    // (attribute index, attribute, rank, the armour attribute's second line).
    type Rank = (u8, u8, u8);
    let mut attrs: Vec<(usize, &Attr, Rank, bool)> = Vec::new();
    for (i, a) in item.attrs.iter().enumerate().filter(|(_, a)| keep(a)) {
        let Some(r) = rank(a) else { continue };
        attrs.push((i, a, r, false));
        if a.class == BASE_PROTECTION {
            attrs.push((i, a, (1, store_rank(a), 0), true));
        }
    }
    attrs.sort_by_key(|x| x.2);
    for (i, a, r, plus) in attrs {
        let text = if a.class == BASE_PROTECTION {
            let [base, more] = armor_lines(tags, a, ctx.base_protection, colors);
            if plus { more } else { base }
        } else {
            attr_text(tags, a, ctx, colors)
        };
        let Some(mut text) = text else {
            continue;
        };
        // The bound sets have the rolled set's creators and order: entry `i` is this slot.
        if let Some(b) = bounds
            && a.global.is_none()
            && let (Some(lo), Some(hi)) = (b.min.get(i), b.max.get(i))
            && lo.class == a.class
            && hi.class == a.class
            && let Some(r) = range_numbers(tags, lo, hi, colors)
        {
            text.push_str(&r);
        }
        let (kind, class) = if r.0 == 0 {
            (LineKind::Base, tc::BASE_STATS)
        } else {
            (LineKind::Bonus, tc::BONUSES)
        };
        for l in text.lines() {
            out.push(Line {
                text: l.to_string(),
                kind,
                class,
                icon: None,
            });
        }
    }
    out
}
