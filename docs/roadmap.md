# AsCode roadmap: closing the VS Code gap

Written 2026-12-19. Supersedes the informal gap list; `docs/parity.md` keeps the
code-volume table, this file keeps the plan.

## Baseline, measured

| Measure | Value |
|---|---:|
| Rust in `crates/` | 42,342 lines |
| Upstream `src/vs` + `extensions` | ~5.39M lines |
| Mapped parity (`cargo xtask parity`) | 41,122 vs 4.36M = **0.94%** |

`cargo xtask parity` used to map only `base`/`editor`/`platform`/`workbench`
crates, missing `ascode-gui`, `ascode-scm` and `ascode-auth` - two thirds of the
codebase. **Fixed in S0** (task P2): every crate now belongs to exactly one
area, tooling crates are reported apart, and the old 0.24% figure was a 3x
undercount.

## Delivered

**S0 - enablers and file watching (2026-12-19).** P2, P3, P4, P5 and item 17
landed together. `cargo xtask parity` classifies every crate (and a
`.cargo/config.toml` alias finally makes the documented command exist); the rope
answers line/offset lookups in O(log n) with per-line hashes; `TextBuffer` emits
`ChangeEvent`s that replay exactly, including batches and undo; `ascode-platform`
gained a `FileSystem` trait and a `WorkspaceEvent` bus; and `ascode-workspace`
watches the workspace with `notify`, republishing onto that bus. The workbench
drains the bus every frame, so the explorer refreshes, clean buffers reload from
disk, and dirty buffers keep the user's text with a "changed on disk" notice.

**S1 - the terminal (2026-12-19).** Item 8 landed: `ascode-terminal` gained a
DEC/xterm state-machine parser, a cell grid with the full SGR range (16, 256
and truecolour, in both `;` and `:` notation), scroll regions, insert/delete
line and character, tab stops, DEC special graphics, wide characters, the
alternate screen, and reflow on resize that keeps the cursor in place.
`ascode-gui` renders it as runs of equal attributes with real background
colours, a cursor shaped by `DECSCUSR`, scrollback with wheel and
`PageUp`/`PageDown`, click-to-focus keyboard input (`Ctrl` chords, arrows in
both `DECCKM` modes, bracketed paste, mouse reports), and terminal tabs with
new/kill commands. The shell is spawned with `TERM=xterm-256color` and
`COLORTERM=truecolor` so curses applications stop degrading to dumb output.

**S2 - LSP depth, first half (2026-12-19).** Item 10 opened with document
sync: `TextBuffer`'s change log is converted into `textDocument/didChange`
ranges and replayed in order, with a version-continuity check that falls back
to a full-text change whenever a gap in the log would desync the server (a
dropped batch, a >1024-edit burst, a reopen). `Client` also speaks pull
diagnostics now: it advertises `textDocument.diagnostic`, sends
`textDocument/diagnostic` with `previousResultId`, and folds `full`/`unchanged`
reports into the same store the pushed ones use. That is not optional any
more - rust-analyzer 1.100 advertises `diagnosticProvider` and publishes
nothing after a `didChange`, so a push-only client shows stale errors forever.
Verified three ways: unit tests over a memory transport, a fixture server that
rebuilds the document from the ranges it receives, and an ignored test that
drives a real `rust-analyzer` (fix an error, then add one, and watch the store
follow).

**S3 - snippets, gutter and split diff (2026-12-22).** Item 12's snippet half
landed: `ascode-text::snippet` parses `$n`, `${n:placeholder}`, `${n|a,b|}`
and the `\$ \{ \}` escapes, expands to text plus tabstops, and the completion
popup installs a snippet session that `Tab`/`Shift+Tab` walk while it is live.
Item 9's read-only half landed: `ascode-scm::gutter` projects diff hunks onto
new-side markers (`added`/`modified`/`deleted`), the editor paints them in the
number column and in an overview ruler with a debounced refresh (600 ms after
the last edit, immediately on open and save), and the diff tab gained a Split
toggle that pairs removals and additions into aligned side-by-side rows. Item
17 was hardened: one watcher per workspace folder instead of only the first,
atomic-save temp files are ignored, and a save from this process no longer
triggers its own reload and tree rescan. Folding is still open: it needs the
row model item 11 describes, not a `TextEdit` workaround.

## How difficulty is scored

