#!/bin/bash
# windows-disk.sh FILE: an 80 GiB sparse disk laid out like a Windows 11 install (EFI
# system partition with EFI/Microsoft/Boot/bootmgfw.efi and the fallback EFI/Boot/bootx64.efi
# Windows also writes, Microsoft reserved, 24 GiB
# data, 1 GiB recovery at the end) with about 54 GiB free between data and recovery.
# The data partition gets 16 random 1 MiB blocks, all inside the data partition; FILE.sums records their hashes and
# the boot file's, for check-windows.sh to compare after an install.
# Optional layout knobs (defaults reproduce the layout described above exactly):
#   DISK_SIZE      sparse file size (default 80G)
#   ESP_MB         first ESP size in MiB (default 260)
#   ESP_FILL_MB    MiB of filler written into the ESP (default 0)
#   HP_FILES       1 = also add an EFI/HP tree of BIOS-update/diagnostics-like files
#   GAP            end (default: free space between C: and the recovery partition) or
#                  middle (free gap between C: and a second NTFS data partition "R:" at the end)
#   END_GAP_MB     free MiB left after the last partition (GAP=middle only, default 0)
#   SECOND_ESP_MB  0 = none; otherwise add a second ESP of that size (partition 5)
#   ESP_FREE_KB    fill the ESP with one filler file until about this many KiB are free
#   SECOND_ESP_NAME  name of partition 5 (default "EFI System Partition 2"; empty = unnamed)
#   FAKE_WINDOWS   DIR from tests/esp/fake-windows.sh: its Shell.efi replaces bootmgfw.efi and
#                  bootx64.efi, with startup.nsh files next to them, so the disk boots under OVMF
#   FAKE_WINDOWS_ONLY_BOOTMGFW  1 = (with FAKE_WINDOWS) no EFI/Boot/bootx64.efi, and the Microsoft
#                  startup.nsh both in EFI/Boot (where the Shell looks for it when GRUB chainloads
#                  it) and next to bootmgfw.efi: the fake Windows starts only through bootmgfw.efi.
#                  A Shell.signed.efi in the FAKE_WINDOWS dir (tests/esp/sign-fake-windows.sh) is
#                  used instead of Shell.efi, for Secure Boot.
#   SECOND_ESP_FILL_KB  same, for the second ESP (default empty = leave it empty)
#   DETERMINISTIC  1 = fixed GUIDs, volume ids and file content (for fixtures); LAYOUT_ID
#                  (two hex digits, default 00) makes the GUIDs unique per layout
# Filler goes to EFI/HP/filler.bin (HP_FILES=1) or EFI/Microsoft/Recovery/filler.bin, never to
# the EFI/ top level, where it would look like another OS.
# WIN_BITLOCKER=1 (the default; 0 turns it off) writes a BitLocker volume header into the first
# sectors of the data partition, so blkid reports TYPE=BitLocker as it does on a real Windows disk.
# The header is written before the hashes are taken, so check-windows.sh also proves it unchanged.
set -euo pipefail
f=$1
DISK_SIZE=${DISK_SIZE:-80G}
ESP_MB=${ESP_MB:-260}
ESP_FILL_MB=${ESP_FILL_MB:-0}
HP_FILES=${HP_FILES:-0}
GAP=${GAP:-end}
END_GAP_MB=${END_GAP_MB:-0}
SECOND_ESP_MB=${SECOND_ESP_MB:-0}
ESP_FREE_KB=${ESP_FREE_KB:-}
SECOND_ESP_FILL_KB=${SECOND_ESP_FILL_KB:-}
DETERMINISTIC=${DETERMINISTIC:-}
LAYOUT_ID=${LAYOUT_ID:-00}
# content N: N bytes, random normally, "ARKA" lines when DETERMINISTIC
content() {
  if [ -n "$DETERMINISTIC" ]; then (yes ARKA || true) | head -c "$1"; else head -c "$1" /dev/urandom; fi
}
fatid=()
if [ -n "$DETERMINISTIC" ]; then fatid=(-i "A4${LAYOUT_ID}0001"); fi
rm -f "$f"; truncate -s "$DISK_SIZE" "$f"
args=(-n 1:2048:+${ESP_MB}M -t 1:EF00 -c 1:"EFI System Partition"
      -n 2:0:+16M -t 2:0C01 -c 2:"Microsoft reserved"
      -n 3:0:+24G -t 3:0700 -c 3:"Basic data partition")
