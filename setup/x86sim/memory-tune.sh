#!/usr/bin/env bash
# Opt-in Linux / WSL2 memory tuning for x86Sim and parallel mobile sessions.
# Configures zram compressed swap, Kernel Samepage Merging (KSM), and zram-friendly
# VM parameters. Run `status` without root; `apply`, `ksm-boot`, `ksm-idle` need root.
set -euo pipefail

cmd=${1:-status}
shift || true

ksm_dir=/sys/kernel/mm/ksm

print_status() {
  echo "=== Memory ==="
  free -m
  echo
  echo "=== Swap ==="
  swapon --show || cat /proc/swaps
  if [[ -r /sys/block/zram0/mm_stat ]]; then
    read -r orig compr mem_used _ _ same_pages _ < /sys/block/zram0/mm_stat
    printf 'zram0: orig=%.1f MiB compr=%.1f MiB mem_used=%.1f MiB zero_pages=%s\n' \
      "$(awk "BEGIN {print $orig/1048576}")" \
      "$(awk "BEGIN {print $compr/1048576}")" \
      "$(awk "BEGIN {print $mem_used/1048576}")" \
      "${same_pages:-0}"
  fi
  echo
  echo "=== KSM ==="
  if [[ -d $ksm_dir ]]; then
    local run scan sleep sharing shared zero_pages advisor page_kb
    run=$(<"$ksm_dir/run")
    scan=$(<"$ksm_dir/pages_to_scan")
    sleep=$(<"$ksm_dir/sleep_millisecs")
    sharing=$(<"$ksm_dir/pages_sharing")
    shared=$(<"$ksm_dir/pages_shared")
    zero_pages=0
    [[ -r $ksm_dir/ksm_zero_pages ]] && zero_pages=$(<"$ksm_dir/ksm_zero_pages")
    advisor=none
    if [[ -r $ksm_dir/advisor_mode ]]; then
      advisor=$(sed -n 's/.*\[\([^]]*\)\].*/\1/p' "$ksm_dir/advisor_mode")
    fi
    page_kb=$(( $(getconf PAGESIZE) / 1024 ))
    printf 'run=%s advisor=%s pages_to_scan=%s sleep_ms=%s saved=%.1f MiB (shared=%s sharing=%s zero=%s)\n' \
      "$run" "${advisor:-none}" "$scan" "$sleep" \
      "$(awk "BEGIN {print (($sharing+$zero_pages)*$page_kb)/1024}")" "$shared" "$sharing" "$zero_pages"
  else
    echo "KSM unavailable in this kernel"
  fi
  echo
  echo "=== VM knobs ==="
  printf 'vm.swappiness=%s vm.page-cluster=%s vm.vfs_cache_pressure=%s vm.watermark_boost_factor=%s vm.watermark_scale_factor=%s\n' \
    "$(cat /proc/sys/vm/swappiness)" \
    "$(cat /proc/sys/vm/page-cluster)" \
    "$(cat /proc/sys/vm/vfs_cache_pressure)" \
    "$(cat /proc/sys/vm/watermark_boost_factor 2>/dev/null || echo N/A)" \
    "$(cat /proc/sys/vm/watermark_scale_factor 2>/dev/null || echo N/A)"
}

require_root() {
  if [[ ${EUID:-$(id -u)} -ne 0 ]]; then
    echo "Run with sudo: sudo bash $0 $cmd" >&2
    exit 1
  fi
}

