//! Start with Windows via HKCU\Software\Microsoft\Windows\CurrentVersion\Run, honoring the
//! Task Manager mark under Explorer\StartupApproved\Run. Decisions live in `startup.rs`.
//! Only normal mode can obtain a [`Startup`]; development never reads or writes either key.

use super::wide;
use std::{
    io,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE},
    System::Registry::{
        HKEY_CURRENT_USER, REG_BINARY, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    },
};
use zigbee_coordinator::startup::{LEGACY_VALUE_NAME, VALUE_NAME, effective, is_ours, run_command};

/// The registry keys used; tests pass a disposable pair instead of the real one.
struct Keys<'a> {
    run: &'a str,
    approved: &'a str,
}

const REAL: Keys<'static> = Keys {
    run: r"Software\Microsoft\Windows\CurrentVersion\Run",
    approved: r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
};

/// What a change did, for the log.
#[derive(Debug, Eq, PartialEq)]
pub struct Outcome {
    /// The state read back after the change.
    pub on: bool,
    /// Another copy's command that turning on replaced.
    pub replaced: Option<String>,
}

/// Start with Windows for this executable (ISOLATED_DEVELOPMENT: normal mode only).
pub struct Startup {
    exe: PathBuf,
}

impl Startup {
    /// `None` in development, so it cannot reach the registry.
    pub fn normal(exe: &Path, development: bool) -> Option<Self> {
        (!development).then(|| Self {
            exe: exe.to_path_buf(),
        })
    }

    /// Whether this copy starts with Windows (ours and not disabled in Task Manager).
    pub fn enabled(&self) -> io::Result<bool> {
        enabled(&REAL, VALUE_NAME, &self.command()?)
    }

    /// Turns the option on or off; the outcome holds the state read back afterwards.
    pub fn set(&self, on: bool) -> io::Result<Outcome> {
        set(&REAL, VALUE_NAME, &self.command()?, on)
    }

    /// Moves this copy's entry from the value name of earlier unreleased builds. True when it moved one.
    pub fn migrate_legacy(&self) -> io::Result<bool> {
        migrate(&REAL, LEGACY_VALUE_NAME, VALUE_NAME, &self.command()?)
    }

    fn command(&self) -> io::Result<String> {
        run_command(&self.exe).map_err(io::Error::other)
    }
}

fn enabled(keys: &Keys, name: &str, command: &str) -> io::Result<bool> {
    let run = read_string(keys.run, name)?;
    let approved = read_binary(keys.approved, name)?;
    Ok(effective(run.as_deref(), approved.as_deref(), command))
}

fn set(keys: &Keys, name: &str, command: &str, on: bool) -> io::Result<Outcome> {
    let current = read_string(keys.run, name)?;
    let ours = current.as_deref().is_some_and(|v| is_ours(v, command));
    let mut replaced = None;
    if on {
        replaced = current
            .filter(|_| !ours)
            .map(|v| v.trim_end_matches('\0').to_string());
        write(keys.run, name, REG_SZ, &bytes(&wide(command)))?;
        // A Task Manager "disabled" mark would silently cancel the user's new choice.
        delete(keys.approved, name)?;
    } else if ours {
        delete(keys.run, name)?;
        delete(keys.approved, name)?;
    }
    Ok(Outcome {
        on: enabled(keys, name, command)?,
        replaced,
    })
}

fn migrate(keys: &Keys, legacy: &str, name: &str, command: &str) -> io::Result<bool> {
    let ours = read_string(keys.run, legacy)?.is_some_and(|v| is_ours(&v, command));
    if !ours {
        return Ok(false);
    }
    match read_binary(keys.approved, legacy)? {
        Some(mark) => write(keys.approved, name, REG_BINARY, &mark)?,
        None => delete(keys.approved, name)?,
    }
    write(keys.run, name, REG_SZ, &bytes(&wide(command)))?;
    delete(keys.run, legacy)?;
    delete(keys.approved, legacy)?;
    Ok(true)
}

fn bytes(units: &[u16]) -> Vec<u8> {
    units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
}

