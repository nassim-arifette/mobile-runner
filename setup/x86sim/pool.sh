#!/usr/bin/env bash
# By default, wrap only low-memory MCP sessions in a single scope.
# --scopes uses the patched 0.22.0, 0.22.1 or 0.23.0 launcher for independently
# pausable devices and places every MCP process under the same slice.
set -euo pipefail
scopes=0
if [[ ${1-} == --scopes ]]; then scopes=1; shift; fi
if (( $# < 4 )); then
    echo "Usage: pool.sh [--scopes] HIGH_MIB MAX_MIB SWAP_MIB LAUNCHER [ARGS...]" >&2
    exit 2
fi
high=$1 max=$2 swap=$3 launcher=$4
shift 4
if [[ $launcher != /* || ! -x $launcher || ! -f $launcher ]]; then
    echo "Expected an absolute path to the executable x86Sim launcher" >&2
    exit 2
fi
if (( scopes )); then
    dir=${launcher%/*}
    if [[ ${launcher##*/} != x86sim || ! -x $dir/bin/x86sim ||
          ! -r $dir/usr/share/x86sim/VERSION ||
          ! $(<"$dir/usr/share/x86sim/VERSION") =~ ^0\.(22\.[01]|23\.0)$ ]] ||
       ! LC_ALL=C grep -aFq 'mobilerunner022.slice' "$dir/bin/x86sim"; then
        echo "Use the staged Mobile Runner 0.22.0, 0.22.1 or 0.23.0 launcher for separate scopes" >&2
        exit 2
    fi
    export X86SIM_MOBILE_RUNNER_POOL=1
fi
if [[ $# != 1 || ${1-} != mcp || ( $scopes == 0 && -z ${X86SIM_MEM_HIGH-} ) ]]; then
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
if (( scopes )); then
    [[ ${X86SIM_IO_MAX-} != 0 ]] || { echo "A separate phone scope requires nonzero X86SIM_IO_MAX" >&2; exit 2; }
    here=$(cd -- "$(dirname -- "$0")" && pwd -P)
    # Keep the WSL caller attached to its original session while the
    # worker joins the user slice. A scope alone can outlive that session.
    systemd-run --user --scope --quiet --collect --unit="mobile-runner-x86sim-$$" \
        --slice=mobilerunner022.slice -p TimeoutStopSec=5s -- /bin/bash "$here/slice.sh" \
        "$high" "$max" "$swap" "${MOBILE_X86SIM_POOL_CORES:-0}" "$launcher"
    exit $?
fi
# A scope keeps stdin and stdout on the original pipes. The user manager
# reclaims the cgroup when its last member exits. Never fall back to an
# unlimited boot if the host cannot create the requested scope.
exec systemd-run --user --scope --quiet --collect --unit="mobile-runner-x86sim-$$" --slice=app.slice \
    -p "MemoryHigh=${high}M" -p "MemoryMax=${max}M" -p "MemorySwapMax=${swap}M" \
    -p TimeoutStopSec=5s "${options[@]}" -- "$launcher" "$@"
