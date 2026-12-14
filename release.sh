#!/usr/bin/env bash
# Makes a Talaria release from the MiniPC (CachyOS), in four steps:
#
#   bash release.sh bump 0.4.13          # version in Cargo.toml, Cargo.lock and Android (versionCode + 1),
#                                        # committed as "0.4.13 (desktop and Android)" and pushed
#   bash release.sh build                # Linux here; Windows and Android on the Windows PC over SSH
#   (write what's new, see below)
#   bash release.sh publish NEW.md       # tags desktop-v<version> and android-v<version>, GitHub releases
#
# NEW.md holds only the "New in <version>" bullets (Markdown list, user-facing wording). The install
# text around them is the standard one below. If Android's list differs, pass a second file:
#   bash release.sh publish desktop-new.md android-new.md
#
# The Windows PC builds from its own checkout, which `build` fast-forwards to this commit, so the
# commit must be on GitHub first (`bump` pushes it). Settings, with their defaults:
#   TALARIA_WIN_HOST=fedee@192.168.68.115   # key-only sshd, open to the MiniPC alone, Git Bash as its shell
#   TALARIA_WIN_REPO=C:/Users/fedee/Documents/hermes_rust
# The PC holds the Android signing key (~/.talaria) and android/google-services.json; Inno Setup,
# Rust (MSVC + aarch64-linux-android), the Android SDK/NDK and Android Studio's JDK are installed there.
# Files land in target/release/<version>/.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"
WIN_HOST="${TALARIA_WIN_HOST:-fedee@192.168.68.115}"
WIN_REPO="${TALARIA_WIN_REPO:-C:/Users/fedee/Documents/hermes_rust}"

version() { sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1; }
die() { echo "release.sh: $*" >&2; exit 1; }
clean_tree() { git diff --quiet HEAD -- || die "uncommitted changes to tracked files: commit or stash them first"; }

