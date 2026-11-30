#!/bin/bash
# fake-windows.sh OUTDIR: fetch the UEFI Shell from Fedora's edk2-ovmf package and write the
# startup scripts for a fake Windows boot loader (see FAKE_WINDOWS in tests/live-iso/windows-disk.sh).
#   OUTDIR/Shell.efi              (never commit it; fetched at test time)
#   OUTDIR/startup-microsoft.nsh  prints ARKA-FAKE-WINDOWS-BOOTED path=microsoft, then powers off
#   OUTDIR/startup-fallback.nsh   same with path=fallback
# The package has no Shell.efi: it ships usr/share/edk2/ovmf/UefiShell.iso, whose El Torito image
# uefi_shell.img holds /efi/boot/bootx64.efi, which is the Shell. Nothing downloaded is executed here.
set -euo pipefail
out=${1:?usage: fake-windows.sh OUTDIR}
mkdir -p "$out"
# Needs: podman (default) or curl (FETCH=curl), bsdtar (the CI runner needs the libarchive-tools
# package), mtools.
# Default: dnf inside a Fedora 44 container installs edk2-ovmf, which checks the package's GPG
# signature, and the ISO is read out of the container. FETCH=curl downloads the newest rpm over
# https instead and does NOT verify its signature.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/dl" "$work/x"
if [ "${FETCH:-podman}" = curl ]; then
  echo "unverified: FETCH=curl does not check the package signature" >&2
  base=https://dl.fedoraproject.org/pub/fedora/linux
  rpm=
  for dir in updates/44/Everything/x86_64/Packages/e releases/44/Everything/x86_64/os/Packages/e; do
    name=$(curl -fsSL --max-time 60 "$base/$dir/" | grep -o 'edk2-ovmf-[0-9][^"<]*\.noarch\.rpm' | sort -uV | tail -1 || true)
    if [ -n "$name" ]; then rpm=$base/$dir/$name; break; fi
  done
  [ -n "$rpm" ] || { echo "no edk2-ovmf rpm found" >&2; exit 1; }
  echo "package: $(basename "$rpm" .rpm)"
  curl -fsSL --max-time 600 -o "$work/dl/edk2-ovmf.rpm" "$rpm"
  bsdtar -tf "$work/dl/edk2-ovmf.rpm" | grep -q 'usr/share/edk2/ovmf/UefiShell.iso' \
    || { echo "UefiShell.iso not in package; contents:" >&2; bsdtar -tf "$work/dl/edk2-ovmf.rpm" | grep -i -e efi -e shell >&2; exit 1; }
  bsdtar -xf "$work/dl/edk2-ovmf.rpm" -C "$work/x" ./usr/share/edk2/ovmf/UefiShell.iso
  mv "$work/x/usr/share/edk2/ovmf/UefiShell.iso" "$work/dl/UefiShell.iso"
else
  podman run --rm quay.io/fedora/fedora:44 bash -c 'dnf install -y -q edk2-ovmf >/dev/null && rpm -q edk2-ovmf >&2 && cat /usr/share/edk2/ovmf/UefiShell.iso' > "$work/dl/UefiShell.iso"
  echo "package: see the rpm -q line above"
fi
[ -s "$work/dl/UefiShell.iso" ] || { echo "UefiShell.iso is empty" >&2; exit 1; }
bsdtar -xf "$work/dl/UefiShell.iso" -C "$work/x" uefi_shell.img
mcopy -i "$work/x/uefi_shell.img" ::efi/boot/bootx64.efi "$out/Shell.efi"
[ -s "$out/Shell.efi" ] || { echo "Shell.efi is empty" >&2; exit 1; }
[ "$(head -c2 "$out/Shell.efi")" = MZ ] || { echo "Shell.efi does not start with MZ" >&2; exit 1; }
for p in microsoft fallback; do
  printf 'echo ARKA-FAKE-WINDOWS-BOOTED path=%s\nreset -s\n' "$p" > "$out/startup-$p.nsh"
done
echo "ok: $(sha256sum "$out/Shell.efi")  ($(stat -c %s "$out/Shell.efi") bytes)"
