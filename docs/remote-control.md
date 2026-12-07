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
| Media transport | Explicit play, pause, next and previous for the current controllable media session | Native media player with controls qualified by the current session |
| Session lock | Request locking the owning interactive user session | Button |
| Shutdown | Request normal system shutdown, without forcing applications closed | Separately authorized button |
| Firmware performance profile | Select only qualified Quiet/Balanced/Performance values and read back | Select |
| OS power scheme | Enumerate current native schemes, select stable native ID and read back | A separate select |
| Charge limit | Read the machine policy and request a confirmed 80% or 100% limit | Select |
| Manual energy saver | Read and change the qualified OS override | Switch |
| Saved power presets | Resolve saved actions, check each grant and run the existing ordered plan | Select |
| CPU usage | Aggregate utilization over a defined sample interval, percent | Sensor |
| Memory usage | Physical used/total bytes and utilization percent | Sensors |
| Battery | Charge percent, charging/discharging/idle state, AC connection and estimated wear from available capacities | Sensors and binary sensor |
| NFC | Read the embedded tag's observed RF field | Binary sensor |
| Power | Observed battery charge/discharge rate in W; other native power measurements only where supported | Separate sensors with explicit meaning |

Lock means the equivalent of Windows+L; it does not sign out the user. Unlocking,
credential entry, remote desktop, wake-on-LAN, arbitrary shell/process execution,
raw firmware commands and forced shutdown are outside this interface.
Firmware profiles and OS power schemes remain different controls. No scheme ID
is manufactured from a translated caption. Media transport uses native media
session APIs; it must not depend on keyboard focus or simulate a user's shortcut.
On Windows, the resident session follows the active Windows media session and
its playback changes. Home Assistant shows track controls when that player
supports them. Playback state and system volume are observed independently.

Battery power measures energy flow across the battery. Preserve the native sign
and source in the shared observation. The v1 wire protocol reports discharge as
positive. The Home Assistant charge/discharge sensor displays charging as
positive, discharging as negative, and idle as zero.
Unknown native power must remain unknown, not zero or an estimate from CPU load.
An initial CPU sample has no valid delta and remains unknown until a second sample.
Home Assistant Recorder may own history; this feature does not add a second local
time-series database merely to expose current statistics.

## Shared authority and boundaries

The Rust domain owns typed parameters, outcomes and permission policy. The
resident session composes adapters that translate transport requests into those
types. JSON-RPC, Win32 and D-Bus types stay in their adapters.
Transport mappings do not own hardware policy. Composition supplies only supported
capabilities and routes qualified firmware commands through the machine authority.
Remote requests cannot bypass compatibility checks, native qualification or an
unknown-write-outcome barrier.

The public remote surface consists of capability discovery, an observed snapshot,
state subscription and allowlisted commands. The concrete wire schema is versioned
independently from the product version. Existing local IPC continues to authenticate
the session and check exact component version/build compatibility. A remote client
cannot nominate another user's session or supply its own privileged identity.

The shared integration types live in `rust/domain/src/integrations.rs`; session adapters live in `rust/session/src/remote`.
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

Home Assistant protocol v1 reads a field only if
`data._observations[field].available` is true. Emit an entry for each measurement
and control readback in `data`. Zero and false are available values, and missing
measurements remain null with `available: false`.

Home Assistant can apply a saved preset only when the laptop supports every action
and the connection grants each one. One additional preset selection can wait
for the current command. It is discarded if the connection changes or the earlier
outcome is unknown. The subscription continues publishing observed state during an
action. The selected preset uses confirmed readback.
The NFC sensor follows the field signal from the existing event-driven tag host.
The authenticated identity includes the hardware model when the OS reports it.

## Authorization and configuration

Both interfaces start disabled. The resident session owns persisted settings and
validates changes through its preference-command path. Enabling a transport does
not implicitly authorize every write. Home Assistant and each named MCP connection
have separate grants for brightness, volume and mute, media playback, firmware
profile, OS power scheme, session lock and shutdown. An MCP token also has its own
read grant. Revoking a grant immediately removes advertised actions and rejects
already queued, unstarted work. Existing permissions are carried forward when
loading settings from earlier builds.
Clients cannot grant themselves more authority through a command parameter.

MCP and Home Assistant have separate pages in Manager's sidebar. Each page has
its own enable switch and shows connection settings while the integration is
enabled. Apply appears beside the port after an edit and commits only that port.
MCP network scope applies immediately. Both pages open connection management
from their connection list. Save commits edits for the selected connection.
New named MCP connections start with the Home Assistant control defaults. Remote
shutdown requires a separate grant. Existing connections keep their saved access.
Changing MCP authentication or granting remote shutdown requires confirmation.
Disabling an integration closes its listener and preserves connection settings.
Listener startup errors are reported in the session log.

The daemon stores token verifiers, and clients store their own tokens. Home
Assistant uses a one-time pairing code and TLS with a certificate fingerprint
supplied out of band. The daemon issues a separate access token after pairing.
MCP supports named connections with independently assigned grants
and a separate local read-only mode. MCP annotations describe read and destructive
behavior in addition to the permissions enforced by the resident session. Native
lock and shutdown acceptance runs in an isolated environment.

