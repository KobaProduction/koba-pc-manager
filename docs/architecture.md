# Architecture and source navigation

Koba PC Manager uses a Cargo workspace with separate desktop, resident-session
and system processes. All runtime components check Git version and payload
identity before enabling commands.

| Responsibility | Crate |
| --- | --- |
| Device observations, firmware state, preferences, shortcuts, presets and NDEF | `rust/domain` |
| Wire frames, compatibility, authenticated local channels and installed paths | `rust/local-ipc` |
| Manager, shared appearance and language, Glow renderer and GitHub updater | `rust/manager` |
| Windows notification-area icon and dashboard, Linux StatusNotifier | `rust/tray` |
| User settings authority, native device actions, hotkeys, NFC, OSD and integrations | `rust/session` |
| Windows SCM machine service, firmware policy and Linux system diagnostic host | `rust/core` |
| Shared Windows native bindings and battery telemetry | `rust/windows-native` |
| Windows service/task registration, verified payload transfer and rollback | `rust/maintenance` |

Domain types have no transport, UI or OS dependencies. IPC owns DTOs and identity
negotiation. Manager and tray consume device snapshots and send explicit requests.
The session persists user settings and qualifies platform capabilities. The system
host owns privileged firmware policy. Client processes use the local channels and
remain unelevated. Add platform-specific functionality behind the relevant
module boundary and expose controls only for assembled capabilities.

The Windows session uses user-scoped named pipes. Clients check the server
process image under Program Files and the user's SID before exchanging data.
Session-scoped endpoints also require the same Windows session. The machine
client validates the SCM service PID, and the host checks peer identity. Linux uses
owner-only Unix sockets for the session and a separate root-verified system
endpoint. Windows targets the tested TM2309 firmware and NTAG5 driver; Linux
qualifies device paths independently.

The Home Assistant extension stays under `custom_components/redmibook_manager`.
The session exposes its pinned TLS transport and mDNS discovery. MCP is a separate
listener and permission scope. Authenticated MCP clients use the session ID returned
during initialization. Repeated control requests within the retry window reuse
the original outcome, and remote permissions are checked again before execution.
Stable integration and settings identifiers
preserve existing installations.

[Module boundaries](module-layout.md) · [IPC and preferences](component-contracts.md) ·
[Process lifetimes and upgrades](process-lifecycle.md) ·
[Development runtime](dev-runtime.md) · [Test coverage](test-coverage.md)
