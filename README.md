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
  ascode-ext         extension manifests, activation events, extension host
  ascode-ui          layout, tabs, viewport, hit-testing, minimap models
  ascode-platform    paths, atomic writes, clipboard, Android storage
  ascode-gui         the workbench (egui), shared by desktop and Android
  ascode-android     NativeActivity entry point (cdylib)
  ascode-cli         `ascode` command-line front end
android/             Gradle project that packages libascode_android.so
```

## Build

```bash
cargo test --workspace        # 101 unit tests
cargo run -p ascode-gui       # desktop workbench
cargo run -p ascode-cli -- info README.md
```

Android (needs the NDK):

```bash
cargo ndk -t arm64-v8a -t x86_64 -o android/app/src/main/jniLibs build --release -p ascode-android
cd android && gradle assembleDebug
```

The APK has no Java or Kotlin code: `android.app.NativeActivity` loads
`libascode_android.so`, and the same `EditorApp` that runs on the desktop runs
on the phone, including touch scrolling and the soft keyboard. CI builds it on
every push that touches the crates (`.github/workflows/android.yml`) and
uploads `AsCode-debug-apk`; the artifact contains `lib/arm64-v8a` and
`lib/x86_64` builds of the workbench and a 1 KB stub dex with no app code.

## The 96.2% rule

`cargo xtask loc` counts first-party source lines and fails when the Rust share
drops below **96.2%**. Because the Android shell is a manifest plus three
Gradle files, the repository currently measures 100% Rust. `cargo xtask parity`
reports how much of the upstream `microsoft/vscode` tree the Rust crates
replace; see [docs/parity.md](docs/parity.md) for the feature matrix and
[PLAN.md](PLAN.md) for the porting plan.

## Provenance

The upstream VS Code tree is not vendored into git. `cargo xtask parity` expects
a read-only clone at `reference/vscode` (gitignored):

```bash
git clone --depth 1 https://github.com/microsoft/vscode reference/vscode
```
