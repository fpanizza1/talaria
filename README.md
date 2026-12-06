# Talaria

<img src="assets/icon.png" width="96" align="right" alt="">

A small, fast native client for a remote [Hermes Agent](https://github.com/NousResearch/hermes-agent),
built on [Rune](https://github.com/anomalyco/rune) (GPU-rendered Rust UI, no Electron, no webview).
Named for Hermes' winged sandals.

- Side panel of your chats, most recent first, with a **Recent / By channel** switch
  (Telegram, Discord, Slack, CLI, Desktop, …; channels ordered by their latest chat, each collapsible)
- Model picker in the composer: every model of every provider set up on the backend; a pick
  applies to that chat only (the profile default is left alone)
- Search: filters titles instantly, then adds full-text matches from message history ("In messages")
- Rename (double-click, or right-click › Rename) and archive (right-click › Archive, with Undo)
- Ordered by each chat's last message (opening a chat doesn't move it); busy / unread / needs-attention dots per chat, live list refresh (`sessions.changed`)
- **Scheduled tasks**: list, create, run now, pause / resume, delete (two-step), live refresh (`cron.changed`)
- System notifications when a reply finishes or Hermes needs an approval / answer while the window
  isn't focused; clicking one opens that chat
- Streaming replies rendered as Markdown (code highlighting), tool activity lines, Stop
- Approval cards for dangerous commands, and answers to the agent's clarifying questions
- Auto-reconnect with backoff and a 15 s heartbeat

## Run

```sh
cargo run --release
```

First launch opens **Connection**: enter the backend URL (for example `http://homelab.lan:9119`) and either

- **Session token**: the backend's `HERMES_DASHBOARD_SESSION_TOKEN`, or
- **Username & password**: the backend's built-in sign-in (`HERMES_DASHBOARD_BASIC_AUTH_*`).

Behind **Cloudflare Access**, also fill in *Cloudflare Access*: the client ID and secret of a
service token (Zero Trust › Access › Service credentials › Service Tokens), allowed by a policy
with the **Service Auth** action on the backend's Access application. They go out as
`CF-Access-Client-Id` / `CF-Access-Client-Secret` on every request and the socket upgrade.

The backend is `hermes serve` (or `hermes dashboard`) on the other machine, bound to a reachable
address. See the Hermes docs, *Web Dashboard → Connecting Hermes Desktop to a remote backend*.
`HERMES_URL` / `HERMES_TOKEN` environment variables override the saved settings.

Settings live in `%APPDATA%\talaria\config.json` (`~/.config/talaria/` elsewhere). Like
Hermes Desktop, the credential is stored in plain text there.

Keys: `Ctrl+N` new chat, `Enter` send, `Shift+Enter` new line, the sidebar toggle shortcut hides the panel.

## Android

```sh
bash android/build.sh                    # target/android/talaria-arm64-v8a-release.apk (phones)
bash android/build.sh --abi x86_64       # emulator build
bash android/build.sh --install          # also adb install + launch; logs: adb logcat -s Rune
```

The script builds the library as `libtalaria.so`, compiles Rune's Kotlin host (`dev.rune.RuneActivity`),
and packages and signs the APK with the standard debug key, without Gradle. It runs in Git Bash on
Windows as well as on Linux and macOS. It needs the Android SDK (with an NDK, a platform and build-tools; found at
`ANDROID_HOME` or Android Studio's default location), a JDK (Android Studio's bundled one is
used), `kotlinc` (`KOTLIN_HOME`, `PATH` or `%LOCALAPPDATA%\kotlinc`), Python, and
`rustup target add aarch64-linux-android x86_64-linux-android`.

On Android the settings live in the app's private storage, and plain `http://` backends are
allowed (`usesCleartextTraffic`). On a narrow screen the chat list and the chat take the whole
screen in turn: open a chat from the list, and go back with the toolbar's back button or the
system Back gesture. Long-press a chat to rename or archive it. Not there yet: system
notifications (`rune-notify` has no Android backend).

Android emulator images with the gfxstream guest Vulkan driver (API 36) crash inside that driver
on Rune's first frame, Rune's own `android-hello` included; use a real device.

## Layout

| File | What |
| --- | --- |
| `src/net.rs` | One thread owning the `/api/ws` JSON-RPC socket: auth, heartbeat, reconnect |
| `src/hermes.rs` | Sessions, transcripts and the protocol (`session.list/resume/create`, `prompt.submit`, events, approvals) |
| `src/lib.rs` | The UI (rune-kit `SplitView`, virtualised `Sidebar`, `Markdown`, `TextArea`) and `run()`; `src/main.rs` calls it on desktop |
| `android/` | `AndroidManifest.xml` and `build.sh`, which packages the APK |
| `src/demo.rs` | Headless scenes fed with fake backend frames |
| `assets/` | The pixel-art icon (`make_icon.py` rebuilds it from the Hermes logo) |
| `examples/probe.rs` | Drives the real client code against a live backend, no window |

## Checking it

```sh
cargo run -- --snap target/demo.png --scene demo      # also: grouped, settings, search, rename, cron, models, idle, list, draft
cargo run --example probe -- http://127.0.0.1:9119 <token | pw:user:pass> [--search WORD] [--write]
```

The probe is read-only unless `--write`, which renames a chat and renames it back, then archives
and restores it. It never sends prompts or touches scheduled tasks.

Rune is pinned to one `dev` revision in `Cargo.toml`. When bumping it, update every
`[patch.crates-io]` line to the same rev (copy the list from Rune's root `Cargo.toml`).
