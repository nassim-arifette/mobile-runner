#!/usr/bin/env bash
# Entered by pool.sh inside the launcher's own transient scope. Configure
# the parent so sibling phone scopes can freeze independently.
set -euo pipefail
if [[ $# != 5 || ! $1 =~ ^[1-9][0-9]{0,5}$ || ! $2 =~ ^[1-9][0-9]{0,5}$ ||
      ! $3 =~ ^(0|[1-9][0-9]{0,5})$ || ! $4 =~ ^(0|[1-9][0-9]{0,2})$ ||
      $5 != /* || ! -x $5 ]] || (( $1 > $2 )); then
    echo "Expected the validated limits and absolute launcher path from pool.sh" >&2
    exit 2
fi
high=$1 max=$2 swap=$3 cores=$4 launcher=$5
slice=mobilerunner022.slice
path="/user.slice/user-$UID.slice/user@$UID.service/$slice"
IFS=: read -r hierarchy controllers current < /proc/self/cgroup
if [[ $hierarchy != 0 || -n $controllers || ${current%/*} != "$path" ||
      ${current##*/} != mobile-runner-x86sim-*.scope ]]; then
    echo "Expected the dedicated Mobile Runner cgroup v2 scope" >&2
    exit 1
fi
root="/sys/fs/cgroup$path"

matches_budget() {
    [[ $(<"$root/memory.high") == $((high * 1048576)) &&
       $(<"$root/memory.max") == $((max * 1048576)) &&
       $(<"$root/memory.swap.max") == $((swap * 1048576)) ]] || return 1
    local quota period
    if [[ -r $root/cpu.max ]]; then
        read -r quota period < "$root/cpu.max"
        if [[ $quota != max ]]; then
            (( cores && quota == period * cores ))
            return
        fi
    fi
    (( cores == 0 ))
}

if ! matches_budget; then
    # A second launcher can join an existing budget but cannot shrink
    # or raise the limits under an active device.
    units=("$root"/*/)
    if (( ${#units[@]} != 1 )) || [[ ${units[0]} != "/sys/fs/cgroup$current/" ]]; then
        echo "Stop other Mobile Runner scopes before changing the pool budget" >&2
        exit 1
    fi
    cpu=""
    if (( cores )); then cpu="${cores}00%"; fi
    systemctl --user set-property --runtime "$slice" "MemoryHigh=${high}M" \
        "MemoryMax=${max}M" "MemorySwapMax=${swap}M" "CPUQuota=$cpu" >&2
    matches_budget || { echo "The user manager did not apply the requested pool limits" >&2; exit 1; }
fi
exec "$launcher" mcp
