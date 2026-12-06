#!/usr/bin/env bash
# Build a signed Talaria APK without Gradle (adapted from Rune's scripts/android-run.sh, which only
# runs on Linux/macOS hosts; this one also runs in Git Bash on Windows).
#
#   bash android/build.sh                      # arm64 phone, release build
#   bash android/build.sh --abi x86_64         # x86_64 emulator
#   bash android/build.sh --debug              # unoptimised, faster to build
#   bash android/build.sh --install            # also adb install + launch
#
# Needs: the Android SDK (ANDROID_HOME, else the default Android Studio location) with an NDK,
# a platform and build-tools; a JDK (keytool, java; Android Studio's bundled one is found);
# kotlinc (KOTLIN_HOME, PATH or %LOCALAPPDATA%\kotlinc); python; and the Rust target:
#   rustup target add aarch64-linux-android x86_64-linux-android
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ABI="arm64-v8a"
PROFILE="release"
INSTALL=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --abi) shift; ABI="$1" ;;
    --debug) PROFILE="debug" ;;
    --install) INSTALL=1 ;;
    -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

case "$ABI" in
  arm64-v8a) TARGET="aarch64-linux-android" ;;
  x86_64) TARGET="x86_64-linux-android" ;;
  *) echo "unsupported ABI: $ABI (arm64-v8a or x86_64)" >&2; exit 2 ;;
esac

case "$(uname -s)" in
  Linux) HOST="linux-x86_64"; EXE=""; CMD="" ;;
  Darwin) HOST="darwin-x86_64"; EXE=""; CMD="" ;;
  MINGW*|MSYS*|CYGWIN*) HOST="windows-x86_64"; EXE=".exe"; CMD=".cmd"
    : "${LOCALAPPDATA:=$USERPROFILE/AppData/Local}" ;;
  *) echo "unsupported host: $(uname -s)" >&2; exit 1 ;;
esac

newest() { { ls -1d "$@" 2>/dev/null || true; } | sort -V | tail -n 1; }

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
if [ -z "$SDK" ]; then
  for c in "${LOCALAPPDATA:-}/Android/Sdk" "$HOME/Library/Android/sdk" "$HOME/Android/Sdk"; do
    [ -d "$c" ] && { SDK="$c"; break; }
  done
fi
[ -d "$SDK" ] || { echo "Android SDK not found: set ANDROID_HOME" >&2; exit 1; }
NDK="${ANDROID_NDK_HOME:-$(newest "$SDK"/ndk/*)}"
BUILD_TOOLS="$(newest "$SDK"/build-tools/*)"
ANDROID_JAR="$(newest "$SDK"/platforms/android-*)/android.jar"
NDK_BIN="$NDK/toolchains/llvm/prebuilt/$HOST/bin"
CC_PATH="$NDK_BIN/${TARGET}26-clang$CMD"
[ -f "$CC_PATH" ] || { echo "NDK clang not found: $CC_PATH" >&2; exit 1; }
[ -f "$ANDROID_JAR" ] || { echo "no SDK platform under $SDK/platforms" >&2; exit 1; }
BT() { "$BUILD_TOOLS/$1$2" "${@:3}"; }  # BT <tool> <suffix> args...

# A JDK: JAVA_HOME, else Android Studio's bundled one, else PATH.
if [ -z "${JAVA_HOME:-}" ]; then
  for c in "/c/Program Files/Android/Android Studio/jbr" "/Applications/Android Studio.app/Contents/jbr/Contents/Home"; do
    [ -d "$c" ] && { export JAVA_HOME="$c"; break; }
  done
fi
[ -n "${JAVA_HOME:-}" ] && export PATH="$JAVA_HOME/bin:$PATH"

KOTLIN_HOME="${KOTLIN_HOME:-}"
if [ -z "$KOTLIN_HOME" ]; then
  if command -v kotlinc >/dev/null; then KOTLIN_HOME="$(cd "$(dirname "$(command -v kotlinc)")/.." && pwd)"
  elif [ -d "${LOCALAPPDATA:-/nonexistent}/kotlinc" ]; then KOTLIN_HOME="$LOCALAPPDATA/kotlinc"
  else echo "kotlinc not found: install it or set KOTLIN_HOME" >&2; exit 1; fi
fi
KOTLINC="$KOTLIN_HOME/bin/kotlinc"; [ -n "$CMD" ] && KOTLINC="$KOTLINC.bat"
KOTLIN_STDLIB="$(newest "$KOTLIN_HOME"/lib/kotlin-stdlib.jar "$KOTLIN_HOME"/libexec/lib/kotlin-stdlib.jar)"
PY=""
for p in python3 python; do
  if command -v "$p" >/dev/null && "$p" -c "" 2>/dev/null; then PY="$(command -v "$p")"; break; fi
done
[ -n "$PY" ] || { echo "python not found" >&2; exit 1; }

