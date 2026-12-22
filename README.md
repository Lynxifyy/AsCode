# AsCode

AsCode is a Rust rebuild of the VS Code workbench that runs on the desktop and
on Android from one codebase.

```
crates/
  ascode-text        chunked rope, UTF-16 positions, edits, undo, multi-cursor
  ascode-syntax      incremental line lexers, 10 languages, dark/light themes
  ascode-config      JSONC settings with layered defaults
  ascode-keymap      key chords, when-clauses, multi-chord resolver
  ascode-commands    command registry + fuzzy command palette
  ascode-lsp         Language Server Protocol client (framing, diagnostics)
  ascode-workspace   documents, file tree, literal/regex search, git status
  ascode-terminal    PTY sessions
  ascode-scm         source control: git binary, plus a pure-Rust reader for Android
  ascode-ext         extension manifests, activation events, JavaScript host
  ascode-ui          layout, tabs, viewport, hit-testing, minimap models
  ascode-platform    paths, atomic writes, clipboard, Android storage
  ascode-gui         the workbench (egui), shared by desktop and Android
  ascode-android     NativeActivity entry point (cdylib)
  ascode-cli         `ascode` command-line front end
android/             Gradle project that packages libascode_android.so
```

## Build

```bash
cargo test --workspace        # 386 unit tests
cargo test -p ascode-auth -- --ignored   # talks to GitHub (device code, token)
cargo run -p ascode-gui       # desktop workbench
cargo run -p ascode-cli -- info README.md
```

Android needs the NDK plus `cargo-ndk`; `scripts/build-apk.sh` does the whole
build without Gradle (aapt2, zip, zipalign, apksigner) and writes
`target/android/ascode-debug.apk`:

```bash
export ANDROID_HOME=/path/to/sdk ANDROID_NDK_HOME=$ANDROID_HOME/ndk/27.2.12479018
./scripts/build-apk.sh
adb install -r target/android/ascode-debug.apk
adb shell am start -n dev.ascode/android.app.NativeActivity
```

The Gradle project under `android/` still works if you prefer it. The APK has no
Java or Kotlin code: `android.app.NativeActivity` loads `libascode_android.so`,
and the same `EditorApp` that runs on the desktop runs on the tablet. CI builds it
on every push that touches the crates (`.github/workflows/android.yml`) and
uploads `AsCode-debug-apk`; the artifact contains `lib/arm64-v8a` and
`lib/x86_64` builds of the workbench and a 1 KB stub dex with no app code.

## The workbench chrome

The window is rebuilt from VS Code's own layout rather than approximated:
title bar with the nine menus, the centred command/search box and the window
controls; activity bar with Explorer, Search, Source control, Run, Extensions,
Account and Settings; a Run and Debug view that reads `Cargo.toml`,
`package.json`, `go.mod` and `manage.py` (plus `run.configurations`) and streams
the process output into the panel; an Extensions view that lists installed
extension packages, reports every language server, whether its binary is on
`PATH`, and lets the command be overridden into `lsp.servers`; resizable explorer with `OPEN EDITORS` and the file tree;
editor tabs with the blue active indicator and close buttons; breadcrumbs;
the editor itself with gutter, current-line highlight, selection and multi-cursor
carets; a VS Code status bar (remote, branch, problems, cursor position, indent,
encoding, EOL, language, feedback); and the welcome page with Start, Recent,
Recommended and Walkthroughs. Dark and light themes follow the VS Code palettes,
and the launcher icon is generated from the same mark by
`android/tools/make_icon.py` (legacy densities plus an adaptive icon).

## The AI agent

AsCode has its own agent rather than a chat window bolted onto an editor. Set a
provider and it can read, search and change the workspace, with approvals before
anything destructive:

```sh
export ASCODE_AI_API_KEY=...        # or ai.apiKey in settings.json
export ASCODE_AI_BASE_URL=...       # any OpenAI-compatible server
ascode ai "why is the parser test failing?"
```

In the workbench, `AI: Toggle Agent Panel` (Ctrl+Alt+I) opens the transcript,
streams answers as they arrive, and shows each tool call with **Allow** /
**Deny**. `AI: Explain Selection`, `AI: Fix Selection` and `AI: Write Tests`
start from the selection. `AI: Suggest Inline Completion` paints ghost text after
the caret (Tab accepts, Escape dismisses); `ai.inlineSuggestions: true` asks on
idle.

