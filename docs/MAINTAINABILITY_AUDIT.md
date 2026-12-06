# Maintainability audit

The original audit and measurements below compare `87d31a5` with the refactored
Windows native checkout at `b298dff`. The PR branch replays the refactor on
`7bf5bb3` and preserves that revision’s manager layout. See the
[architecture guide](ARCHITECTURE.md) for the contributor map.

| Area | Finding and change | Invariant to verify |
| --- | --- | --- |
| LSP queues | Ordinary and terminal sends shared a Boolean-controlled admission path. Admission is now explicit at each entry point. | Overload closes admission once across clones. Terminal status still arrives. A disconnected receiver releases its reservation. |
| Coordinates | The edit journal and transport duplicated scalar-to-position arithmetic. Both now use the journal conversion. Each public encoding type retains its original identity. | Incremental sync replays Unicode edits and undo in all three negotiated encodings. IME offsets remain document-relative. |
| Path lookup | The editor, tabs and Git depended on LSP transport for a lexical path key. The implementation now lives with path display and resolution helpers. | Persisted workspace keys retain their spelling, including Windows case folding. Filesystem identity checks remain separate. |
| Buffer journal | Replacement counted inserted scalars twice and read back a range from optional state it had just set. The edit retains its input range, computes the insertion end once and shares each endpoint's line lookup across encodings. An insertion computes its coincident endpoints once. | Cursor snapping can cross a new grapheme boundary after recording the unsnapped insertion end. |
| Document search | An explicit search stored its direction and replacement in the view, then immediately retrieved them during request dispatch. The caller passes the command directly to the same scheduler. | Background refreshes preserve the cursor. Explicit commands retain their direction and replacement. Generation and tab identity still guard publication. |
| Completion | Applying a selected item lived in service orchestration and repeated identifier scanning. Application now lives beside candidate range rebasing and uses the same bounded prefix scan. | A 256-scalar inferred edit is valid. A longer identifier must be rejected before mutation. Additional edits, snippet fields and undo grouping must stay aligned. |
| Ordered workspace edits | Dirty state was read from tuple slot 2 while simulating creates and renames. Named virtual document fields and a separate annotation-summary function expose the planner's inputs and output. | Operation order, failure indices, annotation text, dirty-document protection and backup behavior must remain stable. |
| Preferences | Server settings duplicated the general validate-and-save sequence. Both mutation paths now converge before serialization. Tab configuration also constructed and discarded a complete keymap before constructing the active one. | Invalid settings leave disk and in-memory configuration intact. |
| Service polling | Installer transitions, syntax results, transport events and prepared replies all lived in one polling method. The method now shows their order and the deferred completion retry. | Each stage must run even when an earlier stage already reported a change. Retain the transport budget, round-robin starting point and wake. |
| Window bootstrap and tool manager | Smoke scheduling obscured the normal window creation path. The catalog layout constructed all selected-server controls inline. The smoke scheduler and server details now have dedicated functions. | Preserve activation and shutdown, smoke report fields, event listeners, element order and styling. |
| Target discovery | Native and headless GUI declarations were interleaved. The entry modules and architecture guide now identify the build boundary. | Default, core-only and GPUI test feature sets still expose the same modules. |

## Coverage boundaries

- Repository inventory included Rust sources under `src`, `tests` and `examples`, Cargo targets, CI and Windows validation scripts. A textual duplicate-body scan covered 100 Rust files. This scan does not establish semantic equivalence or complete manual review.
- Terminal-era modules and examples remain available for historical reference. Cargo disables automatic test/example discovery and the root build script. Reusing an old terminal test requires checking the active module graph first.
- The syntax language table, LSP language IDs and pairing extension lists describe different supported behavior. Combining them would change cases such as Go, JSONC and Python stubs.
- Disk saves, recovery locking, installer origin checks, worker wakes, viewport shaping and independently scheduled cursor animation retain their existing mechanisms. Headless checks cannot establish desktop appearance or input-to-display latency.