Difficulty = new-subsystem depth x cross-crate churn x integration risk, not
line count. Effort is focused engineer-weeks with AI assistance, one developer,
Android and desktop both in scope. Everything must land on both targets; a
feature that only works on desktop is not done.

## Phase 0 - enablers (build first, they are cheap and unblock everything)

| Id | Task | Why it comes first | Effort |
|---|---|---|---:|
| P1 | Split `ascode-gui` (15,160 lines) into `ascode-workbench`, `ascode-editor`, `ascode-terminal-ui` | Every item below edits this one file; the split is the difference between 3-week and 8-week changes | 2-3 wk |
| P2 | Fix `cargo xtask parity`: map gui/scm/auth, report mapped **and** total | The number the project steers by is 3x wrong | 0.5 wk |
| P3 | `Document` change events with ranges (old range -> new range, dirty flags) | Incremental LSP, folding invalidation, git gutter, diff, notebooks all subscribe to this | 1 wk |
| P4 | `FileSystem` trait + `WorkspaceEvent` bus (create/change/delete/rename) | File watching, virtual FS, remote, search index, explorer all consume it | 1 wk |
| P5 | Line index with O(log n) line<->offset and per-line hash | Sticky scroll, gutter, incremental sync, diff all need it | 0.5 wk |

## Backlog, hardest first

Order is deliberate: the top of the list is where the design risk is, so the
riskiest work gets the most calendar time. See "Execution order" for why we do
not build in this order.

| # | Task | Effort | Blocked by | Hard part |
|---|---|---:|---|---|
| 1 | Extension host + `vscode.*` API bridge | 12-16 wk | P3, P4 | A second process with a typed RPC surface, activation events, and ~60 API namespaces that must feel native |
| 2 | Marketplace + VSIX install/update/recommendations | 6-8 wk | 1 | Version solving, unpacking, signature checks, update channels, workspace recommendations |
| 3 | Remote development + virtual file systems (`workspace.fs`, SSH, containers) | 8-12 wk | P4 | Every path in the app becomes a URI; async everywhere; reconnect/offline semantics |
| 4 | Grammar engine: TextMate or Tree-sitter, embedded languages, semantic tokens | 6-9 wk | P3, P5 | Replacing 18 hand-written line lexers without regressing highlight latency on a phone |
| 5 | DAP debugger + debug UI | 6-9 wk | 1 (for extension-provided adapters), P4 | Adapter lifecycle, breakpoints in a text buffer with moving offsets, variable tree virtualization |
| 6 | Notebooks (`.ipynb`, kernels, outputs) | 5-7 wk | 4, P4 | A second document type with cell-level undo and scroll virtualization |
| 7 | Split editor groups / layout engine | 4-6 wk | P1 | egui is immediate mode: panes, drag-to-split and pinned/preview tabs need a persistent layout model |
| 8 | VT100/xterm terminal emulator + multi-terminal UX | 4-6 wk | P5 | **Delivered in S1**: grid, SGR/256/truecolor, alt screen, scroll regions, reflow on resize, tabs |
| 9 | Diff/merge editor + git gutter + hunk staging | 4-5 wk | P3, P5 | Aligning two buffers into rows, inline intraline diff, 3-way merge state machine. **Gutter, inline/split diff, hunk staging, a conflict banner and the two-sided merge editor (current/incoming panes, live result, apply) landed in S3** |
| 10 | LSP depth: workspace symbols, folding/selection ranges, call+type hierarchy, document links, semantic tokens | 3-4 wk | P3, P5 | Incremental `didChange` and pull diagnostics landed; the rest still needs request plumbing per feature |
| 11 | Editor depth: folding, sticky scroll, indent guides, bracket colorization + guides, linked editing | 3 wk | P5 | Folding in a single `TextEdit` means owning the row model instead of deferring to egui. **Indent guides, sticky scroll and folding landed in S3** |
| 12 | Snippets, Emmet, auto-closing/surround pairs, smart select, box selection, ghost-text completions | 3 wk | P3, 11 | A snippet parser with tabstops/transforms, and an inline-text layer egui does not provide. **Snippets, Emmet, smart select and selection wrapping landed in S3; box selection and ghost text remain** |
| 13 | Settings/theming: TextMate theme loader, file+product icon themes, JSON-schema `settings.json` with completion and hover | 2-3 wk | P2 | Turning arbitrary theme JSON into the small color set the workbench uses without a CSS layer |
| 14 | Search: ripgrep-class regex, replace preview/diff, search editor | 2-3 wk | P4 | Streaming results from a parallel walker while the query keeps changing |
| 15 | Views: Timeline, Output channel selector, `tasks.json` runner with problem matchers, Problems grouping/filtering | 2-3 wk | P4 | Problem matchers are user-supplied regex contracts; Output needs per-service log routing |
| 16 | Rich surfaces: minimap render, CodeLens, inlay hints UI, color pickers, peek definition/references widgets | 2 wk | 10, 11 | Peek and inlay hints both perturb text layout, which fights a plain `TextEdit` |
| 17 | OS file watching (`notify`) and reconciliation | 1-2 wk | P4 | Debouncing, editor conflict handling, ignore rules that match the explorer. **Delivered in S0/S3** |
| 18 | Encodings beyond UTF-8/UTF-16 and large-file mode safeguards | 1-2 wk | P3 | Decode/encode round-tripping, million-line viewport tuning |
| 19 | Profiles, Settings Sync, Workspace Trust | 1-2 wk | P4 | Trust gates must be enforced at every command, not only in menus |
| 20 | Accessibility hardening: AccessKit wiring, high-contrast themes, keyboard-only audit | 1-2 wk + ongoing | - | egui's accessibility tree is thinner than ARIA; needs per-widget roles and announcements |

