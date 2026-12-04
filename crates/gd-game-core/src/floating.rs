//! The arguments of a floating text's format tag (event 27's text data).
use crate::prelude::*;

#[derive(Clone, Debug, PartialEq)]
pub enum TextArg {
    Num(f32),
    Tag(String),
}
