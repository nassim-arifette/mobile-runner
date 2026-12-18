#!/usr/bin/env bash
# Same UIKit source as the Xcode simulator example, different toolchain.
set -euo pipefail
cd "$(dirname "$0")/../.."
app="$PWD/artifacts/isim/counter.app"
src="$PWD/tests/counter-ios"
mkdir -p "$app"
cp "$src/Info.plist" "$app/Info.plist"
"${MOBILE_ISIM_BIN:-isim}" cc -fmodules -framework UIKit -framework Foundation "$src/main.m" -o "$app/counter"
echo "Built $app for isim"
