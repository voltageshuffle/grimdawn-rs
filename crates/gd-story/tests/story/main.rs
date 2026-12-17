//! gd-story integration tests, one binary: `cargo test -p gd-story --test story -- <module>::<test>`.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(anvil_platform::test::runner)]
#![reexport_test_harness_main = "test_main"]

anvil_platform::test_entry!();

mod dialog_merge;
mod lua_bindings;
mod story_data;
