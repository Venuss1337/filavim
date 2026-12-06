# Language intelligence and managed servers

Open `:LspManager` (also in Commands), type to filter, and select Install.
Install resolves the stable version, reports it before downloading, prepares an
isolated generation, verifies it, and performs an actual LSP initialize/shutdown
probe before activation. Installation does not change the editor selection.
Updates use the same pipeline. Failed updates retain the active receipt.
Uninstall requires confirmation and only removes marked FilaVim-owned generations.
Close other FilaVim instances before uninstalling tools they may still be using.

## Workspace trust

A new project opens with language servers disabled. Open `:LspManager`, choose
**Trust project for LSP** (Ctrl-T), and confirm the displayed folder. Approval is
stored with the canonical folder path and its filesystem identity. A replacement
directory at the same path requires a new approval. Trust includes contained
nested project roots. Documents outside the approved folder do not participate.
Revoking trust stops the current project's language servers. The launch worker
rechecks persisted consent, the approved directory identity, and containment of
the server root and document just before starting a process.

Managed installation and update checks are available before trusting a project.
Browsing an untrusted project does not probe project-local Node packages, Python
environments, or configured servers. The manager identifies managed,
workspace-provided, explicitly configured and system executable origins after
resolution. A trusted server runs with the user's permissions and may load project
plugins, configuration or build scripts. Workspace trust is an execution
permission and provides no process sandbox.

## Required catalog

| ID | Languages | Stable version source | Artifact verification |
|---|---|---|---|
| rust-analyzer | Rust | Official GitHub releases/latest | Published asset SHA-256 |
| clangd | C, C++ | Official clangd GitHub releases/latest | Published asset SHA-256 |
| typescript-language-server | JS, JSX, TS, TSX | Approved npm package/latest | Locked npm SHA-512 integrity |
| pyright | Python | Approved npm package/latest | Locked npm SHA-512 integrity |
| json-language-server | JSON, JSONC | vscode-json-languageserver/latest | Locked npm SHA-512 integrity |

Existing vtsls, TypeScript native, Basedpyright and Ruff entries remain available.
Explicit primary and custom executable preferences are preserved. An explicitly
configured custom primary takes precedence over the new defaults. Ruff remains
complementary; two primary servers are not deliberately activated together.

The catalog in `src/lsp_catalog.rs` is shipped with the application. It defines
sources, languages, extensions, root markers, platforms, entrypoints and arguments.
Remote metadata supplies versions, not executable recipes. Install always resolves
fresh metadata; the last successful update-check version is only a cached hint.
Offline catalog display and installed tools work; installation requires connectivity.

## Storage and runtimes

Windows storage is `%LOCALAPPDATA%/filavim/lsp`; `FILAVIM_LSP_HOME` overrides it.
Other platforms use the existing platform data-directory selection.
`state.json` holds installation receipts and global/workspace preferences.
`packages/<id>/generation-*` isolates versions; `runtimes/node` holds shared Node
generations. The selected fallback and per-package runtime associations are
published together in `state.json`. Older `runtimes/node/current.json` pointers
are read when the state has no fallback recorded. Progress and process state
are transient.

A compatible system Node with npm is reused; otherwise the installer downloads
official Node 24 LTS, verifies SHASUMS256, and invokes its npm CLI explicitly.
The current conservative compatibility floor is Node 22.22.2. No global npm
installation, PATH modification, administrator elevation or project installation
is performed. npm configuration/cache are isolated; lifecycle scripts are disabled.
Dependencies are locked and checked for registry.npmjs.org artifact URLs and SHA-512
integrity before `npm ci`. TypeScript Language Server receives a managed TypeScript
6 fallback; project-local SDK selection remains server-controlled. TypeScript 7's
native implementation is a separate catalog alternative, not an interchangeable
TypeScript 6 API dependency.

`:LspPath server-id C:\path\to\server.exe` configures an external executable.
`:LspSettings server-id {"section":{...}}` persists workspace-scoped server settings.
External tools are identified separately and never uninstalled by FilaVim.
Settings are supplied through workspace/configuration and didChangeConfiguration.

Rust analysis needs Cargo/toolchains and potentially rust-src. clangd uses its
normal compile_commands.json/compile_flags.txt discovery; absent build flags can
produce incomplete analysis. Python third-party imports need an appropriate
project interpreter. JSON schema behavior depends on server configuration and
schema availability. Installing a server does not install project toolchains.

