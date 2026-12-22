# Feature parity

Legend: **done** = implemented and unit-tested in Rust; **partial** = core
model exists, UI or integration incomplete; **planned** = not started.

Upstream reference: `microsoft/vscode` @ `cf03ec84`. Upstream line counts come
from `cargo xtask parity`.

## Editor

| Feature | Status | Crate |
|---|---|---|
| Text buffer, UTF-16 positions, CRLF | done | `ascode-text` |
| Undo/redo with typing coalescing | done | `ascode-text` |
| Multi-cursor, add cursor above/below, select next occurrence | done | `ascode-text`, `ascode-gui` |
| Line move / duplicate / delete / indent / toggle comment | done | `ascode-text::ops` |
| Syntax highlighting, 10 languages, 2 themes | done | `ascode-syntax` |
| Find in file, replace | done | `ascode-text`, `ascode-gui` |
| Folding (indentation blocks, gutter chevrons, fold/unfold commands) | done | `ascode-text::fold`, `ascode-gui` |
| Sticky scroll (indentation scopes) | done | `ascode-gui::editing` |
| Indent guides | done | `ascode-gui` |
| Auto-closing pairs, type-over, wrap selection | done | `ascode-gui::editing` |
| Column cursors (add cursor up/down, cursors to line ends) | done | `ascode-text::ops` |
| Box selection (Alt+drag) with visible multi-cursor carets | done | `ascode-gui` |
| Inline ghost-text completions | done (FIM request to the configured provider, painted after the caret, Tab accepts, Escape dismisses; auto-ask on idle with `ai.inlineSuggestions`) | `ascode-ai`, `ascode-gui` |
| Snippets with tabstops, placeholders and choices | done | `ascode-text::snippet`, `ascode-gui` |
| Smart select expand / shrink (word, brackets, quotes, line, document) | done | `ascode-text::smart`, `ascode-gui` |
| Emmet HTML abbreviations (`>`, `+`, `.`, `#`, `[]`, `{}`, `*n`, `$`) | done | `ascode-syntax::emmet` |
| Inline and side-by-side diff views | done | `ascode-gui::scm` |
| Hunk-level stage / unstage | done | `ascode-scm::apply_hunks`, `ascode-gui::scm` |
| Merge conflict banner (accept current / incoming / both, diff3 base) | done | `ascode-scm::merge`, `ascode-gui` |
| Two-sided merge editor (current/incoming panes, live result, apply) | done | `ascode-gui::merge` |
| Minimap, decorations, hit-testing | partial (models) | `ascode-ui` |

## Workbench

| Feature | Status | Crate |
|---|---|---|
| Tabs (open/close/cycle/dirty marker) | done | `ascode-ui`, `ascode-gui` |
| Explorer tree with glob excludes | done | `ascode-workspace` |
| Command palette with fuzzy ranking | done | `ascode-commands` |
| Keybindings, chords, when-clauses | done | `ascode-keymap` |
| Status bar, panel, terminal panel | done | `ascode-gui` |
| Terminal: VT100/xterm grid, 16/256/truecolour, alt screen, scroll regions, reflow, scrollback, tabs | done | `ascode-terminal`, `ascode-gui` |
| Settings (JSONC, layered) | done | `ascode-config` |
| Settings editor, keyboard shortcuts, colour theme picker | done | `ascode-gui` |
| Multi-root workspaces (`.code-workspace`, add folder, save) | done | `ascode-workspace`, `ascode-gui` |
| Projects view (language mix, git branch, recent folders) | done | `ascode-workspace`, `ascode-gui` |
| Testing view (Cargo/Go/npm/pytest discovery, run, filter) | done | `ascode-testing`, `ascode-gui` |
| Run and Debug view (Cargo/npm/Go/Python detection, output) | partial (no debug adapter) | `ascode-gui` |
| Extensions view (language server inventory + override) | done | `ascode-gui` |
| Welcome page, walkthroughs, accounts, notifications | done | `ascode-gui` |
| GitHub sign-in (device flow, browser flow, PAT) + push/pull | done | `ascode-auth`, `ascode-scm` |
| Clipboard (copy and paste) | done (JNI `ClipboardManager` on Android, `arboard` on desktop) | `ascode-gui` |
| Search across files (literal + regex subset) | done | `ascode-workspace` |
| Git status decorations | partial (parser + CLI) | `ascode-workspace` |
| SCM view | done | `ascode-gui` |
| Git gutter and overview-ruler change markers | done | `ascode-scm::gutter`, `ascode-gui` |
| AI agent panel (chat, streaming, tool approvals, auto-approve) | done | `ascode-ai`, `ascode-gui` |
| Headless agent (`ascode ai "prompt" [dir]`) | done | `ascode-ai`, `ascode-cli` |
| Debug adapter protocol, notebooks | planned | — |

