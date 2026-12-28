#!/usr/bin/env bash
# Optional host administrator step. No VM should be using the TAP during setup.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
umask 077
die() { echo "$*" >&2; exit 1; }
[[ $EUID == 0 && ${SUDO_USER:-} =~ ^[a-z_][a-z0-9_-]*$ && $SUDO_USER != root ]] ||
    die 'Run as the operator with sudo bash scripts/setup-host-tap-and-firewall.sh'
[[ $(id -u "$SUDO_USER") == "$SUDO_UID" ]] || die 'Unexpected sudo identity'
src=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
helper=/usr/local/sbin/rusted-ai-egress-ctl
tap=rustedtap0
for cmd in ip nft visudo sysctl; do command -v "$cmd" >/dev/null || die "Install $cmd first"; done
if ip link show dev "$tap" >/dev/null 2>&1; then
    [[ -r /sys/class/net/$tap/owner && $(cat /sys/class/net/$tap/owner) == "$SUDO_UID" ]] ||
        die "Refusing to reuse another interface or user's $tap"
    [[ $(cat /sys/class/net/$tap/carrier 2>/dev/null || echo 0) != 1 ]] ||
        die 'This TAP is in use. Stop the guest first.'
else
    ip tuntap add dev "$tap" mode tap user "$SUDO_USER"
fi
rule=$(mktemp /etc/sudoers.d/.rusted-XXXXXXXX)
trap 'rm -f -- "$rule"' EXIT
printf '%s ALL=(root) NOPASSWD: %s deny, %s allow, %s status, %s lease, %s project-status\n' \
    "$SUDO_USER" "$helper" "$helper" "$helper" "$helper" "$helper" >"$rule"
chmod 0440 "$rule"
visudo -cf "$rule"
install -o root -g root -m0755 "$src/rusted-ai-egress-ctl" "$helper"
"$helper" deny
ip addr replace 169.254.42.1/30 dev "$tap"
ip link set "$tap" up
[[ $("$helper" project-status) == timed-deny ]] || die 'Unable to verify the timed firewall'
mv -T -- "$rule" /etc/sudoers.d/rusted-ai-egress
echo "Private TAP ready for $SUDO_USER. Guest forwarding is denied."
