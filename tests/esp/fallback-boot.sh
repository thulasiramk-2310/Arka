#!/bin/bash
# fallback-boot.sh OUT: boots, under OVMF with Secure Boot off, a disk laid out like an ArkaOS
# install next to Windows, to test the shipped "start Windows when /boot is gone" lines:
#   p1 ESP (fake Windows loader: the UEFI Shell running startup-microsoft.nsh), p2 MSR, p3 C:,
#   p5 arka-boot (ext4, grub2/grub.cfg = echo ARKA-BOOT-REACHED; halt), p6 arka-root (64 MiB, empty),
#   p7 arka-esp (FAT, EFI/fedora/{shimx64,grubx64,mmx64}.efi from Fedora 44 packages, bootupd's
#   stub grub.cfg, and bootuuid.cfg written by arka-install's with_fallback), p4 a data partition.
# Cases (each on a fresh copy of the disk): A intact, B boot+root deleted, C root only deleted,
# D with_fallback applied twice gives the same file. Needs: sgdisk, mke2fs, mkfs.fat, mtools,
# qemu with KVM, qemu-img, bsdtar, python3 (+ network for virt-firmware), cargo. The binaries come
# from `dnf download` in the podman machine (signature checked; the machine must be running),
# or from ARKA_EFI_BINS=DIR with usr/lib/efi and usr/lib/bootupd already extracted. Nothing
# downloaded is executed on the host. Kills only its own qemu, through `timeout`.
set -euo pipefail
out=${1:?usage: fallback-boot.sh OUT}
here=$(cd "$(dirname "$0")" && pwd)
repo=$here/../..
OVMF_CODE=${OVMF_CODE:-/home/Ram/arkaos/OVMF_CODE_4M_f42.qcow2}
OVMF_VARS=${OVMF_VARS:-/home/Ram/arkaos/OVMF_VARS_4M_f42.qcow2}
mkdir -p "$out"
BOOT_UUID=3f2b6c1e-8d4a-4b7e-9a10-5c6d7e8f9a0b
ROOT_PARTUUID=a4a40000-0000-4000-8000-0000000000e6

