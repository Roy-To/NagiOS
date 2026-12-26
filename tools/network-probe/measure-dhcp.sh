#!/usr/bin/env bash
# Run as root in a fresh net and mount namespace on a disposable Ubuntu runner.
set -euo pipefail
client=$1
root=$2
mkdir -m 700 "$root"
cd "$root"
# The inherited sysfs mount can describe the outer network namespace.
interfaces=$(ip -o link show)
[[ "$interfaces" != *$'\n'* && "$interfaces" =~ ^[0-9]+:[[:space:]]lo: ]]
test "$(readlink /proc/self/ns/mnt)" != "$(readlink /proc/1/ns/mnt)"
mount --make-rprivate /
ip link set lo up
ip link add probe0 type veth peer name peer0
ip address add 192.0.2.1/24 dev peer0
ip link set peer0 up
ip link set probe0 up

server=
service=
bus=
cleanup() {
    for pid in "$service" "$bus" "$server"; do
        [[ -z "$pid" ]] || kill "$pid" 2>/dev/null || true
    done
    for pid in "$service" "$bus" "$server"; do
        [[ -z "$pid" ]] || wait "$pid" 2>/dev/null || true
    done
}
trap cleanup EXIT
dnsmasq --keep-in-foreground --conf-file=/dev/null --port=0 --bind-interfaces \
    --interface=peer0 --dhcp-range=192.0.2.10,192.0.2.10,255.255.255.0,10m \
    --dhcp-option=3 --dhcp-option=6 --dhcp-leasefile="$root/leases" >server.log 2>&1 &
server=$!
sleep 0.3
kill -0 "$server"

cat > lease.sh <<'SCRIPT'
#!/bin/sh
set -eu
case "$1" in
    bound|renew) ip address replace "$ip/24" dev "$interface" ;;
esac
SCRIPT
chmod 700 lease.sh

if [[ "$client" == NetworkManager ]]; then
    # Separate daemon state, profiles, bus, and resolver from the runner.
    test -d /run/NetworkManager
    test -d /var/lib/NetworkManager
    mount -t tmpfs -o mode=0755 tmpfs /run/NetworkManager
    mount -t tmpfs -o mode=0755 tmpfs /var/lib/NetworkManager
    mount -t tmpfs -o mode=0755 tmpfs /etc/NetworkManager
    mkdir -m 700 /etc/NetworkManager/system-connections
    cat > /etc/NetworkManager/NetworkManager.conf <<'CONFIG'
[main]
plugins=keyfile
dhcp=internal
dns=none
rc-manager=unmanaged
no-auto-default=*
auth-polkit=false
[keyfile]
unmanaged-devices=interface-name:peer0
[connectivity]
enabled=false
CONFIG
    cat > /etc/NetworkManager/system-connections/probe.nmconnection <<'PROFILE'
[connection]
id=probe
uuid=448fa6d4-9e47-4bdf-acfd-c861bfe9b005
type=ethernet
interface-name=probe0
autoconnect=true
[ipv4]
method=auto
never-default=true
ignore-auto-dns=true
[ipv6]
method=disabled
PROFILE
    chmod 600 /etc/NetworkManager/system-connections/probe.nmconnection
    export DBUS_SYSTEM_BUS_ADDRESS="unix:path=$root/bus"
    dbus-daemon --system --nofork --nopidfile --address="$DBUS_SYSTEM_BUS_ADDRESS" >bus.log 2>&1 &
    bus=$!
    for _ in {1..50}; do [[ ! -S "$root/bus" ]] || break; sleep 0.02; done
    test -S "$root/bus"
    started=$(date +%s%N)
    /usr/sbin/NetworkManager --no-daemon --pid-file "$root/nm.pid" >client.log 2>&1 &
else
    test "$client" = udhcpc
    started=$(date +%s%N)
    /usr/bin/busybox udhcpc -f -i probe0 -s "$root/lease.sh" >client.log 2>&1 &
fi
service=$!
for _ in {1..300}; do
    if ip -4 -o addr show dev probe0 | grep -Fq '192.0.2.10/24'; then
        obtained=$(date +%s%N)
        break
    fi
    kill -0 "$service"
    sleep 0.05
done
test -n "${obtained:-}"
sleep 5
kill -0 "$service"
ip -4 -o addr show dev probe0 | grep -Fq '192.0.2.10/24'
args=()
if [[ -n "$bus" ]]; then args+=(--bus "$bus"); fi
python3 -B "$(dirname -- "$0")/dhcp_metrics.py" "$service" "$(((obtained - started) / 1000000))" "${args[@]}"