## Execution order (leverage-optimal, dependency-sound)

Hardest-first is the backlog order, not the build order. The four highest
leverage gaps - terminal rendering, incremental LSP + gutter/diff, folding +
snippets, file watching - are also the cheapest, and each one is on the
critical path for a later XL item, so building them early costs nothing and
pays immediately.

| Sprint | Ships | Notes |
|---|---|---|
| S0 (2-3 wk) | P2, P3, P4, P5, 17 | Enablers + file watching: the first user-visible win, and the plumbing everything else needs |
| S1 (3-4 wk) | 8 - **delivered** | VT100/xterm grid, truecolor, alt screen, reflow, terminal tabs. The single biggest daily-use gap |
| S2 (3-4 wk) | 10, 9 | Incremental sync + pull diagnostics **landed**; git gutter + inline/split diff **landed in S3**; hunk staging remains |
| S3 (3 wk) | 11, 12 | Folding, sticky scroll, snippets, Emmet, smart select and indent guides **landed** |
| S4 (3-4 wk) | 14, 15, 16 | Cheap breadth: search, output/tasks/problems, minimap/CodeLens |
| S5 (3 wk) | P1 | Crate split once the editor file has grown again; do it before the XL items, not after |
| S6+ (quarters) | 1 -> 2, then 3, 5, 4, 6, 7 | Ecosystem and platform: the multi-month tracks, sequenced by what unlocks the most extensions per month |

Rationale for the two long tracks landing after S5: the extension host (1) and
remote (3) are only worth their cost once the editor can render a terminal,
a diff and a folded document, because that is what extensions and remotes
actually drive. Their designs depend on P3/P4/P5, which S0 delivers.

## Landed outside the schedule: the AI agent

The plan below never listed an agent, because upstream ships chat as a
marketplace extension and the editor-side gaps were worth more first. AsCode now
has one in-tree (`ascode-ai`): an OpenAI-compatible client with streaming tool
calls, seven workspace-confined tools, an approval gate on the three that can
change or run things, a chat panel, ghost-text inline completions and a headless
`ascode ai` command. It replaces the "chat" entry that used to sit in `planned`
and the "ghost text needs a provider" note. Architecture in `docs/ai.md`.

The remaining AI-shaped gap is *context*: there is no embeddings index or
semantic search, so the agent navigates with `grep`/`glob` like a person would.
That is deliberate — it works on any workspace with no build step — and it is
the natural next step if answer quality on large repositories matters more than
setup cost.

## Definition of done (every item)

- Unit tests for the new model types; no mocks of the code under test.
- Verified on the Android emulator **and** desktop at 411 and 900 px wide.
- `cargo fmt`, `cargo clippy --all-targets` clean, full test suite green.
- `docs/parity.md` regenerated where the item changes the mapped LOC.
- No feature that only works on one target.

## Non-goals

Electron, Chromium, a Node.js runtime inside the app, telemetry and crash
reporting, and code signing/auto-update for Windows and macOS. The first two
are the weight we exist to avoid; the rest are optional for a fast editor.
