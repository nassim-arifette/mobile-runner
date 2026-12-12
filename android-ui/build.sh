#!/usr/bin/env bash
# Offline build for disposable Android emulators. Every build gets a new test key.
set -euo pipefail
src=$(cd "$(dirname "$0")" && pwd)
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:?Set ANDROID_HOME to your Android SDK}}
sdk=$(cd "$sdk" && pwd)
if [[ -n ${JAVA_HOME:-} ]]; then
    export PATH="$JAVA_HOME/bin:$PATH"
fi
tools="$sdk/build-tools/${BUILD_TOOLS:-35.0.1}"
platform="$sdk/platforms/android-${COMPILE_SDK:-35}/android.jar"
[[ -f "$platform" && -x "$tools/d8" && -x "$tools/apksigner" ]] || {
    echo "Set BUILD_TOOLS and COMPILE_SDK to installed SDK versions." >&2
    exit 1
}
output="$src/../artifacts/mobile-runner-ui.apk"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
cd "$tmp"
mkdir classes
javac -encoding UTF-8 -source 8 -target 8 -bootclasspath "$platform" -d classes "$src/Reader.java"
# Include nested classes as well as Reader itself.
jar cf classes.jar -C classes .
"$tools/d8" --min-api 26 --lib "$platform" --output . classes.jar
"$tools/aapt" package -f -M "$src/AndroidManifest.xml" -I "$platform" -F base.apk
jar uf base.apk classes.dex
"$tools/zipalign" 4 base.apk aligned.apk
keytool -genkeypair -keystore test.jks -alias test -keyalg RSA -keysize 2048 -validity 30 \
    -storepass android -keypass android -dname CN=Test
"$tools/apksigner" sign --ks test.jks --ks-pass pass:android --out reader.apk aligned.apk
"$tools/apksigner" verify reader.apk
mkdir -p "$(dirname "$output")"
cp reader.apk "$output"
echo "Built $output"
