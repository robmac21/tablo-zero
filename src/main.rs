//! Tablo Zero: live TV and recordings from a legacy (pre-4th-gen) Tablo,
//! on the M5Stack CardputerZero running Gh0st OS.
//!
//! The same binary runs in two roles:
//!   * no helper flag  -> the Gh0st app (UI)
//!   * --discover / --channels IP / --recordings IP / --nowplaying IP / --watch IP PATH
//!     -> a short-lived helper that does the blocking network work and prints
//!        tab-separated lines, which the UI reads through `cx.spawn`.

mod config;
mod helper;
mod json;
mod pages;
mod player;
mod sign;

const HELPER_FLAGS: [&str; 5] = ["--discover", "--channels", "--recordings", "--nowplaying", "--watch"];

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(flag) = args.get(1) {
        if HELPER_FLAGS.contains(&flag.as_str()) {
            std::process::exit(helper::main(&args[1..]));
        }
    }
    gh0st_app::run(pages::Home::new());
}

/// Path of this binary, so pages can spawn it as a helper.
pub fn exe() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "/usr/bin/tablo-zero".to_string())
}
