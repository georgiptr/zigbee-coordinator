# Zigbee Coordinator repository

Read `AGENTS.local.md` too when it exists; it holds this machine's rules.

Follow the app-specific instructions in `configurator/AGENTS.md` or
`coordinator/AGENTS.md`. Keep the applications independently runnable.
Configurator owns commissioning, pairing, and binding changes. Zigbee
Coordinator operates the commissioned network and takes the serial port only
while active. Never run both against the same dongle concurrently.

## Repository conventions

- **ONE_VERSION.** The repository has one semver, starting at 1.0.0, kept in
  `coordinator/Cargo.toml` and `configurator/pyproject.toml` (equal; the root
  check fails otherwise). Bump only in release commits: patch for fixes, minor
  for features, major for breaking data or settings changes. Both apps show the
  full version (`Zigbee Coordinator 1.0.0`, `Zigbee Configurator 1.0.0`).
- **QUALITY.** `pwsh -File scripts/check.ps1` runs both apps' checks without
  hardware, a desktop session or network devices: formatting, lint, tests, the
  95% core coverage gates and the Coordinator release build. CI runs the same.
- **RELEASES.** Released on GitHub as `georgiptr/zigbee-coordinator`: a
  Coordinator portable ZIP and a Configurator source ZIP, built by the tag
  workflow as a draft. See [docs/RELEASING.md](docs/RELEASING.md). GitHub only
  receives one squashed `Release vX.Y.Z` commit per release; nothing is pushed
  between releases.
- **PRIVATE_DATA.** Tracked files, commit messages, tags, release notes and
  binaries hold no machine paths, user names, real device or network
  identifiers, keys or captures. Real `devices.json`, `config.json`,
  `remote.json`, `remote.key`, captures and registries stay untracked.

Explain consequential decisions and ask about unclear high-level choices.
Commit the intended changes locally after checks. Do not push without instruction.
