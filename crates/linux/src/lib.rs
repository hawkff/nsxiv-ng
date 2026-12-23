//! The Linux frontends of nsxiv-ng; empty on any other system.
#![cfg(target_os = "linux")]

pub use nsxiv_ng_core::printable;

/// A line on stderr, cleaned, and lost where stderr is gone, as `eprintln` would panic there.
fn say(line: &str) {
    use std::io::Write;
    let name = nsxiv_ng_core::config::APP_NAME;
    let _ = writeln!(std::io::stderr(), "{name}: {}", printable(line));
}

pub mod driver;
pub mod keysyms;
pub mod terminal;
pub mod wayland;
pub mod x11;
