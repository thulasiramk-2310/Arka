#!/usr/bin/env python3
"""Last step of the image build: put every file that no Fedora package owns in a piece of its own.

An update downloads the pieces of the image that changed. Files without a package used to share one
piece with the start-up image (about 275 MB), so a changed log line downloaded all of it again.
rpm-ostree gives each value of the user.component attribute its own piece (image.yml splits the image).
Everything in /var is included: packages write caches there that differ on every build."""
import os
import subprocess
import sys

COMPONENT = b"arkaos-files"
TOP = ["/etc", "/opt", "/usr", "/var"]


def real(path, seen={}):
    """The path with its folder's links followed: packages may say /lib64 or /usr/sbin."""
    folder, name = os.path.split(path)
    if folder not in seen:
        seen[folder] = os.path.realpath(folder)
    return os.path.join(seen[folder], name)


def main():
    listed = subprocess.run(["rpm", "-qa", "--qf", "[%{FILENAMES}\\n]"], check=True, capture_output=True).stdout
    owned = {real(os.fsdecode(line)) for line in listed.splitlines() if line}
    if len(owned) < 10000:
        sys.exit(f"mark-own-files: rpm listed only {len(owned)} files")
    # The build mounts a few things into the image (/etc/hosts, resolv.conf); those are not ours to mark.
    with open("/proc/self/mountinfo") as mounts:
        mounted = {line.split()[4] for line in mounts}
    count = size = 0
    for top in TOP:
        for folder, folders, names in os.walk(top):
            folders[:] = [d for d in folders if os.path.join(folder, d) not in mounted]
            for name in names:
                path = os.path.join(folder, name)
                # rpm-ostree handles the start-up image itself
                if path in mounted or os.path.islink(path) or not os.path.isfile(path) or name == "initramfs.img":
                    continue
                if path in owned and not path.startswith("/var/"):
                    continue
                os.setxattr(path, "user.component", COMPONENT)
                count += 1
                size += os.path.getsize(path)
    print(f"mark-own-files: {count} files, {size / 1e6:.0f} MB")


if __name__ == "__main__":
    main()
