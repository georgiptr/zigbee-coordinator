# Zigbee Coordinator

A native Windows tray app that receives Zigbee On/Off commands and sends
configured actions on an existing network. It works with TI Z-Stack ZNP
coordinator dongles and was developed with the SONOFF ZBDongle-P. The
[Configurator](../configurator/README.md) handles pairing and bindings.

Run `zigbee-coordinator.exe` from any folder you can write to. It reads
`config.json` and writes `coordinator.log` beside the executable, and
only one normal copy runs at a time. `--version` prints the version and
`--exit` asks the running copy to close.

## Configuration

Copy `config.example.json` to `config.json` beside the executable. Replace the
example USB and network values with those from the commissioned network.
Copy each device's IEEE address and On/Off endpoint from the Configurator's
catalog and confirmed interviews. The two applications read their own files.
Restart the tray app after editing `config.json`.

- Add an optional `name` to each device entry for the log display.
- Keep rule references on the device aliases. Existing configurations use those
  aliases as their display names until you add names.

A rule matches the source alias (IEEE and endpoint) and the incoming
`off`, `on` or `toggle` command. Set `target` to one device alias or a list of
distinct aliases. The Coordinator sends the configured command to each target
without waiting for the previous target's delivery confirmation. It logs each
delivery separately.

Use `"command": "state_change"` for a relay that sends a boolean On/Off state
report to the Coordinator. The Coordinator reads the starting state on connect,
ignores repeated states, and filters out reports it expects from commands it
sent itself. A relay that cannot be read on connect uses its first report as
the starting state.
A command with no matching rule is ignored. In the example, single press
(`toggle`) controls IKEA, double press (`on`) toggles SONOFF, and hold
(`off`) has no rule. Both buttons use the same mapping.

Set `"listen_only": true` to log commands from configured devices without
sending actions. For a first trial, leave `rules` empty if the new plug's
IEEE/endpoint is still unknown. Run `zigbee-coordinator.exe --check-config PATH`
to validate JSON without opening the serial port.

## Commissioning and handoff

- Use Configurator to pair and interview devices. Bind one pilot button to `coordinator`. Close Configurator before starting the tray app.
- Use `listen_only` to check the incoming command for each gesture. Space gestures apart and compare the log with the relay's physical behavior. A missing log entry leaves that gesture unverified.
- Check for direct relay control while listening. If the relay still responds directly, pause the tray app, wait for **Paused**, and remove the old binding in Configurator before enabling rules.
- Enable only the pilot button's rules and restart. Verify that each gesture changes only its intended relay, and that an ignored gesture leaves both relays alone.
- Repeat for the other buttons. Record the bindings after physical acceptance.
- Keep the PC awake, dongle connected, and tray app active for routed control. Close Configurator before **Resume**.
- **Start with Windows** is off initially. Enable it from the tray menu if wanted. It registers this copy of the executable for the current user. If it is disabled in Task Manager → Startup apps, the checkbox shows off; turning it on again re-enables it. Turn it off before moving or deleting the folder.

## Protocol and development checks

- Direct bindings route a source endpoint and cluster to a destination. Use rules when commands on the same cluster need different targets or translation.
- Keep the network-restore timeout separate from ordinary command timeouts. Check the expected active network before enabling actions.
- Parse incoming ZCL data using its declared length. Z-Stack 3 can append a MAC source address and radius after the payload. Cover both frame shapes in regression tests.
- Verify incoming command, outgoing delivery, and physical relay state separately. A send acceptance or delivery confirmation alone does not establish the relay state.
- Keep duplicate suppression across serial reconnects. Drop stale presses and avoid replaying a Toggle with an uncertain outcome.

## Remote maintenance

- Install Coordinator on the PC with the dongle. Exit Coordinator there before
  replacing its executable and keep its existing `config.json`.
- Place the shared `remote.key` beside the executable. Launch Coordinator
  and select **Remote mode (stop rules)** in the tray menu.
- Approve the Windows elevation prompt. Coordinator installs an inbound
  TCP **48263** firewall rule scoped to its executable and the Private
  profile's local subnet, then starts listening without restarting.
- The checkbox defaults to off and remembers a successful enable. Rules and
  background radio checks stay stopped while it is checked, even between
  Configurator connections. Clear it to disconnect the client, close the
  listener, and resume rules after network verification. The scoped firewall
  rule stays installed.
- Run `zigbee.py --remote detect` from Configurator on the other PC.
- The shared secret authenticates the connection and signs messages. TCP
  payloads are readable on the LAN. Keep the listener on the private network.
- Coordinator holds the serial port and relays raw bytes for one authenticated
  Configurator client at a time. The shared key grants access to that serial
  stream. Configurator's `--apply` is a client-side control. Use the current
  versions of both apps.
- An existing `remote_listen` address still limits the bind address after you
  enable the checkbox. Omit it to listen on the host's IPv4 interfaces.

## Build and development

Building needs Rust (pinned in `rust-toolchain.toml`) with the Windows MSVC
toolchain, a Windows SDK with `rc.exe`, and `cargo-llvm-cov` for the coverage
gate. See [docs/RELEASING.md](../docs/RELEASING.md).

```powershell
cargo install cargo-llvm-cov --locked
pwsh -File scripts/check.ps1
```

`cargo dev` (`cargo run -- --development`) uses simulated presses from the tray
menu and writes under `.development` beside its binary. Development can run
alongside normal mode and uses no real radio or startup registration.

The wire formats follow the [TI Z-Stack Monitor and Test API](https://e2e.ti.com/cfs-file/__key/communityserver-discussions-components-files/158/Z_2D00_Stack-Monitor-and-Test-API.pdf).
