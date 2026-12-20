#!/usr/bin/env bash
# Offline build for disposable Android emulators. Every build gets a new test key.
set -euo pipefail
case ${1:-} in
    ui|browser) app=$1 ;;
    *) echo "Use ui or browser as the APK target." >&2; exit 1 ;;
esac
root=$(cd "$(dirname "$0")/.." && pwd)
src="$root/android-$app"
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
output="$root/artifacts/mobile-runner-$app.apk"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
cd "$tmp"
mkdir classes generated
# macOS Bash 3.2 treats an empty array as unset under nounset. Keep the
# required flags in the same array so a resource-free APK always builds.
package=(package -f -M "$src/AndroidManifest.xml" -I "$platform" -F base.apk)
if [[ -d "$src/res" ]]; then package+=(-S "$src/res" -J generated); fi
"$tools/aapt" "${package[@]}"
# javac needs the SDK's lambda bootstrap signatures before D8 desugars callbacks.
javac -encoding UTF-8 -source 8 -target 8 -bootclasspath "$tools/core-lambda-stubs.jar:$platform" \
    -sourcepath generated -d classes "$src"/*.java
# Include nested classes and any referenced resource IDs.
jar cf classes.jar -C classes .
"$tools/d8" --min-api 26 --lib "$platform" --output . classes.jar
jar uf base.apk classes.dex
"$tools/zipalign" 4 base.apk aligned.apk
keytool -genkeypair -keystore test.jks -alias test -keyalg RSA -keysize 2048 -validity 30 \
    -storepass android -keypass android -dname CN=Test
"$tools/apksigner" sign --ks test.jks --ks-pass pass:android --out signed.apk aligned.apk
"$tools/apksigner" verify signed.apk
mkdir -p "$(dirname "$output")"
cp signed.apk "$output"
echo "Built $output"
