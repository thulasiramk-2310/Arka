#!/bin/bash
# layouts.sh OUTDIR: build sparse, rootless test disks for the shared-ESP work, using
# tests/live-iso/windows-disk.sh (needs sgdisk, mkfs.fat, mtools). Files: OUTDIR/<name>.raw
#   hp100          100 MiB ESP, ~4.5 MiB free (EFI/Microsoft + EFI/HP), C:, 60 GiB gap, R:, no free space at end
#   hp100-endgap   as hp100 plus 2 GiB free at the end
#   small100-room  100 MiB ESP with ~60 MiB free
#   win260/win512  normal Windows layouts, 260/512 MiB ESP, >= 45 GiB free after C:
#   two-esp        full 100 MiB ESP plus a second, empty 260 MiB ESP
#   two-esp-roomy  win260 plus a second, empty 260 MiB ESP
# DETERMINISTIC=1 in the environment is passed through (fixed GUIDs and content).
set -euo pipefail
out=${1:?usage: layouts.sh OUTDIR}
here=$(cd "$(dirname "$0")" && pwd)
wd=$here/../live-iso/windows-disk.sh
mkdir -p "$out"
# build NAME LAYOUT_ID VAR=value...
build() { local name=$1 id=$2; shift 2; echo "== $name"; env LAYOUT_ID="$id" "$@" bash "$wd" "$out/$name.raw" >/dev/null; }

# 100 MiB + 16 MiB MSR + 24 GiB C: + 60 GiB gap + 1 GiB R: (+ 2 MiB for GPT/alignment)
hp_disk=$((100 + 16 + 24576 + 61440 + 1024 + 2))
build hp100         01 DISK_SIZE=${hp_disk}M ESP_MB=100 HP_FILES=1 ESP_FREE_KB=4664 GAP=middle
build hp100-endgap  02 DISK_SIZE=$((hp_disk + 2048))M ESP_MB=100 HP_FILES=1 ESP_FREE_KB=4664 GAP=middle END_GAP_MB=2048
build small100-room 03 DISK_SIZE=80G ESP_MB=100 ESP_FREE_KB=62000
build win260        04 DISK_SIZE=80G ESP_MB=260
build win512        05 DISK_SIZE=80G ESP_MB=512
build two-esp       06 DISK_SIZE=80G ESP_MB=100 HP_FILES=1 ESP_FREE_KB=4664 SECOND_ESP_MB=260 SECOND_ESP_NAME=
build two-esp-roomy 07 DISK_SIZE=80G ESP_MB=260 SECOND_ESP_MB=260
