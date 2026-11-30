#!/bin/bash
# boot-fake-windows.sh DISK OUT: boot DISK (built with FAKE_WINDOWS) under OVMF with empty NVRAM
# (so no boot entry exists and firmware falls back to EFI/Boot/bootx64.efi) and print the
# ARKA-FAKE-WINDOWS-BOOTED line from the serial log. Never kills anything but its own qemu.
set -euo pipefail
disk=${1:?usage: boot-fake-windows.sh DISK OUT}; out=${2:?}
mkdir -p "$out"
vars=$out/OVMF_VARS.fd
cp /usr/share/edk2/x64/OVMF_VARS.4m.fd "$vars"
# optional: VIRT_FW_VARS=<path to virt-fw-vars> adds a boot entry for the Microsoft loader, so
# the expected result becomes path=microsoft instead of path=fallback
if [ -n "${VIRT_FW_VARS:-}" ]; then
  "$VIRT_FW_VARS" -i /usr/share/edk2/x64/OVMF_VARS.4m.fd -o "$vars" --append-boot-filepath 'EFI/Microsoft/Boot/bootmgfw.efi'
fi
rm -f "$out/serial.log"
start=$(date +%s.%N)
timeout 120 qemu-system-x86_64 -enable-kvm -m 512 -machine q35 -nodefaults -display none \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/edk2/x64/OVMF_CODE.4m.fd \
  -drive if=pflash,format=raw,file="$vars" \
  -drive file="$disk",format=raw,if=virtio -serial file:"$out/serial.log" -no-reboot || echo "qemu exit $?"
echo "boot time: $(awk -v a="$start" -v b="$(date +%s.%N)" 'BEGIN{printf "%.1f", b-a}') s"
grep -a ARKA-FAKE-WINDOWS-BOOTED "$out/serial.log"
