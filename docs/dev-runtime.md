# Isolated development runtime

Use Cargo build-tree binaries with a separate development profile. The native
session and Manager accept a matching `build-identity.json`. Use the identity
from a staging build, or save the `identity` object from `tools/git-version.py`.

```text
koba-session --development review <build-identity.json>
koba-manager --probe-refresh <session-endpoint> <build-identity.json>
koba-manager --connect <session-endpoint> <build-identity.json> <preferences-endpoint>
koba-manager --capture <session-endpoint> <build-identity.json> <capture.png>
koba-manager --capture-layout <session-endpoint> <build-identity.json> <preferences-endpoint> <capture.png> 550 420 [view]
koba-manager --capture-dashboard <session-endpoint> <build-identity.json> <preferences-endpoint> <capture.png> <x> <y>
```

The development session prints the endpoints. Pass them explicitly to clients.
The layout capture sets the window size in logical pixels and uses the selected
screen's native scale. It can compare the sidebar and narrow navigation using the
same preferences and device state.
The optional view selects a page (`overview`, `device`, `home-assistant`, `mcp`,
`settings`, `about`) or a dialog (`nfc-records`, `nfc-edit`, `presets`, `pairing`,
`ha-addresses`, `mcp-addresses`, `mcp-permissions`). Capturing Home Assistant
leaves pairing discovery inactive.
On Windows, optional dashboard coordinates use physical desktop pixels. Place
the anchor on the target monitor to render at its native DPI.
The image capture draws one application frame and exits. On a headless Linux test
host, use an isolated Xvfb display. The capture proves the app can render with
the chosen backend in that environment. Test native desktop and physical hardware
separately. Avoid desktop capture, interactive input, production settings changes
and installer runs before a local batch is ready.

The [runtime diagnostics guide](runtime-diagnostics.md) documents Windows development machine
hosts and native diagnostic commands. Local updates use `tools/install-dev.ps1`
after verification under the owner's local update instruction. Its `-OpenManager`
switch opens the updated UI.
