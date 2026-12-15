#!/usr/bin/env bash
# Assemble a debug APK without Gradle: aapt2 + zip + zipalign + apksigner.
# The app has no Java sources, so Gradle only adds a wrapper around these tools.
set -euo pipefail
cd "$(dirname "$0")/.."

ANDROID_HOME=${ANDROID_HOME:?set ANDROID_HOME to an installed Android SDK}
API=${API:-35}
BUILD_TOOLS=${BUILD_TOOLS:-$ANDROID_HOME/build-tools/35.0.0}
JAR="$ANDROID_HOME/platforms/android-$API/android.jar"
OUT=${OUT:-target/android}
ABIS=${ABIS:-"arm64-v8a x86_64"}
VERSION_CODE=${VERSION_CODE:-1}
VERSION_NAME=${VERSION_NAME:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}
# RELEASE=1 drops android:debuggable and signs with the release key.
RELEASE=${RELEASE:-0}

[ -x "$BUILD_TOOLS/aapt2" ] || { echo "missing $BUILD_TOOLS/aapt2" >&2; exit 1; }
[ -f "$JAR" ] || { echo "missing $JAR (install platforms;android-$API)" >&2; exit 1; }

if [ -z "${ANDROID_NDK_HOME:-}" ]; then
  ANDROID_NDK_HOME=$(ls -d "$ANDROID_HOME"/ndk/* 2>/dev/null | sort -V | tail -1)
fi
export ANDROID_NDK_HOME
[ -n "$ANDROID_NDK_HOME" ] || { echo "no NDK under $ANDROID_HOME/ndk" >&2; exit 1; }

mkdir -p "$OUT"
# Stale ABIs from an earlier run would otherwise be packaged too.
rm -rf "$OUT/jniLibs"
echo "==> cargo ndk ($ABIS)"
targets=()
for abi in $ABIS; do targets+=(-t "$abi"); done
cargo ndk "${targets[@]}" -o "$OUT/jniLibs" build --release -p ascode-android

echo "==> aapt2"
rm -rf "$OUT/res" "$OUT/apk" "$OUT/lib"
mkdir -p "$OUT/res" "$OUT/apk"
# Gradle injects the package name from `namespace`; aapt2 wants it in the manifest.
if [ "$RELEASE" = 1 ]; then
  sed -e 's|<manifest |<manifest package="dev.ascode" |' android/app/src/main/AndroidManifest.xml > "$OUT/AndroidManifest.xml"
else
  sed -e 's|<manifest |<manifest package="dev.ascode" |' -e 's|<application|<application android:debuggable="true"|' android/app/src/main/AndroidManifest.xml > "$OUT/AndroidManifest.xml"
fi
"$BUILD_TOOLS/aapt2" compile --dir android/app/src/main/res -o "$OUT/res/resources.zip"
"$BUILD_TOOLS/aapt2" link -o "$OUT/apk/unsigned.apk" -I "$JAR" \
  --manifest "$OUT/AndroidManifest.xml" \
  "$OUT/res/resources.zip" \
  --min-sdk-version 26 --target-sdk-version "$API" \
  --version-code "$VERSION_CODE" --version-name "$VERSION_NAME"

echo "==> package native libraries"
mkdir -p "$OUT/lib"
cp -r "$OUT/jniLibs/." "$OUT/lib/"
(cd "$OUT" && zip -q -0 -r apk/unsigned.apk lib)

echo "==> align and sign"
"$BUILD_TOOLS/zipalign" -f -p 4 "$OUT/apk/unsigned.apk" "$OUT/apk/aligned.apk"
if [ "$RELEASE" = 1 ]; then
  : "${KEYSTORE:?set KEYSTORE to the release keystore for RELEASE=1}"
  : "${KEY_ALIAS:?set KEY_ALIAS}"
  : "${STORE_PASSWORD:?set STORE_PASSWORD}"
  : "${KEY_PASSWORD:?set KEY_PASSWORD}"
  APK="$OUT/ascode-$VERSION_NAME.apk"
  "$BUILD_TOOLS/apksigner" sign --ks "$KEYSTORE" --ks-key-alias "$KEY_ALIAS" \
    --ks-pass "pass:$STORE_PASSWORD" --key-pass "pass:$KEY_PASSWORD" \
    --out "$APK" "$OUT/apk/aligned.apk"
else
  KEYSTORE="$OUT/debug.keystore"
  if [ ! -f "$KEYSTORE" ]; then
    keytool -genkeypair -keystore "$KEYSTORE" -storepass android -keypass android \
      -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 \
      -dname "CN=Android Debug,O=Android,C=US" >/dev/null 2>&1
  fi
  APK="$OUT/ascode-debug.apk"
  "$BUILD_TOOLS/apksigner" sign --ks "$KEYSTORE" --ks-pass pass:android --key-pass pass:android \
    --out "$APK" "$OUT/apk/aligned.apk"
fi
"$BUILD_TOOLS/apksigner" verify --print-certs "$APK" | head -4
echo "APK: $APK"
