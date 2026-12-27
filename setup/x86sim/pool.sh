#!/usr/bin/env bash
# Wrap a dedicated x86Sim launcher. Only low-memory device sessions
# carry the X86SIM_MEM_HIGH hint. Inventory and the CLI stay outside.
set -euo pipefail
if (( $# < 4 )); then
    echo "Usage: pool.sh HIGH_MIB MAX_MIB SWAP_MIB LAUNCHER [ARGS...]" >&2
    exit 2
fi
high=$1 max=$2 swap=$3 launcher=$4
shift 4
if [[ $launcher != /* || ! -x $launcher || ! -f $launcher ]]; then
    echo "Expected an absolute path to the executable x86Sim launcher" >&2
    exit 2
fi
if [[ $# != 1 || ${1-} != mcp || -z ${X86SIM_MEM_HIGH-} ]]; then
    exec "$launcher" "$@"
fi
if [[ ! $high =~ ^[1-9][0-9]{0,5}$ || ! $max =~ ^[1-9][0-9]{0,5}$ ||
      ! $swap =~ ^(0|[1-9][0-9]{0,5})$ ]] || (( high > max )); then
    echo "Expected whole MiB limits with 0 < high <= max and swap >= 0" >&2
    exit 2
fi
options=()
if [[ -n ${MOBILE_X86SIM_POOL_CORES-} ]]; then
    [[ $MOBILE_X86SIM_POOL_CORES =~ ^[1-9][0-9]{0,2}$ ]] || { echo "Invalid CPU count" >&2; exit 2; }
    options+=(-p "CPUQuota=${MOBILE_X86SIM_POOL_CORES}00%")
fi
# A scope keeps stdin and stdout on the original pipes. The user manager
# reclaims the cgroup when its last member exits. Never fall back to an
# unlimited boot if the host cannot create the requested scope.
exec systemd-run --user --scope --quiet --collect --unit="mobile-runner-x86sim-$$" --slice=app.slice \
    -p "MemoryHigh=${high}M" -p "MemoryMax=${max}M" -p "MemorySwapMax=${swap}M" \
    -p TimeoutStopSec=5s "${options[@]}" -- "$launcher" "$@"
