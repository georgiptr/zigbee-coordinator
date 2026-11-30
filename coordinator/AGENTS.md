# Zigbee Coordinator

## Product and operation

- Native Windows Rust tray app, `zigbee-coordinator.exe`. The app name is
  **Zigbee Coordinator** and the icon is a **Z**. No main window.
- **VISIBLE_VERSION.** The tray menu, tooltip, log and `--version` show the full
  Cargo semver (`Zigbee Coordinator 1.0.0`). The version follows the root
  ONE_VERSION rule.
- **TRAY_CONTRACT.** Both mouse buttons open the menu. Show version and status,
  Pause for maintenance / Resume, Start with Windows, Remote mode (stop rules),
  Log, Open app folder and Exit. Gray means paused, green active
  or listening, yellow waiting or transitioning, and red failure. Include
  status text and a development marker.
  **DPI_AWARE.** Use a per-monitor DPI-aware manifest and scale the tray icon.
- Launch active with a valid configuration. Start with Windows defaults off
  and is changed only through its checkbox. The
  registration: the `ZigbeeCoordinator` value under HKCU `...\CurrentVersion\Run`
  holds the quoted EXE path. Checked only when that value is this EXE's
  (case-insensitive) and Task Manager has not disabled it (`StartupApproved\Run`).
  On writes the value and clears the Task Manager mark; off deletes both, only
  for this EXE's value. A normal launch moves this EXE's `Zigbee Coordinator`
  value from earlier unreleased builds to the new name (`startup::LEGACY_VALUE_NAME`; remove later).
  `FileDescription` is the app name. Pause lasts for the current run.
  The remote checkbox defaults off. Enable it only after the Windows Firewall
  request succeeds. Persist successful opt-in beside the executable. Turning
  it off closes the listener and cancels the remote session. The scoped
  firewall rule can stay installed.
  Release the COM port before publishing Paused. Exit cancels pending work and
  releases the port. Resume and reconnect verify the commissioned dongle and
  network again. Restore only the saved network. Drop missed/stale presses
  and never reissue an outgoing command after an uncertain outcome.
- Configurator handles commissioning and binding changes. This app reads
  configured permanent IEEE identities, registers application endpoint 1,
  receives unicast HA On/Off commands and sends configured On/Off/Toggle
  actions. Remote mode stops rules and health polling even between clients.
  Relay serial bytes in both directions over authenticated TCP 48263. Keep
  one remote session and one serial owner. Configurator owns Zigbee commands
  during remote mode. Reopen and verify the saved network before resuming rules.
  The serial port is exclusive and can change after reconnect.
  Keep the relay raw, with no Zigbee command allowlist: an allowlist once rejected the lamp's
  Green Power endpoint 242 during interview.

## Implementation

- **WEIGHT_FIRST.** Use Win32 through `windows-sys`, and `serde`/`serde_json`
  for config. No external runtime. Ask before adding dependencies or increasing
  runtime weight materially. `cargo-llvm-cov` is a development tool only.
- **PORTABLE_DATA.** Read `config.json` and write logs beside the executable,
  regardless of CWD. Reload by restarting. Keep runtime files out of Git.
- **SINGLE_NORMAL_INSTANCE / ISOLATED_DEVELOPMENT.** Take the instance guard
  before touching files. `--development` uses a distinct guard, tray identity,
  and `.development` data. It can coexist with normal mode. It uses fake
  actions and never opens a serial port or changes Windows startup: its Start with
  Windows item is grayed and `registry::Startup::normal` returns `None`.
- **SIMPLE_DESIGN (KISS/YAGNI).** Implement the local rule runner with few
  moving parts. Add dependencies and abstractions for concrete needs.
- **FOCUSED_MODULES (SRP).** Keep rule parsing, run control, protocol/dispatch,
  and Win32 adapters focused.
- **PURE_CORE.** Test protocol and decisions against simulated I/O. Keep Win32
  calls in the native adapters.
- **SINGLE_OWNER.** One worker owns the serial port, event order and requests.
  The tray thread owns the window, menu and icon.
- **EXPLICIT_STATE.** Distinguish requested pause, port release, reconnection,
  action failure and acknowledged delivery. Delivery is not proof of relay state.
- **ONE_SOURCE_OF_TRUTH (DRY).** Reuse validation and frame builders. Use
  permanent identifiers in rules and resolve current addresses before acting.
- **NATIVE_LIFETIMES (RAII).** Release handles and icons on error or exit.
  Keep unsafe interfaces documented and avoid borrows across reentrant calls.
- **EXPLICIT_FAILURES.** Surface errors with context. Keep confirmed delivery
  distinct from unknown outcomes.
- **BOUNDED_BACKGROUND_WORK.** Bound serial waits, queue, action age and
  logs. Wait while idle. Reconnect the radio independently of pending actions.
- **BEHAVIOR_TESTS.** Test outcomes, failure paths and isolation with
  simulated devices. Treat physical acceptance as a separate step.

## Checks and delivery

- **CORE_COVERAGE_95.** Run `pwsh -File scripts/check.ps1`. This runs formatting,
  strict Clippy, tests, the 95% production line gate, separate native coverage
  and a release build. Core includes config, control, radio, startup and ZNP.
  Registry tests use a disposable HKCU tree, never the real Run or StartupApproved keys.
  Exclude test bodies, build tooling, the thin Windows entry point, icon/UI and
  native I/O adapters from the core figure.
- **SPEED_RELEASE.** `rust-toolchain.toml` pins Rust exactly. Release builds use
  opt-level 3, fat LTO, one codegen unit, strip, static CRT and x86-64-v2
  (`.cargo/config.toml`); panics unwind and the tray reports a stopped worker.
  Scripts that set `RUSTFLAGS`/`CARGO_ENCODED_RUSTFLAGS` repeat both rustflags.
  `scripts/build-release.ps1` remaps local paths out of the binary.
- **LOCAL_COMMITS.** Commit locally after checks. No push without instruction.
  Deployment rules, when any, are in `AGENTS.local.md`.
