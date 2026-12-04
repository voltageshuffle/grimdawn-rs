//! The Exit-to-Main-Menu message ([`ExitToMenu`]): the game menu and the Esc dispatcher send it, the
//! binary's `exit.rs` ends the session on it.
use crate::prelude::*;

#[derive(Message)]
pub struct ExitToMenu;
