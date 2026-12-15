#!/usr/bin/env bash
# One-time privileged setup for RUSTED AI's isolated guest TAP interface,
# host-side nftables default-deny egress firewall, and narrow sudoers rule.
#
# Run with sudo as the local administrator:
#   sudo bash scripts/setup-host-tap-and-firewall.sh
set -euo pipefail

if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
    echo "Please run as root: sudo bash $0" >&2
    exit 1
fi

HOST_USER="${SUDO_USER:-ashwathraj}"
TAP_IF="${RUSTED_TAP_IF:-rustedtap0}"
HOST_CIDR="${RUSTED_HOST_CIDR:-169.254.42.1/30}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# 1. Create private TAP interface owned by the unprivileged RUSTED AI user.
if ! ip link show "$TAP_IF" >/dev/null 2>&1; then
    ip tuntap add dev "$TAP_IF" mode tap user "$HOST_USER"
fi
ip addr replace "$HOST_CIDR" dev "$TAP_IF"
ip link set "$TAP_IF" up

# 2. Install the narrow egress helper binary.
install -o root -g root -m 0755 "$SCRIPT_DIR/rusted-ai-egress-ctl" /usr/local/sbin/rusted-ai-egress-ctl

# 3. Grant non-interactive sudo access strictly for /usr/local/sbin/rusted-ai-egress-ctl.
cat >/etc/sudoers.d/rusted-ai-egress <<EOF
$HOST_USER ALL=(root) NOPASSWD: /usr/local/sbin/rusted-ai-egress-ctl deny, /usr/local/sbin/rusted-ai-egress-ctl allow, /usr/local/sbin/rusted-ai-egress-ctl status
EOF
chmod 0440 /etc/sudoers.d/rusted-ai-egress
visudo -cf /etc/sudoers.d/rusted-ai-egress

# 4. Enforce default-denied guest egress immediately.
/usr/local/sbin/rusted-ai-egress-ctl deny

echo "RUSTED AI host TAP ($TAP_IF -> $HOST_CIDR) and default-deny nftables firewall ready."
