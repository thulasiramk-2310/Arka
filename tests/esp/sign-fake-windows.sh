#!/bin/bash
# sign-fake-windows.sh DIR: make the fake Windows loader (DIR/Shell.efi, from fake-windows.sh) bootable
# with Secure Boot on. A throwaway key signs it, and the key's certificate is added to the `db` of
# Fedora's Secure Boot firmware variables; Microsoft's and Fedora's keys stay, so the installed
# system's shim and GRUB boot as they do on a real computer.
#   DIR/db.key db.crt        the throwaway key (never reused)
#   DIR/Shell.signed.efi     Shell.efi signed with it (windows-disk.sh prefers it)
#   DIR/vars-secboot.fd      raw OVMF variables: Fedora's secboot vars + db.crt
# Needs: openssl, sbsign (apt: sbsigntool), qemu-img, python3 with venv (apt: python3-venv),
# bsdtar (apt: libarchive-tools, used by fake-windows.sh). OVMF_VARS: the qcow2
# OVMF_VARS_4M.secboot.qcow2 (default $HOME/ovmf/OVMF_VARS_4M.secboot.qcow2).
set -euo pipefail
dir=${1:?usage: sign-fake-windows.sh DIR}
vars=${OVMF_VARS:-$HOME/ovmf/OVMF_VARS_4M.secboot.qcow2}
[ -s "$dir/Shell.efi" ] || { echo "$dir/Shell.efi is missing: run fake-windows.sh first" >&2; exit 1; }
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj /CN=arka-test-db \
  -keyout "$dir/db.key" -out "$dir/db.crt" 2>/dev/null
sbsign --key "$dir/db.key" --cert "$dir/db.crt" --output "$dir/Shell.signed.efi" "$dir/Shell.efi"
[ -x "$dir/venv/bin/virt-fw-vars" ] || { python3 -m venv "$dir/venv" && "$dir/venv/bin/pip" install -q virt-firmware; }
qemu-img convert -O raw "$vars" "$dir/vars-base.fd"
"$dir/venv/bin/virt-fw-vars" -i "$dir/vars-base.fd" -o "$dir/vars-secboot.fd" \
  --add-db "$(python3 -c 'import uuid; print(uuid.uuid4())')" "$dir/db.crt"
rm -f "$dir/vars-base.fd"
echo "signed: $(sha256sum < "$dir/Shell.signed.efi" | cut -c1-16)...; vars: $dir/vars-secboot.fd"