Cargo metadata lists one library, two binaries (including the opt-in mock LSP
server), and eight integration-test targets. The native correctness build's
dependency records exclude the terminal app, workspace, runtime, renderer,
font setup, particle/animation and IDE modules. They also exclude the four
terminal examples and the cli, contextual, cursor, ide, runtime_performance and
stage2 test files. The disabled root build script has no effect on a normal
build. This distinction matters when citing test coverage for a feature.

## Review decisions

| Subsystem | Reason to retain its current boundary |
| --- | --- |
| Modal input, pairs and snippets | The keymap produces semantic actions. Pair tracking, placeholder sessions and IME ranges have different invalidation rules. Changes to ordinary insertion need the grapheme, composition and undo tests. |
| File operations and recovery | Save staging, final identity checks and recovery-session ownership require real filesystem handles. Pure string fixtures cannot verify replacement, backup retention or lock lifetimes. |
| Syntax and completion workers | Parsers retain prior trees by document. Completion candidates retain a request snapshot for range rebasing. Both require revision checks, with different work scheduling and retirement. |
| Explorer, navigation and Git | Ignore-aware indexing and project search run off-thread. Git subprocesses operate on their own working directory. UI selection and filesystem operations have separate owners. |
| Palette, appearance, rendering and cursor | The settings model stores portable values. Native theme resolution maps them to GPUI colors. Viewport shaping and cursor animation use separate caches and invalidation schedules. |
| Installation and runtime | The catalog defines allowed packages. Installation checks trusted download origins and archive paths. A running client's negotiated capabilities and shutdown state belong to the transport. |
| Platform glue | Windows replacement, keyboard translation and native drag handling use different OS contracts. The Linux and macOS resource-rename paths require their own platform verification. |
| Build, fixtures and measurement | The Full runner uses a Cargo-built mock server and isolated preferences. Performance mode runs ignored release workloads; ordinary correctness runs deliberately omit them. |

The Windows file-identity query now initializes its output using the pinned
Windows binding's safe default. The native no-replace rename paths on Linux and
macOS retain their original syscall arguments with named constants. Native
desktop smoke scenarios live in `src/gui/view/smoke.rs`; they retain access to
the view's private handlers without exposing them to the application generally.

## Pre-existing findings outside the refactor

- `Documents::switch` clears the outgoing model's composition and pending key sequence. Activating a newly opened document through `Documents::add` moves the old model directly into the inactive map. Returning to that model can restore those input states. The difference is visible in both the audit base and the refactored source. Actual OS IME behavior during file opening still needs an interactive check.
- Syntax points use Ropey's line numbering. The regression covers CRLF and multibyte text. Interoperability with parsers or language servers that interpret bare CR or Unicode line separators differently remains unverified.
- `DrainBudget`, the generic frame-dispatch performance counters and `Buffer::column_at` have callers in the historical terminal sources. Their public visibility matters to library consumers. Removing them requires a separate API compatibility decision.

The default-feature `cargo test` command initially failed during mock-server
fixture compilation on the Windows GNU toolchain. MinGW received a verbatim
temporary output path and could not locate its intermediate object files. The
Full suite uses the Cargo-built fixture and bypasses this fallback. The fallback
now invokes rustc in the fixture directory with a relative output name and an
absolute source path. This change affects test setup only.

## Windows verification

Rust 1.93.1, x86_64-pc-windows-gnu. The repository runners used two Cargo
jobs, two test threads, property seed 4045029414 and 64 cases. General test
commands used isolated configuration and LSP home directories.

