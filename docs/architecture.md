# Architecture

## Crate graph

```
ascode-gui ──┬── ascode-text      (rope, edits, undo, cursors, line ops)
             ├── ascode-syntax    (lexers, tokens, themes)
             ├── ascode-config    (JSONC settings)
             ├── ascode-keymap    (chords, when-clauses, resolver)
             ├── ascode-commands  (registry, fuzzy palette)
             ├── ascode-workspace (documents, tree, search, git)
             ├── ascode-terminal  (PTY sessions)
             ├── ascode-ui        (layout, tabs, viewport, hit-test)
             └── ascode-platform  (paths, atomic IO, clipboard, Android storage)

ascode-android ── ascode-gui        (NativeActivity -> same EditorApp)
ascode-cli     ── text, syntax, config, workspace, platform
ascode-lsp     ── stdio JSON-RPC client (independent of the UI)
ascode-ext     ── extension manifests + activation host
```

Nothing below `ascode-gui` depends on egui, which is what allows a second
renderer and keeps every core crate testable headlessly.

## Event flow

```
key event ──> keymap::Resolver ──> command id ──> EditorApp::run_command
                                                     │
                                    ┌────────────────┴────────────────┐
                                    ▼                                 ▼
                          TextBuffer edit (undoable)          view/state change
                                    │                                 │
                       syntax::Highlighter (re-lex)         egui repaint
                                    │
                          LayoutJob (coloured tokens)
                                    │
                              egui::TextEdit
```

Typing goes the other way: `TextEdit` produces a new string, the app computes a
single common-prefix/suffix diff, and applies it to `TextBuffer` as one
transaction. That keeps undo granularity and the buffer authoritative.

## Text model

- `Rope`: UTF-8 chunks of ≤2 KiB split on line boundaries. Line count is
  `newlines + 1`, so a trailing newline yields a final empty line.
- `Position { line, character }` where `character` counts **UTF-16 code units**,
  matching LSP and VS Code. `TextBuffer` converts to byte offsets.
- `AppliedEdit { start, removed, inserted }` stores byte offsets and both
  strings, so undo is an exact inversion (no re-derivation from positions).
- Typing coalesces into one undo step; replacements and multi-edits do not.

## Syntax

Each language implements `Language::tokenize(line, state) -> (tokens, state)`.
State carries block comments, unterminated strings and Markdown fences, so
re-lexing starts at the edited line and continues until state converges.
Themes map `TokenKind` to colour/bold/italic, and colours are CSS hex strings so
the Android surface can consume the same theme.

## Workspace

- `DocumentStore` owns open documents and dirty state.
- `file_tree` walks with glob excludes (`*`, `**`, `?`).
- `search` is a literal matcher plus a small regex engine (`^ $ . * + ? [] \s
  \w \d`) so Android needs no external engine.
- `parse_git_status` reads `git status --porcelain=v1 -z`.

## Source control

`ascode-scm` has two backends behind the same `Repo` API:

- **git binary.** Every call runs `git` (`status --porcelain=v2 -z`, `diff`,
  `log`, `stash`, `blame`, `push`). This is the desktop path.
- **native.** Android ships no git and cross-compiling libgit2 into the APK
  would drag in a C library, so `ascode-scm/src/native` reads and writes the
  on-disk format directly: SHA-1 object ids, loose objects with zlib, packfiles
  with their `.idx` (including `OFS_DELTA`/`REF_DELTA` chains), the index
  (v2/v3, with the eight-byte entry padding git insists on), refs and
  `packed-refs`, `.gitignore` matching, and commit/tree writing. Diffs are
  Myers with three lines of context, parsed by the same `diff::parse` the
  binary path uses.

Which one runs is decided once per process by `has_git_binary()`. Status,
diffs, staging, unstage, commit, amend, branches, checkout, history, `show` and
`git init` all work without a binary; stash, blame, push, pull and clone report
`GitError::Unsupported` and the Source control view disables those buttons with
a hover explaining why. The native backend is tested against real git: repos
written by git are read, and repos written natively are handed back to
`git status`, `git fsck` and `git log` in `crates/ascode-scm/src/tests.rs`.

## LSP

`FrameReader` decodes `Content-Length` frames incrementally; `Transport` is a
trait so tests drive the client with an in-memory pipe and production uses
`ProcessTransport` (stdio). Diagnostics are stored per URI; server requests are
surfaced to the caller.

## Android

- `ascode-android` is a `cdylib` with `#[no_mangle] android_main`.
- The manifest declares `android.app.NativeActivity` with
  `android:hasCode="false"` and `android.app.lib_name=ascode_android`, so the
  APK contains no JVM bytecode.
- `cargo ndk` places `libascode_android.so` in `jniLibs/arm64-v8a` and
  `jniLibs/x86_64`; Gradle only packages it.
- Touch scrolling and the soft keyboard come from egui/winit, so the Android
  build gets the same editor, palette, search and terminal as the desktop.
- `ascode-platform` resolves Android paths to the app sandbox and exposes
  `AndroidStorage::{App, Shared}` for the Storage Access Framework.
