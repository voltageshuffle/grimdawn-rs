//! gd-formats integration tests, one binary: `cargo test -p gd-formats --test formats -- <module>::<test>`.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(anvil_platform::test::runner)]
#![reexport_test_harness_main = "test_main"]

anvil_platform::test_entry!();

mod map_stock;
mod playmenu;
mod quest_kill_conditions;
mod survival_layers;
