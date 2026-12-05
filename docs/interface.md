# Interface conventions

Manager uses egui, with one location for System, Light and Dark appearance and
English/Russian selection. Use the existing presentation palette and paired
localized labels. Keep user-entered text literal. Keep settings, theme and
language tied to the daemon snapshot and apply accepted changes live.

Only show qualified controls from the device capability snapshot. Use a pending
indicator near the submitted action and keep its label and layout stable. Keep
explicit errors in context. Present the initial connection and retry state in
the same window. Device reads and commands run outside the rendering thread.

Use the established sections of the Manager. Keep related fields and actions
together, use compact rows for read-only values, and use dialogs for focused edits
and confirmations. Integration pages share the same port, access and permissions
controls. Keep the NFC overview in Device and record edits in its editor.

Use [isolated runtime captures](dev-runtime.md) to review layouts. Compare themes
and languages and check keyboard navigation. Capture only the app surface.
