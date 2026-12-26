#!/bin/sh
# Invoked only for an explicitly low-memory x86Sim session. The executable
# and all its arguments are positional, including paths with spaces.
# Keep glibc from retaining whole temporary framebuffers between requests.
case ${GLIBC_TUNABLES-} in
    *glibc.malloc.mmap_threshold=*) ;;
    *) if [ -z "${MALLOC_MMAP_THRESHOLD_+x}" ]; then export MALLOC_MMAP_THRESHOLD_=262144; fi ;;
esac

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
