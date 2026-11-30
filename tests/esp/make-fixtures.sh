#!/bin/bash
# make-fixtures.sh OUTDIR: build every layout of layouts.sh with DETERMINISTIC=1 in OUTDIR and
# write arka-install/tests/fixtures/esp-<layout>.{sfdisk,esps}.json from them. Running it twice
# gives byte-identical files. Rootless: sfdisk --json on the image file, mtools for the ESPs.
set -euo pipefail
out=${1:?usage: make-fixtures.sh OUTDIR}
here=$(cd "$(dirname "$0")" && pwd)
fx=$here/../../arka-install/tests/fixtures
mkdir -p "$fx"
DETERMINISTIC=1 bash "$here/layouts.sh" "$out" >/dev/null 2>&1
for img in "$out"/*.raw; do
  name=$(basename "$img" .raw)
  echo "== fixtures $name"
  python3 -I - "$img" "$fx/esp-$name" <<'PY'
import json, re, subprocess, sys, hashlib
img, base = sys.argv[1:3]
def run(*a, text=True):
    return subprocess.run(a, check=True, capture_output=True, text=text).stdout

# sfdisk json: nodes /dev/vdaN, device /dev/vda, no scratch paths
raw = run("sfdisk", "--json", img)
pt = json.loads(raw)["partitiontable"]
pt["device"] = "/dev/vda"
for p in pt["partitions"]:
    p["node"] = "/dev/vda" + re.search(r"(\d+)$", p["node"]).group(1)
with open(base + ".sfdisk.json", "w") as f:
    json.dump({"partitiontable": pt}, f, indent=3); f.write("\n")

ESP = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B"
esps = []
for p in pt["partitions"]:
    if p["type"].upper() != ESP:
        continue
    n = p["node"][len("/dev/vda"):]
    info = run("sgdisk", "-i", n, img)
    partuuid = re.search(r"unique GUID: (\S+)", info).group(1).lower()
    name = re.search(r"Partition name: '(.*)'", info).group(1)
    off = p["start"] * 512
    spec = f"{img}@@{off}"
    free = int(re.sub(r"\D", "", [l for l in run("mdir", "-i", spec, "::").splitlines() if "bytes free" in l][0]))
    files = {}
    for line in run("mdir", "-i", spec, "-/", "-b", "::").splitlines():
        line = line.strip()
        if not line.startswith("::/") or line.endswith("/"):
            continue
        path = line[3:]
        data = subprocess.run(["mtype", "-i", spec, "::" + path], check=True, capture_output=True).stdout
        files[path] = hashlib.sha256(data).hexdigest()
    esps.append({"node": p["node"], "partuuid": partuuid, "name": name,
                 "size_bytes": p["size"] * 512, "free_bytes": free,
                 "files": dict(sorted(files.items()))})
with open(base + ".esps.json", "w") as f:
    json.dump(esps, f, indent=2); f.write("\n")
PY
done