The agent never leaves the workspace: paths are normalized and confined, and
only `read`, `ls`, `glob` and `grep` run without asking. See
[docs/ai.md](docs/ai.md) for the architecture, the request shapes and the safety
model.

## Discord Rich Presence

The status bar shows whether Discord is reachable, and your profile can show the
file you are in, its size, the caret and the language:

```text
AsCode
Editing main.rs (142 lines)
Workspace: ascode-gui · Ln 48, Col 12
```

Set `discord.applicationId` (create the application once in the Discord
Developer Portal, upload the art in `crates/ascode-presence/assets`), and the
desktop app talks to the running Discord client over its local socket. Android
uses `ascode presence-bridge` on a machine that runs Discord. The code is never
shared unless `discord.showCodeSnippet` is on; `.env`, keys and
`discord.ignorePatterns` matches show as "a private file". Click the status bar
item to pause. See [docs/discord-presence.md](docs/discord-presence.md).

## Extensions

Extension packages install from a `.vsix`, the same file the VS Code
marketplace serves:

```bash
ascode ext install ~/Downloads/some-extension-1.0.0.vsix
ascode ext list
```

**Install Extension from VSIX...** in the command palette does the same from
inside the app (Android has no shell). A package unpacks into
`<data dir>/extensions/<publisher>.<name>-<version>/`, its `package.json` is
read, its contributed commands appear in the palette, and the Extensions view
lists it.

Extension code runs. `ascode-ext` embeds Boa, a JavaScript engine written in
Rust, so the same host works on a phone: the extension's `main` is loaded as a
CommonJS module with a `vscode` object in scope, `activate(context)` is called,
`require('./helper')` and `require('./data.json')` resolve inside the extension
folder and nowhere else, and every command it registers with
`commands.registerCommand` becomes a palette entry that executes its callback.
Messages from `window.showInformationMessage` land in the status bar and the
output panel.

Extensions also see the file you are looking at. Before a command runs, the
active document is handed over as `window.activeTextEditor`: `document.getText()`,
`lineAt`, `lineCount`, `positionAt`, `offsetAt`, `getWordRangeAtPosition` and
ranges work, and `editor.edit(builder)` changes the buffer you are editing —
`builder.replace`, `insert` and `delete` are applied to the open document and
mark it dirty, exactly as if you had typed. Nothing is written to disk until
you save.

Keys an extension declares in `contributes.keybindings` are registered at
startup, `when` clauses included, so pressing the key runs the extension's
command. Snippets and themes are read from the manifest and kept for the next
piece of work; nothing consumes them yet.

```bash
ascode ext run demoWordCount.run     # activate everything, call one command
```

The API surface is the part extensions actually reach for: `commands`
(register, execute, getCommands), `window` (messages, output channels, quick
pick, input box, progress, status bar), `workspace` (folders, configuration,
file and document events), `Uri`, `EventEmitter`, `Disposable`, positions,
ranges, selections, diagnostics and language provider registration. Anything
outside it throws inside the extension rather than taking the editor down, and
a failing `activate` is reported against the extension that failed.

## Signing in to GitHub

The Accounts dialog signs in with GitHub's device flow: press **Sign in with a
code**, and AsCode shows a short code to type at `github.com/login/device`. No
password, no callback URL, and it works the same on a tablet as on a desktop.
The OAuth app's client id is built in (`Iv23liwSy0JaTW7im8Aw`), so there is
nothing to configure.

* **Browser flow** (desktop only) listens on `127.0.0.1:53682`. The code
  exchange is authenticated, so it needs the client secret: release builds read
  it from the `ASCODE_GITHUB_CLIENT_SECRET` repository secret at build time, a
  local build from the environment, and the dialog accepts one into the
  *Advanced* section for the current session. The secret is never committed:
  the repository is public.
* **Personal access tokens** still work. `Paste` reads the system clipboard
  through `ClipboardManager` on Android, because egui's clipboard backend is
  desktop-only and Ctrl+V does nothing there; the same button fills the client
  id and secret fields. The field is masked, so check with `Show` if in doubt.

