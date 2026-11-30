//! Start with Windows decisions: the Run-key command, whether a value is ours, and the
//! Task Manager (StartupApproved) mark. The registry I/O is in `native/registry.rs`.

use std::path::Path;

/// Run and StartupApproved value name: the deployment folder name.
pub const VALUE_NAME: &str = "ZigbeeCoordinator";

/// The value name used by earlier unreleased builds, moved to [`VALUE_NAME`] on a normal launch.
/// Remove once every deployed copy has moved.
pub const LEGACY_VALUE_NAME: &str = "Zigbee Coordinator";

/// Windows ignores Run commands longer than this (UTF-16 units, without the NUL).
pub const MAX_RUN_COMMAND: usize = 260;

/// The Run-key command for `exe`: its quoted absolute path, no arguments.
pub fn run_command(exe: &Path) -> Result<String, String> {
    let path = exe
        .to_str()
        .ok_or("the executable path is not valid Unicode")?;
    if !exe.is_absolute() {
        return Err("Start with Windows needs an absolute executable path".into());
    }
    if path.contains(['"', '\0']) {
        return Err("the executable path contains a quote or NUL".into());
    }
    let command = format!("\"{path}\"");
    if command.encode_utf16().count() > MAX_RUN_COMMAND {
        return Err(format!(
            "the executable path is too long for Start with Windows ({MAX_RUN_COMMAND} characters maximum)"
        ));
    }
    Ok(command)
}

/// True when a Run value (as read, possibly NUL-terminated) is exactly `command`, ignoring case.
pub fn is_ours(value: &str, command: &str) -> bool {
    value.trim_end_matches('\0').to_uppercase() == command.to_uppercase()
}

/// True when Task Manager disabled the entry: a StartupApproved value whose first byte is odd.
/// A missing or empty value counts as enabled.
pub fn disabled_in_task_manager(approved: Option<&[u8]>) -> bool {
    approved
        .and_then(|bytes| bytes.first())
        .is_some_and(|first| first & 1 == 1)
}

/// The option is on only when the Run value is ours and Task Manager has not disabled it.
pub fn effective(run_value: Option<&str>, approved: Option<&[u8]>, command: &str) -> bool {
    run_value.is_some_and(|value| is_ours(value, command)) && !disabled_in_task_manager(approved)
}
