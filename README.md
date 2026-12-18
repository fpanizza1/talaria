# Talaria

<img src="assets/icon.png" width="96" align="right" alt="">

A small, fast native client for a remote [Hermes Agent](https://github.com/NousResearch/hermes-agent),
built on [Rune](https://github.com/anomalyco/rune) (GPU-rendered Rust UI, no Electron, no webview).
Named for Hermes' winged sandals.

> Talaria is an unofficial, independent client. It is not made by, affiliated with or endorsed by
> Nous Research or the Hermes Agent project.

- Side panel of your chats, most recent first, with a **Recent / By channel** switch
  (Telegram, Discord, Slack, CLI, Desktop, …; channels ordered by their latest chat, each collapsible)
- Model picker in the composer: every model of every provider set up on the backend; a pick
  applies to that chat only (the profile default is left alone)
- Search: filters titles instantly, then adds full-text matches from message history ("In messages")
- Rename (double-click, or right-click › Rename) and archive (right-click › Archive, with Undo)
- Ordered by each chat's last message (opening a chat doesn't move it); busy / unread / needs-attention dots per chat, live list refresh (`sessions.changed`)
- **Hermes Marketplace**: the backend's skills hub, in the app. Featured skills and the whole official
  catalog by category, search across the community sources too (ClawHub, skills.sh, GitHub, …), and
  Install / Uninstall. Hermes runs its security scan on every install; the outcome pops up when it ends
- **Scheduled tasks**: list, create, run now, pause / resume, delete (two-step), live refresh (`cron.changed`)
- **Push delivery to the phone**: a task with `deliver: talaria` (the form's default; "Deliver here"
  switches an existing one) arrives on Android as a notification with the job's name and its reply,
  even when the app is closed; tapping it opens that run. `talaria,telegram` delivers to both. Needs
  the Talaria plugin on the Hermes server; Settings › Notifications has Hermes install it (see Android)
- System notifications when a reply finishes or Hermes needs an approval / answer, while the window
  isn't focused (Android included); clicking one opens that chat
- Streaming replies rendered as Markdown (code highlighting), tool activity lines, Stop
- **Attachments**: the paperclip in the composer opens the system file picker (the document picker
  on Android), or drop files on the chat (desktop). Photos and images (PNG, JPEG, GIF, WebP, BMP) go to
  the model to look at; other files are staged in the chat's workspace on the backend and referenced
  in the message (`@file:`). Up to 25 MB each. Going the other way, when Hermes shares a file via
  `MEDIA:<path>` (guided by the Talaria plugin), it renders inline with its file icon and name;
  clicking it downloads straight to Downloads (needs the Talaria plugin on Hermes)
- **Live progress** over the composer while Hermes works: its task list (the current step, or every
  step with its state), the workers it delegated to with what each is doing (**Steer** sends one
  guidance, **Stop** ends it), and how full the chat's context window is beside the send button
- **Edit, rewind and fork**: edit one of your messages in place (Hermes drops it and everything
  after, then answers the new text); rewind to before a message of yours (its text returns to the
  composer) or to the end of a reply; fork a new chat that ends at a reply. On hover next to the
  message, or right-click (long-press on Android) for a menu that also has Copy
- Approval cards for dangerous commands, and answers to the agent's clarifying questions
- Auto-reconnect with backoff and a 15 s heartbeat
- **Updates from the app**: when a newer GitHub release is out (checked at start and every 6 hours),
  a card above the connection row offers it. On Windows, Update downloads it, checks its SHA-256,
  installs it silently and restarts (the installer for an installed copy; the portable exe replaces
  itself). On Android the APK goes to the system installer, which asks to confirm (the first time,
  also to allow installs from Talaria). On Linux x64 the pacman package updates through `pacman`
  after the desktop asks for your password, and the portable binary replaces itself. Elsewhere it
  opens the release page

## Run

```sh
cargo run --release
```

First launch opens **Settings**: enter the backend URL (for example `http://homelab.lan:9120`) and either

- **Session token**: the backend's `HERMES_DASHBOARD_SESSION_TOKEN`, or
- **Username & password**: the Webapp's password sign-in (`hermes webapp password`, or `HERMES_DASHBOARD_BASIC_AUTH_*`).

Behind **Cloudflare Access**, also turn on *Behind Cloudflare Access* and fill in the client ID and secret of a
service token (Zero Trust › Access › Service credentials › Service Tokens), allowed by a policy
with the **Service Auth** action on the backend's Access application. They go out as
`CF-Access-Client-Id` / `CF-Access-Client-Secret` on every request and the socket upgrade.

The backend is the Hermes gateway's **Webapp** on the other machine (Hermes 1.0+), default port 9120:
register its address with `hermes webapp register --lan` (or `--public-url <url>` behind a proxy), then
run `hermes webapp --host 0.0.0.0`. The Webapp only answers requests addressed to a registered
host name, so use that same address in Talaria. The deprecated `hermes dashboard` / `hermes serve`
(port 9119) speak the same protocol and still work while Hermes ships them.
`HERMES_URL` / `HERMES_TOKEN` environment variables override the saved settings.

Settings live in `%APPDATA%\talaria\config.json` (`~/.config/talaria/` elsewhere). Like
Hermes Desktop, the credential is stored in plain text there.

Keys: `Ctrl+N` new chat, `Enter` send, `Shift+Enter` new line, the sidebar toggle shortcut hides the panel.

## Windows installer

```sh
bash windows/build.sh   # target/windows/talaria-<version>-windows-x64-setup.exe, plus the portable .exe
```

Builds the release exe and wraps it with Inno Setup 6 (`winget install JRSoftware.InnoSetup`;
`windows/talaria.iss`). The installer needs no admin rights: it installs for the current user under
`%LOCALAPPDATA%\Programs\Talaria`, adds a Start menu entry (a desktop shortcut is optional) and an
uninstaller, and upgrades an earlier install in place. Uninstalling leaves the settings in
`%APPDATA%\talaria`.

## Linux package

```sh
bash linux/build.sh   # target/linux/talaria-<version>-linux-x64.pkg.tar.zst, plus the portable binary
```

Runs on Arch or CachyOS (Rust and `base-devel`) and builds for any x64 CPU. Install with
`sudo pacman -U <file>`: it adds `talaria` and a launcher entry, and upgrades an earlier install;
`sudo pacman -R talaria` removes it and leaves the settings in `~/.config/talaria`. Works on Wayland and X11.

## Android

```sh
bash android/build.sh                    # target/android/talaria-arm64-v8a-release.apk (phones)
bash android/build.sh --abi x86_64       # emulator build
bash android/build.sh --install          # also adb install + launch; logs: adb logcat -s Rune
```

The script builds the library as `libtalaria.so` with cargo, then packages the APK with Gradle
(`android/gradlew`; the project in `android/` compiles Rune's Kotlin host, Talaria's own classes in
`android/src/app/talaria/` and Firebase Cloud Messaging). It runs in Git Bash on Windows as well as
on Linux and macOS. It needs the Android SDK with an NDK (found at `ANDROID_HOME` or Android Studio's
default location), a JDK 17+ (Android Studio's bundled one is used), Python,
`rustup target add aarch64-linux-android x86_64-linux-android`, and `android/google-services.json`
(a Firebase project's config, not in git).

Signing: release builds use the key described by `~/.talaria/keystore.properties` (or the file
`TALARIA_KEYSTORE_PROPERTIES` names): `storeFile`, `storePassword`, `keyAlias`, `keyPassword`. Keep
that key out of the repo and backed up: Android only installs an update signed with the same key.
Without it the build is signed with the shared debug key, fine for trying it on your own phone but
not for an APK you hand out (anyone can sign an "update" with that key).

Building your own: pushes reach only APKs built with the Firebase project the relay holds the key
of. A fork with its own `google-services.json` deploys its own relay (`relay/README.md`) and its
Hermes servers set `TALARIA_RELAY_URL` to it.

## Releasing

A release is one version for every platform, published as two GitHub releases on the same commit:
`desktop-v<version>` (Windows and Linux files) and `android-v<version>` (the APK, marked latest).
The in-app updates look for those tags. `release.sh` makes one from the MiniPC (CachyOS), which builds
Linux itself and has the Windows PC build Windows and Android over SSH:

```sh
bash release.sh bump 0.4.13        # version + Android versionCode, committed and pushed
bash release.sh build              # all five files into target/release/<version>/
bash release.sh publish NEW.md     # tags, pushes them, creates both releases
```

`NEW.md` holds the "New in <version>" bullets, in words for people using the app. The script adds
the standard install text around them. The PC needs to be on, with its checkout clean. Its sshd is
key-only, accepts connections from the MiniPC alone, and runs Git Bash as its shell. The header of
`release.sh` lists its settings.

On Android the settings live in the app's private storage, and plain `http://` backends are
allowed (`usesCleartextTraffic`). On a narrow screen the chat list and the chat take the whole
screen in turn: open a chat from the list, and go back with the toolbar's back button or the
system Back gesture. Long-press a chat to rename or archive it, and a message to copy, edit,
rewind or fork it.

Notifications are pushes from Hermes through Firebase Cloud Messaging, so they arrive even when
Talaria is closed or the phone restarted, and nothing of Talaria runs in the background (no
persistent notification, no battery exemption). The permission is asked at first launch (Android
13+). Hermes sends them with the plugin in `hermes-plugin/talaria`:

- a finished reply in a Talaria chat (`post_llm_call` hook, sessions whose launch label is in
  `TALARIA_PUSH_PLATFORMS`, default `tui` — the label the app creates its chats with; Hermes 1.0
  reports those turns as platform `local`), and an approval or question waiting
  (`on_session_prompt`); tapping opens the chat;
- scheduled tasks with `deliver: talaria`; tapping opens the run.

Server setup, nothing to configure: `hermes plugins install fpanizza1/talaria-hermes-plugin --enable`
(the public copy of that folder), and Hermes loads it without a restart. Settings › Notifications
has a button that writes this request into a chat for Hermes to do itself.

The app registers itself with its Hermes (`POST /api/plugins/talaria/register`, behind
Hermes' own auth): a random install id, its FCM token and an AES-256 key it made. Each push is
sealed with that phone's key and sent through the Talaria relay (`relay/`, a Cloudflare Worker that
holds the only Firebase credential) to that phone's token; the relay and Google see only ciphertext,
and the app drops anything that doesn't open with its key. `TALARIA_RELAY_URL` points a Hermes at a
relay of your own (see `relay/README.md`).

`src/android.rs` takes a tapped notification from the Kotlin side over JNI (`rune-notify` has no
Android backend).

Android emulator images with the gfxstream guest Vulkan driver (API 36) crash inside that driver
on Rune's first frame, Rune's own `android-hello` included; use a real device.

## Layout

| File | What |
| --- | --- |
| `src/update.rs` | Update check (GitHub releases tagged `desktop-v*` / `android-v*`), download and install; `TalariaUpdate.kt` installs on Android |
| `src/files.rs` | Inline `MEDIA:<path>` parsing, file-type icons, and streaming downloads to Downloads (`TalariaFiles.kt` on Android) |
| `src/net.rs` | One thread owning the `/api/ws` JSON-RPC socket: auth, heartbeat, reconnect |
| `src/hermes.rs` | Sessions, transcripts and the protocol (`session.list/resume/create`, `prompt.submit`, events, approvals; edits are a truncating `prompt.submit`, rewinds `session.undo` per turn, forks `session.branch`) |
| `src/lib.rs` | The UI (rune-kit `SplitView`, virtualised `Sidebar`, `Markdown`, `TextArea`) and `run()`; `src/main.rs` calls it on desktop |
| `android/` | `AndroidManifest.xml` and `build.sh`, which packages the APK |
| `linux/` | The pacman package (`PKGBUILD`, launcher entry) and `build.sh`, which builds it |
| `windows/` | The Inno Setup script and `build.sh`, which builds the installer |
| `tear/` | [Tear](https://github.com/anomalyco/tear) models of `src/hermes.rs` against a fake backend: `npx -p @anomaly/tear tear test tear/Cargo.toml --runs 500` |
| `hermes-plugin/talaria` | The Hermes plugin: push hooks, the `talaria` platform, and the app's registration API |
| `relay/` | The push relay (Cloudflare Worker): forwards sealed pushes to FCM |
| `src/demo.rs` | Headless scenes fed with fake backend frames |
| `assets/` | The pixel-art icon, drawn pixel by pixel in `make_icon.py` (which rebuilds every size) |
| `examples/probe.rs` | Drives the real client code against a live backend, no window |

## Checking it

```sh
cargo run -- --snap target/demo.png --scene demo      # also: grouped, settings, search, rename, cron, models, idle, list, draft, edit, rewind, menu, fork, ask, table, slash, update, updating
cargo run --example probe -- http://127.0.0.1:9120 <token | pw:user:pass> [--search WORD] [--write]
```

The probe is read-only unless `--write`, which renames a chat and renames it back, then archives
and restores it. It never sends prompts or touches scheduled tasks.

Rune is pinned to one `dev` revision in `Cargo.toml`. When bumping it, update every
`[patch.crates-io]` line to the same rev (copy the list from Rune's root `Cargo.toml`).

## License

[MIT](LICENSE). The Hermes plugin is also published on its own at
[fpanizza1/talaria-hermes-plugin](https://github.com/fpanizza1/talaria-hermes-plugin).
