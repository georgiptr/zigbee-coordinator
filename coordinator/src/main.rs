#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod icon;
#[cfg(windows)]
mod native;

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    return native::entry();
    #[cfg(not(windows))]
    {
        eprintln!("Zigbee Coordinator runs on Windows.");
        std::process::ExitCode::FAILURE
    }
}
