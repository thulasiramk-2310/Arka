#!/bin/bash
# run.sh ISO OUT LAYOUT: the live ISO's end-to-end test for one disk layout (run as root, needs KVM and
# vsock). LAYOUT is one of hp100 hp100-endgap win260 win512 small100-room two-esp (see tests/esp/layouts.sh),
# optionally with -sboff appended (Secure Boot off).
#  1. builds the layout (windows-disk.sh) with a fake Windows (the UEFI Shell, signed with a throwaway db
#     key that sign-fake-windows.sh put into the Secure Boot variables), boots the live ISO with Secure Boot
#     on and a software TPM 2.0, and registers "Windows Boot Manager" in the firmware like Windows does;
#  2. over SSH (vsock) runs Arka Install's backend as the screens do: probe, plan next to Windows, apply
#     (hp100: encrypted, TPM + PIN; the others: passphrase). hp100-endgap must be refused ("elsewhere");
#  3. checks the Windows partitions, the EFI partitions and the firmware entries (check-windows.sh);
#  4. boots the installed disk, reaches Windows through the firmware entry and through the GRUB entry,
#     (hp100: the recovery key boot; a root-only deletion, informational);
#  5. deletes ArkaOS's boot (and system) partition and boots with no input: Windows must start by itself,
#     and the freed space must begin right after the partition before it.
# Results: OUT/summary.txt (PASS / INFO / FAIL lines), screenshots, serial logs. Exits non-zero on a FAIL
# or a missing PASS.
# OVMF_CODE: Fedora's Secure Boot firmware code (OVMF_CODE_4M.secboot.qcow2).
# FAKE_WINDOWS_DIR: the folder made by tests/esp/fake-windows.sh and sign-fake-windows.sh.
set -euo pipefail
ISO=$(realpath "$1"); OUT=$(realpath -m "$2"); LAYOUT=${3:?usage: run.sh ISO OUT LAYOUT}
H=$(cd "$(dirname "$0")" && pwd)
FW=$(realpath "${FAKE_WINDOWS_DIR:?set FAKE_WINDOWS_DIR}")
W=$(mktemp -d); mkdir -p "$OUT"
PIN="246810"
PASSPHRASE="arkatestpass2468"
log() { echo "== $(date -u +%T) $*" | tee -a "$OUT/steps.txt"; }

# A layout name ending in -sboff runs the same test with Secure Boot switched off in the firmware
# (keys still enrolled, as when the switch is turned off in a laptop's setup).
SB=on; BASE=$LAYOUT
case "$LAYOUT" in *-sboff) SB=off; BASE=${LAYOUT%-sboff} ;; esac
SBSTATE=$([ "$SB" = on ] && echo enabled || echo disabled)
# ── the layout ────────────────────────────────────────────────────────────────────────────────
hp_disk=$((100 + 16 + 24576 + 61440 + 1024 + 2))
case "$BASE" in
  hp100)         KNOBS=(DISK_SIZE=${hp_disk}M ESP_MB=100 HP_FILES=1 ESP_FREE_KB=4664 GAP=middle); MODE=new; NPARTS=4; PBEFORE=3 ;;
  hp100-endgap)  KNOBS=(DISK_SIZE=$((hp_disk + 2048))M ESP_MB=100 HP_FILES=1 ESP_FREE_KB=4664 GAP=middle END_GAP_MB=2048); MODE=refused; NPARTS=4; PBEFORE=3 ;;
  small100-room) KNOBS=(DISK_SIZE=80G ESP_MB=100 ESP_FREE_KB=62000); MODE=shared; NPARTS=4; PBEFORE=3 ;;
  win260)        KNOBS=(DISK_SIZE=80G ESP_MB=260); MODE=shared; NPARTS=4; PBEFORE=3 ;;
  win512)        KNOBS=(DISK_SIZE=80G ESP_MB=512); MODE=shared; NPARTS=4; PBEFORE=3 ;;
  two-esp)       KNOBS=(DISK_SIZE=80G ESP_MB=100 HP_FILES=1 ESP_FREE_KB=4664 SECOND_ESP_MB=260 SECOND_ESP_NAME=); MODE=new; NPARTS=5; PBEFORE=5 ;;
  *) echo "unknown layout $LAYOUT" >&2; exit 2 ;;
