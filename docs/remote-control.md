# Remote control: MCP and native Home Assistant integration

[Инструкция по подключению Home Assistant](home-assistant-setup.ru.md).

This specification defines the requested product boundary and acceptance criteria.
It is not evidence that an adapter, native capability or published package has
passed acceptance. Source code and focused integration evidence establish that.
Existing ownership and asynchronous execution rules remain in
[component contracts](component-contracts.md) and [process lifecycle](process-lifecycle.md).

## Product scope

The same laptop must be controllable by an agent through MCP and by a native
Home Assistant integration installed through HACS.
Both interfaces use the resident session's application services and observations.
Neither depends on Manager or tray being open, owns a second hardware controller,
or writes the preference file. Closing an MCP client or losing an HA connection does
not stop local hotkeys, machine policies, OSD or other clients.

| Capability | Command and observed state | Home Assistant projection |
| --- | --- | --- |
| Internal-panel brightness | Set a bounded percentage; read actual brightness | Number, percent |
| Default playback endpoint volume | Set a bounded percentage and explicit mute; read endpoint state | Media player volume/mute |
| Media transport | Explicit play, pause, next and previous for the current controllable media session | Native media player; title only when observed |
| Session lock | Request locking the owning interactive user session | Button |
| Shutdown | Request normal system shutdown, without forcing applications closed | Separately authorized button |
| Firmware performance profile | Select only qualified Quiet/Balanced/Performance values and read back | Select |
| OS power scheme | Enumerate current native schemes, select stable native ID and read back | A separate select |
| CPU usage | Aggregate utilization over a defined sample interval, percent | Sensor |
| Memory usage | Physical used/total bytes and utilization percent | Sensors |
| Battery | Charge percent, charging/discharging/idle state, AC connection, supported capacity/energy values | Sensors and binary sensor |
| Power | Observed battery charge/discharge rate in W; other native power measurements only where supported | Separate sensors with explicit meaning |

Lock means the equivalent of Windows+L; it does not sign out the user. Unlocking,
credential entry, remote desktop, wake-on-LAN, arbitrary shell/process execution,
raw firmware commands and forced shutdown are outside this interface.
Firmware profiles and OS power schemes remain different controls. No scheme ID
is manufactured from a translated caption. Media transport uses native media
session APIs; it must not depend on keyboard focus or simulate a user's shortcut.

Battery power measures energy flow across the battery. Preserve the native sign
and source in the shared observation and label the Home Assistant sensor with
its discharge-positive convention.
Unknown native power must remain unknown, not zero or an estimate from CPU load.
An initial CPU sample has no valid delta and remains unknown until a second sample.
Home Assistant Recorder may own history; this feature does not add a second local
time-series database merely to expose current statistics.

## Shared authority and boundaries

The dependency direction remains `apps -> adapters -> application -> domain`.
Application contracts use standard C++ value types, narrow ports, typed parameters
and results. Qt, JSON-RPC, Win32 and D-Bus types stay in adapters.
Transport mappings do not own hardware policy. Composition supplies only supported
capabilities and routes qualified firmware commands through the machine authority.
Remote requests cannot bypass compatibility checks, native qualification or an
unknown-write-outcome barrier.

The public remote surface consists of capability discovery, an observed snapshot,
state subscription and allowlisted commands. The concrete wire schema is versioned
independently from the product version. Existing local IPC continues to authenticate
the session and check exact component version/build compatibility. A remote client
cannot nominate another user's session or supply its own privileged identity.

The shared API belongs in `application/remote_control/model.hpp` and `service.hpp`.
Its capability vocabulary is `brightness`, `volume`, `media`, `session_lock`,
`shutdown`, `firmware_profile`, `power_scheme` and `telemetry`. Source declarations
own exact typed command/result shapes; transport adapters map those declarations
without maintaining a competing hardware or command catalog.

Each capability reports support, readiness and permitted operations separately.
Absent native support, an offline runtime, denied permission and a failed probe
are distinct. Discovery never advertises a control merely because its command
name has been implemented. Windows and Linux share contracts and transport code;
each composition contributes its qualified native implementations. An explicit
unsupported adapter preserves compilation without claiming Linux acceptance.

Commands contain a correlation ID, action ID and validated parameters. Reject
unknown fields/action IDs, nonfinite numbers, out-of-range percentages, excessive
strings, invalid native IDs and incompatible peers before native dispatch. Bound
incoming frames, pending work, subscription buffers and per-client command rates.
Commands execute asynchronously with documented deadlines and safe adapter lifetime.
Slider updates may coalesce an unsent value; distinct media-next requests must not
be merged into a different operation.

