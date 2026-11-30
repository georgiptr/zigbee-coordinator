# Building and releasing

Zigbee Coordinator targets Windows 11 x64. A release has one version for both
apps and ships two assets:

- `ZigbeeCoordinator-X.Y.Z-windows-x64-portable.zip`: `ZigbeeCoordinator-X.Y.Z/`
  with `zigbee-coordinator.exe`, `README.md`, `config.example.json`, `LICENSE`
  and `THIRD_PARTY_LICENSES.txt`.
- `ZigbeeConfigurator-X.Y.Z.zip`: `ZigbeeConfigurator-X.Y.Z/` with the tracked
  Configurator sources, its lock file and `LICENSE`. uv installs Python and
  pyserial on the user's machine.

## Tools

- rustup with the Windows MSVC toolchain, the Visual C++ build tools and a
  Windows SDK (`rc.exe`). `coordinator/rust-toolchain.toml` pins the Rust
  version with rustfmt, Clippy and llvm-tools; CI installs the same.
- `cargo install cargo-llvm-cov --locked`.
- [uv](https://docs.astral.sh/uv/).

## Build and check

```powershell
pwsh -File scripts/check.ps1
pwsh -File scripts/package.ps1
```

`scripts/check.ps1` verifies that `coordinator/Cargo.toml` and
`configurator/pyproject.toml` declare the same version, then runs both apps'
formatting, lint, tests and 95% core line-coverage gates and the Coordinator
release build. It needs no Zigbee hardware or desktop session, so CI runs it
unchanged.

`scripts/package.ps1` rebuilds the release executable with
`coordinator/scripts/build-release.ps1` (static CRT, x86-64-v2, local paths
remapped out of the binary), collects the dependency license texts and writes
both ZIPs and a local `dist/SHA256SUMS.txt`. Packaging never launches the app.
The Configurator ZIP contains only files tracked by Git.

## Release process

1. Choose the semver bump: patch for fixes, minor for features, major for
   breaking data or settings changes. Update both version files and the lock
   files (`cargo update -p zigbee-coordinator --offline` in `coordinator`,
   `uv lock --offline` in `configurator`).
2. Run the check and package commands above and review the ZIP contents.
3. Squash all work since the previous release into one commit titled exactly
   `Release vX.Y.Z` with no body, then tag it:
   `git tag -a vX.Y.Z -m "Zigbee Coordinator X.Y.Z"`.
4. Push `main`, then the tag. The **Build draft release** workflow runs the same
   check, packages both ZIPs and creates a draft release after confirming that
   the tag matches the version.
5. Download the draft's assets, compare their SHA-256 digests with the release
   page, inspect the archives and run `zigbee-coordinator.exe --version` and
   `uv run python zigbee.py --version` from the extracted copies.
6. Add the release notes and publish the draft.

## Release notes style

Write for users: a heading `## What's new in Zigbee Coordinator X.Y.Z` and a few
bullets, one per change people will notice, each a **bold summary.** plus one
sentence. Leave out internal changes, build settings, tests, download
instructions and checksums.
