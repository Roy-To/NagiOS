#!/usr/bin/env bash
set -euo pipefail

# Cargo has already built the test. Run it without a route to the internet.
run_isolated() {
    sudo unshare --net bash -euc '
    ip link set lo up
    user=$1
    certificates=$2
    scenario=$3
    frame=$4
    shift 4
    environment=(env -u NAGI_SERVO_TEST_CA -u NAGI_SERVO_TEST_CERT -u NAGI_SERVO_TEST_KEY -u NAGI_SERVO_TEST_SCENARIO -u NAGI_SERVO_TEST_FRAME)
    if [[ -n "$certificates" ]]; then
        ca="$certificates/ca.pem"
        cert="$certificates/server.pem"
        case "$scenario" in
            untrusted) ca="$certificates/other-ca.pem" ;;
            expired) cert="$certificates/expired.pem" ;;
        esac
        environment+=(
            NAGI_SERVO_TEST_CA="$ca"
            NAGI_SERVO_TEST_CERT="$cert"
            NAGI_SERVO_TEST_KEY="$certificates/server.key"
            NAGI_SERVO_TEST_SCENARIO="$scenario"
        )
    fi
    if [[ -n "$frame" ]]; then
        environment+=(NAGI_SERVO_TEST_FRAME="$frame")
    fi
    exec runuser -u "$user" -- "${environment[@]}" LIBGL_ALWAYS_SOFTWARE=1 xvfb-run -a "$@"
' _ "$(id -un)" "$@"
}

run_isolated "" "" "" "$@"
if [[ ${1##*/} != nagi_servo_embed_probe-* ]]; then
    exit 0
fi

# Servo and its TCP provider have process-wide state. Start a fresh test
# process for HTTPS, with normal certificate and hostname verification.
umask 077
certificates=$(mktemp -d)
trap 'rm -rf -- "$certificates"' EXIT
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj '/CN=Servo broker fixture CA' \
    -keyout "$certificates/ca.key" -out "$certificates/ca.pem" \
    -addext 'basicConstraints=critical,CA:TRUE' 2>"$certificates/cert.log" ||
    { cat "$certificates/cert.log" >&2; exit 1; }
openssl req -new -newkey rsa:2048 -nodes -subj '/CN=Servo broker fixture' \
    -keyout "$certificates/server.key" -out "$certificates/server.csr" 2>>"$certificates/cert.log" ||
    { cat "$certificates/cert.log" >&2; exit 1; }
printf '%s\n' 'subjectAltName=DNS:nagi-servo-probe.invalid' 'extendedKeyUsage=serverAuth' \
    >"$certificates/server.ext"
openssl x509 -req -days 1 -in "$certificates/server.csr" -CA "$certificates/ca.pem" \
    -CAkey "$certificates/ca.key" -set_serial 1 -extfile "$certificates/server.ext" \
    -out "$certificates/server.pem" 2>>"$certificates/cert.log" ||
    { cat "$certificates/cert.log" >&2; exit 1; }
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj '/CN=Other Servo fixture CA' \
    -keyout "$certificates/other-ca.key" -out "$certificates/other-ca.pem" \
    -addext 'basicConstraints=critical,CA:TRUE' 2>>"$certificates/cert.log" ||
    { cat "$certificates/cert.log" >&2; exit 1; }

# openssl ca supports explicit validity dates on the Ubuntu runner.
touch "$certificates/index"
printf '%s\n' 02 >"$certificates/serial"
cat >"$certificates/expired.conf" <<EOF
[ca]
default_ca = fixture
[fixture]
database = $certificates/index
new_certs_dir = $certificates
serial = $certificates/serial
default_md = sha256
policy = names
x509_extensions = leaf
[names]
commonName = supplied
[leaf]
subjectAltName = DNS:nagi-servo-probe.invalid
extendedKeyUsage = serverAuth
EOF
openssl ca -config "$certificates/expired.conf" -batch -notext \
    -startdate 20200101000000Z -enddate 20200102000000Z \
    -cert "$certificates/ca.pem" -keyfile "$certificates/ca.key" \
    -in "$certificates/server.csr" -out "$certificates/expired.pem" \
    2>>"$certificates/cert.log" || { cat "$certificates/cert.log" >&2; exit 1; }
for scenario in trusted wrong-name untrusted expired; do
    printf 'Running Servo embed fixture over broker-supplied HTTPS (%s)\n' "$scenario"
    frame=""
    if [[ "$scenario" == trusted ]]; then
        frame=${NAGI_SERVO_TEST_FRAME:-}
    fi
    run_isolated "$certificates" "$scenario" "$frame" "$@"
done