cmd_bump() {
  local new="${1:-}"
  [[ "$new" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "usage: release.sh bump X.Y.Z"
  clean_tree
  git pull --ff-only -q
  local old; old="$(version)"
  [ "$old" != "$new" ] || die "already at $new"
  sed -i "0,/^version = \"$old\"/s//version = \"$new\"/" Cargo.toml
  # Cargo.lock: only the talaria entry.
  sed -i "/^name = \"talaria\"\$/{n;s/^version = \"$old\"/version = \"$new\"/}" Cargo.lock
  local code; code="$(sed -n 's/.*versionCode = \([0-9]*\).*/\1/p' android/build.gradle.kts)"
  sed -i "s/versionCode = $code/versionCode = $((code + 1))/; s/versionName = \"$old\"/versionName = \"$new\"/" android/build.gradle.kts
  git diff --stat
  [ "$(git diff --numstat | wc -l)" = 3 ] || die "expected Cargo.toml, Cargo.lock and android/build.gradle.kts to change; check git diff"
  git commit -q -am "$new (desktop and Android)"
  git push -q origin HEAD:main
  echo "==> $old -> $new (versionCode $((code + 1))), committed and pushed: $(git log --oneline -1)"
}

cmd_build() {
  clean_tree
  local v sha out
  v="$(version)"; sha="$(git rev-parse HEAD)"
  git fetch -q origin
  git merge-base --is-ancestor "$sha" origin/main || die "HEAD $sha is not on GitHub's main: push it first"
  out="target/release/$v"; mkdir -p "$out"

  echo "==> Windows PC ($WIN_HOST): checkout $sha"
  ssh -n -o BatchMode=yes -o ConnectTimeout=10 "$WIN_HOST" true \
    || die "can't reach $WIN_HOST over SSH (is the PC on and awake?)"
  # sshd's default shell there is Git Bash. The checkout must be clean (untracked files are fine)
  # and only ever fast-forwards.
  ssh -n -o BatchMode=yes "$WIN_HOST" "set -e; cd '$WIN_REPO'
    git diff --quiet HEAD -- || { echo 'PC checkout has uncommitted changes' >&2; exit 1; }
    git fetch -q origin; git merge --ff-only -q $sha
    [ \"\$(git rev-parse HEAD)\" = $sha ] || { echo 'PC checkout is not at $sha (local commits?)' >&2; exit 1; }"

  # Windows and Android run there while Linux builds here.
  echo "==> Windows and Android builds on the PC (log: $out/pc-build.log)"
  ssh -n -o BatchMode=yes "$WIN_HOST" "set -e; cd '$WIN_REPO'; bash windows/build.sh; bash android/build.sh" \
    >"$out/pc-build.log" 2>&1 &
  local pc=$!

  echo "==> Linux build here"
  bash linux/build.sh
  cp "target/linux/talaria-$v-linux-x64" "target/linux/talaria-$v-linux-x64.pkg.tar.zst" "$out/"

  echo "==> Waiting for the PC"
  wait "$pc" || { tail -30 "$out/pc-build.log" >&2; die "the PC build failed (full log: $out/pc-build.log)"; }
  tail -3 "$out/pc-build.log"
  scp -q -o BatchMode=yes \
    "$WIN_HOST:/$WIN_REPO/target/windows/talaria-$v-windows-x64-setup.exe" \
    "$WIN_HOST:/$WIN_REPO/target/windows/talaria-$v-windows-x64.exe" "$out/"
  scp -q -o BatchMode=yes "$WIN_HOST:/$WIN_REPO/target/android/talaria-arm64-v8a-release.apk" \
    "$out/talaria-$v-android-arm64.apk"
  # The PC keeps a versioned copy too, as its own builds always have.
  ssh -n -o BatchMode=yes "$WIN_HOST" "cd '$WIN_REPO' && cp target/android/talaria-arm64-v8a-release.apk target/android/talaria-$v-android-arm64.apk"
  echo "==> Built $v at $(git log --oneline -1):"
  ls -l "$out" | grep talaria-
}

desktop_notes() {
  local v="$1" new="$2"
  cat <<EOF
Talaria for Windows (x64) and Linux (x64: CachyOS, Arch).

**Install on Windows:** on 0.4.2 or later, Talaria offers this update itself: press **Update** on the card above the Settings button in the sidebar. Otherwise download \`talaria-$v-windows-x64-setup.exe\` and run it (no admin rights needed; it upgrades an earlier install in place and keeps your settings), or run \`talaria-$v-windows-x64.exe\`, the same program as a single file.

**Install on CachyOS / Arch:** download \`talaria-$v-linux-x64.pkg.tar.zst\` and run \`sudo pacman -U talaria-$v-linux-x64.pkg.tar.zst\`; Talaria then appears in the app launcher (\`sudo pacman -R talaria\` removes it). It needs glibc $GLIBC or later, so update the system first (\`sudo pacman -Syu\`) if pacman refuses. \`talaria-$v-linux-x64\` is the same program as a single file (\`chmod +x\` it first). Later updates install from the app's **Update** button: the package asks for your password, the single file replaces itself.

**New in $v**
$(cat "$new")

Settings are saved in \`%APPDATA%\\talaria\\config.json\` (Linux: \`~/.config/talaria/config.json\`) and are kept when you uninstall. Windows may show a SmartScreen warning because the installer isn't code-signed: choose *More info › Run anyway*.

Talaria is an unofficial client; it is not affiliated with Nous Research.
EOF
}

android_notes() {
  local v="$1" new="$2"
  cat <<EOF
Talaria for Android (arm64 phones, Android 8.0+).

**Install:** on 0.4.2 or later, Talaria offers this update itself: tap **Update** on the card at the bottom of the chat list. Otherwise download \`talaria-$v-android-arm64.apk\` on the phone and open it; it installs over the previous version and keeps your settings.

**New in $v**
$(cat "$new")

Talaria is an unofficial client; it is not affiliated with Nous Research.
EOF
}

cmd_publish() {
  local new_desktop="${1:-}" new_android="${2:-${1:-}}"
  [ -f "$new_desktop" ] && [ -f "$new_android" ] || die "usage: release.sh publish NEW.md [ANDROID-NEW.md]"
  clean_tree
  local v out sha
  v="$(version)"; out="target/release/$v"; sha="$(git rev-parse HEAD)"
  local desktop_files=("$out/talaria-$v-windows-x64-setup.exe" "$out/talaria-$v-windows-x64.exe"
                       "$out/talaria-$v-linux-x64" "$out/talaria-$v-linux-x64.pkg.tar.zst")
  local apk="$out/talaria-$v-android-arm64.apk"
  for f in "${desktop_files[@]}" "$apk"; do [ -f "$f" ] || die "missing $f: run release.sh build"; done
  git fetch -q origin
  git merge-base --is-ancestor "$sha" origin/main || die "HEAD $sha is not on GitHub's main: push it first"
  for t in "desktop-v$v" "android-v$v"; do
    git ls-remote --exit-code --tags origin "refs/tags/$t" >/dev/null && die "$t already exists on GitHub"
  done
  GLIBC="$(objdump -T "$out/talaria-$v-linux-x64" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1 | sed s/GLIBC_//)"

  local notes; notes="$(mktemp -d)"; trap 'rm -rf "$notes"' RETURN
  desktop_notes "$v" "$new_desktop" >"$notes/desktop.md"
  android_notes "$v" "$new_android" >"$notes/android.md"

  git tag "desktop-v$v" "$sha"; git tag "android-v$v" "$sha"
  git push -q origin "desktop-v$v" "android-v$v"
  gh release create "desktop-v$v" --title "Talaria Desktop $v" --notes-file "$notes/desktop.md" "${desktop_files[@]}"
  # Android last, marked latest, as every release so far.
  gh release create "android-v$v" --title "Talaria Android $v" --latest --notes-file "$notes/android.md" "$apk"
  gh release list -L 2
}

case "${1:-}" in
  bump) shift; cmd_bump "$@" ;;
  build) shift; cmd_build "$@" ;;
  publish) shift; cmd_publish "$@" ;;
  *) sed -n '2,23p' "$0"; exit 2 ;;
esac
