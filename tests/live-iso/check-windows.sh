#!/bin/bash
# check-windows.sh snapshot FILE BEFORE NPARTS
# check-windows.sh verify   FILE BEFORE MODE NPARTS VENDOR
#
# snapshot (before the install): records the NPARTS partitions that are on the disk (sgdisk -i), and for
#   every EFI partition among them its byte range's sha256 (BEFORE.esps) and its file list with
#   sha256 (BEFORE.files-N, read with mtools).
# verify (after the install, and again after the deletion test): the partitions have the same start,
#   end, type and GUID, the 16 data blocks (FILE.sums) and the loader file are unchanged, and
#     MODE=new:    every EFI partition that was there is byte for byte identical;
#     MODE=shared: Windows' EFI partition (the first) changed only under EFI/<VENDOR>/ and EFI/BOOT/,
#                  and nothing new is outside those two.
# Prints one result line per check; exits 1 if any partition, block or file changed.
set -euo pipefail
cmd=$1; f=$2; before=$3

esp_files() { # FILE START-SECTOR: "path sha256" per file on the FAT partition, sorted
  local o=$(($2 * 512))
  { mdir -i "$1@@$o" -/ -b :: 2>/dev/null | grep -v '/$' || true; } | while read -r p; do
    echo "${p#::/} $(mtype -i "$1@@$o" "$p" | sha256sum | cut -c1-64)"
  done | sort
}
is_esp() { sgdisk -i "$2" "$1" | grep -qi 'Partition GUID code: C12A7328'; }
first_sector() { sgdisk -i "$2" "$1" | awk '/First sector/ {print $3}'; }
sectors() { sgdisk -i "$2" "$1" | awk '/Partition size/ {print $3}'; }
range_sha() { dd if="$1" bs=512 skip="$2" count="$3" status=none | sha256sum | cut -c1-64; }

if [ "$cmd" = snapshot ]; then
  n=$4
  { for p in $(seq "$n"); do echo "== $p"; sgdisk -i "$p" "$f"; done; echo "== end"; } > "$before"
  : > "$before.esps"
  for p in $(seq "$n"); do
    is_esp "$f" "$p" || continue
    s=$(first_sector "$f" "$p"); c=$(sectors "$f" "$p")
    echo "$p $s $c $(range_sha "$f" "$s" "$c")" >> "$before.esps"
    esp_files "$f" "$s" > "$before.files-$p"
  done
  exit 0
fi

mode=$4; n=$5; vendor=$6; bad=0
for p in $(seq "$n"); do
  if [ "$(sgdisk -i "$p" "$f")" != "$(sed -n "/^== $p\$/,/^== /p" "$before" | sed '1d;$d')" ]; then
    echo "partition $p CHANGED"; bad=1
  fi
done
[ $bad = 0 ] && echo "kept partitions identical ($n)"
while read -r off sum; do
  [ "$off" = bootmgfw ] && continue
  [ "$(dd if="$f" bs=1M skip=$((off / 1048576)) count=1 status=none | sha256sum | cut -c1-64)" = "$sum" ] \
    || { echo "data block at $off CHANGED"; bad=1; }
done < "$f.sums"
o=$((2048 * 512))
got=$(mtype -i "$f@@$o" ::EFI/Microsoft/Boot/bootmgfw.efi | sha256sum | cut -c1-64)
[ "$got" = "$(awk '/^bootmgfw/ {print $2}' "$f.sums")" ] || { echo "bootmgfw.efi CHANGED"; bad=1; }

if [ "$mode" = new ]; then
  nodes=""
  while read -r p s c sum; do
    if [ "$(range_sha "$f" "$s" "$c")" = "$sum" ]; then nodes="$nodes /dev/vda$p"; else echo "EFI partition $p CHANGED"; bad=1; fi
  done < "$before.esps"
  [ $bad = 0 ] && echo "other ESPs byte-identical (${nodes# })"
else
  esp_files "$f" 2048 > "$before.files-after"
  python3 -I - "$before.files-1" "$before.files-after" "$vendor" <<'PY' || bad=1
import sys
def load(p):
    return {l.rsplit(" ", 1)[0].lower(): (l.rsplit(" ", 1)[0], l.rsplit(" ", 1)[1]) for l in open(p).read().splitlines() if l}
b, a, v = load(sys.argv[1]), load(sys.argv[2]), f"efi/{sys.argv[3].lower()}/"
ok = True
for k, (name, h) in b.items():
    if k not in a or a[k][1] != h:
        if not (k.startswith(v) or k.startswith("efi/boot/")):
            print(f"{name} on the shared EFI partition CHANGED or is missing"); ok = False
for k, (name, _) in a.items():
    if k not in b and not (k.startswith(v) or k.startswith("efi/boot/")):
        print(f"{name} is new on the shared EFI partition, outside EFI/{sys.argv[3]}/"); ok = False
if ok:
    print(f"shared ESP: only EFI/{sys.argv[3]}, EFI/BOOT changed")
sys.exit(0 if ok else 1)
PY
fi
[ $bad = 0 ] && echo "Windows partitions, 16 data blocks and bootmgfw.efi unchanged"
exit $bad
