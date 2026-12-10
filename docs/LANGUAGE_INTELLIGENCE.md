# Language intelligence and managed servers

A supported document shows its selected language tool’s status in the bottom
bar. The status reports discovery, installation, trust, prerequisites, startup,
readiness and failures. Click it or open `:LspManager` to see the relevant catalog
entry. Use `:LspManager server-id` to open a specific tool or search the full
catalog. **Hide recommendation in this project** suppresses the missing-tool
suggestion. Disabled tools remain available through the manager.

Choose **Install** and confirm the download. The manager resolves and reports the
stable version, prepares and verifies an isolated installation, and runs an LSP
initialize/shutdown probe before activation. Setup progress remains visible in
Language Tools, where you can cancel. After installation, **Review trust** opens a
separate confirmation for running project tools.
Updates use the same pipeline. Failed updates retain the active receipt.
Uninstall requires confirmation and only removes marked FilaVim-owned generations.
Close other FilaVim instances before uninstalling tools they may still be using.

## Manager controls

| Action | Shortcut |
| --- | --- |
| Filter All, Installed, Available or Updates | F1 through F4 |
| Refresh local state or check remote versions | F5 or F6 |
| Install or update, or uninstall | Ctrl+I or Ctrl+U |
| Enable or disable, or choose as primary | Ctrl+E or Ctrl+P |
| Start, restart or stop | Ctrl+G, Ctrl+R or Ctrl+X |
| Toggle LSP for the scope or choose an executable | Ctrl+D or F7 |
| Switch global/workspace scope or roll back | Ctrl+S or Ctrl+B |

The details pane shows executable origin, arguments, project root, initialization
status and recent stderr. Updates are checked explicitly. On Windows choose an
executable rather than a `.cmd` or `.bat` launcher. The manager selects the nearest
matching root for each server. Separate package or crate roots may start separate
instances.

## Workspace trust

A new project needs authorization before language servers may run. Open `:LspManager`, choose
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

## Primary server catalog

| ID | Languages | Stable version source | Artifact verification |
|---|---|---|---|
| rust-analyzer | Rust | Official GitHub releases/latest | Published asset SHA-256 |
| clangd | C, C++ | Official clangd GitHub releases/latest | Published asset SHA-256 |
| typescript-language-server | JS, JSX, TS, TSX | Approved npm package/latest | Locked npm SHA-512 integrity |
| pyright | Python | Approved npm package/latest | Locked npm SHA-512 integrity |
| json-language-server | JSON, JSONC | vscode-json-languageserver/latest | Locked npm SHA-512 integrity |

The manager also supports vtsls, TypeScript native, Basedpyright and Ruff.
Explicit primary and custom executable preferences are preserved. An explicitly
configured custom primary takes precedence over the default primary. Ruff remains
complementary; two primary servers are not deliberately activated together.

## Additional integrations

| Tool | Documents | Managed distribution and launch |
|---|---|---|
| HTML Language Server | `.html`, `.htm` | `vscode-langservers-extracted`, `vscode-html-language-server --stdio` |
| CSS Language Server | `.css`, `.scss`, `.less` | Same npm package, `vscode-css-language-server --stdio`. The client sends `css`, `scss`, or `less` as appropriate. |
| ESLint | JavaScript, TypeScript, JSX, TSX, including module extensions | Same npm package, `vscode-eslint-language-server --stdio`. Requires a project ESLint config and a project-local `eslint` installation. |
| Tailwind CSS | HTML, CSS dialects, JavaScript, TypeScript, JSX and TSX | Official `@tailwindcss/language-server`, `tailwindcss-language-server --stdio`. |
| YAML Language Server | `.yaml`, `.yml` | Red Hat `yaml-language-server --stdio`. Use a `# yaml-language-server: $schema=…` modeline or `yaml.schemas` for local schemas. |
| Tombi | `.toml` | Official `tombi lsp` ZIP/tar.gz binaries with GitHub asset SHA-256. |
| Lua Language Server | `.lua` | Official LuaLS ZIP/tar.gz release with GitHub asset SHA-256. Runs stdio by default and needs its bundled resources. |
| gopls | `.go` | Go's official module source. The installer builds the selected stable version in a temporary directory with the public Go proxy and checksum database. Runs `gopls serve`. |

The npm entries use the existing Node runtime (Node 22.22.2 or newer under the
current policy). Tombi and gopls are offered on Windows, macOS and Linux on x64
and arm64. LuaLS ships x64 and arm64 assets for macOS and Linux and an x64
Windows asset in the curated matrix. Tombi's Linux assets use musl. Installing
gopls requires a Go toolchain on PATH that can build the selected release
(Go 1.27 or newer for gopls v0.24.0). Go must also be on PATH when gopls loads a
module. The manager reports the missing toolchain and preserves any installed
receipt. It leaves Go installation and updates to the user.

HTML, CSS, and ESLint keep separate executable identities, Enable/Stop controls,
and settings. Installing any of the three prepares a single package generation
and probes each executable. Update, rollback, repair and uninstall operate on
that shared package.

Companions require workspace trust. For a supported document, the manager
looks for the nearest matching project within the approved workspace. ESLint
recognizes `eslint.config.*`, `.eslintrc*`, and the `eslintConfig` field in
`package.json`. A missing `node_modules/eslint` dependency is reported in
Language Tools. Install the dependency with the project's package manager
and refresh the manager. TypeScript syntax requires the project's ESLint
parser or plugin configuration. Configurations relying on Yarn Plug'n'Play
without `node_modules` are outside the current ESLint discovery path.