TARGET_ENV="${TARGET//-/_}"
TARGET_UPPER="$(printf '%s' "$TARGET_ENV" | tr '[:lower:]' '[:upper:]')"
export "CC_${TARGET_ENV}=$CC_PATH"
export "CXX_${TARGET_ENV}=$NDK_BIN/${TARGET}26-clang++$CMD"
export "AR_${TARGET_ENV}=$NDK_BIN/llvm-ar$EXE"
export "CARGO_TARGET_${TARGET_UPPER}_LINKER=$CC_PATH"
export ANDROID_NDK_HOME="$NDK" ANDROID_NDK_ROOT="$NDK"

echo "==> Rust ($TARGET, $PROFILE)"
PROFILE_ARGS=(); [ "$PROFILE" = release ] && PROFILE_ARGS=(--release)
cargo rustc --manifest-path "$ROOT/Cargo.toml" --lib --crate-type cdylib --target "$TARGET" "${PROFILE_ARGS[@]}"
SO="$ROOT/target/$TARGET/$PROFILE/libtalaria.so"
[ -f "$SO" ] || { echo "missing $SO" >&2; exit 1; }
"$NDK_BIN/llvm-nm$EXE" -D --defined-only "$SO" | grep -q ' JNI_OnLoad$' || { echo "JNI_OnLoad not exported from $SO" >&2; exit 1; }

# Rune's Kotlin host (dev.rune.*), from the same Rune checkout Cargo resolved.
RUNE_DIR="$(cargo metadata --manifest-path "$ROOT/Cargo.toml" --format-version 1 --filter-platform "$TARGET" \
  | "$PY" -c 'import json,sys,os; m=json.load(sys.stdin); print(next(os.path.dirname(p["manifest_path"]) for p in m["packages"] if p["name"]=="rune"))')"
KT_DIR="$RUNE_DIR/android/src/main/java/dev/rune"

OUT="$ROOT/target/android/$ABI-$PROFILE"
rm -rf "$OUT"; mkdir -p "$OUT/dex"
# Strip a copy: stripping target/ in place would make cargo re-link next time.
"$NDK_BIN/llvm-strip$EXE" --strip-unneeded -o "$OUT/libtalaria.so" "$SO"
SO="$OUT/libtalaria.so"

echo "==> Kotlin host"
"$KOTLINC" -nowarn -cp "$ANDROID_JAR" -jvm-target 11 -d "$OUT/classes.jar" "$KT_DIR"/*.kt
# d8 warns at length about Kotlin metadata it can't rewrite in newer stdlibs (harmless: the
# metadata only matters to kotlinc), so its log is shown only when it fails.
BT d8 "${CMD:+.bat}" --release --lib "$ANDROID_JAR" --min-api 26 --output "$OUT/dex" "$OUT/classes.jar" "$KOTLIN_STDLIB" \
  > "$OUT/d8.log" 2>&1 || { cat "$OUT/d8.log" >&2; exit 1; }

echo "==> Packaging"
mkdir -p "$OUT/res-src/mipmap-xxxhdpi"
cp "$ROOT/assets/icon.png" "$OUT/res-src/mipmap-xxxhdpi/ic_launcher.png"
# (--dir: aapt2 on Windows reads the resource type from the path only with native separators.)
BT aapt2 "$EXE" compile --dir "$OUT/res-src" -o "$OUT/res.zip"
BT aapt2 "$EXE" link -I "$ANDROID_JAR" --manifest "$ROOT/android/AndroidManifest.xml" \
  -o "$OUT/unaligned.apk" "$OUT/res.zip"
# Add the dex and the library (stored, so zipalign -p page-aligns it and it can load in place).
"$PY" - "$OUT/unaligned.apk" "$OUT/dex/classes.dex" "$SO" "lib/$ABI/libtalaria.so" <<'EOF'
import sys, zipfile
apk, dex, so, so_name = sys.argv[1:]
with zipfile.ZipFile(apk, "a") as z:
    z.write(dex, "classes.dex", zipfile.ZIP_DEFLATED)
    z.write(so, so_name, zipfile.ZIP_STORED)
EOF
BT zipalign "$EXE" -f -p 4 "$OUT/unaligned.apk" "$OUT/aligned.apk"

# Sign with the standard debug key (made once), so reinstalls upgrade in place.
KEYSTORE="$HOME/.android/debug.keystore"
if [ ! -f "$KEYSTORE" ]; then
  mkdir -p "$HOME/.android"
  keytool -genkeypair -noprompt -keystore "$KEYSTORE" -storepass android -keypass android \
    -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US"
fi
APK="$ROOT/target/android/talaria-$ABI-$PROFILE.apk"
BT apksigner "${CMD:+.bat}" sign --ks "$KEYSTORE" --ks-pass pass:android --key-pass pass:android \
  --out "$APK" "$OUT/aligned.apk"
echo "==> Built $APK ($(du -h "$APK" | cut -f1))"

if [ "$INSTALL" -eq 1 ]; then
  ADB="$SDK/platform-tools/adb$EXE"
  "$ADB" install -r "$APK"
  "$ADB" shell am start -n "app.talaria/dev.rune.RuneActivity"
  echo "logs: $ADB logcat -s Rune"
fi
