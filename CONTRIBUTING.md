# Contributing to FilaVim

Start with the [build instructions](docs/GETTING_STARTED.md) and the [architecture map](docs/ARCHITECTURE.md). Find the subsystem that owns the behavior, inspect its callers, then locate the nearest regression tests. [AGENTS.md](AGENTS.md) records the detailed engineering conventions and [Debugging](docs/DEBUGGING.md) maps common symptoms to code and targeted tests.

## Build and test

Use `cargo build --locked` for a development build. On Windows, use `pwsh -File scripts/windows-build.ps1 -Release` for a native release build with SDK shader compilation.

Run the nearest regression and `pwsh -File scripts/test.ps1 -Mode Fast`. Use `-Mode Full` for shared editing, document, language-service, rendering, or asynchronous changes. Use `-Mode Full -CoreOnly` to reproduce the Linux and macOS CI scope. The [testing guide](docs/TESTING.md) describes fixtures, deterministic reproduction, feature flags and desktop-only checks.

## Changes and pull requests

- Keep each PR focused. Describe the affected behavior, the owning subsystem, and the verification you ran. Include failures, skips and any remaining coverage gaps.
- Keep the Rust editing core authoritative for text, cursor and undo. Preserve Unicode coordinate boundaries and put blocking filesystem, process and network work on existing workers.
- Preserve low idle work, bounded retention and reusable viewport shaping. For changes that affect input or rendering performance, follow the measurement and reporting rules in the testing guide.
- Keep code readable, dependencies deliberate, and contracts near their implementation. Update user or architecture guides when the corresponding behavior or ownership changes.

## Bug reports

File an issue with the commit or version, OS and architecture, exact reproduction steps, and expected versus observed behavior. Include the relevant command, failing stage or redacted error message. Small scratch files make editing and language-tool bugs easier to reproduce. Keep raw recovery data, private files and unrestricted language-server logs out of public issues. [Report an issue](https://github.com/Venuss1337/filavim/issues/new).
