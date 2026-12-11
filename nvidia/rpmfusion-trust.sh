#!/bin/bash
# Used only by Containerfile.nvidia, inside build stages. Installs RPM Fusion's release packages
# after checking the repository signing key against fingerprints pinned in the Containerfile
# (from https://rpmfusion.org/keys, "Currently Used Keys", Fedora 33-46).
# The key is taken out of the release RPM, its fingerprint is compared, only then is it imported;
# dnf then checks the release RPM's own signature (localpkg_gpgcheck).
# Usage: rpmfusion-trust.sh FREE_FINGERPRINT NONFREE_FINGERPRINT
set -euo pipefail
fpr_free=$1
fpr_nonfree=$2
rel=$(rpm -E %fedora)
check_and_install() {
    flavour=$1 want=$2
    rpmfile=/tmp/rpmfusion-$flavour-release.rpm
    curl -fsSL --retry 3 -o "$rpmfile" \
        "https://mirrors.rpmfusion.org/$flavour/fedora/rpmfusion-$flavour-release-$rel.noarch.rpm"
    mkdir -p "/tmp/rf-$flavour"
    (cd "/tmp/rf-$flavour" && rpm2cpio "$rpmfile" | cpio -idm --quiet)
    keyfile=/tmp/rf-$flavour/etc/pki/rpm-gpg/RPM-GPG-KEY-rpmfusion-$flavour-fedora-2020
    test -s "$keyfile"
    got=$(gpg --show-keys --with-colons "$keyfile" | awk -F: '$1=="fpr"{print $10; exit}')
    if [ "$got" != "$want" ]; then
        echo "nvidia: RPM Fusion $flavour key fingerprint mismatch: got $got, want $want" >&2
        exit 1
    fi
    rpmkeys --import "$keyfile"
    dnf install -y -q --setopt=localpkg_gpgcheck=1 "$rpmfile"
}
check_and_install free "$fpr_free"
check_and_install nonfree "$fpr_nonfree"
