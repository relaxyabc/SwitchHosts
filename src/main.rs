#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod dataio;
mod hosts;
mod model;
mod platform;

slint::include_modules!();

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 4 && args[1] == "--elevated-apply" {
        let result = hosts::elevated_apply_from_args(
            std::path::Path::new(&args[2]),
            std::path::Path::new(&args[3]),
        );
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }

    // Elevate once at startup so hosts writes never trigger per-write UAC.
    let rest: Vec<String> = args.iter().skip(1).cloned().collect();
    let skip_elevation = rest.iter().any(|a| a == "--no-elevate")
        || std::env::var_os("SWITCHHOSTS_NATIVE_NO_ELEVATE").is_some();
    if !skip_elevation && !platform::is_elevated() {
        if platform::relaunch_elevated(&rest).is_ok() {
            return;
        }
        // UAC cancelled or failed: keep running unelevated;
        // individual writes will fall back to per-write elevation.
    }

    if let Err(err) = app::run() {
        platform::show_error("SwitchHosts Native", &format!("启动失败：{err}"));
    }
}
