//! gd-sim integration tests, one binary: `cargo test -p gd-sim --test sim -- <module>::<test>`.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(anvil_platform::test::runner)]
#![reexport_test_harness_main = "test_main"]

anvil_platform::test_entry!();

mod item_sets_db;
mod proxy_db;
mod stats_db;
mod survival_ramp;
