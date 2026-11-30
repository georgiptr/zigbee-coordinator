mod firewall;
mod registry;
mod remote;
mod serial;
mod tray;
mod worker;

use std::{
    env,
    ffi::OsStr,
    fs, io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::ExitCode,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
    System::{
        Console::{ATTACH_PARENT_PROCESS, AttachConsole},
        Threading::CreateMutexW,
    },
    UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW},
};
use zigbee_coordinator::{APP_NAME, VERSION, config::Config};

const EXAMPLE: &[u8] = include_bytes!("../../config.example.json");

pub fn wide(text: &str) -> Vec<u16> {
    wide_os(OsStr::new(text))
}

pub fn wide_os(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

pub fn win(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Status {
    Starting,
    Connecting,
    Waiting(String),
    Active(String),
    Listening(String),
    Pausing,
    RemoteMaintenance,
    Paused,
    Sleeping,
    Failed(String),
    Development,
}

impl Status {
    fn label(&self) -> &str {
        match self {
            Self::Starting => "Starting",
            Self::Connecting => "Checking coordinator",
            Self::Waiting(reason) | Self::Failed(reason) => reason,
            Self::Active(_) => "Active",
            Self::Listening(_) => "Listen only",
            Self::Pausing => "Releasing serial port",
            Self::RemoteMaintenance => "Remote mode — rules stopped",
            Self::Paused => "Paused",
            Self::Sleeping => "Waiting for Windows to resume",
            Self::Development => "Simulation active",
        }
    }

    fn status_text(&self) -> String {
        match self {
            Self::Active(port) | Self::Listening(port) => format!("{} ({port})", self.label()),
            Self::Waiting(reason) => format!("Waiting: {reason}"),
            Self::Failed(reason) => format!("Error: {reason}"),
            _ => self.label().to_string(),
        }
    }

    fn color(&self) -> usize {
        match self {
            Self::Paused => 0,
            Self::Active(_) | Self::Listening(_) | Self::Development => 1,
            Self::Starting
            | Self::Connecting
            | Self::Waiting(_)
            | Self::Pausing
            | Self::RemoteMaintenance
            | Self::Sleeping => 2,
            Self::Failed(_) => 3,
        }
    }
}

struct Instance(HANDLE);

impl Instance {
    fn acquire(development: bool) -> io::Result<Option<Self>> {
        let mode = if development { "development" } else { "normal" };
        let name = wide(&format!("Local\\ZigbeeCoordinator.{mode}"));
        // SAFETY: name is NUL terminated and the default security descriptor is requested.
        unsafe {
            let handle = CreateMutexW(null(), 0, name.as_ptr());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let instance = Self(handle);
            if GetLastError() == ERROR_ALREADY_EXISTS {
                Ok(None)
            } else {
                Ok(Some(instance))
            }
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: the instance owns this valid handle.
        unsafe { CloseHandle(self.0) };
    }
}

fn root(exe: &Path, development: bool) -> io::Result<PathBuf> {
    let directory = exe
        .parent()
        .ok_or_else(|| io::Error::other("executable has no parent"))?;
    if development {
        Ok(directory.join(".development"))
    } else {
        Ok(directory.to_path_buf())
    }
}

fn console(text: &str, error: bool) {
    // SAFETY: this attaches only to the invoking console, when present.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    if error {
        eprintln!("{text}");
    } else {
        println!("{text}");
    }
}

pub fn entry() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args == ["--allow-remote-firewall"] {
        return match env::current_exe().and_then(|exe| firewall::allow(&exe)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                console(&error.to_string(), true);
                ExitCode::FAILURE
            }
        };
    }
    if args == ["--version"] {
        console(&format!("{APP_NAME} {VERSION}"), false);
        return ExitCode::SUCCESS;
    }
    if args == ["--help"] {
        console(
            "zigbee-coordinator [--development | --version | --check-config PATH | --exit]",
            false,
        );
        return ExitCode::SUCCESS;
    }
    if args.len() == 2 && args[0] == "--check-config" {
        return match worker::load_config(Path::new(&args[1])) {
            Ok(_) => {
                console("Configuration is valid.", false);
                ExitCode::SUCCESS
            }
            Err(error) => {
                console(&error, true);
                ExitCode::FAILURE
            }
        };
    }
    if args == ["--exit"] {
        return if tray::close_existing() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let development = args == ["--development"];
    if !args.is_empty() && !development {
        console("Unknown arguments. Use --help.", true);
        return ExitCode::FAILURE;
    }
    match launch(development) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let message = wide(&error);
            let title = wide(&format!("{APP_NAME} {VERSION}"));
            // SAFETY: the title and message are NUL-terminated and live through the call.
            unsafe { MessageBoxW(null_mut(), message.as_ptr(), title.as_ptr(), MB_ICONERROR) };
            ExitCode::FAILURE
        }
    }
}

fn launch(development: bool) -> Result<(), String> {
    let Some(_instance) =
        Instance::acquire(development).map_err(|error| format!("Instance guard: {error}"))?
    else {
        return Ok(());
    };
    let exe = env::current_exe().map_err(|error| format!("Executable path: {error}"))?;
    let root = root(&exe, development).map_err(|error| error.to_string())?;
    fs::create_dir_all(&root).map_err(|error| format!("{}: {error}", root.display()))?;
    let log = root.join("coordinator.log");
    worker::append(&log, &format!("Started {APP_NAME} {VERSION}"))
        .map_err(|error| format!("{}: {error}", log.display()))?;
    let config = if development {
        let file = root.join("config.json");
        if !file.exists() {
            let mut example: serde_json::Value =
                serde_json::from_slice(EXAMPLE).expect("embedded example");
            example["listen_only"] = false.into();
            let bytes = serde_json::to_vec_pretty(&example).expect("embedded example serializes");
            fs::write(&file, bytes).map_err(|error| format!("{}: {error}", file.display()))?;
        }
        worker::load_config(&file)
    } else {
        worker::load_config(&root.join("config.json"))
    };
    tray::run(exe, root, log, config.map(ArcConfig::new), development)
}

type ArcConfig = std::sync::Arc<Config>;
