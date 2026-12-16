#!/usr/bin/env bash
set -euo pipefail

# Provision persistent guest DNS (systemd-resolved direct upstream resolv.conf)
# and QEMU bidirectional clipboard support (spice-vdagent) over SSH.
#
# Why direct /run/systemd/resolve/resolv.conf instead of stub-resolv.conf:
# Netplan assigns 169.254.42.2/30 on enp0s1 (RFC 3927 link-local scope), which
# causes systemd-networkd to classify the link as "degraded" so systemd-resolved's
# stub responder (127.0.0.53) refuses outbound DNS with "Network is down".
# Pointing /etc/resolv.conf to /run/systemd/resolve/resolv.conf preserves
# persistent Netplan nameservers while avoiding stub routing failures.

KNOWN_HOSTS="${RUSTED_VM_KNOWN_HOSTS:-state/vm-runtime/known_hosts}"
SSH_KEY="${RUSTED_VM_SSH_KEY:-state/vm-runtime/id_ed25519}"
GUEST_HOST="${RUSTED_VM_GUEST_HOST:-169.254.42.2}"
GUEST_USER="${RUSTED_VM_GUEST_USER:-rusted}"

if [[ ! -f "$KNOWN_HOSTS" || ! -f "$SSH_KEY" ]]; then
  echo "Missing SSH verification files: KNOWN_HOSTS=$KNOWN_HOSTS SSH_KEY=$SSH_KEY" >&2
  exit 1
fi

ssh \
  -o BatchMode=yes \
  -o StrictHostKeyChecking=yes \
  -o UserKnownHostsFile="$KNOWN_HOSTS" \
  -i "$SSH_KEY" \
  "${GUEST_USER}@${GUEST_HOST}" \
  'bash -s' <<'EOF'
set -euo pipefail

sudo mkdir -p /etc/systemd/resolved.conf.d
sudo tee /etc/systemd/resolved.conf.d/rusted-dns.conf >/dev/null <<'DNSCONF'
[Resolve]
DNS=1.1.1.1 8.8.8.8
FallbackDNS=9.9.9.9
DNSCONF

if ! grep -qE '^127\.0\.1\.1[[:space:]]+rusted-ai-guest\b' /etc/hosts; then
  echo '127.0.1.1 rusted-ai-guest' | sudo tee -a /etc/hosts >/dev/null
fi

sudo systemctl enable --now systemd-resolved
sudo ln -sf /run/systemd/resolve/resolv.conf /etc/resolv.conf

if ! dpkg -s spice-vdagent >/dev/null 2>&1; then
  sudo apt-get update
  sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends spice-vdagent
fi

if [[ ! -e /dev/virtio-ports/com.redhat.spice.0 ]]; then
  echo "Warning: /dev/virtio-ports/com.redhat.spice.0 not present (boot QEMU with qemu-vdagent)" >&2
else
  sudo systemctl enable --now spice-vdagentd.socket || true
  sudo systemctl restart spice-vdagentd || true
fi

ip route
ls -la /etc/resolv.conf /dev/virtio-ports/
getent hosts duckduckgo.com
systemctl is-active spice-vdagentd || true
EOF
