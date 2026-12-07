# Tray presets

Presets are per-user configuration. The daemon assembles an editable starter preset
from qualified capabilities and displays it in the tray by default.
Tray visibility controls and the preset builder are expanded directly in Settings
under Tray settings, within its shared scroll area. They are not a nested settings page.
Creating one adds exactly two buttons with no actions; at least two remain in each
preset. Users may delete a preset, rename it, hide it, reorder presets and buttons,
and add up to eight buttons. Each button has text, an icon and up to eight ordered
actions. The modal editor keeps a draft until Save; Cancel leaves stored data intact.
Drag the grip to reorder presets, buttons or actions within their list. With the
grip focused, the up and down arrow keys move the row too.
Tray buttons fill each row in up to two equal columns.
Long captions elide inside their buttons; hover and accessibility retain full text.

## Feature boundaries

- `rust/domain/src/presets.rs` owns configuration, validation and ordered preflight.
- `rust/local-ipc/src/presets.rs` maps presets to the preference channel.
- `rust/session` owns revisioned saves, capability discovery and execution through
  the qualified device adapters. The Windows adapter supplies the power scheme choices.
- `rust/manager/src/presets.rs` owns the editor. The dashboard renders the same presets
  and sends execution requests to the session.

New OS/build restrictions enter through the injected capability catalog, not platform
branches in presentation. Unsupported saved actions remain editable and are never silently
substituted with another action. Stable action kind IDs are 0 performance, 1 internal
screen refresh, 2 Windows power scheme, 3 energy saver, 4 internal-display brightness.
Values are typed by their selected catalog. Brightness offers 0–100%; energy-saver
on/off choices appear only when the injected adapter reports controllable support.
Windows qualifies manual energy-saver control from its native override payload
and the Windows 11 energy-saver notification. Qualified adapters contribute the
On/Off preset choices; they confirm the actual system transition before reporting
success. Automatic activation thresholds and administrative policies are unchanged.

## Power scenario contract

A button composes several independent actions; it is not restricted to a fixed
set of four settings. Retain every existing action when adding new capabilities:
firmware performance profile, internal-panel refresh rate, Windows power scheme,
manual Windows energy saver on/off and internal-panel brightness. Further actions
extend this catalog through qualified application ports and platform adapters.
Automatic energy-saver thresholds and always-on administrative policies are outside
this feature and must not be changed by a manual preset.

| Button | Firmware profile | Windows scheme | Energy saver |
| --- | --- | --- | --- |
| Minimum | Quiet | Balanced | On |
| Main | Balanced | Balanced | Off |
| Maximum | Performance | High performance or the installed Maximum scheme | Off |

Each factory action requires a qualified capability. Creation leaves the current
power settings, refresh rate and brightness alone. Upgrading from the previous
factory preset adds the new one first and preserves saved presets and captions.
The tray marks the first button whose actions all match confirmed settings.
The initialization marker prevents recreation after deliberate deletion. Reset
restores the new default from the cached catalog. The standalone refresh and
performance controls can be enabled separately in Tray settings.
Factory captions retain typed default-title identities and use the application language in
Manager, tray and Windows OSD, including live language changes. English is the source fallback.
Windows shows the preset caption after its complete sequence is confirmed, regardless
of whether Manager, tray or Home Assistant initiated the action.
Renaming a preset or changing a button caption clears its default identity; user text
is never translated. Saving unchanged actions preserves the identity of an unchanged
caption. Custom presets have no default identity, even if their text matches a factory name.

The execution sequence is deliberate: a later system setting can affect an
earlier one. In particular, enabling Windows energy saver can reduce brightness;
place an explicit brightness action afterward when that final brightness is wanted.
Unqualified OS builds omit the manual energy-saver action; a native request whose
result cannot be observed stops the sequence with an unconfirmed outcome.

## Execution behavior

Catalog discovery is read-only and asynchronous with a ten-second UI deadline. The
sequence is preflighted before any mutation. Actions execute in stored order, stopping
on the first unconfirmed result. Previous changes remain applied; there is no implicit
rollback. The result reports completed actions or preflight unavailability separately.
The UI keeps a single operation active until its worker really finishes. Once its
execution deadline expires, no subsequent action starts; an already-running native
call is not claimed to be cancelled. Firmware writes still use the authenticated,
version/build-checked core allowlist and its existing unknown-outcome protection.
Display writes target only the qualified internal panel and an advertised refresh rate.
Windows plans use PowerEnumerate/PowerReadFriendlyName/PowerSetActiveScheme and active
scheme readback; identifiers come from enumeration rather than hardcoded UI choices.

## Development preview

Use the isolated development profile and `--capture-layout` with the `presets`
view, or `--capture-dashboard` for the tray, as described in [development runtime](dev-runtime.md).
Domain and Manager tests cover ordered preflight, rejected saves, action selection
and reordering. Windows power scheme changes require separate native acceptance.

The button editor keeps its text field and selected icon on one row. The icon
opens a compact five-column palette of 25 monochrome glyphs, with localized
tooltips/accessibility names. The application icon catalog validates persisted
choices and supplies stable IDs to the presentation palette;
never use a text-only icon-name ComboBox. Each action row aligns its kind, concise
value and ordering controls. Tray visibility settings use a responsive two-column
layout, with consistent control heights and inherited palettes. Review screenshots
must include the Tray configuration page, the action editor and the resulting tray.

## Design review

Use an [isolated application capture](dev-runtime.md) and check the tray in a native graphical session separately.

Preset cards present the horizontal button group before editing controls. Titles
are read-only summaries until Rename is chosen; secondary ordering/removal actions
live in accessible menus. The settings grid uses labelled cards with switches on
the right. New custom surfaces use shared Surface and inherited palette roles.
Spacing follows a small 8/12/16/24 logical-pixel scale and section headings express
hierarchy rather than oversized control boxes. These are layout decisions, not
an independent per-page theme or a new external widget framework.
