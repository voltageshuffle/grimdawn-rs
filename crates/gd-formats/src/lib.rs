//! Readers for Grim Dawn data formats.
#![no_std]
#![cfg_attr(
    test,
    no_main,
    feature(custom_test_frameworks),
    reexport_test_harness_main = "test_main"
)]
#![cfg_attr(test, test_runner(anvil_platform::test::runner))]

#[cfg(test)]
anvil_platform::test_entry!();

pub mod anm;
pub mod arc;
pub mod arz;
pub mod bcn;
pub mod cnv;
pub mod fnt;
pub mod inventory;
pub mod jpeg;
pub mod map;
pub mod msh;
pub mod name;
pub mod options;
pub mod pfx;
pub mod qst;
pub mod save;
pub mod ssh;
pub mod sym;
#[cfg(feature = "testdata")]
pub mod testdata;
pub mod tex;
pub mod text;
pub mod theora;
pub mod ui;
pub mod util;
pub mod vfs;
pub mod video;
