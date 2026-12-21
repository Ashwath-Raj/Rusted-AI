#!/usr/bin/env bash
# All rule and TAP operations run inside a new, unprivileged network namespace.
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
[[ $EUID != 0 ]] || { echo 'Run as a regular user.' >&2; exit 1; }
unshare --user --map-root-user --net -- bash -euo pipefail <<'CHECK'
helper=scripts/rusted-ai-egress-ctl
ip tuntap add dev rustedtap0 mode tap user 0
ip addr add 169.254.42.1/30 dev rustedtap0
ip link set rustedtap0 up
nft add table inet unrelated
"$helper" deny
[[ $("$helper" status) == deny ]]
if "$helper" allow; then exit 1; fi
[[ $("$helper" status) == deny ]]
ip link add eth99 type dummy
ip link set eth99 up
ip route add default dev eth99
"$helper" allow
[[ $("$helper" status) == allow ]]
rules=$(nft list table inet rusted_ai_egress)
[[ $rules == *'oifname "eth99"'* && $rules == *'masquerade'* && $rules == *'iifname "rustedtap0" drop'* ]]
"$helper" deny
[[ $("$helper" status) == deny ]]
[[ $(nft list table inet rusted_ai_egress) != *masquerade* ]]
nft list table inet unrelated
echo 'Isolated firewall transitions passed'
CHECK