# 1. the loader files and the stub grub.cfg
bins=${ARKA_EFI_BINS:-$out/bins}
if [ ! -d "$bins/usr/lib/efi" ]; then
  mkdir -p "$out/rpm" "$bins"
  podman run --rm quay.io/fedora/fedora:44 bash -c 'dnf download -y -q --destdir /tmp/d shim-x64 grub2-efi-x64 bootupd >&2 && cd /tmp/d && rpm -K *.rpm >&2 && tar -c *.rpm' > "$out/rpm/rpms.tar"
  tar -xf "$out/rpm/rpms.tar" -C "$out/rpm"
  for f in "$out"/rpm/*.rpm; do bsdtar -xf "$f" -C "$bins" --include 'usr/lib/efi/*' --include 'usr/lib/bootupd/*' 2>/dev/null || true; done
fi
shim=$(find "$bins/usr/lib/efi" -name shimx64.efi -path '*fedora*' | head -1)
grub=$(find "$bins/usr/lib/efi" -name grubx64.efi | head -1)
mm=$(find "$bins/usr/lib/efi" -name mmx64.efi | head -1)
stub=$bins/usr/lib/bootupd/grub2-static/grub-static-efi.cfg
for f in "$shim" "$grub" "$mm" "$stub"; do [ -s "$f" ] || { echo "missing $f" >&2; exit 1; }; done
parts=$(strings -a "$grub" | grep -c part-uuid || true)
echo "grubx64.efi mentions part-uuid: $parts time(s)"

# 2. the fake Windows loader, the firmware entries tool
[ -s "$out/fw/Shell.efi" ] || bash "$here/fake-windows.sh" "$out/fw"
[ -x "$out/venv/bin/virt-fw-vars" ] || { python3 -m venv "$out/venv" && "$out/venv/bin/pip" install -q virt-firmware; }

# 3. the disk
FAKE_WINDOWS=$out/fw DETERMINISTIC=1 LAYOUT_ID=e0 ESP_MB=100 GAP=middle DISK_SIZE=40G bash "$repo/tests/live-iso/windows-disk.sh" "$out/base.raw" >/dev/null 2>&1
d=$out/base.raw
sgdisk -n 5:0:+64M -t 5:8300 -c 5:arka-boot -n 6:0:+64M -t 6:8304 -c 6:arka-root -u "6:$ROOT_PARTUUID" \
       -n 7:0:+512M -t 7:EF00 -c 7:arka-esp "$d" >/dev/null
bstart=$(sgdisk -i 5 "$d" | awk '/First sector/ {print $3}'); bsize=$(sgdisk -i 5 "$d" | awk '/Partition size/ {print $3}')
estart=$(sgdisk -i 7 "$d" | awk '/First sector/ {print $3}'); esize=$(sgdisk -i 7 "$d" | awk '/Partition size/ {print $3}')
rm -rf "$out/bootdir"; mkdir -p "$out/bootdir/grub2"
printf 'echo ARKA-BOOT-REACHED\nhalt\n' > "$out/bootdir/grub2/grub.cfg"
mke2fs -q -t ext4 -F -U "$BOOT_UUID" -E "offset=$((bstart * 512))" -d "$out/bootdir" "$d" $((bsize / 2))
mkfs.fat --offset "$estart" -F 32 -s 1 -n ARKAESP "$d" $((esize / 2)) >/dev/null 2>&1
# The fake Windows is the UEFI Shell. Started by GRUB's chainloader it looks for startup.nsh in \EFI\Boot
# of the filesystems it can see, not next to itself, so: remove the default loader EFI/Boot/bootx64.efi
# (the firmware can then only reach the Shell through bootmgfw.efi) and make the script it finds there
# the Microsoft one. "path=microsoft" then means: Windows Boot Manager's file was started.
mdel -i "$d@@1048576" ::EFI/Boot/bootx64.efi
mcopy -o -i "$d@@1048576" "$out/fw/startup-microsoft.nsh" ::EFI/Boot/startup.nsh
# bootuuid.cfg as arka-install writes it (the root test only when this grub can do it)
rootarg=(); [ "$parts" -gt 0 ] && rootarg=(ARKA_FB_ROOT_PARTUUID="$ROOT_PARTUUID")
(cd "$repo/arka-install" && env ARKA_FB_OUT="$out/fb" ARKA_FB_BOOT_UUID="$BOOT_UUID" "${rootarg[@]}" cargo test -j1 dump_fallback -- --ignored >/dev/null 2>&1)
o=$((estart * 512))
mmd -i "$d@@$o" ::EFI ::EFI/fedora
mcopy -i "$d@@$o" "$shim" ::EFI/fedora/shimx64.efi
mcopy -i "$d@@$o" "$grub" ::EFI/fedora/grubx64.efi
mcopy -i "$d@@$o" "$mm" ::EFI/fedora/mmx64.efi
mcopy -i "$d@@$o" "$stub" ::EFI/fedora/grub.cfg
mcopy -i "$d@@$o" "$out/fb/bootuuid.cfg" ::EFI/fedora/bootuuid.cfg
echo "--- bootuuid.cfg on the ESP:"; cat "$out/fb/bootuuid.cfg"

# 4. firmware entries: ArkaOS's shim first, Windows Boot Manager second
qemu-img convert -O raw "$OVMF_VARS" "$out/vars-base.fd"
"$out/venv/bin/virt-fw-vars" -i "$out/vars-base.fd" -o "$out/vars.fd" \
  --append-boot-filepath 'EFI/fedora/shimx64.efi' --append-boot-filepath 'EFI/Microsoft/Boot/bootmgfw.efi' >/dev/null 2>&1
"$out/venv/bin/virt-fw-vars" -i "$out/vars.fd" --print 2>&1 | grep -E '^Boot' || true

# 5. the cases
fail=0
run_case() { # NAME deleted-partitions...
  local name=$1; shift
  cp --sparse=always "$d" "$out/$name.raw"; cp "$out/vars.fd" "$out/$name.vars.fd"; rm -f "$out/$name.log"
  for n in "$@"; do sgdisk -d "$n" "$out/$name.raw" >/dev/null; done
  local t0; t0=$(date +%s.%N)
  timeout 120 qemu-system-x86_64 -enable-kvm -m 512 -machine q35 -nodefaults -display none -no-reboot \
    -drive if=pflash,format=qcow2,readonly=on,file="$OVMF_CODE" -drive if=pflash,format=raw,file="$out/$name.vars.fd" \
    -drive file="$out/$name.raw",format=raw,if=virtio -serial file:"$out/$name.log" || echo "qemu exit $?"
  echo "--- case $name (deleted: ${*:-nothing}): $(awk -v a="$t0" -v b="$(date +%s.%N)" 'BEGIN{printf "%.1f", b-a}') s"
  grep -a -E 'ARKA-(BOOT-REACHED|FAKE-WINDOWS-BOOTED)' "$out/$name.log" | grep -v 'echo ' || echo "(no ARKA line)"
}
expect() { # NAME PATTERN
  if grep -a -q "$2" "$out/$1.log"; then echo "PASS $1: $2"; else echo "FAIL $1: expected $2"; fail=1; fi
}
run_case A; expect A ARKA-BOOT-REACHED; grep -a -q ARKA-FAKE-WINDOWS "$out/A.log" && { echo "FAIL A: Windows started"; fail=1; } || true
run_case B 5 6; expect B 'ARKA-FAKE-WINDOWS-BOOTED path=microsoft'
run_case C 6
if [ "$parts" -gt 0 ]; then expect C 'ARKA-FAKE-WINDOWS-BOOTED path=microsoft'; else expect C ARKA-BOOT-REACHED; fi
if [ "$(sha256sum < "$out/fb/bootuuid.cfg")" = "$(sha256sum < "$out/fb/bootuuid.again.cfg")" ]; then echo "PASS D: applying the fallback twice gives the same file ($(sha256sum < "$out/fb/bootuuid.cfg" | cut -c1-16)...)"; else echo "FAIL D"; fail=1; fi
exit $fail
