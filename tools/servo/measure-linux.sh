#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 2 || $(uname -sm) != 'Linux x86_64' ]]; then
    echo "usage on x86-64 Linux: $0 SERVO_BINARY NEW_REPORT_DIRECTORY" >&2
    exit 2
fi

binary=$(realpath -- "$1")
[[ -x "$binary" ]]
mkdir -- "$2"
report=$(realpath -- "$2")
tools_dir=$(cd -- "$(dirname -- "$0")" && pwd -P)
page="$tools_dir/probe.html"

uname -a >"$report/uname.txt"
lscpu >"$report/cpu.txt"
grep '^MemTotal:' /proc/meminfo >"$report/memory.txt"
sha256sum "$binary" "$page" >"$report/inputs.sha256"
stat --printf='executable_bytes=%s\n' "$binary" >"$report/size.txt"
readelf -W -h -l -d "$binary" >"$report/elf.txt"
if grep -Eq '(^[[:space:]]+INTERP[[:space:]]|\(NEEDED\))' "$report/elf.txt"; then
    echo 'elf_has_interpreter_or_shared_dependencies=true' >>"$report/size.txt"
else
    echo 'elf_has_interpreter_or_shared_dependencies=false' >>"$report/size.txt"
fi

# The bundled build embeds Servo resources. A caller-supplied resource
# directory records the exact separate tree if there is one.
if [[ -n ${SERVO_RESOURCE_DIR:-} ]]; then
    (
        cd -- "$SERVO_RESOURCE_DIR"
        find . -type f -print0 | sort -z | xargs -0 -r sha256sum
        find . -type f -printf '%s\n' | awk '{ size += $1 } END { printf "resource_bytes=%d\n", size }' >&2
    ) >"$report/resources.sha256" 2>>"$report/size.txt"
fi

# Measure without strace to avoid charging syscall tracing to the baseline.
# -x exits after detecting stable output. The interval includes startup,
# stable rendering, PNG write and exit, so it is not first paint.
export LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe
mkdir -- "$report/config" "$report/cache"
export XDG_CONFIG_HOME="$report/config" XDG_CACHE_HOME="$report/cache"
/usr/bin/time -o "$report/time.txt" -f 'stable_output_and_exit_seconds=%e\npeak_rss_kib=%M' \
    timeout 120 "$binary" -z -x -f --window-size 1024x768 -o "$report/frame.png" "$page" \
    >"$report/servo.log" 2>&1
test -s "$report/frame.png"
sha256sum "$report/frame.png" >"$report/frame.sha256"

# A separate identical offline run records process creation and the selected
# current policy calls. This is observation only. The Nagi filter is unchanged.
mkdir -- "$report/trace-config" "$report/trace-cache"
XDG_CONFIG_HOME="$report/trace-config" XDG_CACHE_HOME="$report/trace-cache" \
    timeout 120 strace -f -qq -o "$report/trace.txt" \
    -e trace=clone,clone3,fork,vfork,sendmsg,sendmmsg,io_uring_setup,io_uring_enter,io_uring_register,pidfd_getfd \
    "$binary" -z -x -f --window-size 1024x768 -o "$report/trace-frame.png" "$page" \
    >"$report/trace-servo.log" 2>&1
test -s "$report/trace-frame.png"
