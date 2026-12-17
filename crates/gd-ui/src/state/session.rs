//! The app's phase ([`AppState`]): the binary's `session.rs` mirrors the session resources into it;
//! every play UI system runs under `in_state(AppState::InGame)`.
use crate::prelude::*;

/// The app's phase. PORT: the engine switches modes in `GameEngine::EnableGameEngine`;
/// here the state mirrors the session resources:
/// `Menu` until the session is chosen (`SessionReady`), `Loading` while its player
/// is spawned and the save applied, `InGame` once `gd_game_core::session::in_game` holds. Every HUD /
/// window / tooltip system is in `gd_ui_kit::UiPlaySet`, which runs under `in_state(AppState::InGame)`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AppState {
    #[default]
    Menu,
    Loading,
    InGame,
}

impl AppState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Menu => "Menu",
            Self::Loading => "Loading",
            Self::InGame => "InGame",
        }
    }
}

impl States for AppState {
    fn index(self) -> u32 {
        self as u32
    }
}