The token is stored in `auth.json` (0600) under the app's config directory and
`ascode-scm` uses it for HTTPS push and pull.

## Showcase

One minute on a phone, recorded on an emulated Android 15 device: first-run
wizard, the workbench, the Rust editor, workspace search, the test explorer, the
projects view, settings and the theme picker.

[![AsCode on Android](docs/showcase/poster.png)](https://github.com/Lynxifyy/AsCode/releases/download/v0.3.0/ascode-showcase.mp4)

[Download the video](https://github.com/Lynxifyy/AsCode/releases/download/v0.3.0/ascode-showcase.mp4)
(1080×1920, 60 s, 9.4 MB).

## Releases

The latest release is `v0.3.0`: `ascode-0.3.0-arm64.apk` and
`ascode-0.3.0-universal.apk` (arm64-v8a + x86_64, minSdk 26), signed with the
AsCode release key
(SHA-256 `AF:53:96:E9:EF:35:52:B2:B6:15:46:91:B1:76:E6:93:4C:A5:00:A2:CC:F2:61:29:8E:6F:41:BB:B2:E0:74:FA`).
That key never rotates: a new one would force every user to uninstall, and the
workspace lives in the app's private storage. Rebuild the same artifact with

```bash
RELEASE=1 KEYSTORE=/path/ascode-release.jks KEY_ALIAS=ascode \
STORE_PASSWORD=... KEY_PASSWORD=... ./scripts/build-apk.sh
```

`.github/workflows/release.yml` does this on a `v*` tag: the keystore, alias and
passwords come from repository Actions secrets (`ANDROID_KEYSTORE_B64`,
`ANDROID_KEY_ALIAS`, `ANDROID_STORE_PASSWORD`, `ANDROID_KEY_PASSWORD`), the
release notes come from `.github/release-notes/<tag>.md`, and the APKs plus
`SHA256SUMS` are attached to the release. Nothing about the key is in the tree.

## The 96.2% rule

`cargo xtask loc` counts first-party source lines and fails when the Rust share
drops below **96.2%**. Because the Android shell is a manifest plus three
Gradle files, the repository currently measures 100% Rust. `cargo xtask parity`
reports how much of the upstream `microsoft/vscode` tree the Rust crates
replace; see [docs/parity.md](docs/parity.md) for the feature matrix and
[PLAN.md](PLAN.md) for the porting plan.

## On a tablet

Verified end to end on a Pixel Tablet AVD (2560x1600, Android 15, x86_64) with
`adb`: the activity launches into immersive fullscreen, the explorer opens files
from the app's private workspace, tap-to-type raises the soft keyboard, and
`Save` writes to disk (`run-as dev.ascode cat files/src/main.rs`). The command
palette filters, workspace search returns live hits, and the terminal panel runs
`ls` in a real shell.

Two Android details the workbench handles itself, because winit reports neither:

* **System bars.** Hiding them through `WindowInsetsController` needs the Java
  main thread, while the event loop runs on the native glue thread, so any
  window mutation from the app throws `CalledFromWrongThreadException` (and the
  APK has no dex to post a `Runnable`). Fullscreen comes from the window theme
  instead, and the floating tablet taskbar is measured with
  `WindowInsets.getInsets(systemBars())` and reserved under the status bar.
* **Soft keyboard.** The window uses `adjustNothing`, so it never resizes under
  the IME (which would squash the layout). The IME inset is read with JNI and
  reserved as a bottom panel, keeping the status bar and editor above the
  keyboard.

### When it does not start

The workbench logs under the `AsCode` tag and, if it panics, writes
`files/crash.log` in the app's data directory and shows that report on screen
instead of a black window:

```bash
adb logcat -d -s AsCode:V AndroidRuntime:E DEBUG:V | tail -50
adb shell run-as dev.ascode cat files/crash.log
```

Startup logs the GPU (`gl vendor=… renderer=… version=…`), the workspace path and
whether the system bars were hidden, which is usually enough to tell a driver
problem from a workbench one.

## Provenance

The upstream VS Code tree is not vendored into git. `cargo xtask parity` expects
a read-only clone at `reference/vscode` (gitignored):

```bash
git clone --depth 1 https://github.com/microsoft/vscode reference/vscode
```
