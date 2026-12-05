# Koba PC Manager

<img src="assets/app-icon.svg" width="64" alt="Koba PC Manager logo" align="right">

[English](README.md) · [Русский](README.ru.md)

Koba PC Manager is a native Rust desktop application for Windows and Linux. It uses
egui with OpenGL rendering. Available controls depend on the machine.

- The Manager and tray display device state, expose supported controls and run saved presets.
- The resident session owns settings, hotkeys, notifications, NFC and the Home Assistant and MCP integrations.
- The machine service handles diagnostics and qualified Windows firmware commands.
- Xiaomi Redmi Book Pro 16 2024 (TM2309, BIOS RMAMT6B0P0A0A) is the verified Windows firmware target.

## Install

Download the package for your system and architecture. Windows uses an NSIS installer.
On Ubuntu 24.04 or a compatible system, use `sudo apt install ./<package>.deb`.
On Fedora, use `sudo dnf install ./<package>.rpm`.

The Windows wizard requests UAC and installs the machine service and the sign-in task in
addition to the app. Linux packages use a systemd system service and a systemd user unit.
Upgrades preserve the existing profile, presets and integration identities. Closing
Manager leaves the resident session running.

[Releases](https://github.com/KobaProduction/koba-pc-manager/releases) ·
[User guide](docs/user-guide.md) · [Verified behavior](docs/validation.md)

## Build

Use the pinned Cargo toolchain, Python 3.12 or newer and the platform build dependencies
listed in the development guide.

```powershell
# Windows, from PowerShell 7
sh tools/verify-rust.sh
./tools/build-rust-installer.ps1
```

```sh
# Linux
sh tools/verify-rust.sh
sh tools/build-linux-packages.sh
```

Packages and their Git identity manifests are written to `dist/`.

[Development](docs/development.md) · [Architecture](docs/architecture.md) ·
[Release policy](docs/releasing.md) · [Third-party notices](packaging/THIRD_PARTY_NOTICES.md) ·
[MIT license](LICENSE)
