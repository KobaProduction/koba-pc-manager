# Module layout and dependency contracts

The [source map](architecture.md) lists the workspace crates and their ownership.
The domain defines typed messages, policy and observed state. Session and system
hosts assemble native adapters. Transport and presentation stay outside of domain.

- Add platform-independent rules to the corresponding `koba-domain` module.
- Add a versioned frame and the client/server translation in `koba-local-ipc` when a
  capability crosses a process boundary. Keep addresses, frameworks and native handles
  in the outer layer. Reuse an existing channel where its authority and lifetime fit.
- Put user-scoped device operations in `koba-session`. Put privileged firmware
  operations in `koba-core` and qualify model and firmware before exposing writes.
- Keep shared Win32 bindings in `koba-windows-native` when multiple owners use them.
- Use the common Manager appearance and localization paths. Build screens from
  capability and state snapshots. Keep app-specific controls and intents in the
  desktop crate and device actions in the session.
- Keep installation scripts and OS service registration outside the product domain.
  `koba-maintenance` is the elevated Windows setup helper.
- Keep tests near the responsible crate. The HACS integration and Git version tests
  remain under `tests/`.

A capability says whether a feature is supported. A command result reports whether
a specific request succeeded. An observation records the actual device state
independently of either. Route platform ownership in composition code. A second
frontend can reuse existing IPC without owning a settings file or hardware handle.