case $GAP in
  end)    args+=(-n 4:-1G:0 -t 4:2700 -c 4:"Windows recovery") ;;
  middle) if [ "$END_GAP_MB" -gt 0 ]; then
            args+=(-n 4:-$((1024 + END_GAP_MB))M:+1024M -t 4:0700 -c 4:"Basic data partition R")
          else
            args+=(-n 4:-1G:0 -t 4:0700 -c 4:"Basic data partition R")
          fi ;;
  *) echo "GAP must be end or middle" >&2; exit 2 ;;
esac
if [ "$SECOND_ESP_MB" -gt 0 ]; then
  args+=(-n 5:0:+${SECOND_ESP_MB}M -t 5:EF00)
  # unset = default name; set but empty = leave partition 5 unnamed
  [ -n "${SECOND_ESP_NAME-EFI System Partition 2}" ] && args+=(-c 5:"${SECOND_ESP_NAME-EFI System Partition 2}")
fi
sgdisk "${args[@]}" "$f" >/dev/null
if [ -n "$DETERMINISTIC" ]; then
  guid() { echo "a4a40000-0000-4000-8000-00000000$LAYOUT_ID$1"; }
  sgdisk -U "$(guid 00)" >/dev/null "$f"
  for n in 1 2 3 4 5; do
    sgdisk -i $n "$f" >/dev/null 2>&1 && sgdisk -u "$n:$(guid 0$n)" "$f" >/dev/null 2>&1 || true
  done
fi
# FAT32 needs at least 65525 clusters: 100 MiB with 512-byte clusters has enough.
mkfs.fat --offset 2048 "${fatid[@]}" -F 32 -s 1 -n SYSTEM "$f" $((ESP_MB * 1024)) >/dev/null
o=$((2048 * 512))
if [ -n "${FAKE_WINDOWS:-}" ]; then
  shell=$FAKE_WINDOWS/Shell.efi; [ -s "$FAKE_WINDOWS/Shell.signed.efi" ] && shell=$FAKE_WINDOWS/Shell.signed.efi
  cp "$shell" "$f.bootmgfw"
else
  content 1500000 > "$f.bootmgfw"
fi
mmd -i "$f@@$o" ::EFI ::EFI/Microsoft ::EFI/Microsoft/Boot ::EFI/Boot
mcopy -i "$f@@$o" "$f.bootmgfw" ::EFI/Microsoft/Boot/bootmgfw.efi
if [ "${FAKE_WINDOWS_ONLY_BOOTMGFW:-}" != 1 ]; then mcopy -i "$f@@$o" "$f.bootmgfw" ::EFI/Boot/bootx64.efi; fi
if [ -n "${FAKE_WINDOWS:-}" ]; then
  mcopy -i "$f@@$o" "$FAKE_WINDOWS/startup-microsoft.nsh" ::EFI/Microsoft/Boot/startup.nsh
  if [ "${FAKE_WINDOWS_ONLY_BOOTMGFW:-}" = 1 ]; then
    mcopy -i "$f@@$o" "$FAKE_WINDOWS/startup-microsoft.nsh" ::EFI/Boot/startup.nsh
  else
    mcopy -i "$f@@$o" "$FAKE_WINDOWS/startup-fallback.nsh" ::EFI/Boot/startup.nsh
  fi
fi
# filler file of $2 MiB copied to ESP path $1 (written by mtools, no root)
esp_filler() {
  local dst=$1 mb=$2 tmp="$f.filler"
  if [ -n "$DETERMINISTIC" ]; then content $((mb * 1048576)) > "$tmp"; else head -c $((mb * 1048576)) /dev/zero > "$tmp"; fi
  mcopy -i "$f@@$o" "$tmp" "::$dst"
  rm -f "$tmp"
}
# free bytes on the FAT image at "$1" (last line of mdir)
esp_free() { mdir -i "$1" :: | grep 'bytes free' | tr -dc '0-9'; }
# fill the ESP at "$1" with one file at "$2" until about "$3" KiB are free
fill_to() {
  local img=$1 dst=$2 kb=$3 free sz tmp="$f.filler"
  free=$(esp_free "$img"); sz=$(( (free - kb * 1024) / 512 * 512 ))
  [ "$sz" -gt 0 ] || return 0
  if [ -n "$DETERMINISTIC" ]; then content "$sz" > "$tmp"; else head -c "$sz" /dev/zero > "$tmp"; fi
  mcopy -i "$img" "$tmp" "::$dst"
  rm -f "$tmp"
}
if [ "$HP_FILES" = 1 ]; then
  mmd -i "$f@@$o" ::EFI/HP ::EFI/HP/BIOS ::EFI/HP/BIOS/Current ::EFI/HP/BIOS/New ::EFI/HP/SystemDiags ::EFI/HP/devFW
  esp_filler EFI/HP/BIOS/Current/Current.bin 4
  esp_filler EFI/HP/BIOS/New/New.bin 3
  esp_filler EFI/HP/SystemDiags/diags.efi 1
  esp_filler EFI/HP/devFW/fw.cab 0
  fdir=EFI/HP
