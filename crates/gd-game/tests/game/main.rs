//! gd-game integration tests, one binary: `cargo test -p gd-game --test game -- <module>::<test>`.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(anvil_platform::test::runner)]
#![reexport_test_harness_main = "test_main"]

anvil_platform::test_entry!();

mod achievements;
mod ascendant;
mod auras;
mod bag_use;
mod chests;
mod combat;
mod common;
mod conversation;
mod crafting;
mod curses;
mod death;
mod determinism;
mod devotion;
mod endless;
mod endless_merchants;
mod equipment;
mod factions;
mod hotbar;
mod illusion;
mod inventor_requests;
mod item_safety;
mod layering_session;
mod levels;
mod loot;
mod lore;
mod movement;
mod new_character;
mod pause;
mod pets;
mod pickup;
mod play_stats;
mod player_state;
mod points;
mod progress;
mod quest_kills;
mod real_parity;
mod real_saves;
mod riftgates;
mod save;
mod session_cycle;
mod session_lifecycle;
mod story;
mod survival;
mod trade;
mod ui_requests;
mod weapon_sets_save;
