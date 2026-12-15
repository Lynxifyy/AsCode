# AsCode port plan

Goal: a Rust implementation of the VS Code workbench, with Android as a
first-class target that gets the same features as the desktop build.

Upstream reference: `microsoft/vscode` at `cf03ec84` (2026-12-15), 4.85M lines
of TypeScript in `src/`, 1.03M in `extensions/`. That is the yardstick, not a
one-session deliverable. The plan below is ordered so every milestone leaves a
usable editor and a measurable gate behind.

## What "96.2% in Rust" means

Two numbers are tracked separately, because conflating them would be dishonest:

1. **Rust share of first-party code** (`cargo xtask loc`): Rust lines divided by
   all first-party source lines (Rust, Kotlin, Java, Gradle, XML, shell, JS,
   TS, Python). The gate fails below **96.2%**. Today: 100% (the Android shell
   is three Gradle files and a manifest, no JVM code).
2. **Upstream replacement ratio** (`cargo xtask parity`): Rust lines in each
   crate divided by the upstream lines of the VS Code area it replaces. This is
   a volume indicator for porting progress. Today: 0.15%.

Feature parity is tracked in [parity.md](parity.md), not by either number.

## Milestones

| # | Milestone | Scope | Status |
|---|-----------|-------|--------|
| M0 | Repository + gate | workspace, `xtask loc`/`parity`, CI, Android Gradle shell | done |
| M1 | Text engine | rope, UTF-16 positions, edits, undo, multi-cursor, line ops | done |
| M2 | Syntax | incremental line lexers, 10 languages, themes | done |
| M3 | Settings + keys | JSONC settings layering, key chords, when-clauses, resolver | done |
| M4 | Commands | registry, fuzzy palette, default command set | done |
| M5 | Workspace | document store, file tree, glob, search, git status | done |
| M6 | LSP | framing, lifecycle, diagnostics, completion/hover/rename calls | done (client) |
| M7 | Workbench UI | tabs, explorer, editor, palette, status bar, terminal panel | done (desktop + Android) |
| M8 | Android | NativeActivity, cargo-ndk build, APK CI, touch + soft keyboard | done (APK built in CI; `android_main` exported, both ABIs packaged, no app dex) |
| M9 | Language servers | process transport wiring per language, code actions, formatting | partial |
| M10 | Extension host | sandboxed extension process + API bridge, marketplace-free install | manifest/activation done, process bridge pending |
| M11 | Terminal parity | tabs, profiles, ANSI rendering, resize propagation | partial (PTY + panel) |
| M12 | Editor depth | folding, bracket pairs, snippet engine, inline diff, git gutter | pending |
| M13 | Remote + sync | remote workspace transport, settings sync | pending |

## Porting order for the remaining 96%

1. **Editor depth** (300k upstream lines): folding ranges, bracket
   colorization, snippet expansion, find/replace widget, inline completions.
2. **Workbench contributions** (1.9M upstream lines): this is where most of
   VS Code lives — SCM view, debug UI, notebooks, testing, chat. Port one
   contribution at a time behind a `Feature` flag, each with its own crate so
   the UI crate does not grow without bound.
3. **Platform services** (1.26M upstream lines): file watchers, user data sync,
   extension management, telemetry, MCP.
4. **Language servers**: spawn `rust-analyzer`, `typescript-language-server`,
   `pyright` through `ascode-lsp::ProcessTransport`; no reimplementation needed.

## Engineering rules

- No JVM code in the Android app. `android.app.NativeActivity` + cdylib only.
- Every crate ships unit tests; no test may require a display or a network.
- The UI crate holds only models; the egui layer stays thin so a second
  renderer (Skia, wgpu) can be added for Android without duplicating logic.
- `cargo xtask loc` runs in CI; a change that drops Rust share below 96.2%
  fails the build.

## Risks

- **Scope**: upstream is ~5.9M lines. Parity is a multi-year effort; the gate
  keeps the *composition* honest while `parity.md` tracks features.
- **Android build**: needs NDK 27 and Gradle 8.11; both are pinned in
  `.github/workflows/android.yml`. This container has no NDK, so the APK is
  built in CI rather than locally.
- **Extensions**: VS Code extensions run Node. AsCode will run them in a
  sandboxed process with a bridged API; extension code is not rebuilt in Rust.