## Platform services

| Feature | Status | Crate |
|---|---|---|
| LSP client (lifecycle, diagnostics, completion/hover/rename) | done | `ascode-lsp` |
| LSP document sync: incremental `didChange` ranges, full-text fallback, pull diagnostics (`textDocument/diagnostic` + `previousResultId`) | done | `ascode-lsp`, `ascode-gui` |
| Language server process transport | done (rust-analyzer, pylsp, tsserver, gopls, clangd; command overridable) | `ascode-lsp`, `ascode-gui` |
| Extension manifests + activation events | done | `ascode-ext` |
| Extension host process + API bridge | planned | `ascode-ext` |
| PTY terminal (forkpty, non-blocking reads, `TIOCSWINSZ` resize, `TERM` setup) | done | `ascode-terminal` |
| File watchers (one per workspace folder, self-save suppression) | done | `ascode-workspace`, `ascode-gui` |
| User data sync, telemetry | planned | — |
| Remote workspaces | planned | — |

## Android

| Feature | Status |
|---|---|
| NativeActivity APK with zero JVM code | done (CI artifact: 4.8 MB, `android_main` exported, 1 KB stub dex) |
| Same workbench (tabs, explorer, palette, search, terminal) | done |
| Touch scrolling + soft keyboard | done (egui/winit) |
| App-sandbox storage + SAF hook | partial |
| Adaptive layout for small screens | partial |

## Upstream replacement ratio

Measured with `cargo xtask parity` (regenerate the table below with
`cargo xtask parity --markdown`):

| Area | Upstream LOC | AsCode Rust LOC | Ratio |
|---|---:|---:|---:|
| `src/vs/base` | 184,020 | 4,591 | 2.49% |
| `src/vs/editor` | 306,386 | 3,473 | 1.13% |
| `src/vs/platform` | 1,264,441 | 6,930 | 0.55% |
| `src/vs/workbench` | 2,606,017 | 28,646 | 1.10% |
| **total** | **4,360,864** | **43,640** | **1.00%** |

Every crate belongs to exactly one area, so no line is counted twice or
dropped; `ascode-gui` (which carries both editor rendering and the workbench)
is attributed to `workbench`. Tooling crates (`ascode-cli`, `ascode-testing`,
1,220 lines) are excluded from the ratio and reported apart, for 44,860 lines
across `crates/` in total. Earlier revisions of this
table counted only `base`/`editor`/`platform` crates and showed 6,388 lines;
the upstream column is unchanged because `reference/vscode` is not vendored.

The upstream column was measured at `cf03ec84`. To regenerate both columns
against the real repository:

```sh
git clone --filter=blob:none https://github.com/microsoft/vscode reference/vscode
git -C reference/vscode checkout cf03ec84
cargo xtask parity --markdown
```

`reference/` is in `.gitignore`, so the clone never reaches a commit.

The 96.2% target applies to the *composition* of this repository (Rust versus
other languages), which is currently 100%. Feature parity is the table above,
and it is deliberately not expressed as a single percentage.
