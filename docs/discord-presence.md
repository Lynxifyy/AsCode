# Discord Rich Presence

AsCode can show what you are working on in your Discord profile: the file, the
line count, the caret, the language and how long the session has run. It is one
Rust crate (`ascode-presence`), no SDK to install on desktop and no account
token anywhere.

```text
AsCode
Editing main.rs (142 lines)
Workspace: ascode-gui · Ln 48, Col 12
```

## Settings

Everything lives under `discord.*` in `settings.json`, and the Settings tab has
the three that matter day to day (toggle, snippet mode, application id).

| Key | Default | Meaning |
|---|---|---|
| `discord.enabled` | `true` | Master switch; the status bar item toggles a temporary pause instead |
| `discord.applicationId` | `""` | Your Discord application id. **Presence stays off until this is set** |
| `discord.showFileName` | `true` | `Editing main.rs` |
| `discord.showWorkspace` | `true` | `Workspace: ascode-gui` |
| `discord.showLineCount` | `true` | `(142 lines)` |
| `discord.showCursorPosition` | `true` | `Ln 48, Col 12` |
| `discord.showLanguage` | `true` | Which `lang_*` icon is used |
| `discord.showElapsedTime` | `true` | The session timer |
| `discord.showCodeSnippet` | `false` | Replaces the second line with the current line of code |
| `discord.snippetMaxChars` | `64` | Clip for that line |
| `discord.idleTimeoutSeconds` | `120` | No input for this long flips the state to **Idle** |
| `discord.backgroundGraceSeconds` | `60` | How long the app may be in the background before presence is cleared |
| `discord.transport` | `"auto"` | `auto` (IPC on desktop, bridge on Android), `ipc`, `bridge` |
| `discord.bridgeAddress` | `"127.0.0.1:6466"` | Where the bridge listens |
| `discord.ignorePatterns` | see below | Files whose name and snippet are masked |

`ASCODE_DISCORD_APPLICATION_ID` overrides `discord.applicationId`, which is handy
for a development build that points at its own Discord application.

The default ignore list is `**/.env`, `**/.env.*`, `**/*.pem`, `**/*.key`,
`**/secrets/**` and `**/auth.json`. A file that matches is shown as
`a private file`, with no snippet, even when snippet mode is on.

## Registering the application (one-time, needs your Discord account)

1. Open <https://discord.com/developers/applications> and create an application
   named **AsCode**. Copy its **Application ID** into `discord.applicationId`.
2. Under **Rich Presence → Art Assets**, upload every PNG in
   `crates/ascode-presence/assets/`. The filename without `.png` is the key the
   formatter sends, so the names must not change.
3. Nothing has to be installed on the phone or the desktop: presence uses the
   Discord client that is already running.

Discord has two image slots. The large one is the language (`lang_*`, or
`ascode_logo` when the language is unknown); the small one is the state badge
(`state_active`, `state_idle`) on desktop and `platform_android` on a phone,
where "this is the mobile build" is the more useful fact.

The art is generated, not exported: `python3 crates/ascode-presence/tools/make_assets.py`
redraws the monogram badges and the AsCode mark.

## How it works

| Piece | File | What it does |
|---|---|---|
| Snapshot | `src/model.rs` | What the editor knows: file, language, lines, caret, workspace, session start |
| Formatter | `src/formatter.rs` | Snapshot → `details`/`state`/assets, clipped to Discord's 128 characters |
| Rules | `src/service.rs` | Dedupe, one `SET_ACTIVITY` per 15s, idle, background grace, retry backoff |
| IPC | `src/ipc.rs` | Desktop socket, `discord-ipc-0..9`, four-byte opcode + four-byte length framing |
| Bridge | `src/bridge.rs` | One JSON object per line over TCP, for Android or a remote host |
| SDK | `src/sdk.rs` | Optional Discord Social SDK adapter, resolved with `dlsym` |
| Worker | `src/worker.rs` | Owns the transport on its own thread; the UI posts snapshots |

Nothing below the workbench knows about egui: the GUI builds a `presence::View`
in `crates/ascode-gui/src/presence.rs`, and the rules are tested with a
`MockTransport`.

### Desktop

`DiscordIpc` searches `$XDG_RUNTIME_DIR`, `$TMPDIR`, `/tmp` and the Snap/Flatpak
directories on Linux, `$TMPDIR` on macOS, and `\\.\pipe\discord-ipc-0..9` on
Windows. It handshakes once (`{"v":1,"client_id":…}`), then sends
`SET_ACTIVITY` frames. A missing acknowledgement is not an error — the activity
was applied either way — and a closed socket is reopened on the next send.

### Android

There is no `discord-ipc` socket on Android, so the phone talks to a bridge on
the machine that runs Discord:

```sh
ascode presence-bridge              # listens on 127.0.0.1:6466
ascode presence-bridge 0.0.0.0:6466 # or on the LAN, for a phone
```

then set `discord.transport` to `"bridge"` and `discord.bridgeAddress` to that
host. `discord.transport: "auto"` already picks the bridge on Android. The
protocol is one JSON object per line, so the bridge can be reimplemented in any
language:

```text
-> {"op":"hello","client":"ascode/0.3.0"}
<- {"ok":true}
-> {"op":"activity","activity":{…}}
<- {"ok":true}
-> {"op":"clear"}
<- {"ok":true}
```

A build that ships the Discord Social SDK can skip the bridge: `src/sdk.rs` is
compiled with `--features discord-android-sdk` and resolves two C symbols at run
time (`ascode_presence_set_activity`, `ascode_presence_clear_activity`). Those
symbols belong to a small shim that wraps the SDK, which is not vendored here
because the SDK is licensed and downloaded from the Developer Portal; the Rust
side is complete either way, and falls back to the bridge when the symbols are
absent.

### Lifecycle

* Every keystroke, pointer press and scroll resets the idle timer.
* No input for `idleTimeoutSeconds` flips the state to **Idle** (moon badge).
* A window that loses focus is reported as backgrounded, which is how Android's
  `onPause` reaches presence: winit owns the activity event handler, so the
  workbench observes focus rather than the `MainEvent`.
* After `backgroundGraceSeconds` the activity is cleared, so a locked phone does
  not show a file for hours.
* Quitting clears the activity: the worker's handle drops, it clears, and it
  disconnects.

## Privacy

* The code is not shared unless `discord.showCodeSnippet` is on.
* Even then, the line is collapsed to one line, clipped, and dropped when it
  matches a credential heuristic (`token`, `secret`, `password`, `api_key`,
  `Bearer `, `-----BEGIN`, `authorization:`, or a 32+ character opaque run).
* Files matching `discord.ignorePatterns`, `.env*`, `*.pem`, `*.key` and
  `auth.json` are always `a private file`.
* Click the status bar's Discord item to pause instantly; it says
  `Discord paused` and clears the activity.

## Verifying

```sh
cargo test -p ascode-presence          # rules, framing, bridge, privacy
ascode presence describe src/main.rs   # the exact payload, without sending it
```

`ascode presence describe` prints the JSON that would go to Discord, which is
the quickest way to check the strings and the asset keys.
