#!/usr/bin/env bash
# Run once from the mounted RUSTEDKIT disc as the guest administrator.
set -euo pipefail
umask 077
die() { echo "$*" >&2; exit 1; }
[[ ${1:-} == --dedicated-guest && $EUID == 0 ]] ||
    die 'Only inside the dedicated VM: sudo bash install-guest.sh --dedicated-guest'
cd -- "$(dirname -- "$0")"
[[ -f host.pub && $(systemd-detect-virt --vm) =~ ^(kvm|qemu)$ ]] ||
    die 'Use the generated setup disc inside a dedicated QEMU guest.'
[[ -x /usr/sbin/lightdm && -f /usr/share/xsessions/xfce.desktop ]] ||
    die 'Use Xubuntu with LightDM and an Xfce X11 session.'
[[ -x /usr/sbin/sshd && -s /etc/ssh/ssh_host_ed25519_key.pub ]] ||
    die 'Install openssh-server in this guest first.'
for cmd in busctl xdotool xclip xprop xrandr gio netplan; do
    command -v "$cmd" >/dev/null || die "Install the missing guest command $cmd"
done
for exe in rusted-guest-agent rusted-display-observer rusted-controls; do
    [[ -s $exe ]] || die "Missing guest executable $exe"
done
ssh-keygen -lf host.pub
if id rusted >/dev/null 2>&1; then
    [[ $(id -u rusted) != 0 && $(getent passwd rusted | cut -d: -f6) == /home/rusted ]] ||
        die 'Expected a dedicated unprivileged account with home /home/rusted'
    if id -nG rusted | grep -qwE 'sudo|admin|docker|lxd|disk|root'; then
        die 'Use a different administrator. The rusted user must be unprivileged.'
    fi
else
    adduser --disabled-password --gecos '' rusted
fi
install -m755 rusted-guest-agent rusted-display-observer rusted-controls /usr/local/bin/
# Never follow a guest user's home directory links with root privileges.
# shellcheck disable=SC2016
{ printf 'restrict '; cat host.pub; } | runuser -u rusted -- bash -ec '
    umask 077
    cd /home/rusted
    mkdir -p workspace .ssh
    chmod 700 .ssh
    read -r key
    if ! grep -Fqx -- "$key" .ssh/authorized_keys 2>/dev/null; then
        printf "%s\n" "$key" >>.ssh/authorized_keys
    fi
    chmod 600 .ssh/authorized_keys
'
mkdir -p /etc/lightdm/lightdm.conf.d
cat >/etc/lightdm/lightdm.conf.d/90-rusted-guest.conf <<'CONF'
[Seat:*]
autologin-user=rusted
autologin-user-timeout=0
user-session=xfce
CONF
# Only enable the static profile on the next boot with the private TAP.
cat >/etc/netplan/90-rusted-guest.yaml <<'NET'
network:
  version: 2
  ethernets:
    rusted-private:
      match:
        driver: virtio_net
      renderer: networkd
      dhcp4: false
      dhcp6: false
      accept-ra: false
      link-local: []
      optional: true
      addresses: [169.254.42.2/30]
      routes:
        - to: default
          via: 169.254.42.1
          on-link: true
      nameservers:
        addresses: [1.1.1.1, 9.9.9.9]
NET
chmod 600 /etc/netplan/90-rusted-guest.yaml
netplan generate
systemctl enable systemd-networkd ssh
if [[ -f /run/systemd/resolve/resolv.conf ]]; then
    ln -sfn /run/systemd/resolve/resolv.conf /etc/resolv.conf
fi
printf '\nCopy this public host key from the guest console. Shut down the VM afterwards.\n'
cat /etc/ssh/ssh_host_ed25519_key.pub
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