esac
# hp100 is the layout that also tests the TPM with a PIN and the recovery key; the others use a passphrase.
if [ "$BASE" = hp100 ]; then TPMPIN=1; SECRET=$PIN; TPMARG=(--tpm); KEYS="recovery tpm2 "; else TPMPIN=0; SECRET=$PASSPHRASE; TPMARG=(); KEYS="password recovery "; fi

# ── results ───────────────────────────────────────────────────────────────────────────────────
LINES="$W/lines"; : > "$LINES"; HEADER="LAYOUT $LAYOUT mode=$MODE esp=? sb=$SB"
say() { echo "$*" >> "$LINES"; echo "$*"; }
pass() { say "PASS $*"; }
finish() { { echo "$HEADER"; cat "$LINES"; } > "$OUT/summary.txt"; }
need() { # every PASS the layout must have
  local missing=0 pat
  for pat in "$@"; do grep -q "^PASS $pat" "$LINES" || { say "FAIL missing: PASS $pat"; missing=1; }; done
  return $missing
}

ssh-keygen -q -t ed25519 -N '' -f "$W/key"
cred=$(printf 'd /root/.ssh 0700 root root -\nf+ /root/.ssh/authorized_keys 0600 root root - %s\n' "$(cat "$W/key.pub")" | base64 -w0)
cp "$FW/vars-secboot.fd" "$W/vars.fd"
if [ "$SB" = off ]; then
  "$FW/venv/bin/virt-fw-vars" -i "$W/vars.fd" -o "$W/vars-off.fd" --set-false SecureBootEnable >/dev/null 2>&1
  mv "$W/vars-off.fd" "$W/vars.fd"
fi
env "${KNOBS[@]}" FAKE_WINDOWS="$FW" FAKE_WINDOWS_ONLY_BOOTMGFW=1 bash "$H/windows-disk.sh" "$W/win.raw" > "$OUT/windows-disk.txt"
bash "$H/check-windows.sh" snapshot "$W/win.raw" "$W/gpt-before" "$NPARTS"
cp "$W/win.raw.sums" "$OUT/windows-sums.txt"
WINUUID=$(sgdisk -i 1 "$W/win.raw" | awk '/unique GUID/ {print tolower($4)}')

# The TPM state and socket stay under /tmp: Ubuntu's AppArmor profile for swtpm refuses other
# places such as /mnt, where the workflow puts TMPDIR.
TP=$(TMPDIR=/tmp mktemp -d)
mkdir -p "$TP/tpm"
swtpm_setup --tpm2 --tpmstate "$TP/tpm" --createek --create-ek-cert --create-platform-cert --overwrite > "$OUT/swtpm-setup.txt" 2>&1
# The machine's TPM: its state lives in $TP/tpm across boots. swtpm ends with each VM.
TPM_ARGS=(-chardev socket,id=chrtpm,path="$TP/tpm.sock" -tpmdev emulator,id=tpm0,chardev=chrtpm -device tpm-tis,tpmdev=tpm0)
tpm_on() {
  rm -f "$TP/tpm.sock"
  swtpm socket --tpm2 --tpmstate dir="$TP/tpm" --ctrl type=unixio,path="$TP/tpm.sock" --daemon
  for _ in $(seq 20); do [ -S "$TP/tpm.sock" ] && return 0; sleep 0.5; done; return 1
}

