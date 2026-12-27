#!/bin/bash
# Runs as root on a new instabox machine: puts WinferOS's own disk image in place of the template's system.
#
#   instabox.sh <WinferOS version> <the image's address> <public SSH key>
#
# instabox takes no disk images, but its machines boot an ordinary systemd from /dev/vda with a kernel from
# outside. So the image's files go there, and of the template only what instabox itself needs stays: its
# guest agent, the units around it and what the machine is known by. The machine restarts at the end.
set -euo pipefail
VERSION="$1" URL="$2" KEY="$3"
new=/winfer-new raw=/data/winfer-os.raw mnt=/run/winfer-image

[ -x /usr/local/sbin/instabox-guest-agent ] && [ -d /data/home ] || { echo "this isn't an instabox machine as winfer knows them" >&2; exit 1; }
if grep -qx IMAGE_ID=winfer-os /etc/os-release; then echo "WinferOS is there already"; exit 0; fi

# --- The image's files ---

! mountpoint -q $mnt || umount $mnt
rm -rf $new $raw
mkdir -p $mnt $new
curl -fsSL --retry 3 "$URL" -o $raw || { echo "couldn't download WinferOS $VERSION's image" >&2; exit 1; }
# Where the second partition begins: its entry in the partition table (GPT). There are no device files for it here.
start="$(od -An -tu8 -j $((1024 + 128 + 32)) -N 8 $raw | tr -d ' ')"
mount -t xfs -o "ro,norecovery,loop,offset=$((start * 512))" $raw $mnt
grep -qx IMAGE_ID=winfer-os $mnt/etc/os-release
cp -a $mnt/. $new/
umount $mnt
rm $raw

# --- instabox's own ---

cd /
{
  find etc usr/local -xdev -path '*instabox*' \( -type f -o -type l \)
  # A machine made from a snapshot of this one gets others (instabox-identity). The gateway knows this one by them.
  ls etc/ssh/ssh_host_* etc/machine-id etc/hostname etc/hosts etc/fstab
  # (lib/instabox has settings and checks for tools of the template, all but this.)
} | grep -vE '^usr/local/(share|bin|lib)/|^etc/profile.d/|^etc/instabox/(claude-mcp|hermes|opencode|user-groups)' | sort -u > /run/winfer-keep
! [ -f usr/local/lib/instabox/data-init.d/data-owner ] || echo usr/local/lib/instabox/data-init.d/data-owner >> /run/winfer-keep
tar -cf - -T /run/winfer-keep "usr/lib/modules/$(uname -r)" | tar -xf - -C $new
grep -qw "$(hostname)" $new/etc/hosts || printf '127.0.1.1\t%s\n' "$(hostname)" >> $new/etc/hosts
mkdir -p $new/data
# The network is set up by the kernel, from its command line; nothing may ask for another address.
rm -f $new/etc/resolv.conf $new/etc/systemd/network/80-dhcp.network
cp -L etc/resolv.conf $new/etc/resolv.conf
# What there's no use for: that, other clouds' first start, a clock instabox sets, a disk that has no partitions
# to grow, and compressed swap, which its kernel doesn't have (there's a swap file instead).
off() { for u in "$@"; do find $new/etc/systemd/system -name "$u" -delete; ln -s /dev/null "$new/etc/systemd/system/$u"; done; }
off systemd-networkd.service systemd-networkd.socket systemd-resolved.service systemd-timesyncd.service systemd-repart.service \
  winfer-seed.service winfer-seed-vultr.service systemd-zram-setup@.service dev-zram0.swap
# The kernel comes from outside.
rm -rf $new/usr/lib/modules/*-amd64 $new/boot/* $new/initrd.img* $new/vmlinuz*
chroot $new /usr/local/sbin/instabox-user ensure agent >/dev/null
# Disks here have ext4: to check them, and to grow /data.
chroot $new sh -c 'export DEBIAN_FRONTEND=noninteractive LC_ALL=C.UTF-8; apt-get -qq update && apt-get -qq install -y e2fsprogs && apt-get clean' >/dev/null

# --- The user's folder ---

# As a new WinferOS machine has it, instead of the template's settings for other tools.
find /data/home -mindepth 1 -delete
cp -a $new/usr/local/lib/winfer-os/skel/. /data/home/
mkdir -p /data/home/.ssh
printf '%s\n' "$KEY" > /data/home/.ssh/authorized_keys
chown -R 1000:1000 /data/home
chmod 0700 /data/home/.ssh
chmod 0600 /data/home/.ssh/authorized_keys

# --- Changing over ---

# In one process that has all it needs loaded: for a moment there are no programs to run.
cat > /run/winfer-swap.py <<'EOF'
import os
stay = {"proc", "sys", "dev", "run", "tmp", "data", "lost+found", "winfer-new", "winfer-old"}
trigger = os.open("/proc/sysrq-trigger", os.O_WRONLY)
os.mkdir("/winfer-old")
for d in os.listdir("/"):
    if d not in stay:
        os.rename("/" + d, "/winfer-old/" + d)
for d in os.listdir("/winfer-new"):
    if d not in stay:
        os.rename("/winfer-new/" + d, "/" + d)
os.sync()
os.write(trigger, b"b")
EOF
# The old system goes at the next start.
cat > $new/etc/systemd/system/winfer-old.service <<'EOF'
[Unit]
Description=Take out what was here before WinferOS
ConditionPathExists=/winfer-old

[Service]
Type=oneshot
ExecStart=/usr/bin/rm -rf /winfer-old /winfer-new

[Install]
WantedBy=multi-user.target
EOF
mkdir -p $new/etc/systemd/system/multi-user.target.wants
ln -s ../winfer-old.service $new/etc/systemd/system/multi-user.target.wants/winfer-old.service
echo 1 > /proc/sys/kernel/sysrq
sync
# On its own, a moment after this login is over, which would take it along.
systemd-run -q --on-active=1 --timer-property=AccuracySec=100ms "$(readlink -f "$(command -v python3)")" /run/winfer-swap.py
echo "changing over to WinferOS $VERSION"
