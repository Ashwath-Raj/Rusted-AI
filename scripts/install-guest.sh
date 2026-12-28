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
for cmd in busctl xdotool xclip xprop xrandr gio netplan prlimit bwrap gsettings dbus-run-session git make; do
    command -v "$cmd" >/dev/null || die "Install the missing guest command $cmd"
done
for exe in rusted-guest-agent rusted-display-observer rusted-controls; do
    [[ -s $exe ]] || die "Missing guest executable $exe"
done
ssh-keygen -lf host.pub
if id rusted >/dev/null 2>&1; then
    [[ $(id -u rusted) != 0 && $(getent passwd rusted | cut -d: -f6) == /home/rusted ]] ||
        die 'Expected a dedicated unprivileged account with home /home/rusted'
    if id -nG rusted | grep -qwE 'sudo|admin|docker|lxd|disk|root|libvirt|incus-admin'; then
        die 'Use a different administrator. The rusted user must be unprivileged.'
    fi
else
    adduser --disabled-password --gecos '' rusted
fi
# This check also covers accounts named individually in sudoers.
if runuser -u rusted -- sudo -n -l >/dev/null 2>&1; then
    die 'Remove sudo access from the dedicated rusted account before setup.'
fi
runuser -u rusted -- dbus-run-session -- gsettings set org.gnome.desktop.interface toolkit-accessibility true

# Newer Ubuntu installations restrict unprivileged user namespaces. Test
# bubblewrap as the actual guest user before provisioning a named profile.
# Do not disable the restriction or change the system /usr/bin/bwrap profile.
probe=(/usr/bin/bwrap --unshare-all --ro-bind /usr /usr --symlink usr/lib /lib
       --symlink usr/lib64 /lib64 /usr/bin/true)
profile=/etc/apparmor.d/rusted-project-bwrap
if ! runuser -u rusted -- "${probe[@]}" 2>/dev/null || [[ -f $profile ]]; then
    [[ -x /usr/bin/aa-exec && -x /usr/sbin/apparmor_parser ]] ||
        die 'Bubblewrap requires a working user namespace or the guest apparmor package.'
    tmp=$(mktemp)
    trap 'rm -f -- "$tmp"' EXIT
    cat >"$tmp" <<'PROFILE'
abi <abi/4.0>,
include <tunables/global>

profile rusted-project-bwrap flags=(attach_disconnected,mediate_deleted) {
  userns,
  capability,
  network,
  signal,
  ptrace,
  mount,
  umount,
  pivot_root,
  /{,**} rwlkm,
  /usr/bin/bwrap ix,
  /** pix -> &rusted-project-bwrap//&rusted-build,
}
profile rusted-build flags=(attach_disconnected,mediate_deleted) {
  deny capability,
  deny userns,
  network,
  signal,
  /{,**} rwlkm,
  /** pix -> &rusted-build,
}
PROFILE
    if [[ -e $profile || -L $profile ]]; then
        if [[ -L $profile ]] || ! cmp -s "$tmp" "$profile"; then
            die 'Review the existing guest AppArmor profile before replacing it.'
        fi
    else
        install -m644 "$tmp" "$profile"
    fi
    apparmor_parser -r -W "$profile"
    runuser -u rusted -- /usr/bin/aa-exec -p rusted-project-bwrap -- "${probe[@]}" ||
        die 'The isolated guest command probe failed. Keep the agent stopped.'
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