Results distinguish accepted/pending from confirmed observation, denied,
unsupported, unavailable, incompatible, invalid, timed out and unknown outcome.
A transport acknowledgement is not a successful hardware change. A deadline does
not cancel a synchronous native call; stale completion cannot later emit success.
Volume/brightness/profile/scheme success requires authoritative readback. A media
API accepting a request proves submission only unless playback observation confirms
the requested effect. Shutdown acknowledgement cannot prove that the machine is off.

Snapshots carry a session epoch, monotonic revision, observation time, freshness,
and known/unknown state per measurement. Subscribe/snapshot ordering cannot lose a
change. Sequence gaps, reconnect and epoch change require resynchronization, never
replay of old commands or popups. Native events drive updates. One bounded background
reconciliation every ten seconds recovers missed events; CPU utilization is sampled
at that cadence because it requires timed deltas. Do not add page-specific polling
or make telemetry acquisition toggle command busy state.

## Authorization and configuration

Both interfaces start disabled. The resident session owns persisted settings and
validates changes through its preference-command path. Enabling a transport does
not implicitly authorize every write. Observation, ordinary controls, session lock
and shutdown have explicit grants; shutdown is a separate grant. Revoking a grant
immediately removes advertised actions and rejects already queued, unstarted work.
Clients cannot grant themselves more authority through a command parameter.

Manager provides connection and permission settings with live EN/RU translation
and inherited theme. The summary reflects saved settings. Listener startup errors
are reported in the session log. Manager stores a token verifier, and the client
stores the token for its connection. Home Assistant uses TLS with a certificate
fingerprint supplied out of band. Local MCP accepts loopback HTTP. Its opt-in
network mode uses HTTPS. Both MCP modes validate Host, Origin and the scoped token.

Remote listeners open only when enabled in Manager. Each transport has its own access token and grants. MCP annotations describe read and destructive behavior in addition to the permissions enforced by the resident session. Native lock and shutdown acceptance runs in an isolated environment.

## Native Home Assistant integration

Home Assistant uses a direct, authenticated WebSocket connection to the resident session. HACS installs the integration from custom_components/redmibook_manager. The laptop retains all execution, native
qualification and permission rules. Home Assistant owns entity presentation and
its connection credentials; it does not duplicate hardware logic or install
Python into the laptop application.

The HA ConfigFlow accepts a host, port and protected credential, validates the
connection, and obtains a stable device identifier. The connection exposes the
versioned capability catalog, observed state, correlated commands/results and
change subscriptions. Initial state plus subscription must not lose changes;
epoch/revision gaps trigger a fresh snapshot. Reconnect restores observations
without replaying commands. A disconnected/stale device is unavailable.
Token revocation invalidates the active connection. Use scoped authentication,
certificate validation and bounded framing/queues; never send a token in a URL.

In Manager, find Home Assistant near the bottom of Settings. Use port 9171 or
select another port and enable any required lock or shutdown grants. Standard
device control follows the Home Assistant enable setting. Create and copy the pairing code. The
resident session owns a stable per-user TLS identity and keeps its private key in
the user data directory. It shares the public fingerprint through authenticated
local IPC. The copied code includes the fingerprint and a token whose verifier
is stored by Manager. Generating a new code replaces the previous token.
If the laptop firewall blocks incoming connections, allow the configured TCP port
from the Home Assistant host on the trusted network.

