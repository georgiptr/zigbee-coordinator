# Configurator

Prefer explanatory communication. Ask about unclear high-level decisions; reuse
settled choices below. This is an agent-operated Python CLI, not a desktop app.

## Workflow

- Read `devices.json` (untracked; created from `devices.example.json`): aliases
  and permanent IEEE identities. Resolve current
  short addresses; never assume COM5 or a remembered short address is current.
- For dongle presence/current port, run `uv run python zigbee.py --live detect`.
  It probes only the saved USB VID/PID and confirms the saved coordinator IEEE;
  use its JSON status and port instead of repeating Windows/PnP discovery.
  `unverified` means inconclusive, not absent. Unrelated adapters are not opened.
  Detection is authorized to read identity only; it never starts or configures
  the network. Without `--live`, detection is synthetic. `--live ports` only lists
  USB metadata and cannot establish Zigbee identity.
  If opening a candidate is denied by the execution sandbox, use the tool's
  approved hardware-access mode; a failed open sent no serial request. Continued
  denial may mean another process owns the port. Do not retry uncertain probes.
- Use `uv` for initialization, dependencies, locking, running, and checks.
- Default mode is synthetic development. `--live --port COMx` explicitly opens
  local hardware. `--remote` connects to Coordinator using the host in
  `remote.json` and the ignored `remote.key`; both apps use TCP 48263.
  `--apply` permits requested configuration writes. The Coordinator's
  remote-mode checkbox stops its rules until cleared, including between sessions.
- Before real changes, settle intended devices/actions and operator readiness.
  A clear mapping request authorizes that mapping; do not re-ask it.
- Discover ports, inspect the expected network, then `start` to restore it.
  Pause the tray app and wait for **Paused** before opening a local live session
  on the same machine. Coordinator owns the dongle during remote sessions.
  Use `shell` for guided pairing; admit through the intended router for at most
  120 seconds. Guide resets only for the new device or an explicitly authorized
  re-pair. Close pairing after the expected device joins. Use the
  [pairing and binding checks](README.md#pairing-and-binding-checks) for failures.
- Sleeping buttons need front-button presses during configuration. Binding is
  separate from parenting: inspect neighbors, test with tool/dongle absent.
- `bind`/`unbind` affect only On/Off tuples at the selected catalog endpoints.
  `remap` adds the new link, then removes the old: explain temporary dual mapping
  and partial failures before live remapping. Never auto-retry uncertain outcomes
  or reset/recreate/flash the network to fix a failed request.
- Status 0x8B is NOT_PERMITTED, not NOT_SUPPORTED (0x84). Refused table read-back
  is inconclusive. Protocol acknowledgment is not physical verification.
- The original buttons send Toggle (single), On (double) and Off (hold) on endpoint 1, cluster
  `0x0006`. Gesture-specific actions need a resident controller, not a binding.
- Record confirmed devices/mappings in `devices.json` after physical acceptance.
  Keep secrets, state, captures, and private evidence out of commits.

## Settled conventions

- **WEIGHT_FIRST:** runtime `pyserial`; development `coverage`, Ruff, unittest.
  Ask before new dependencies or changes expected to grow weight.
- **PORTABLE_DATA:** run from a checkout or the release ZIP through AI agents; live records beside
  `zigbee.py`, development in a separate `.development` folder, independent of CWD.
  Preserve existing schema-1 records. No separate installation or deployment.
- **ISOLATED_DEVELOPMENT / SINGLE_NORMAL_INSTANCE:** synthetic radios by default;
  distinct data/locks; one owner per live serial port. No automatic reconnection.
- **VISIBLE_VERSION:** `--version` shows the full pyproject semver
  (`Zigbee Configurator 1.0.0`), following the root ONE_VERSION rule. No tray,
  startup, hotkeys, service, or daemon.
- **CORE_COVERAGE_95:** `uv run python scripts/check.py` runs formatting/lint,
  behavior tests and a measured >=95% core line gate. Core includes all package
  modules except thin `cli.py`, `io.py`, synthetic `simulator.py`, `__init__.py`;
  adapter coverage is reported separately. Routine tests never access hardware.
- **LOCAL_COMMITS:** after checks, commit locally. Never push/publish without
  instruction.

## Maintainability baseline

- **SIMPLE_DESIGN (KISS/YAGNI):** few moving parts; no generic app framework.
- **FOCUSED_MODULES (SRP):** protocol, operations, state, and I/O have clear roles.
- **PURE_CORE:** decisions/parsing test without hardware, OS handles or network.
- **SINGLE_OWNER:** one session owns requests, event order and mutations.
- **EXPLICIT_STATE:** separate intent, acceptance, uncertainty and observation.
- **ONE_SOURCE_OF_TRUTH (DRY):** shared validation and command builders.
- **NATIVE_LIFETIMES (RAII):** context managers release locks/files/ports on errors.
- **EXPLICIT_FAILURES:** contextual errors; no success-looking fallback data.
- **BOUNDED_BACKGROUND_WORK:** bounded queues/windows; no uncertain retries.
- **BEHAVIOR_TESTS:** assert outcomes, failures and regressions, not code copies.