## Native Home Assistant integration

Home Assistant uses a direct, authenticated WebSocket connection to the resident session. HACS installs the integration from custom_components/redmibook_manager. The laptop retains all execution, native
qualification and permission rules. Home Assistant owns entity presentation and
its connection credentials; it does not duplicate hardware logic or install
Python into the laptop application.

The integration declares the Zeroconf service `_redmibook._tcp.local.`. When the
Home Assistant page is displayed in Manager and the listener is enabled, the
session advertises its device ID and port. Windows sends DNS-SD on active Ethernet
and Wi-Fi links using the respective IPv4 address. Linux uses the local Avahi
service publisher (`avahi-utils` on Debian). The advertisement
contains no credential or TLS fingerprint.

On the Home Assistant server, select the laptop under discovered devices and
enter the code from Manager. The config flow pins the certificate from the code
before sending the code, and checks the discovered device ID on the pairing route.
Manual setup accepts an IPv4 address or a hostname resolvable by Home Assistant.
After the first successful connection, the component registers the MAC of the
Ethernet or Wi-Fi interface used by the laptop. Home Assistant's DHCP discovery
can then report a new IPv4 address for an already paired laptop while Manager is
closed. The config flow keeps the existing entry and credentials and updates its
address only after verifying the pinned TLS certificate, token and device ID.
Zeroconf announcements for paired laptops use the same verification path.

The connection exposes the versioned capability catalog, observed state, correlated commands/results and
change subscriptions. Initial state plus subscription must not lose changes;
epoch/revision gaps trigger a fresh snapshot. Reconnect restores observations
without replaying commands. A disconnected/stale device is unavailable.
Token revocation invalidates the active connection. Use scoped authentication,
certificate validation and bounded framing/queues; never send a token in a URL.

Open Home Assistant in Manager's sidebar. Use port 9171 or select another port.
New configurations allow session lock and start with shutdown disabled. Standard
device control follows the integration switch. Open the pairing code dialog to
generate and copy a one-time code. The resident session owns a stable per-user
TLS identity and keeps its private key in
the user data directory. It shares the public fingerprint through authenticated
local IPC. The copied code includes the fingerprint and a secret valid for five
minutes. Leaving the page, minimizing Manager, disabling the integration or
losing the local preference connection invalidates the pending code and withdraws
discovery. The session rejects pairing while that page is closed. Successful
pairing consumes the code and writes the replacement credential before replying.
The installed Home Assistant integration keeps its access token for normal
reconnection without opening Manager. Transport failures retry the saved token.
Reauthentication follows an explicit credential rejection or a changed pinned
certificate. An installed legacy credential also works.
If the laptop firewall blocks incoming connections, allow the configured TCP port
from the Home Assistant host on the trusted network.

For local development, copy `custom_components/redmibook_manager` into the Home
Assistant configuration directory under `custom_components` and restart HA. Once
a compatible revision is published, add the GitHub repository to HACS as a custom
repository of type Integration. Update the HACS integration and restart Home
Assistant before using discovery or new pairing codes. For manual setup, enter the
laptop host, port and copied pairing code from within Home Assistant. Existing
config entries with a trusted CA keep their original TLS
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

Koba PC Manager advertises `koba-pc-manager` as its MCP server name and
`koba_pc_` tool names. Existing clients can still call the corresponding
`redmibook_` names with the same grants and operation IDs. Refresh client tool
lists after upgrading.

MCP starts with Bearer authentication scoped to the laptop. Existing MCP settings
retain their selected scope and their token appears as the legacy connection with
its previous effective permissions. Create one named connection per client. On
creation or token replacement, use the row's copy action to choose an address
and copy its MCP configuration. The raw token is available in that Manager
instance while its verifier still matches. Edit the grants without replacing the
token. Replacing or revoking a token invalidates that credential immediately
without restarting the listener.

Laptop-only mode exposes MCP Streamable HTTP at `http://127.0.0.1:9172/mcp`.
The explicit no-token mode serves only this loopback address and permits status
reads from local applications. The session denies device commands in this mode.
Stored named connections become usable again when Bearer authentication is
restored. Local network access is selected separately in Bearer mode and uses the
same configured port over HTTPS. Copy the setup for the IPv4 interface reachable
from the client.
Copy the public MCP trust certificate and set it as a trusted CA in that client.
The daemon keeps the authority stable and reissues the listener certificate when
its IPv4 addresses change. Only addresses covered by the active certificate are
published for MCP. The client still sends the scoped Authorization bearer token.
Do not forward the port on the router. If the Windows firewall blocks local access,
allow the chosen TCP port from the intended clients on the private profile.

All modes reject browser origins and foreign Host headers. The transport supports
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

The session uses Tokio, Axum and rustls for remote transport. Home Assistant uses its aiohttp client and pins the device certificate. Both integration listeners share the session's observed state and action routing. Cargo.lock pins the dependencies; package notices travel with the binaries.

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
