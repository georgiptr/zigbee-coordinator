# Zigbee Coordinator

Run simple Zigbee button rules on Windows without a hub. Two tools share one
USB Zigbee dongle:

- **[Zigbee Coordinator](coordinator/README.md)** is a native Windows tray app.
  It keeps a commissioned network running and turns incoming On/Off button
  commands into configured On/Off/Toggle actions on plugs and relays.
- **[Configurator](configurator/README.md)** is a Python command-line tool for
  commissioning: restoring the network, pairing devices, interviewing them and
  changing bindings. It is designed to be driven step by step by an AI coding
  agent that reads [configurator/AGENTS.md](configurator/AGENTS.md), but every
  command can be run by hand.

## Requirements

- Windows 11 x64.
- A Texas Instruments Z-Stack ZNP coordinator dongle. Development and testing
  used the SONOFF ZBDongle-P (CP210x USB bridge).
- Zigbee devices that send or accept the Home Automation On/Off cluster, for
  example SONOFF SNZB-01 buttons, IKEA E1603 and SONOFF S60ZBTPF plugs.
- For Configurator: [uv](https://docs.astral.sh/uv/), which installs Python 3.13
  and the single runtime dependency, pyserial.

## Download

Get the latest release from
[Releases](https://github.com/georgiptr/zigbee-coordinator/releases/latest):

- `ZigbeeCoordinator-X.Y.Z-windows-x64-portable.zip`: the tray app. Extract it
  to a folder of your choice; it keeps its configuration and log beside the
  executable.
- `ZigbeeConfigurator-X.Y.Z.zip`: the Configurator sources. Extract and run
  `uv sync --locked` in the extracted folder.

The executables are not code-signed, so Windows SmartScreen may ask for
confirmation on first launch.

## One dongle owner at a time

The dongle's serial port has one owner at a time. In Zigbee Coordinator,
choose **Pause for maintenance** and wait for **Paused** before starting a local
Configurator session on the same PC, and close that session before choosing
**Resume**. When the dongle is attached to another PC, use
[remote maintenance](coordinator/README.md#remote-maintenance): Coordinator
keeps the port and relays it to Configurator over an authenticated LAN
connection.

## Typical setup

1. Copy `configurator/devices.example.json` to `devices.json` and describe your
   dongle and network (see the [Configurator README](configurator/README.md)).
2. Use Configurator to restore the network, pair and interview devices, and
   bind each button to `coordinator`.
3. Copy `config.example.json` to `config.json` beside `zigbee-coordinator.exe`,
   fill in the same network and device identities, and add rules. Start with
   `"listen_only": true` to check what each button gesture sends.
4. Turn off `listen_only`, restart the tray app and verify each rule physically.

## Build from source

See [docs/RELEASING.md](docs/RELEASING.md) for the build, quality check and
packaging commands. In short, with rustup (MSVC), the Windows SDK and uv:

```powershell
cargo install cargo-llvm-cov --locked
pwsh -File scripts/check.ps1
pwsh -File scripts/package.ps1
```

## License

[MIT](LICENSE). Third-party license texts for the statically linked Rust crates
are in `THIRD_PARTY_LICENSES.txt` inside the Coordinator release ZIP.
