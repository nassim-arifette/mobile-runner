#!/bin/sh
# Invoked only for an explicitly low-memory x86Sim session. The executable
# and all its arguments are positional, including paths with spaces.
# Keep glibc from retaining whole temporary framebuffers between requests.
case ${GLIBC_TUNABLES-} in
    *glibc.malloc.mmap_threshold=*) ;;
    *) if [ -z "${MALLOC_MMAP_THRESHOLD_+x}" ]; then export MALLOC_MMAP_THRESHOLD_=262144; fi ;;
esac

# Opt in only for dedicated simulator groups testing small foreground apps.
# Preserve explicit Linux settings, including an empty service exclusion list.
if [ "${MOBILE_X86SIM_DENSITY-0}" = 1 ]; then
    export X86SIM_JETSAM_IDLE="${X86SIM_JETSAM_IDLE-15}"
    export X86SIM_JETSAM_IDLE_HOT="${X86SIM_JETSAM_IDLE_HOT-90}"
    export X86SIM_JETSAM_DIRTY_IDLE="${X86SIM_JETSAM_DIRTY_IDLE-45}"
    export X86SIM_JETSAM_UISVC="${X86SIM_JETSAM_UISVC-20}"
    export X86SIM_JETSAM_APP="${X86SIM_JETSAM_APP-20}"
    export X86SIM_JETSAM_LAST="${X86SIM_JETSAM_LAST-30}"
    export X86SIM_OS_LOG="${X86SIM_OS_LOG-off}"
    export SIMFB_HZ="${SIMFB_HZ-24}"
    export X86SIM_A64_FILETRIM="${X86SIM_A64_FILETRIM-12}"
    export X86SIM_A64_FILETRIM_SETTLE="${X86SIM_A64_FILETRIM_SETTLE-64}"
    export X86SIM_A64_AOT_HUGE="${X86SIM_A64_AOT_HUGE-0}"
    export X86SIM_A64_AOT_LIVE="${X86SIM_A64_AOT_LIVE-0}"
    export X86SIM_A64_AOT_SHARE="${X86SIM_A64_AOT_SHARE-1}"
    export A64_GLIBC_TUNABLES_EXTRA="${A64_GLIBC_TUNABLES_EXTRA-glibc.malloc.mmap_threshold=262144}"
    export X86SIM_ASSISTANTD="${X86SIM_ASSISTANTD-dictation}"
    export A64_DROP="${A64_DROP-com.apple.corespeechd com.apple.campo}"
fi

# A running KSM scanner still needs the process to opt in. The flag passes
# through exec to the launcher and its children. Never change host settings.
if [ "${X86SIM_KSM:-1}" = 1 ] && [ -x /usr/bin/python3 ] &&
    [ -r /sys/kernel/mm/ksm/run ] && read -r run < /sys/kernel/mm/ksm/run && [ "$run" = 1 ]; then
    exec /usr/bin/python3 -I -S -c '
import os, sys
try:
    import ctypes
    # PR_SET_MEMORY_MERGE on Linux x86-64. An unsupported kernel can refuse.
    ctypes.CDLL(None).prctl(67, 1, 0, 0, 0)
except (ImportError, AttributeError, OSError):
    pass
os.execvp(sys.argv[1], sys.argv[1:])
' "$@"
fi
exec "$@"
