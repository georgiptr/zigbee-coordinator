use super::{wide_os, win};
use std::{
    ffi::{OsStr, OsString},
    io,
    mem::size_of,
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::Path,
    process::Command,
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            SystemInformation::GetSystemDirectoryW,
            Threading::{CREATE_NO_WINDOW, GetExitCodeProcess, WaitForSingleObject},
        },
        UI::{
            Shell::{
                SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
                ShellExecuteExW,
            },
            WindowsAndMessaging::SW_HIDE,
        },
    },
    core::w,
};
use zigbee_coordinator::remote_protocol::PORT;

const RULE: &str = "name=Zigbee Coordinator remote maintenance (Private LAN)";

pub struct Approval(HANDLE);

impl Approval {
    pub fn request(window: HWND, exe: &Path) -> io::Result<Self> {
        let exe = wide_os(exe.as_os_str());
        let mut call = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            hwnd: window,
            lpVerb: w!("runas"),
            lpFile: exe.as_ptr(),
            lpParameters: w!("--allow-remote-firewall"),
            nShow: SW_HIDE,
            ..SHELLEXECUTEINFOW::default()
        };
        // SAFETY: the input strings and structure are valid through the call.
        win(unsafe { ShellExecuteExW(&mut call) })?;
        if call.hProcess.is_null() {
            return Err(io::Error::other(
                "Windows did not return the firewall helper process",
            ));
        }
        Ok(Self(call.hProcess))
    }

    pub fn completed(&self) -> io::Result<bool> {
        // SAFETY: this process handle stays valid for the wait and exit-code query.
        unsafe {
            match WaitForSingleObject(self.0, 0) {
                WAIT_TIMEOUT => Ok(false),
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    win(GetExitCodeProcess(self.0, &mut code))?;
                    if code != 0 {
                        return Err(io::Error::other(
                            "Windows could not configure the Private LAN firewall rule",
                        ));
                    }
                    Ok(true)
                }
                _ => Err(io::Error::last_os_error()),
            }
        }
    }
}

impl Drop for Approval {
    fn drop(&mut self) {
        // SAFETY: this object owns the process handle returned by ShellExecuteExW.
        unsafe { CloseHandle(self.0) };
    }
}

pub fn allow(exe: &Path) -> io::Result<()> {
    let mut directory = [0u16; 260];
    // SAFETY: the buffer holds the specified number of UTF-16 units.
    let length = unsafe { GetSystemDirectoryW(directory.as_mut_ptr(), directory.len() as u32) };
    if length == 0 || length as usize >= directory.len() {
        return Err(io::Error::other("Windows system directory unavailable"));
    }
    let netsh = std::path::PathBuf::from(OsString::from_wide(&directory[..length as usize]))
        .join("netsh.exe");
    let mut program = OsString::from("program=");
    program.push(exe);
    let port = format!("localport={PORT}");
    let settings = [
        program.as_os_str(),
        OsStr::new("action=allow"),
        OsStr::new("enable=yes"),
        OsStr::new("profile=private"),
        OsStr::new("localip=any"),
        OsStr::new("remoteip=localsubnet"),
        OsStr::new("protocol=TCP"),
        OsStr::new(&port),
        OsStr::new("edge=no"),
    ];
    let command = |verb| {
        let mut command = Command::new(&netsh);
        command.creation_flags(CREATE_NO_WINDOW).args([
            "advfirewall",
            "firewall",
            verb,
            "rule",
            RULE,
            "dir=in",
        ]);
        command
    };
    if command("set")
        .arg("new")
        .args(settings)
        .output()?
        .status
        .success()
    {
        return Ok(());
    }
    let output = command("add").args(settings).output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            "netsh could not install the Private LAN firewall rule",
        ))
    }
}