setup_zram() {
  local percent=${ZRAM_PERCENT:-75}
  local disable_disk=0
  for arg in "$@"; do
    [[ $arg == "--zram-only" ]] && disable_disk=1
  done

  if ! swapon --show=NAME --noheadings 2>/dev/null | grep -Eq '^(/dev)?/zram0$'; then
    modprobe zram
    local total_kb size_bytes algo
    total_kb=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo)
    size_bytes=${ZRAM_BYTES:-$(( total_kb * 1024 * percent / 100 ))}
    if [[ -r /sys/block/zram0/comp_algorithm ]]; then
      if grep -qw zstd /sys/block/zram0/comp_algorithm; then
        algo=zstd
      elif grep -qw lz4 /sys/block/zram0/comp_algorithm; then
        algo=lz4
      else
        algo=lzo-rle
      fi
      echo "$algo" > /sys/block/zram0/comp_algorithm 2>/dev/null || true
    fi
    echo "$size_bytes" > /sys/block/zram0/disksize
    mkswap /dev/zram0 >/dev/null
    swapon -p 100 /dev/zram0
    echo "Configured /dev/zram0 ($(( size_bytes / 1048576 )) MiB, priority 100)"
  else
    echo "/dev/zram0 is already active"
  fi

  if (( disable_disk == 1 )); then
    while read -r dev _; do
      [[ -z $dev || $dev == "Filename" || $dev == /dev/zram* || $dev == /zram* ]] && continue
      swapoff "$dev" && echo "Disabled disk swap $dev"
    done < /proc/swaps
  fi

  # Single-page swap-in avoids 8-page readahead amplification on compressed RAM,
  # swappiness=100 balances anonymous compression against file cache eviction,
  # watermark_boost_factor=0 prevents premature reclaim stalls, and a higher
  # watermark_scale_factor wakes kswapd early in the background.
  sysctl -qw vm.page-cluster=0
  sysctl -qw vm.swappiness=100
  sysctl -qw vm.watermark_boost_factor=0 2>/dev/null || true
  sysctl -qw vm.watermark_scale_factor=125 2>/dev/null || true
  sysctl -qw vm.vfs_cache_pressure=125 2>/dev/null || true
  sysctl -qw vm.dirty_background_ratio=5 2>/dev/null || true
  sysctl -qw vm.dirty_ratio=15 2>/dev/null || true
}

setup_ksm() {
  local mode=${1:-auto}
  local pages=${2:-1000}
  if [[ ! -d $ksm_dir ]]; then
    echo "KSM unavailable in this kernel" >&2
    return 0
  fi
  echo 1 > "$ksm_dir/merge_across_nodes" 2>/dev/null || true
  # Map all-zero anonymous pages directly to the shared kernel zero page (no KSM
  # stable tree overhead and no max_page_sharing=256 cap).
  echo 1 > "$ksm_dir/use_zero_pages" 2>/dev/null || true
  echo 1 > "$ksm_dir/smart_scan" 2>/dev/null || true
  echo 20 > "$ksm_dir/sleep_millisecs"
  if [[ $mode == "auto" && -w $ksm_dir/advisor_mode ]]; then
    echo "${KSM_ADVISOR_TARGET_S:-200}" > "$ksm_dir/advisor_target_scan_time" 2>/dev/null || true
    echo "${KSM_ADVISOR_MAX_CPU:-25}" > "$ksm_dir/advisor_max_cpu" 2>/dev/null || true
    echo "${KSM_ADVISOR_MIN_PAGES:-500}" > "$ksm_dir/advisor_min_pages_to_scan" 2>/dev/null || true
    echo "${KSM_ADVISOR_MAX_PAGES:-30000}" > "$ksm_dir/advisor_max_pages_to_scan" 2>/dev/null || true
    echo scan-time > "$ksm_dir/advisor_mode" 2>/dev/null || true
    echo 1 > "$ksm_dir/run"
    echo "Enabled KSM (advisor=scan-time, max_cpu=${KSM_ADVISOR_MAX_CPU:-25}%, use_zero_pages=1)"
  else
    [[ -w $ksm_dir/advisor_mode ]] && echo none > "$ksm_dir/advisor_mode" 2>/dev/null || true
    echo "$pages" > "$ksm_dir/pages_to_scan"
    echo 1 > "$ksm_dir/run"
    echo "Enabled KSM (pages_to_scan=$pages, sleep_millisecs=20, use_zero_pages=1)"
  fi
}

print_wslconfig() {
  cat <<'EOF'
# Recommended %USERPROFILE%\.wslconfig for a 16 GiB Windows host running x86Sim + Android.
# After editing, run `wsl --shutdown` in PowerShell for changes to take effect.
[wsl2]
memory=6GB
swap=0

[experimental]
autoMemoryReclaim=gradual
sparseVhd=true
EOF
}

case "$cmd" in
  status)
    print_status
    ;;
  apply)
    require_root
    setup_zram "$@"
    setup_ksm auto
    print_status
    ;;
  ksm-boot)
    require_root
    setup_ksm manual "${KSM_BOOT_PAGES:-1000}"
    ;;
  ksm-idle)
    require_root
    setup_ksm manual "${KSM_IDLE_PAGES:-100}"
    ;;
  wslconfig)
    print_wslconfig
    ;;
  *)
    echo "Usage: bash $0 {status|apply [--zram-only]|ksm-boot|ksm-idle|wslconfig}" >&2
    exit 2
    ;;
esac
