#!/usr/bin/env bash
# Verify both fixtures before starting an emulator or building WebDriverAgent.
set -euo pipefail
cd "$(dirname "$0")/.."
bash tests/counter/build.sh
bash android-ui/build.sh
for apk in artifacts/counter.apk artifacts/mobile-runner-ui.apk; do
    if [[ ! -s "$apk" ]]; then
        echo "Missing or empty Android test APK: $apk" >&2
        exit 1
    fi
done
