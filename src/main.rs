#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;

#[cfg(windows)]
fn main() -> eframe::Result {
    desktop::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Prismarine launcher requires Windows. Use prismarine-check to inspect installations.");
}
