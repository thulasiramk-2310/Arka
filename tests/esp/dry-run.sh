#!/bin/bash
# dry-run.sh OUT: build the ESP layouts (deterministic), write the definitions the installer would
# use for each (cargo test dump_definitions), run systemd-repart --dry-run=yes on the sparse
# image and save arka-install/tests/fixtures/esp-<layout>.repart.json, with nodes as /dev/vdaN and
# `file` cut to its basename. Needs systemd-repart, python3, cargo; no root (nothing is written).
# Only Format= is stripped from the definitions (the host has no mkfs.xfs); Encrypt=key-file
# works in a dry run on a regular file, so it is kept. --seed is fixed so the uuids repeat.
set -euo pipefail
out=${1:?usage: dry-run.sh OUT}
here=$(cd "$(dirname "$0")" && pwd)
fx=$here/../../arka-install/tests/fixtures
mkdir -p "$out"
DETERMINISTIC=1 bash "$here/layouts.sh" "$out" >/dev/null 2>&1
rm -rf "$out/defs"
(cd "$here/../../arka-install" && ARKA_DEFS_OUT="$out/defs" cargo test -j1 dump_definitions -- --ignored >/dev/null 2>&1)
for img in "$out"/*.raw; do
  name=$(basename "$img" .raw)
  echo "== repart $name"
  mkdir -p "$out/defs-nofmt/$name"
  rm -f "$out/defs-nofmt/$name"/*
  cp "$out/defs/$name"/*.conf "$out/defs-nofmt/$name/"
  sed -i '/^Format=/d' "$out/defs-nofmt/$name"/*.conf
  systemd-repart --dry-run=yes --discard=no --empty=refuse --json=short --no-pager \
    --seed=a4a40000-0000-4000-8000-000000000001 --definitions="$out/defs-nofmt/$name" "$img" 2>/dev/null |
    python3 -I -c '
import json, re, sys
rows = json.load(sys.stdin)
for r in rows:
    if r.get("node"):
        r["node"] = "/dev/vda" + re.search(r"(\d+)$", r["node"]).group(1)
    if r.get("file"):
        r["file"] = r["file"].rsplit("/", 1)[-1]
json.dump(rows, sys.stdout, indent=1); sys.stdout.write("\n")' > "$fx/esp-$name.repart.json"
done
