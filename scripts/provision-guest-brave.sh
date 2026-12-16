#!/usr/bin/env bash
set -euo pipefail

# Provision official Brave Browser APT repository and install `brave-browser`
# inside the isolated Ubuntu Desktop guest over authenticated SSH.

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

if ! command -v brave-browser >/dev/null 2>&1; then
  sudo apt-get update -qq
  sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends curl gnupg ca-certificates
  sudo install -d -m 0755 /usr/share/keyrings
  sudo curl -fsSLo /usr/share/keyrings/brave-browser-archive-keyring.gpg \
    https://brave-browser-apt-release.s3.brave.com/brave-browser-archive-keyring.gpg
  echo "deb [signed-by=/usr/share/keyrings/brave-browser-archive-keyring.gpg] https://brave-browser-apt-release.s3.brave.com/ stable main" \
    | sudo tee /etc/apt/sources.list.d/brave-browser-release.list >/dev/null
  sudo apt-get update -qq
  sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends brave-browser
fi

which brave-browser
brave-browser --version
EOF
