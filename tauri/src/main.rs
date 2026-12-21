#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
include!("windows_main.rs");

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() {
    linux::run();
}
