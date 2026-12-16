#!/bin/bash
# newer-kernel.sh FILE — image build step: install the kernel named in FILE when Fedora's kernel for
# this release is older, for a fix users need before Fedora brings it.
#
# FILE holds one line such as 7.4.0-1.fc46 (comments start with #); no line means Fedora's kernel stays.
# The packages are Fedora's own, from its build server: their signatures are checked here, and the kernel
# is signed for Secure Boot like any other Fedora kernel. Once this release has the same or a newer
# kernel, this step does nothing.
set -euo pipefail
want=$(sed 's/#.*//' "$1" | tr -d '[:space:]')
have=$(rpm -q --qf '%{VERSION}-%{RELEASE}' kernel-core)
if [ -z "$want" ]; then
    echo "newer-kernel: keeping Fedora's $have"
    exit 0
fi
[[ $want =~ ^([0-9.]+)-([A-Za-z0-9._]+\.fc([0-9]+))$ ]] || { echo "newer-kernel: not a kernel build: $want" >&2; exit 1; }
version=${BASH_REMATCH[1]} release=${BASH_REMATCH[2]} fedora=${BASH_REMATCH[3]}
if [ "$(rpm --eval "%{lua:print(rpm.vercmp('$have', '$want'))}")" -ge 0 ]; then
    echo "newer-kernel: Fedora's $have is not older than $want, keeping it"
    exit 0
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
key=/etc/pki/rpm-gpg/RPM-GPG-KEY-fedora-$fedora-primary
rpmkeys --dbpath "$tmp/keys" --import "$key"
mkdir -m 700 "$tmp/gpg"
keyid=$(GNUPGHOME=$tmp/gpg gpg --show-keys --with-colons "$key" | awk -F: '$1 == "pub" { print tolower(substr($5, 9)); exit }')
mapfile -t names < <(rpm -qa --qf '%{NAME}\n' kernel kernel-core kernel-modules kernel-modules-core kernel-modules-extra)
for name in "${names[@]}"; do
    file=$name-$version-$release.x86_64.rpm
    curl -fsSL --retry 5 --retry-all-errors -o "$tmp/$file" \
        "https://kojipkgs.fedoraproject.org/packages/kernel/$version/$release/data/signed/$keyid/x86_64/$file"
    # "digests OK" alone is what an unsigned package gets
    rpmkeys --dbpath "$tmp/keys" --checksig "$tmp/$file" | grep -q ': digests signatures OK$' ||
        { echo "newer-kernel: $file is not signed by Fedora $fedora" >&2; exit 1; }
done

# An image holds one kernel, and the build makes its initramfs later, so kernel-install stays out of it.
export KERNEL_INSTALL_BYPASS=1
rpm -e --nodeps "${names[@]}"
rm -rf "/usr/lib/modules/$have.x86_64"
rpm -i "$tmp"/*.rpm
# The package also writes to /boot. The image keeps /boot empty: anything there makes
# systemd mount the EFI partition at /efi, which does not exist, and efi.automount fails.
find /boot -mindepth 1 -maxdepth 1 -name "*$version-$release*" -delete
depmod -a "$version-$release.x86_64"
[ "$(ls /usr/lib/modules)" = "$version-$release.x86_64" ] && [ -s "/usr/lib/modules/$version-$release.x86_64/vmlinuz" ] ||
    { echo "newer-kernel: unexpected kernels:" /usr/lib/modules/* >&2; exit 1; }
[ -z "$(ls -A /boot)" ] || { echo "newer-kernel: /boot is not empty:" /boot/* /boot/.[!.]* >&2; exit 1; }
echo "newer-kernel: $have replaced by $version-$release"