## Security and lifecycle boundaries

The curl downloader streams to staging, enforces HTTPS and an explicit host/path
policy on each redirect, checks exit status/size, reports bytes and known totals,
and terminates owned work on cancellation or timeouts. Integrity checks and
extraction check cancellation between bounded reads. ZIP/tar extraction checks
paths, bounds entry counts and expanded sizes, and creates regular files and
directories. Node convenience links are skipped. npm performs
its own integrity verification and archive handling. Published checksums protect
artifact consistency; they are not independent signatures against upstream account
compromise. Node's manifest is obtained over trusted HTTPS, not signature-verified.

A cross-process lock serializes mutations. Activation publishes a receipt only
after launch validation, initialization, a shutdown acknowledgment, and a clean
leader exit. **Update / reinstall** keeps the active copy during staging.
**Roll back** (Ctrl-B) checks the previous
managed generation in an empty temporary project, then swaps the active and
previous receipts atomically. Failed validation retains the active receipt.

Eligible rollback history is one generation. **Clean unused tools** removes owned generations outside the active and rollback
receipts, skipping generations with a process lease. Runtime dependencies are
derived from the launch paths in both receipt sets. The currently selected Node
runtime is retained as the fallback even when no server uses it. Generations
created before runtime ownership markers were introduced remain on disk.

**Repair Node runtime** downloads and verifies a replacement, then probes active
and rollback package generations that use managed Node. Receipts for system Node
and native executables keep their launch paths. The selected fallback and updated
launch paths are committed together after all probes succeed. A failed probe,
cancellation before commitment, or a failed receipt write preserves the previous
configuration. Uninstall removes receipt ownership
before cleanup so interruption cannot leave an active receipt pointing to a
partly deleted generation. Concurrent manager mutations share the existing lock.
Process leases cover new server processes and validation probes. Windows launches
tools suspended and assigns them to a private Job Object before resuming them.
Teardown terminates the job and checks that its active-process count is zero.
Linux and macOS launch tools in dedicated process groups and signal the group
before reaping the leader, which prevents group ID reuse during signalling.
POSIX group ownership covers descendants that stay in the inherited group.
The OS reaps orphaned descendants. POSIX group cleanup on abrupt application
death is unverified, and a process can explicitly leave its inherited group.
Older editor versions predate this lease protocol. npm uses temporary download caches.

## Features and current limits

Incremental syntax parsing includes Rust, Python, JS/JSX, TS/TSX, C/C++, JSON/JSONC
independently of LSP installation. Completion retains revision-aware popup sessions.
Snippets support numbered/default/nested fields, mirrors, forward/reverse Tab and
final stop. Variables, choices and transformations are explicitly unsupported;
IME composition and conflicting edits cancel sessions safely.

Commands include Definition, Declaration, TypeDefinition, Implementation,
References, DocumentSymbols, WorkspaceSymbols (optional query), DiagnosticNext,
DiagnosticPrevious, CodeActions, Rename, Format and FormatRange.
Code action requests include bounded diagnostics from the selected server and
current revision. Actions can resolve, apply validated text edits, and execute
advertised commands after successful edits. Same-position insertions preserve
protocol array order. Multi-file text edits remain unsaved editor changes.
Ordered text document changes are evaluated sequentially, including repeated edits
to one document, then applied as one undoable change per document. Previously closed
files retain their verified disk baseline when opened by a workspace edit, so later
saves still detect external changes.

The client advertises and handles `workspace/applyEdit` and ordered file create,
rename, and delete operations. Destructive operations, paths outside the workspace,
and annotations requiring consent use a native approval dialog. The planner checks paths and disk state before
execution. Approved resource changes can reach disk during execution. Text edits
remain unsaved and undoable in the affected buffers. If execution fails or is
cancelled mid-plan, completed operations can remain on disk. The client reconciles
the applied prefix and reports failures and any retained backup paths. The mock
and filesystem suites exercise these paths. The Windows x64 acceptance below
also exercises actual server actions through this path.

Dynamic registration is limited to completion. A failed server gets at most two
automatic retries, after 250 ms and one second. A server running for at least
60 seconds earns a fresh retry budget. A third consecutive failure leaves the
server failed until an explicit Start or Restart.
The Milestone 4 and 4.1 reports record earlier capability and validation states.

