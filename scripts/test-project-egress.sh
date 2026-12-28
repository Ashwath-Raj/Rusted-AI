#!/bin/sh
# SYS-009. This must run in a new disposable network namespace. The test
# joins two isolated endpoint namespaces. No link reaches the real host or WAN.
set -eu
cd "$(dirname "$0")"
exec unshare --user --map-root-user --net -- sh -eu <<'TEST'
test -z "$(ip route)"
test -z "$(ip -o link show type veth)"
unshare --net -- sleep 90 &
guest=$!
unshare --net -- sleep 90 &
peer=$!
cleanup() {
    kill "$guest" "$peer" 2>/dev/null || true
    wait "$guest" "$peer" 2>/dev/null || true
}
trap cleanup EXIT
for endpoint in "$guest" "$peer"; do
    n=0
    until test "$(readlink "/proc/$endpoint/ns/net")" != "$(readlink /proc/self/ns/net)"; do
        n=$((n+1))
        test "$n" -lt 100
        sleep .02
    done
done
client() { nsenter --target "$guest" --net -- "$@"; }
server() { nsenter --target "$peer" --net -- "$@"; }
ip link add rustedtap0 type veth peer name guest0
ip link set guest0 netns "$guest"
ip link add testnet0 type veth peer name peer0
ip link set peer0 netns "$peer"
ip addr add 169.254.42.1/30 dev rustedtap0
ip addr add 192.0.2.1/30 dev testnet0
ip link set rustedtap0 up
ip link set testnet0 up
client ip addr add 169.254.42.2/30 dev guest0
client ip link set guest0 up
client ip route add default via 169.254.42.1
server ip addr add 192.0.2.2/30 dev peer0
server ip addr add 172.16.60.1/32 dev peer0
server ip link set peer0 up
ip route add default via 192.0.2.2
probe() { client ping -4 -n -c 1 -W 1 "$1" >/dev/null; }
blocked() {
    if probe "$1"; then
        echo "Unexpected reply from $1" >&2
        exit 1
    else
        test "$?" = 1
    fi
}
ctl() { sh ./rusted-ai-egress-ctl "$@"; }
ctl deny
test "$(ctl status)" = deny
test "$(ctl project-status)" = timed-deny
blocked 192.0.2.2
for seconds in '' 0 -1 601 6000 3x 00 01 '5; allow'; do
    if printf '%s\n' "$seconds" | ctl lease; then
        echo 'An invalid duration was accepted' >&2
        exit 1
    fi
    test "$(ctl status)" = deny
done
printf '2\n' | ctl lease
test "$(ctl status)" = allow
test "$(ctl project-status)" = timed-allow
nft list set inet rusted_ai_egress lease | grep -q 'flags timeout'
probe 192.0.2.2
# Leave the lease unattended, as in a crash.
sleep 3
test "$(ctl status)" = deny
test "$(ctl project-status)" = timed-deny
blocked 192.0.2.2
printf '600\n' | ctl lease
test "$(ctl status)" = allow
test "$(ctl project-status)" = timed-allow
probe 192.0.2.2
blocked 172.16.60.1
blocked 169.254.42.1
probe 192.0.2.2
ctl deny
test "$(ctl status)" = deny
test "$(ctl project-status)" = timed-deny
blocked 192.0.2.2
ctl allow
test "$(ctl status)" = allow
if ctl project-status; then echo 'Unbounded forwarding accepted as timed' >&2; exit 1; fi
ctl deny
test "$(ctl project-status)" = timed-deny
blocked 192.0.2.2
echo 'Packet flow verified across isolated peers, including expiry, private destinations and revocation.'
TEST
