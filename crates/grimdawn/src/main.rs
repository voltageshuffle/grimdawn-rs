//! The binary: `anvil_platform::entry!` supplies the C `main`, panic handler and allocator; the game is the
//! `grimdawn` library (`lib.rs`).
#![no_std]
#![no_main]
// `clippy --all-targets` builds the bin in test mode; the runner keeps libtest (and std) out.
#![cfg_attr(
    test,
    feature(custom_test_frameworks),
    test_runner(anvil_platform::test::runner),
    reexport_test_harness_main = "test_main"
)]

anvil_platform::entry!(grimdawn::run);
