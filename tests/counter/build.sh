#!/usr/bin/env bash
# Build the offline counter fixture using only a JDK, zip and an Android SDK.
set -euo pipefail
cd "$(dirname "$0")/../.."
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:?Set ANDROID_HOME to your SDK directory}}
tools="$sdk/build-tools/${BUILD_TOOLS:-34.0.0}"
api=${COMPILE_SDK:-24}
[[ "$api" =~ ^[0-9]+$ ]] || { echo "COMPILE_SDK must be an API number" >&2; exit 1; }
platform="$sdk/platforms/android-$api/android.jar"
[[ -f "$platform" && -x "$tools/d8" ]] || {
    echo 'Set BUILD_TOOLS and COMPILE_SDK to installed SDK versions.' >&2
    exit 1
}
mkdir -p artifacts
output="$PWD/artifacts/counter.apk"
src="$PWD/tests/counter"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
java -m jdk.compiler/com.sun.tools.javac.Main -source 8 -target 8 -bootclasspath "$platform" -d . "$src/MainActivity.java"
"$tools/d8" --min-api 21 --lib "$platform" --output . org/example/mobilercounter/MainActivity.class
# Use the selected SDK as the target so a legacy-target warning won't hide
# the counter when testing a modern image. Keep the source manifest intact.
sed "s/targetSdkVersion=\"24\"/targetSdkVersion=\"$api\"/" "$src/AndroidManifest.xml" > AndroidManifest.xml
"$tools/aapt" package -f -M AndroidManifest.xml -I "$platform" -F base.apk
zip -q base.apk classes.dex
"$tools/zipalign" 4 base.apk aligned.apk
# The signing key is disposable. Only install this app on fresh test devices.
keytool -genkeypair -keystore test.jks -alias test -keyalg RSA -keysize 2048 -validity 30 \
    -storepass android -keypass android -dname CN=Test
"$tools/apksigner" sign --ks test.jks --ks-pass pass:android --out counter.apk aligned.apk
"$tools/apksigner" verify counter.apk
cp counter.apk "$output"
echo "Built $output"