Tailwind starts for a `tailwind.config.*` file or a `tailwindcss` declaration
in package dependencies, dev dependencies or peer dependencies. Tailwind v4
uses its normal CSS entrypoint discovery once the companion starts. The project
supplies Tailwind and its CSS entrypoints or configuration. Refresh the manager
after adding or removing project markers or installing dependencies. Configured
companions run alongside the selected language server and follow project
switching, trust revocation and individual Stop or Restart.

The catalog in `src/lsp_catalog.rs` is shipped with the application. It defines
sources, languages, extensions, root markers, platforms, entrypoints and arguments.
Remote metadata supplies versions, not executable recipes. Install always resolves
fresh metadata; the last successful update-check version is only a cached hint.
Offline catalog display and installed tools work; installation requires connectivity.

## Storage and runtimes

Windows storage is `%LOCALAPPDATA%/filavim/lsp`; `FILAVIM_LSP_HOME` overrides it.
macOS uses `~/Library/Application Support/filavim/lsp`. Linux uses
`$XDG_DATA_HOME/filavim/lsp` or `~/.local/share/filavim/lsp`.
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

Native syntax parsing runs independently of language servers. HTML, CSS, SCSS,
Less, YAML, TOML, Lua, Go, Rust, Python, JS/JSX, TS/TSX, C/C++ and JSON/JSONC have grammars. SCSS and Less use dedicated grammars. The HTML parser
highlights ordinary inline JavaScript and CSS bodies on the background worker,
up to 32 bodies and 256 KiB combined per document, with a 128 KiB per-body
limit. Linked code, typed script variants, template languages and style
attributes stay outside embedded parsing. The outer HTML tree remains incremental.

Tombi’s dynamic workspace file watcher registration is outside current client
support. Reopen or restart the server after changing external Tombi settings.

Press Ctrl+Space in Insert mode or type a prefix to open completion. Use the
arrow keys or Ctrl+N/P to choose an item, Enter or Tab to accept, and Esc to dismiss.
Press F1 for item documentation in a narrow window. `:Hover`, `:Diagnostics`
and `:DiagnosticsAll` show hover information, current-line diagnostics and the
diagnostic picker, respectively.

Completion keeps one session while you edit a compatible prefix. Available items
filter immediately and server results arrive asynchronously. A small local
TypeScript/TSX type-keyword provider works even without a server in recognized
type contexts. Project symbols and members require a server. A commit character
types normally if the selected item still needs resolution.

In `[completion]`, use `minimum_prefix` and `matching` to configure suggestions.
Set `enabled` or `auto_trigger` to false for manual completion only. Set
`accept_enter` or `accept_tab` to false to free that key for normal editing.
In `[lsp]`, use `enabled` to disable servers or `auto_start` to require manual
startup. Advanced `[[lsp.servers]]` entries replace the default configured server
list. Each entry supplies a unique `name`, executable `command`, `languages` list and
optional `args`, `initialization_options` and `settings`.
Snippets support numbered/default/nested fields, mirrors, forward/reverse Tab and
final stop. Variables, choices and transformations are explicitly unsupported;
IME composition and conflicting edits cancel sessions safely.

Commands include Definition, Declaration, TypeDefinition, Implementation,
References, DocumentSymbols, WorkspaceSymbols (optional query), DiagnosticNext,
DiagnosticPrevious, CodeActions, Rename, Format and FormatRange.
The Code Actions picker combines responses from eligible servers, using each
server's own revision-current diagnostics for its request. Completion resolution,
action resolution and action commands go to the server that supplied the item.
Formatting and rename select one eligible server. Primary servers take priority,
with Ruff retaining its whole-document formatting priority. Actions can resolve,
apply validated text edits, and execute advertised commands after successful edits.
Pull and push diagnostics are stored per producing server and document, so one
server's clear, Stop or Restart leaves the other server's current findings visible.
Same-position insertions preserve protocol array order. Multi-file text edits remain unsaved editor changes.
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
and filesystem suites exercise these paths. The [Windows x64 qualification](TESTING.md#platform-qualification) includes actual
server actions through this path.

Dynamic registration is limited to completion. A failed server gets at most two
automatic retries, after 250 ms and one second. A server running for at least
60 seconds earns a fresh retry budget. A third consecutive failure leaves the
server failed until an explicit Start or Restart.

## Language services in splits

Two panes showing one file share its document ID, revision, parser and LSP
synchronization. Completion, signature help and other document-scoped popups
follow the focused pane. Switching focus cancels the previous pane's pending
popup work. Restoring a workspace session does not grant project trust.

## Troubleshooting and maintenance

If completion is empty, check trust, the selected server, its startup state and
the project’s toolchain in Language Tools. See [Debugging](DEBUGGING.md) for
diagnostic builds and server failure investigation.

New server recipes belong in the typed catalog and shared installer. Check
upstream identity, artifact integrity, platform support, runtime prerequisites
and licenses. The routine tests use isolated local fixtures. Actual downloads
and real-server acceptance are opt-in. Downloaded tools retain upstream licenses
and notices. See [Testing](TESTING.md) and [Third-party notices](../THIRD_PARTY_NOTICES.md).
