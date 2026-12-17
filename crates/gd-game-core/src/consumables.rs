//! Ask-first consumable state: a tonic / writ / bounty right-clicked in the bags, and the scroll cooldown keys.
use crate::prelude::*;

/// `OneShot_Scroll::GetCooldownKey`: the three scroll types share one cooldown each; untyped scrolls are keyed by
/// their own record (item records never double as skill cooldown keys).
pub fn scroll_key(rec: &gd_formats::arz::Record, item: Sym) -> Sym {
    match rec.str("type") {
        Some("Elixir") => crate::fixed_sym!("scrolltype:Elixir"),
        Some("Oil") => crate::fixed_sym!("scrolltype:Oil"),
        Some("Tincture") => crate::fixed_sym!("scrolltype:Tincture"),
        _ => item,
    }
}

/// Pending its requirement test and yes / no question.
#[derive(Clone, PartialEq)]
pub struct UseAsk {
    pub bag: usize,
    pub x: u32,
    pub y: u32,
    pub record: gd_formats::name::Name,
    pub class: String,
    pub question: Option<&'static str>,
}