else
  mmd -i "$f@@$o" ::EFI/Microsoft/Recovery
  fdir=EFI/Microsoft/Recovery
fi
[ "$ESP_FILL_MB" -gt 0 ] && esp_filler $fdir/filler.bin "$ESP_FILL_MB"
[ -n "$ESP_FREE_KB" ] && fill_to "$f@@$o" $fdir/filler.bin "$ESP_FREE_KB"
if [ "$SECOND_ESP_MB" -gt 0 ]; then
  s5=$(sgdisk -i 5 "$f" | awk '/First sector/ {print $3}')
  id2=(); [ -n "$DETERMINISTIC" ] && id2=(-i "A4${LAYOUT_ID}0002")
  mkfs.fat --offset "$s5" "${id2[@]}" -F 32 -s 1 -n ESP2 "$f" $((SECOND_ESP_MB * 1024)) >/dev/null
  if [ -n "$SECOND_ESP_FILL_KB" ]; then
    mmd -i "$f@@$((s5 * 512))" ::EFI ::EFI/Microsoft ::EFI/Microsoft/Recovery
    fill_to "$f@@$((s5 * 512))" EFI/Microsoft/Recovery/filler.bin "$SECOND_ESP_FILL_KB"
  fi
fi
start3=$(sgdisk -i 3 "$f" | awk '/First sector/ {print $3}')
for i in $(seq 0 15); do
  off=$(( start3 * 512 + i * 1536 * 1024 * 1024 ))
  content 1048576 | dd of="$f" bs=1M seek=$((off / 1048576)) conv=notrunc status=none
done
if [ "${WIN_BITLOCKER:-1}" = 1 ]; then
  # What libblkid's bitlocker probe reads (util-linux libblkid/src/superblocks/bitlocker.c): the
  # Windows 7 header at sector 0 ("\xeb\x58\x90-FVE-FS-", FVE metadata offset at byte 176, a
  # multiple of 64), and at that offset the "-FVE-FS-" metadata block with a 48-byte header.
  python3 - "$f" $((start3 * 512)) <<'PY'
import struct, sys
f, base = open(sys.argv[1], "r+b"), int(sys.argv[2])
h = bytearray(512)
h[0:3] = b"\xeb\x58\x90"; h[3:11] = b"-FVE-FS-"
h[160:176] = bytes(range(16)); struct.pack_into("<Q", h, 176, 16384)
f.seek(base); f.write(h)
m = bytearray(112); m[0:8] = b"-FVE-FS-"; struct.pack_into("<H", m, 10, 2)
struct.pack_into("<IIII", m, 64, 48, 1, 48, 48); m[80:96] = bytes(range(16, 32))
f.seek(base + 16384); f.write(m)
PY
fi
: > "$f.sums"
for i in $(seq 0 15); do
  off=$(( start3 * 512 + i * 1536 * 1024 * 1024 ))
  echo "$off $(dd if="$f" bs=1M skip=$((off / 1048576)) count=1 status=none | sha256sum | cut -c1-64)" >> "$f.sums"
done
echo "bootmgfw $(sha256sum < "$f.bootmgfw" | cut -c1-64)" >> "$f.sums"
sgdisk -p "$f" | tail -5
if [ "${WIN_BITLOCKER:-1}" = 1 ]; then
  echo "data partition: BitLocker header, blkid says $(blkid -p -o value -s TYPE --offset $((start3 * 512)) "$f")"
fi
