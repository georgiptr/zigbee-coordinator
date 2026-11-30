# Configurator

Manage local Zigbee mappings by asking an AI agent. The agent reads AGENTS.md,
uses zigbee.py, and guides physical pairing/testing. Run these commands from
the `configurator` directory. For local serial access, pause
[Zigbee Coordinator](../coordinator/README.md) on the same PC and wait for **Paused**.

## Setup

Install [uv](https://docs.astral.sh/uv/), then run `uv sync --locked` in this
folder. Copy `devices.example.json` to `devices.json` and replace the example
values with your own:

- `coordinator_usb`: the dongle's USB vendor and product IDs (decimal).
- `network`: the coordinator IEEE address, extended PAN ID, PAN ID and channel
  of the network to restore.
- `devices`: an alias per device with its permanent IEEE address, On/Off
  endpoint and optional friendly `name` and `model`.
- `pairing_router`: the device alias to admit new devices through.

`devices.json`, live records and captures stay beside `zigbee.py` and are
ignored by Git: they describe your own network.

## Use

- Use a device alias, a permanent IEEE address, or its friendly name.
- Quote friendly names that contain spaces, for example `interview "TV lamp"`.

```powershell
uv sync --locked
uv run python zigbee.py --help
uv run python zigbee.py --development shell
uv run python zigbee.py --live detect
uv run python zigbee.py --live ports
uv run python zigbee.py --live --apply --port COM5 shell
```

Use `--live detect` to answer whether this project's dongle is connected and find
its current port. It filters present USB ports by the CP210x VID/PID saved in
`devices.json` (`10C4:EA60`), then opens only those candidates and reads the
coordinator IEEE. Only the IEEE saved in `devices.json` confirms the dongle. USB
descriptions, serial numbers, and historical COM assignments alone do not confirm
identity. Unrelated adapters are listed under `other_ports` and never opened.

Detection emits a JSON `detect` event with `status`, `connected`, `port`, and
per-candidate results. `connected` means the saved IEEE was confirmed;
`not_detected` means no matching candidate or all candidates had different IEEE
identities. A busy, disconnected-during-probe, or unresponsive candidate gives
`unverified` (`connected: null`), not a claim of absence. Multiple confirmations
give `ambiguous` with no selected port. Exit code is 0 for `connected` or
`not_detected`, and 1 for uncertainty, ambiguity, or an error; read the status to
answer presence. Each candidate is probed once, with a five-second reply timeout.

Detection uses the existing exclusive session lock and reads identity only: it
does not start/reset the radio, pair devices, change mappings, or update records.
It rejects `--port` and `--apply`. Without `--live`, `detect` is synthetic and
never enumerates or opens hardware. `--live ports` remains an enumeration-only
diagnostic and now includes USB serial numbers. No Windows discovery commands
are needed for routine detection.

Some dongles provide no USB serial number; reading the coordinator IEEE still
identifies them. Automated tests use synthetic radios only.

An agent sandbox may allow USB enumeration while denying access to the COM port.
In that case detection correctly returns `unverified` with an access-denied error.
Use the execution tool's approved hardware-access mode to repeat a probe that
failed to open the port, before any serial request was sent. If access is still
denied, another process may own the port. Do not treat permission errors as
absence, or automatically repeat a probe after a timeout or uncertain outcome.

COM5 is an example: use the port returned by `--live detect`. A shell starts with
inspection only.
Inside a live authorized shell, run `start` and `pair "Kitchen lamp" 120`,
then guide the new device's reset. Run `close`, `interview IEEE`, then
`bind IEEE "Kitchen lamp"`. Keep sleepy buttons awake.
Use `help` for inspection, `unbind BUTTON TARGET`, `remap BUTTON OLD NEW`, and
`verify BUTTON TARGET`. Remap adds the new link before removing the old one;
partial failures require inspection. Only existing-network HA On/Off mappings
are supported. No reset, network creation, flashing, or arbitrary MT interface.

Results are JSON lines. `batch` accepts stdin commands and stops at the first
error. `shell` continues after ordinary rejected commands, but ends on uncertain
outcomes. Pairing closes on orderly exit, or expires within 120 seconds after a
disconnect. Verification still requires observing the physical device; a refused
binding-table query does not prove success or absence.

## Remote operation

- Copy `remote.example.json` to `remote.json` beside `zigbee.py`. Set `host`
  to the dongle host's LAN IPv4 address or hostname. Both apps use TCP **48263**.
- Create one 32-byte random secret as 64 hex digits in `remote.key`.
  Keep the same file beside both applications. Generate it once with
  `uv run --locked python -c "import secrets; print(secrets.token_hex(32))" > remote.key`
  in PowerShell 7, or use an existing shared key. Keep it out of Git.
- On the dongle host, enable **Remote mode (stop rules)** in the
  [Coordinator tray menu](../coordinator/README.md#remote-maintenance).

```powershell
uv run --locked python zigbee.py --remote detect
uv run --locked python zigbee.py --remote interview "TV lamp"
uv run --locked python zigbee.py --remote --apply power "TV lamp" on
uv run --locked python zigbee.py --remote --apply shell
```

- Remote mode stops tray rules, including between connections. Clear the
  tray checkbox to resume them. `--apply` permits changes in Configurator.
- `power DEVICE on|off` checks the target's On/Off endpoint and waits for
  Zigbee delivery confirmation. Verify the relay state physically.
- Remote `detect` checks the expected active Zigbee network. Use `--live detect`
  and `--live --port COMx` for a locally attached dongle.
- Use the same commands in both modes. If the saved network is inactive,
  run `--remote --apply start` before pairing or issuing power commands.

## Pairing and binding checks

- Confirm the saved network is active. Open a timed join window through the intended router, then cue pairing. Close the window as soon as the expected device joins.
- Match join events by permanent IEEE address. Re-pairing can change the short address and clear device-side bindings. Confirm the reported parent separately.
- Interview the device before binding. Match the source's On/Off output cluster to the destination's On/Off input cluster and use the advertised endpoints.
- Keep a sleepy button awake with spaced front-button taps during lookup and binding. A front-button hold sends a gesture. Use the recessed pairing control only when deliberately re-pairing.
- A working direct binding can coexist with failed coordinator lookups. Treat cached short addresses and missing neighbor entries as clues. Confirm the IEEE and current address before a write.
- A battery reseat can preserve direct control without producing a join announcement. Verify what still works before deciding whether to re-pair one device.
- For a timeout, inspect the capture to see whether the write was sent. A timeout during address lookup leaves the binding untouched. A sent write with no device response has an uncertain outcome.
- The `coordinator` alias targets application endpoint 1 after `start`. Follow the [listen-only handoff](../coordinator/README.md#commissioning-and-handoff) before activating rules.

## Maintain

```powershell
uv run python scripts/check.py
```

`--version` prints the version, which is shared with Zigbee Coordinator. pyserial
is the only runtime dependency; Ruff, coverage and unittest are for development.
Records stay beside zigbee.py, with isolated .development records for
simulations. Preserve records and change devices.json deliberately. Captures
may contain private network data. Old snapshots are partial inspections, not
complete restorable coordinator backups.