vm() { # NAME [extra qemu args]
  local name=$1; shift
  rm -f "$W/qmp" "$W/pid"
  qemu-system-x86_64 -enable-kvm -m 6144 -cpu host -smp 4 -machine q35,smm=on \
    -global driver=cfi.pflash01,property=secure,value=on \
    -drive if=pflash,format=qcow2,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$W/vars.fd" \
    -drive file="$W/win.raw",format=raw,if=none,id=hd0 -device virtio-blk-pci,drive=hd0,bootindex=1 \
    "$@" \
    -device virtio-vga -display none -device vhost-vsock-pci,guest-cid=42 \
    -smbios type=11,value=io.systemd.credential.binary:tmpfiles.extra="$cred" \
    -netdev user,id=n0 -device virtio-net-pci,netdev=n0 \
    -qmp unix:"$W/qmp",server,nowait -serial file:"$OUT/$name-serial.log" \
    -daemonize -pidfile "$W/pid"
}
S() { ssh -q -i "$W/key" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o ConnectTimeout=5 \
        -o ProxyCommand="socat - VSOCK-CONNECT:42:22" root@vm "$@"; }
shot() { python3 "$H/qmp.py" "$W/qmp" shot "$OUT/$1.png" || true; }
wait_ssh() { # TRIES
  for _ in $(seq "$1"); do S true 2>/dev/null && return 0; sleep 10; done; return 1
}
# Our own qemu only, by its pid file.
vm_gone() { [ -f "$W/pid" ] && ! kill -0 "$(cat "$W/pid")" 2>/dev/null; }
kill_vm() { [ -f "$W/pid" ] && kill "$(cat "$W/pid")" 2>/dev/null || true; for _ in $(seq 10); do vm_gone && return 0; sleep 1; done; }
stop_vm() {
  [ -f "$W/pid" ] || return 0
  S 'systemctl poweroff' 2>/dev/null || true
  for _ in $(seq 30); do vm_gone && return 0; sleep 2; done
  python3 "$H/qmp.py" "$W/qmp" quit 2>/dev/null || true; sleep 2
  kill_vm
}
fail() { log "FAIL: $*"; say "FAIL $*"; shot fail; stop_vm; finish; chmod -R a+rX "$OUT"; exit 1; }
MARK='ARKA-FAKE-WINDOWS-BOOTED path=microsoft'
marker_wait() { # SERIAL-LOG SECONDS: prints the seconds it took
  local t0=$SECONDS
  while [ $((SECONDS - t0)) -lt "$2" ]; do
    grep -aq "$MARK" "$1" 2>/dev/null && { echo $((SECONDS - t0)); return 0; }
    sleep 2
  done
  return 1
}
unlock() { # NAME WHAT
  for attempt in 1 2; do
    sleep 60; shot "$1-$attempt-prompt"
    python3 "$H/qmp.py" "$W/qmp" type "$SECRET_NOW"
    wait_ssh 30 && return 0
  done
  fail "the installed system did not answer after the $2"
}
pnum() { sgdisk -p "$W/win.raw" | awk -v n="$1" '$NF==n {print $1}'; }

# ── 1. the live system ────────────────────────────────────────────────────────────────────────
log "boot the live ISO (Secure Boot $SB)"
tpm_on
vm live -drive file="$ISO",media=cdrom,readonly=on,if=none,id=cd0 -device ide-cd,drive=cd0,bootindex=0 "${TPM_ARGS[@]}"
sleep 45; shot live-0-boot
wait_ssh 60 || fail "the live system did not answer over SSH within 10 minutes"
log "live system up"
sleep 20; shot live-1-installer
S 'mokutil --sb-state; cat /proc/cmdline; findmnt /; ls -l /dev/tpm*; cat /sys/class/tpm/tpm0/tpm_version_major; systemctl --failed --no-legend' > "$OUT/live-system.txt" 2>&1 || true
grep -q "SecureBoot $SBSTATE" "$OUT/live-system.txt" || fail "Secure Boot is not $SB in the live system"
# Windows registers itself in the firmware: the install must keep this entry.
S "efibootmgr -c -d /dev/vda -p 1 -L 'Windows Boot Manager' -l '\\EFI\\Microsoft\\Boot\\bootmgfw.efi'" > "$OUT/efibootmgr-create.txt" 2>&1 || fail "could not add the Windows Boot Manager entry: $(tail -c 300 "$OUT/efibootmgr-create.txt")"