| Command in the refactored checkout | Observed outcome |
| --- | --- |
| `cargo fmt --all -- --check` | Passed. |
| `cargo check --workspace --locked` | Passed. |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed. |
| `pwsh -File scripts/test.ps1 -Mode Fast` | 138 passed, 10 ignored. An earlier intermediate run detected an unused import after consolidating coordinate conversion. |
| `pwsh -File scripts/test.ps1 -Mode Full` | 235 passed, 16 ignored, including the registered GPUI and mock-LSP tests among the passes. |
| `pwsh -File scripts/windows-build.ps1 -Release` | Passed with SDK shader compiler discovery. |
| `pwsh -File scripts/test.ps1 -Mode GUI -Interactive -Executable target/release/filavim.exe` | Passed. Input/undo, resize, picker, confirmation, contextual information and project/save checks succeeded. Shaped rows and painted frames held at 170 and 15 during the two-second idle observation. |
| `cargo test --workspace --locked` | 214 passed, 16 ignored after repairing the Windows GNU fallback fixture. |
| `cargo doc --no-deps --locked` | Passed. |
| `git diff --check 87d31a5..HEAD` | Passed. |

The original revision was also reconstructed with `git archive` and tested using
`pwsh -File scripts/test.ps1 -Mode Full -CoreOnly` in its own build directory.
191 tests passed and 15 were ignored. This is retrospective baseline evidence.
The full native suite was first run after edits had started.

The desktop fixture exercises real handlers and geometry. Pixel comparison,
physical keyboard/IME input, accessibility and other operating systems require
separate verification. Routine tests use local protocol fixtures. External
language-server downloads and optional real-server checks were excluded.

## Release performance

Both revisions used `pwsh -File scripts/test.ps1 -Mode Performance` with the
same locked dependencies and release settings. The original source came from
the audit-base archive. The final build used its own Cargo target directory.
Two intermediate comparisons reused baseline binaries from a shared target
directory and were discarded. The final pair had distinct SHA-256 hashes.

An early comparison showed a higher insertion/deletion tail. The journal now
computes each endpoint's line once for all three encodings and reuses the start
for empty ranges. A deterministic regression checks the protocol ranges and
Tree-sitter endpoints for a multiline Unicode replacement and an insertion.
It passed against both the original and the final implementation with
`cargo test --locked --no-default-features --test editor journal_keeps_pre_edit_protocol_ranges_and_post_edit_syntax_endpoint`.
The baseline characterization used the same case with `--features test-tools`.
The focused `incremental_changes_roundtrip_unicode_multiline_and_undo` library test also passed.

Each binary then ran `internal_workload_baseline --exact --ignored --nocapture
--test-threads=1` 50 times. Each pair alternated which revision ran first.
The table reports the median of the per-run p50 and p95 in microseconds.

| Workload | Original p50 / p95 | Final p50 / p95 |
| --- | ---: | ---: |
| Insert and delete in a large buffer | 6.50 / 17.15 | 4.40 / 12.85 |
| Shape input for 40 visible fragments | 51.70 / 89.20 | 52.00 / 95.65 |
| Move and clip a warm 1 MiB line | 19.00 / 25.45 | 19.00 / 24.75 |
| Simulate one cursor frame | 0.10 / 0.20 | 0.10 / 0.20 |
| Open and close a 2 MiB document | 1,269.40 / 1,603.15 | 1,265.40 / 1,619.75 |

Repeating 50 pairs on logical CPU 0 gave 6.45 / 25.45 µs before and
4.50 / 12.60 µs after for insertion/deletion. For the 40-fragment workload
it gave 52.70 / 91.30 µs before and 52.50 / 113.10 µs after. This workload
prepares visible strings and offsets. Its shaping-input code is unchanged.
An isolated follow-up linked the same viewport-only harness against each
release library. Each invocation warmed 512 frames and timed the next 512,
without a preceding insertion benchmark. Across 50 alternating pairs on the
same logical CPU, p50 / p95 was 51.20 / 75.85 µs before and 50.60 / 73.00 µs
after. The higher tail in the mixed workload did not reproduce in isolation.
The measurements exclude GPUI shaping, display latency and interactive frame
pacing.

The Performance runner also covered search, replacement, recovery, document
switching and completion filtering. For the typical dataset, median time for
20 edits and one search rescan was 667 µs before and 537 µs after. Escaped
snapshot write/load totaled 30.8 ms before and 36.1 ms after across just three
samples. Recovery's filesystem timings vary across runs.