For local development, copy `custom_components/redmibook_manager` into the Home
Assistant configuration directory under `custom_components` and restart HA. Once
a compatible revision is published, add the GitHub repository to HACS as a custom
repository of type Integration. Enter the base URL of the Home Assistant instance
in Manager. The Open in Home Assistant button remembers that address and opens
the integration setup on that instance. Enter the laptop host, port and copied pairing code. The
Home Assistant client verifies the TLS certificate fingerprint before sending
the token. Existing config entries with a trusted CA keep their original TLS
verification until reconfigured. See the [HACS integration format](https://www.hacs.xyz/docs/publish/integration/).

Provide a brightness number; a media player for volume, mute and supported media
transport; distinct selects for qualified firmware profiles and native OS schemes;
lock/shutdown buttons; and native telemetry sensors/binary sensors. Populate native
feature flags and entity availability from capabilities and grants. Unknown values
remain unknown. Updating state is not command execution, and HA state must not
optimistically claim a setting before native readback. Shutdown remains separately
authorized. This projection preserves the full Product scope.

Home Assistant exposes lock and shutdown as button entities. Automations and scripts
can call `button.press` for these entities. The owner can
[expose a chosen script to a voice assistant](https://www.home-assistant.io/voice_control/voice_remote_expose_devices/).
Windows handles authentication at the lock screen according to its configured
sign-in policy.

## MCP transport

MCP starts with access scoped to the laptop. Existing MCP settings retain their
selected scope. The Connection addresses dialog shows the active mode and provides
an explicit action to enable local network access. Laptop-only mode exposes MCP Streamable HTTP
at `http://127.0.0.1:9172/mcp`. Network mode uses the same configured port over
HTTPS. Copy the setup for the IPv4 interface reachable from the client.
Copy the public MCP trust certificate and set it as a trusted CA in that client.
The daemon keeps the authority stable and reissues the listener certificate when
its IPv4 addresses change. Only addresses covered by the active certificate are
published for MCP. The client still sends the scoped Authorization bearer token.
Do not forward the port on the router. If the Windows firewall blocks local access,
allow the chosen TCP port from the intended clients on the private profile.

Both modes reject browser origins and foreign Host headers. The transport supports
stateless JSON and protocol version 2025-11-25. See the [MCP transport specification](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports).

The tool catalog exposes capability/state reads and narrowly named parameterized
controls for the rows in Product scope. Use explicit play/pause and mute values
where the backend supports them; do not turn a retry into an unobservable toggle.
The profile and scheme tools remain distinct. `tools/list` reflects current grants
and native capabilities on each call. The stateless transport does not send
tool-list change notifications. Input/output schemas, structured results, and `isError` execution
failures follow the [MCP tools specification](https://modelcontextprotocol.io/specification/2025-11-25/server/tools).
No tool accepts scripts, executable paths, arbitrary URLs, raw packets or unchecked
native flags. Unknown methods and invalid framing return protocol errors and cannot
reach a native port. The client sends an operation UUID with each write request.
Retry the same operation with the same UUID. A disconnected or timed-out request
does not interrupt a native call that already started.

## Libraries and distribution

Reuse Qt Network for existing authenticated local IPC and Qt's event delivery.
Use Qt WebSockets for the Home Assistant transport and Home Assistant's aiohttp client on the integration side.

Use cpp-httplib for MCP HTTP/HTTPS and Mbed TLS for the managed TLS identities.
Qt WebSockets handles the encrypted Home Assistant connection.
Versions, checksums and installed notices are defined in `cmake/McpHttpDependency.cmake`.
Both network adapters forward to the same resident authority.

## Acceptance evidence

| Requirement | Evidence required before claiming completion |
| --- | --- |
| Shared authority | MCP and HA change the same native setting and observe the same revision; closing Manager/tray leaves both working |
| Controls | Each row in Product scope has native command/readback evidence on qualified hardware, with unsupported/denied failures tested |
| Session behavior | Lock targets the owning session; media targets a native controllable media session; shutdown is a normal isolated-system request |
| Telemetry | CPU delta/warmup, physical memory units, battery sign/units, missing values, stale data and reconnect are verified |
| MCP | An actual MCP client negotiates, lists tools, reads state and invokes each granted action; malformed/oversized/unknown/denied inputs cannot execute |
| Home Assistant | A real HA ConfigFlow connects to the installed native endpoint, operates every granted control and observes external changes; reconnect, revocation and unavailable data are verified |
| Replay isolation | Native reconnect, duplicate request IDs and revoked grants never replay one-shot actions |
| Security | Disabled defaults, grant enforcement at authority, scoped credentials, TLS validation failure and cross-session rejection are verified |
| Native lifetime | Slow native calls, timeout/late completion, shutdown and client disconnect preserve dependency lifetime and honest outcomes |
| Portability | Windows/Linux compile paths and adapter contracts pass; native runtime acceptance is recorded separately per supported backend |
| Packaging | Clean installed daemon and TLS dependencies run without development paths; notices and exact build compatibility are verified |

Use focused fake-port and protocol tests during implementation. Real HA,
native device and clean-package checks are separate evidence; a fake-only prototype
does not satisfy the final integration requirement. Full final verification follows
the owner's commit/publication authorization and the existing development contract.