# ── 2. probe, plan ────────────────────────────────────────────────────────────────────────────
log "probe"
S '/usr/libexec/arka-install probe' > "$OUT/probe.json" || fail "probe"
log "plan next to Windows"
rc=0
S "mkdir -p /run/arka-install && /usr/libexec/arka-install plan --disk /dev/vda --mode free ${TPMARG[*]:-} --image oci:/usr/lib/arka-install/image --keymap us --out /run/arka-install/plan.json" \
  > "$OUT/plan.json" || rc=$?
if [ "$MODE" = refused ]; then
  [ "$rc" = 3 ] || fail "plan exited $rc, not 3 (refused): $(tail -c 600 "$OUT/plan.json")"
  grep -q elsewhere "$OUT/plan.json" || fail "the refusal does not say 'elsewhere': $(tail -c 600 "$OUT/plan.json")"
  msg=$(python3 -c 'import json,sys
for l in open(sys.argv[1]):
    try: print(json.loads(l)["message"])
    except Exception: pass' "$OUT/plan.json")
  pass "plan refused: $msg"
  stop_vm; finish; chmod -R a+rX "$OUT"; log "PASS"; exit 0
fi
[ "$rc" = 0 ] || fail "plan: $(tail -c 600 "$OUT/plan.json")"
planinfo=$(python3 - "$OUT/plan.json" "$MODE" <<'PY'
import json, sys
p = json.load(open(sys.argv[1])); mode = sys.argv[2]
kind = next(iter(p["esp_choice"]))
rows = sorted([r for r in p["rows"] if r.get("file") and r["activity"] == "create"], key=lambda r: r["offset"])
labels = [r["label"] for r in rows]
want = ["arka-boot", "arka-root"] + (["arka-esp"] if mode == "new" else [])
assert kind.lower() == mode, f"esp_choice is {kind}, expected {mode}"
assert labels == want, f"created partitions in order {labels}, expected {want}"
print("\t".join([kind, ",".join(l.replace("arka-", "") for l in labels), p["efi_vendor"], p["entry_label"], p.get("esp_node") or ""]))
PY
) || fail "the plan is not what this layout needs: $planinfo"
IFS=$'\t' read -r KIND ORDER VENDOR ENTRY ESPNODE <<< "$planinfo"
pass "plan esp_choice=$KIND order=$ORDER"
if [ "${WIN_BITLOCKER:-1}" = 1 ]; then
  # The data partition carries a BitLocker header: the plan the screens show must say so.
  python3 - "$OUT/plan.json" <<'PY' || fail "the plan has no BitLocker warning"
import json, sys
p = json.load(open(sys.argv[1]))
w = [x for x in p["warnings"] if "BitLocker" in x and "aka.ms/myrecoverykey" in x]
assert w, p["warnings"]
assert p["disk"]["bitlocker"], p["disk"]
print("BitLocker warning in the plan:", w[0])
PY
  log "plan carries the BitLocker warning"
fi

# ── 3. apply ──────────────────────────────────────────────────────────────────────────────────
log "apply"
rc=0
printf '%s\n' "$SECRET" | S '/usr/libexec/arka-install apply --plan /run/arka-install/plan.json' > "$OUT/apply.out" 2> "$OUT/apply.err" || rc=$?
S 'cat /run/arka-install/install.log' > "$OUT/install.log" 2>&1 || true
S 'efibootmgr -v' > "$OUT/efibootmgr-live.txt" 2>&1 || true
shot live-2-after-apply
[ "$rc" = 0 ] || fail "apply exited $rc: $(tail -c 800 "$OUT/apply.out")"
RK=$(python3 -c 'import json,sys
for l in open(sys.argv[1]):
    try: e = json.loads(l)
    except ValueError: continue
    if e.get("event") == "done": print(e["result"].get("recovery_key") or "")' "$OUT/apply.out")
[ -n "$RK" ] || fail "apply showed no recovery key"
if grep -qF "$SECRET" "$OUT/install.log" "$OUT/apply.out" "$OUT/apply.err"; then fail "the PIN or passphrase is in a log"; fi
if grep -qF "$RK" "$OUT/install.log" "$OUT/apply.err"; then fail "the recovery key is in a log"; fi
# Only the screen gets the key: keep it out of the uploaded results.
sed -i "s/$RK/RECOVERY-KEY/" "$OUT/apply.out"
grep -q "verify FAILED" "$OUT/install.log" && fail "the installer's own checks failed: $(grep 'verify FAILED' "$OUT/install.log" | head -3)"
pass "apply exit 0; secret in no log"
stop_vm

# ── 4. what the install left ──────────────────────────────────────────────────────────────────
log "check Windows, the EFI partitions and the firmware entries"
sgdisk -p "$W/win.raw" > "$OUT/gpt-after.txt"
bash "$H/check-windows.sh" verify "$W/win.raw" "$W/gpt-before" "$MODE" "$NPARTS" "$VENDOR" | tee "$OUT/windows-check.txt" || fail "Windows or an EFI partition changed: $(cat "$OUT/windows-check.txt")"
pass "$(grep '^kept partitions identical' "$OUT/windows-check.txt")"
pass "$(grep -E '^(other ESPs byte-identical|shared ESP: only)' "$OUT/windows-check.txt")"
BOOTN=$(pnum arka-boot); ROOTN=$(pnum arka-root)
if [ "$MODE" = new ]; then
  ESPN=$(pnum arka-esp); ESPNODE=/dev/vda$ESPN
else
  ESPN=1; ESPNODE=/dev/vda1
fi
ESPUUID=$(sgdisk -i "$ESPN" "$W/win.raw" | awk '/unique GUID/ {print tolower($4)}')
HEADER="LAYOUT $LAYOUT mode=$MODE esp=$ESPNODE sb=$SB"
grep -qi "Windows Boot Manager.*HD(1,GPT,$WINUUID" "$OUT/efibootmgr-live.txt" || fail "the Windows Boot Manager firmware entry is gone or changed: $(cat "$OUT/efibootmgr-live.txt")"
grep -qi "$ENTRY.*HD($ESPN,GPT,$ESPUUID" "$OUT/efibootmgr-live.txt" || fail "no \"$ENTRY\" entry on $ESPNODE ($ESPUUID): $(cat "$OUT/efibootmgr-live.txt")"
pass "firmware: \"Windows Boot Manager\" kept; \"$ENTRY\" -> $ESPUUID"
# bootuuid.cfg on the EFI partition ArkaOS uses: the Windows fallback must be in it.
estart=$(sgdisk -i "$ESPN" "$W/win.raw" | awk '/First sector/ {print $3}')
mtype -i "$W/win.raw@@$((estart * 512))" "::EFI/$VENDOR/bootuuid.cfg" > "$OUT/bootuuid.cfg" 2>/dev/null || fail "no EFI/$VENDOR/bootuuid.cfg on $ESPNODE"
grep -q '^# arka-install: Windows fallback begin' "$OUT/bootuuid.cfg" && grep -q '^# arka-install: Windows fallback end' "$OUT/bootuuid.cfg" || fail "bootuuid.cfg has no Windows fallback: $(cat "$OUT/bootuuid.cfg")"
BUSUM=$(sha256sum < "$OUT/bootuuid.cfg" | cut -c1-64)
pass "bootuuid.cfg fallback present sha256=$BUSUM"

# ── 5. the installed system ───────────────────────────────────────────────────────────────────
SECRET_NOW=$SECRET
log "boot the installed disk"
tpm_on
vm installed "${TPM_ARGS[@]}"
unlock installed "secret"
log "installed system up"
sleep 30; shot installed-3-running
S 'bootc status; echo; cat /proc/cmdline; echo; findmnt /sysroot; echo; efibootmgr -v; echo; cat /boot/grub2/custom.cfg; echo; mokutil --sb-state; systemctl is-system-running; echo; systemd-cryptenroll "$(blkid -t TYPE=crypto_LUKS -o device)"; echo "efi-mount: $(findmnt -n -o SOURCE /boot/efi)"; bootupctl status; ls -Z /boot/bootupd-state.json' \
  > "$OUT/installed-system.txt" 2>&1 || true
# bootupd must know its EFI component (its updates rely on that state), and with its own EFI
# partition ArkaOS keeps that partition at /boot/efi: bootupd's updates use a mounted ESP and would
# otherwise write to every EFI partition on the disk, Windows' one included.
grep -q "^Component EFI" "$OUT/installed-system.txt" || fail "bootupctl status shows no EFI component"
if [ "$MODE" = new ]; then
  grep -qx "efi-mount: $ESPNODE" "$OUT/installed-system.txt" || fail "/boot/efi is not ArkaOS's own EFI partition $ESPNODE: $(grep efi-mount "$OUT/installed-system.txt")"
  pass "/boot/efi is ArkaOS's own EFI partition ($ESPNODE)"
fi
awk '/^  booted:/{b=1} /^  rollback:/{b=0} b && /imageDigest: sha256:/{f=1} END{exit !f}' "$OUT/installed-system.txt" || fail "bootc status did not report a booted image"
grep -q "Windows" "$OUT/installed-system.txt" || fail "no Windows entry in custom.cfg"
# The disk's keys: the TPM one (hp100) or the passphrase, and the recovery key; no other (the one-time key is gone).
keys=$(awk '/^SLOT/{k=1; next} /^efi-mount:/{k=0} k && NF==2{print $2}' "$OUT/installed-system.txt" | sort | tr '\n' ' ')
[ "$keys" = "$KEYS" ] || fail "the disk's keys are '$keys', not '$KEYS'"
how="$([ "$TPMPIN" = 1 ] && echo 'TPM + PIN' || echo passphrase)"

# 7. Windows through the firmware entry: BootNext, then reboot.
WINNUM=$(S efibootmgr | awk '/Windows Boot Manager/ {print substr($1, 5, 4); exit}')
[ -n "$WINNUM" ] || fail "no Windows Boot Manager entry in the installed system's firmware list"
S "efibootmgr -n $WINNUM" > "$OUT/efibootmgr-next.txt" 2>&1 || fail "efibootmgr -n failed"
S 'systemctl reboot' 2>/dev/null || true
t=$(marker_wait "$OUT/installed-serial.log" 180) || fail "Windows did not start through the firmware entry (Boot$WINNUM) within 180 s"
pass "Windows via firmware entry, Secure Boot $SB (Boot$WINNUM, $t s)"
for _ in $(seq 30); do vm_gone && break; sleep 2; done; kill_vm

# 8. Windows through the GRUB entry: boot the installed system again and ask GRUB for it once.
log "boot the installed disk again, for the GRUB entry"
tpm_on
vm installed2 "${TPM_ARGS[@]}"
unlock installed2 "secret"
method=grub2-reboot
# /boot is mounted read-only on ArkaOS: grub2-reboot writes /boot/grub2/grubenv.
if S 'mount -o remount,rw /boot && grub2-reboot Windows' > "$OUT/grub2-reboot.txt" 2>&1; then
  S 'systemctl reboot' 2>/dev/null || true
  t=$(marker_wait "$OUT/installed2-serial.log" 120) || t=""
else
  t=""
fi
if [ -z "$t" ]; then
  # grub2-reboot did nothing (or is not there): pick the entry on the menu with the keyboard.
  method=keys
  log "grub2-reboot did not start Windows: trying the keys (down, then return)"
  python3 "$H/qmp.py" "$W/qmp" quit 2>/dev/null || true; sleep 3; kill_vm
  tpm_on
  vm installed3 "${TPM_ARGS[@]}"
  sleep 12
  python3 "$H/qmp.py" "$W/qmp" key down ret || true
  t=$(marker_wait "$OUT/installed3-serial.log" 120) || fail "Windows did not start through the GRUB entry (grub2-reboot and keys both tried)"
fi
pass "Windows via GRUB entry, Secure Boot $SB ($method, $t s)"
for _ in $(seq 30); do vm_gone && break; sleep 2; done; kill_vm

# 9. hp100: the recovery key, without the TPM.
if [ "$BASE" = hp100 ]; then
  log "boot the installed disk without a TPM: the recovery key"
  vm recovery
  SECRET_NOW=$RK
  unlock recovery "recovery key"
  log "installed system up (recovery key)"
  stop_vm
  pass "installed boots ($how); recovery key boot (hp100)"
else
  pass "installed boots ($how)"
fi

# 10. hp100: only ArkaOS's system partition deleted. What happens is not decided: recorded, not judged.
if [ "$BASE" = hp100 ]; then
  log "delete only the system partition ($ROOTN); boot with no keys for 240 s (information only)"
  sgdisk -d "$ROOTN" "$W/win.raw" > /dev/null
  tpm_on
  vm rootonly "${TPM_ARGS[@]}"
  sleep 240; shot rootonly
  kill_vm
  last=$(strings -a "$OUT/rootonly-serial.log" | grep -v '^\s*$' | tail -5 | tr '\n' '|')
  if grep -aq "$MARK" "$OUT/rootonly-serial.log"; then last="$last (Windows started by itself)"; else last="$last (Windows did not start)"; fi
  say "INFO root-only deletion: $last"
fi

# 11. the deletion test: boot (and system) partition gone, nobody touches the keyboard.
log "delete ArkaOS's boot partition ($BOOTN) and system partition ($ROOTN); boot with no input"
sgdisk -d "$BOOTN" "$W/win.raw" > /dev/null
sgdisk -d "$ROOTN" "$W/win.raw" > /dev/null 2>&1 || true
tpm_on
t0=$SECONDS
vm deleted "${TPM_ARGS[@]}"
t=$(marker_wait "$OUT/deleted-serial.log" 180) || { shot deleted; fail "Windows did not start by itself within 180 s after the deletion"; }
t=$((SECONDS - t0))
shot deleted
for _ in $(seq 30); do vm_gone && break; sleep 2; done; kill_vm
pass "deletion: boot+root removed -> Windows in $t s, no keypress"
pend=$(sgdisk -i "$PBEFORE" "$W/win.raw" | awk '/Last sector/ {print $3}')
sfdisk -F "$W/win.raw" > "$OUT/free-after-deletion.txt" 2>&1 || true
awk -v want=$((pend + 1)) '$1 ~ /^[0-9]+$/ && $1 == want {f=1} END {exit !f}' "$OUT/free-after-deletion.txt" \
  || fail "no free area starts at $((pend + 1)) (the end of partition $PBEFORE + 1): $(cat "$OUT/free-after-deletion.txt")"
pass "freed space starts at $((pend + 1)) = end of partition $PBEFORE + 1"
bash "$H/check-windows.sh" verify "$W/win.raw" "$W/gpt-before" "$MODE" "$NPARTS" "$VENDOR" | tee "$OUT/windows-check-after-deletion.txt" || fail "after the deletion, Windows or an EFI partition changed"
sgdisk -p "$W/win.raw" > "$OUT/gpt-after-deletion.txt"

need "plan esp_choice" "apply exit 0" "kept partitions" "firmware:" "bootuuid.cfg fallback" "installed boots" \
     "Windows via firmware entry" "Windows via GRUB entry" "deletion:" "freed space starts" || { finish; exit 1; }
finish
chmod -R a+rX "$OUT"
log "PASS"
