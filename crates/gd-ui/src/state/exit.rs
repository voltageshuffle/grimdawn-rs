//! The Exit-to-Main-Menu message ([`ExitToMenu`]): the game menu and the Esc dispatcher send it, the
//! binary's `exit` module ends the session on it.

pub struct ExitToMenu;
anvil_ecs::messages!(ExitToMenu);
