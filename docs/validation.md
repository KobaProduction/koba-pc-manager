# Validation scope

[English](validation.md) · [Русский](validation.ru.md) · [Documentation](README.md)

## Windows

- The NSIS x64 package upgraded the previous installed client on Redmi Book Pro 16
  2024 (TM2309, BIOS RMAMT6B0P0A0A). Session, tray and SCM service started and
  reported the same build. The update and subsequent uninstall and reinstall
  retained the profile, presets and integration identities.
- Firmware readback confirmed Balanced → Quiet → Balanced. Charge limit and
  microphone intent were read. Long-term charging behavior under different
  chargers, docks and suspend cycles is a separate hardware check.
- The owner confirmed physical Mi activation. The OSD preview opened in the
  installed session at 192 DPI, kept keyboard focus and hid automatically. The
  private-desktop render test covered profile, microphone and refresh symbols
  at 96, 144 and 192 DPI.
- NTAG5 read, a temporary NDEF text write, readback, restoration and interrupt
  subscription passed after a one-time PnP restart during the initial handover.
  The original 122-byte message was restored.

## Linux

- On Ubuntu 24.04, the DEB upgraded the previous published package. Isolated Fedora 44
  exercised the native RPM. Both used the running systemd service.
- Both package formats passed upgrade between different Rust builds, startup,
  removal and reinstall. The settings file, including preset and integration
  fields, kept the same checksum.
- The Manager rendered under Xvfb. The local device and preferences channels,
  correlated refresh, Home Assistant TLS listener and MCP initialization passed.
  Native desktop focus, Wayland and physical BIOS/NFC remain unconfirmed.

`sh tools/verify-rust.sh` checks formatting, Clippy, Rust tests, builds, Git
versioning and the HACS client. See [test coverage](test-coverage.md) and
[release policy](releasing.md).
