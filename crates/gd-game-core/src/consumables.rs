//! Ask-first consumable state: a tonic / writ / bounty right-clicked in the bags.
use crate::prelude::*;

/// Pending its requirement test and yes / no question.
#[derive(Clone, Debug, PartialEq)]
pub struct UseAsk {
    pub bag: usize,
    pub x: u32,
    pub y: u32,
    pub record: gd_formats::name::Name,
    pub class: String,
    pub question: Option<&'static str>,
}
