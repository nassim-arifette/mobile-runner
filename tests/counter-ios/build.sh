#!/usr/bin/env bash
# Offline UIKit fixture for the local iOS Simulator. Run with bash on macOS.
set -euo pipefail
cd "$(dirname "$0")/../.."
app="$PWD/artifacts/counter.app"
src="$PWD/tests/counter-ios"
sdk=$(xcrun --sdk iphonesimulator --show-sdk-path)
arch=$(uname -m)
mkdir -p "$app"
cp "$src/Info.plist" "$app/Info.plist"
plutil -lint "$app/Info.plist"
minimum=$(plutil -extract MinimumOSVersion raw -o - "$app/Info.plist")
xcrun --sdk iphonesimulator clang -target "$arch-apple-ios$minimum-simulator" \
    -isysroot "$sdk" -fobjc-arc -fmodules -framework UIKit \
    "$src/main.m" -o "$app/counter"
xcrun lipo "$app/counter" -verify_arch "$arch"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict "$app"
echo "Built $app ($arch)"
