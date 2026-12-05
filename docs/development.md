# Development and quality contract

Use the pinned Rust toolchain from `rust-toolchain.toml`, Python 3.12 or newer,
and complete Git history with release tags. Install `aiohttp` and `cryptography`
in the Python environment used by the verification script for the HACS tests.

- Windows x64 uses the MSVC linker and Windows SDK resource tooling provided by
  Visual Studio Build Tools. Packaging uses PowerShell 7 and NSIS 3.11. Git for Windows
  provides `sh` for the verification script and hooks.
- Linux package builds use a C linker, `pkg-config`, OpenSSL development files,
  `dpkg-deb` and `rpmbuild`. The current DEB targets the Ubuntu 24.04 runtime
  baseline. The RPM uses the same binary payload and declares native libraries.

```sh
git config --local core.hooksPath .githooks
sh tools/verify-rust.sh
```

While iterating, use the affected crate and its consumers, such as
`cargo test --locked -p koba-domain -p koba-local-ipc`. Run the full gate once on
the integrated revision immediately before an authorized checkpoint. It checks
formatting, Clippy, workspace tests, build, Git versioning and the HACS client.
Linux CI also runs the real HACS client against the extracted DEB in an isolated
network namespace. See [test coverage](test-coverage.md) for test ownership.

Use [isolated runtime commands](dev-runtime.md) for UI and IPC tests. Package
commands are documented in the [README](../README.md). NSIS verifies staged
binary names, sizes and digests before setup. DEB and RPM share the version
resolver and privately stage their payload. Version and exact payload build ID
are separate from the Cargo package version.

For an authorized local Windows update, use
`./tools/install-dev.ps1 -Installer <path-to-exe>`. Setup requests UAC, replaces
the installed payload and verifies the compatible session and service. Package
acceptance compares two payload identities and covers clean install, upgrade,
launch and removal with retained data.
