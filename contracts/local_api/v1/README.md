# Local runtime protocol v1

The Rust IPC adapters own framing, peer validation and wire types. The domain
owns observations and the set of supported actions. See the [architecture map](../../../docs/architecture.md)
and [component contracts](../../../docs/component-contracts.md).

## Resident session

The Windows endpoint is scoped to the current user SID and sign-in session.
There is a separate SID-scoped preference pipe. On Linux, owner-only Unix
sockets live in the user's runtime directory. The scope in an endpoint name
routes the request. The OS access checks establish the peer identity.

| Channel | Purpose | Source |
| --- | --- | --- |
| Session status | Bounded `RMB/1 status` exchange confirms the resident and machine identities. Both builds must match before the client reports Ready. | [Session client](../../../rust/local-ipc/src/lib.rs) |
| Device state | Device snapshot stream, explicit correlated refresh and battery sampling leases. | [Device server](../../../rust/local-ipc/src/device_server.rs) |
| Preferences | The daemon supplies snapshots and accepts validated per-key changes and revisioned preset operations. | [Preference server](../../../rust/local-ipc/src/preference_server.rs) |
| Controls | One typed command and outcome per request. Firmware commands go through the machine authority. | [Control channel](../../../rust/local-ipc/src/controls.rs) |
| NFC and integrations | NFC observation and checked writes, plus integration settings and pairing administration. | [NFC](../../../rust/local-ipc/src/nfc.rs), [integrations](../../../rust/local-ipc/src/integrations.rs) |

Structured frames use bounded newline-delimited JSON and validate the schema
or protocol number, product version and exact payload build. An acknowledgement
is distinct from confirmed hardware state. Manager activation has its own
[session-scoped channel](../../../rust/local-ipc/src/activation.rs).

## Machine service

On Windows, the installed machine pipe is `KobaProduction.PcManager.Rust.Machine`.
The client checks the actual named-pipe server PID against the SCM registration.
The machine channel exposes bounded diagnostics and an authenticated firmware
command allowlist. Mutations require the active console session and exact
version/build. The [Windows adapter](../../../rust/local-ipc/src/machine.rs) owns
the wire messages and matching rules. It serializes native operations through
the [machine policy authority](../../../rust/core/src/policy.rs).

On Linux, the [machine channel](../../../rust/local-ipc/src/linux_machine.rs)
uses a Unix socket and verifies the root-owned server for the installed path.
It supplies machine identity and diagnostics. See [runtime diagnostics](../../../docs/runtime-diagnostics.md)
for supported probes and isolated development commands.