/// A string value, `None` when missing. A value that is not a readable string is returned as a
/// placeholder, which is never ours.
fn read_string(key: &str, name: &str) -> io::Result<Option<String>> {
    let mut buf = vec![0u16; 32_768];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: key and name are NUL terminated; buf holds `size` writable bytes.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    match result {
        ERROR_SUCCESS => {
            let len = (size as usize / 2).min(buf.len());
            Ok(Some(String::from_utf16_lossy(&buf[..len])))
        }
        ERROR_FILE_NOT_FOUND => Ok(None),
        ERROR_UNSUPPORTED_TYPE | ERROR_MORE_DATA => {
            Ok(Some(format!("<unreadable value, error {result}>")))
        }
        error => Err(registry_error("read Start with Windows", error)),
    }
}

/// A binary value, `None` when missing or not readable binary data.
fn read_binary(key: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
    let mut buf = vec![0u8; 256];
    let mut size = buf.len() as u32;
    // SAFETY: key and name are NUL terminated; buf holds `size` writable bytes.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    match result {
        ERROR_SUCCESS => {
            buf.truncate(size as usize);
            Ok(Some(buf))
        }
        ERROR_FILE_NOT_FOUND | ERROR_UNSUPPORTED_TYPE | ERROR_MORE_DATA => Ok(None),
        error => Err(registry_error("read the Task Manager startup state", error)),
    }
}

/// Writes a value, creating the key when missing.
fn write(key: &str, name: &str, kind: u32, data: &[u8]) -> io::Result<()> {
    // SAFETY: key and name are NUL terminated; data holds its length in bytes.
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            kind,
            data.as_ptr().cast(),
            data.len() as u32,
        )
    };
    match result {
        ERROR_SUCCESS => Ok(()),
        error => Err(registry_error("enable Start with Windows", error)),
    }
}

/// Deletes a value; a missing value or key counts as success.
fn delete(key: &str, name: &str) -> io::Result<()> {
    // SAFETY: key and name are NUL terminated.
    let result =
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) };
    match result {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        error => Err(registry_error("disable Start with Windows", error)),
    }
}

fn registry_error(action: &str, error: u32) -> io::Error {
    let os = io::Error::from_raw_os_error(error as i32);
    io::Error::new(os.kind(), format!("Cannot {action}: {os}"))
}

#[cfg(test)]
mod tests {
    //! Round trips against a disposable HKCU tree; the real Run and StartupApproved keys are
    //! never touched.
    use super::*;
    use windows_sys::Win32::System::Registry::RegDeleteTreeW;

    /// A unique `HKCU\Software\ZigbeeCoordinatorStartupTest-...` tree, deleted on drop.
    struct TestKeys {
        root: String,
        run: String,
        approved: String,
    }

    impl TestKeys {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = format!(
                r"Software\ZigbeeCoordinatorStartupTest-{}-{nanos}-{tag}",
                std::process::id()
            );
            Self {
                run: format!(r"{root}\Run"),
                approved: format!(r"{root}\StartupApproved\Run"),
                root,
            }
        }

