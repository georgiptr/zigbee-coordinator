use std::path::Path;
use zigbee_coordinator::startup::{
    MAX_RUN_COMMAND, disabled_in_task_manager, effective, is_ours, run_command,
};

const EXE: &str = r"C:\Apps\Zigbee Coordinator\zigbee-coordinator.exe";

fn command() -> String {
    run_command(Path::new(EXE)).unwrap()
}

#[test]
fn command_quotes_the_exact_executable_without_arguments() {
    assert_eq!(command(), format!("\"{EXE}\""));
}

#[test]
fn command_rejects_relative_quoted_nul_and_too_long_paths() {
    assert!(run_command(Path::new("zigbee-coordinator.exe")).is_err());
    assert!(run_command(Path::new("C:\\bad\"path\\zigbee-coordinator.exe")).is_err());
    assert!(run_command(Path::new("C:\\bad\0path\\zigbee-coordinator.exe")).is_err());
    let longest = format!("C:\\{}.exe", "a".repeat(MAX_RUN_COMMAND - 9));
    assert_eq!(
        run_command(Path::new(&longest)).unwrap().len(),
        MAX_RUN_COMMAND
    );
    let too_long = format!("C:\\{}.exe", "a".repeat(MAX_RUN_COMMAND - 8));
    assert!(run_command(Path::new(&too_long)).is_err());
}

#[test]
fn ours_ignores_case_and_trailing_nuls_only() {
    assert!(is_ours(&format!("{}\0", command()), &command()));
    assert!(is_ours(&command().to_uppercase(), &command()));
    assert!(is_ours(
        r#""C:\ДОМ\zigbee-coordinator.exe""#,
        r#""C:\дом\zigbee-coordinator.exe""#
    ));
    assert!(!is_ours(EXE, &command()), "unquoted is not ours");
    assert!(!is_ours(
        &format!("{} --development", command()),
        &command()
    ));
    assert!(!is_ours(r#""C:\Other\zigbee-coordinator.exe""#, &command()));
    assert!(!is_ours("", &command()));
}

#[test]
fn task_manager_disabled_means_an_odd_first_byte() {
    assert!(!disabled_in_task_manager(None));
    assert!(!disabled_in_task_manager(Some(&[])));
    assert!(!disabled_in_task_manager(Some(&[2, 0, 0])));
    assert!(!disabled_in_task_manager(Some(&[6, 0, 0])));
    assert!(disabled_in_task_manager(Some(&[3, 0, 0])));
    assert!(disabled_in_task_manager(Some(&[7])));
}

#[test]
fn effective_needs_our_value_and_no_task_manager_disable() {
    let ours = command();
    assert!(effective(Some(&ours), None, &ours));
    assert!(effective(Some(&ours), Some(&[2]), &ours));
    assert!(!effective(Some(&ours), Some(&[3]), &ours));
    assert!(!effective(
        Some(r#""C:\Other\zigbee-coordinator.exe""#),
        None,
        &ours
    ));
    assert!(!effective(None, None, &ours));
}
