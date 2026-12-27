#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 2 || $(uname -sm) != 'Linux x86_64' ]]; then
    echo "usage on x86-64 Linux: $0 SERVO_BINARY NEW_REPORT_DIRECTORY" >&2
    exit 2
fi
# The workflow launches the server and Servo in one fresh network namespace.
# rtnetlink reports the calling namespace even when sysfs was inherited.
interfaces=$(ip -o link show)
if [[ "$interfaces" == *$'\n'* || ! "$interfaces" =~ ^[0-9]+:[[:space:]]lo: ]]; then
    echo 'local HTTPS probe requires a loopback-only network namespace' >&2
    exit 2
fi

binary=$(realpath -- "$1")
mkdir -m 700 -- "$2"
report=$(realpath -- "$2")
tools=$(cd -- "$(dirname -- "$0")" && pwd -P)

# The only extra root is generated in the job. Name and chain validation stay on.
umask 077
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj '/CN=Servo local fixture CA' \
    -keyout "$report/ca.key" -out "$report/ca.pem" \
    -addext 'basicConstraints=critical,CA:TRUE' >"$report/cert.log" 2>&1
openssl req -new -newkey rsa:2048 -nodes -subj '/CN=Servo local fixture' \
    -keyout "$report/server.key" -out "$report/server.csr" >>"$report/cert.log" 2>&1
printf '%s\n' 'subjectAltName=IP:127.0.0.1' 'extendedKeyUsage=serverAuth' >"$report/server.ext"
openssl x509 -req -days 1 -in "$report/server.csr" -CA "$report/ca.pem" \
    -CAkey "$report/ca.key" -set_serial 1 -extfile "$report/server.ext" \
    -out "$report/server.pem" >>"$report/cert.log" 2>&1

python3 -B "$tools/local_https.py" "$tools/probe.html" "$report/server.pem" \
    "$report/server.key" "$report/ready" >"$report/server.log" 2>&1 &
server=$!
cleanup() {
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
}
trap cleanup EXIT
for _ in {1..100}; do
    [[ ! -s "$report/ready" ]] || break
    kill -0 "$server"
    sleep 0.05
done
url=$(cat "$report/ready")
[[ "$url" =~ ^https://127\.0\.0\.1:[0-9]+/probe\.html$ ]]

export LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe
mkdir "$report/config" "$report/cache"
export XDG_CONFIG_HOME="$report/config" XDG_CACHE_HOME="$report/cache"
export SSL_CERT_FILE="$report/ca.pem"
unset HTTP_PROXY HTTPS_PROXY ALL_PROXY http_proxy https_proxy all_proxy
timeout 120 "$binary" -z -x -f --window-size 1024x768 -o "$report/file.png" \
    "$tools/probe.html" >"$report/file.log" 2>&1
timeout 120 "$binary" -z -x -f --window-size 1024x768 -o "$report/tls.png" \
    "$url" >"$report/servo.log" 2>&1
grep -F '"GET /probe.html HTTP/' "$report/server.log" | grep -E ' 200 -$'
cmp -s "$report/file.png" "$report/tls.png"
sha256sum "$tools/probe.html" "$report/file.png" "$report/tls.png"