        fn keys(&self) -> Keys<'_> {
            Keys {
                run: &self.run,
                approved: &self.approved,
            }
        }

        /// Marks `name` the way Task Manager does when the user disables it.
        fn disable_in_task_manager(&self, name: &str) {
            write(
                &self.approved,
                name,
                REG_BINARY,
                &[3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            )
            .unwrap();
        }
    }

    impl Drop for TestKeys {
        fn drop(&mut self) {
            // SAFETY: the path is NUL terminated and names only this test's tree.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&self.root).as_ptr()) };
        }
    }

    const NAME: &str = "ZigbeeCoordinator";
    const LEGACY: &str = "Zigbee Coordinator";
    const FIRST: &str = r#""C:\Synthetic Apps\First\zigbee-coordinator.exe""#;
    const OTHER: &str = r#""C:\Synthetic Apps\Other\zigbee-coordinator.exe""#;

    #[test]
    fn start_with_windows_round_trip_creates_recognizes_and_removes_only_ours() {
        let t = TestKeys::new("round");
        let keys = t.keys();
        assert!(
            !enabled(&keys, NAME, FIRST).unwrap(),
            "missing keys mean off"
        );
        assert!(
            set(&keys, NAME, FIRST, true).unwrap().on,
            "creates the Run key"
        );
        assert!(enabled(&keys, NAME, &FIRST.to_uppercase()).unwrap());
        assert!(!enabled(&keys, NAME, OTHER).unwrap());
        assert!(!set(&keys, NAME, OTHER, false).unwrap().on);
        assert!(
            enabled(&keys, NAME, FIRST).unwrap(),
            "another copy leaves ours"
        );
        assert!(!set(&keys, NAME, FIRST, false).unwrap().on);
        assert_eq!(read_string(&t.run, NAME).unwrap(), None);
    }

    #[test]
    fn turning_on_replaces_and_reports_another_copys_entry() {
        let t = TestKeys::new("replace");
        let keys = t.keys();
        assert_eq!(set(&keys, NAME, OTHER, true).unwrap().replaced, None);
        let outcome = set(&keys, NAME, FIRST, true).unwrap();
        assert!(outcome.on);
        assert_eq!(outcome.replaced.as_deref(), Some(OTHER));
        assert!(!enabled(&keys, NAME, OTHER).unwrap());
    }

    #[test]
    fn task_manager_disable_shows_off_until_turned_on_again() {
        let t = TestKeys::new("approved");
        let keys = t.keys();
        set(&keys, NAME, FIRST, true).unwrap();
        t.disable_in_task_manager(NAME);
        assert!(!enabled(&keys, NAME, FIRST).unwrap());
        assert!(
            set(&keys, NAME, FIRST, true).unwrap().on,
            "turning on clears the mark"
        );
        assert_eq!(read_binary(&t.approved, NAME).unwrap(), None);

        t.disable_in_task_manager(NAME);
        assert!(!set(&keys, NAME, FIRST, false).unwrap().on);
        assert_eq!(read_string(&t.run, NAME).unwrap(), None);
        assert_eq!(
            read_binary(&t.approved, NAME).unwrap(),
            None,
            "off removes both"
        );
    }

    #[test]
    fn turning_off_another_copys_entry_keeps_its_task_manager_mark() {
        let t = TestKeys::new("keepmark");
        let keys = t.keys();
        set(&keys, NAME, OTHER, true).unwrap();
        t.disable_in_task_manager(NAME);
        set(&keys, NAME, FIRST, false).unwrap();
        assert!(read_binary(&t.approved, NAME).unwrap().is_some());
    }

    #[test]
    fn legacy_entry_moves_with_its_task_manager_mark_only_when_ours() {
        let t = TestKeys::new("migrate");
        let keys = t.keys();
        assert!(
            !migrate(&keys, LEGACY, NAME, FIRST).unwrap(),
            "nothing to move"
        );

        set(&keys, LEGACY, OTHER, true).unwrap();
        assert!(!migrate(&keys, LEGACY, NAME, FIRST).unwrap());
        assert!(
            enabled(&keys, LEGACY, OTHER).unwrap(),
            "another copy's stays"
        );
        set(&keys, LEGACY, OTHER, false).unwrap();

        set(&keys, LEGACY, FIRST, true).unwrap();
        t.disable_in_task_manager(LEGACY);
        assert!(migrate(&keys, LEGACY, NAME, FIRST).unwrap());
        assert_eq!(read_string(&t.run, LEGACY).unwrap(), None);
        assert_eq!(read_binary(&t.approved, LEGACY).unwrap(), None);
        assert!(
            read_string(&t.run, NAME)
                .unwrap()
                .is_some_and(|v| is_ours(&v, FIRST))
        );
        assert!(
            !enabled(&keys, NAME, FIRST).unwrap(),
            "the Task Manager mark moved"
        );
    }

    #[test]
    fn an_invalid_key_path_fails_explicitly() {
        let t = TestKeys::new("invalid");
        let run = format!(r"{}\{}", t.run, "x".repeat(300));
        let keys = Keys {
            run: &run,
            approved: &t.approved,
        };
        assert!(set(&keys, NAME, FIRST, true).is_err());
    }
}