## Maintenance, tests and licensing

Add recipes to the typed catalog and shared installer, never rendering code.
Review project ownership, registry identity, supported release assets, integrity,
runtime requirements and licenses before adding a trusted source. Test unsupported
hosts/platforms and malicious archives, then run an opt-in actual-server acceptance
fixture. Default suites use isolated directories, mock LSP processes and local HTTP
fixtures; they never install servers from the internet. See [TESTING.md](TESTING.md).

New Rust dependencies are tar (MIT/Apache-2.0) and maintained tree-sitter TypeScript,
C and C++ grammars (MIT). Downloaded tools retain their upstream licenses and
notices: rust-analyzer MIT/Apache-2.0, LLVM/clangd Apache-2.0 with LLVM exceptions,
TypeScript Language Server MIT, Pyright/TypeScript MIT, Node MIT plus bundled
third-party notices. Inspect each resolved package/archive's LICENSE/NOTICE files.
On-demand download does not remove attribution or redistribution obligations;
bundling these artifacts in a future release requires a separate license review.

## Milestone 4.2 acceptance checklist

- **Windows x64 managed tools.** All five official managed installs passed the
  editor-service acceptance below in an isolated temporary installation home.
  That run used managed Node 24.23.0.
- **Real code actions.** rust-analyzer created a module through an ordered
  resource edit. clangd corrected a misspelled identifier. TypeScript resolved
  a command-backed Fix All action, applied the combined text edit, then
  received a successful reply to the advertised command. The source files
  stayed unchanged on disk. clangd and TypeScript text edits were undoable.
  The TypeScript fixture also rejected a stale selection. Pyright offered
  Create Type Stub, but its command was absent from `executeCommandProvider`
  and FilaVim refused execution. JSON did not advertise code actions.
  Destructive-operation approval is covered by mock and filesystem tests.
- **Installation and runtime.** The real run cancelled a JSON server update
  after staging, verified that its receipt stayed byte-for-byte unchanged,
  and reinstalled successfully to exercise previous-generation retention.
  It cancelled a Node repair partway through validation, then repaired the
  three npm installations and the JSON rollback generation. The old runtime
  survived cleanup with a live lease and was removed after lease release.
  Local fault fixtures cover malformed archives, checksum mismatch, interrupted
  HTTP transfers, output limits, failed probes, receipt write denial on Windows,
  and concurrent mutation rejection. They do not model every network or OS
  failure.
- **Rollback and trust.** Local tests cover rollback to a healthy generation,
  preservation when rollback fails, lease-aware cleanup, project replacement,
  outside-workspace documents, revocation and delayed launch authorization.
- **Process ownership.** Local Windows fixtures observe descendant connections
  close after graceful shutdown, failed initialization, initialization timeout,
  unexpected leader exit, Stop, Restart, trust revocation and project switching.
  Installer fixtures cover success, cancellation, timeout and excessive output.
  The configured Linux and macOS jobs run the same headless process fixtures.
  Native desktop qualification is separate from those jobs.
- Catalog expansion remains deferred to Milestone 4.3.

### Windows x64 real-server results

All five verified managed installation, editor activation, rebased completion
insertion, revision-current diagnostics, hover, document symbols, explicit Stop
and restart, and editor-service shutdown. Every managed install probe also
verified LSP shutdown acknowledgment and clean leader exit. Unsupported means
the tested server version did not advertise the capability.

| Server | Version | Definition | Signature | References | Workspace symbols | Formatting | Rename and text edits | Code action |
|---|---|---|---|---|---|---|---|---|
| rust-analyzer | 2026-11-30 | Pass | Pass | Pass | Pass | Pass | Pass | Create module |
| clangd | 23.1.0 | Pass | Pass | Pass | Pass | Pass | Pass | Typo quick fix |
| TypeScript Language Server | 6.1.0 | Pass | Pass | Pass | Pass | Pass | Pass | Resolve, combined edit, command |
| Pyright | 1.1.414 | Pass | Pass | Pass | Pass | Unsupported | Pass | Retrieved. Stub command unadvertised |
| JSON Language Server | 1.3.4 | Unsupported | Unsupported | Unsupported | Unsupported | Unsupported | Unsupported | Unsupported |

The opt-in test command and test boundaries are in [TESTING.md](TESTING.md).
