#!/bin/sh
# Build arka-paste: build.sh OUTPUT. Needs gcc, wayland-devel, wayland-protocols-devel and plasma-wayland-protocols.
set -eu
here=$(cd "$(dirname "$0")" && pwd); out=$1; work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
fake=${FAKE_INPUT_XML:-/usr/share/plasma-wayland-protocols/fake-input.xml}
control=/usr/share/wayland-protocols/staging/ext-data-control/ext-data-control-v1.xml
wayland-scanner client-header "$fake" "$work/fake-input-client.h"
wayland-scanner private-code "$fake" "$work/fake-input.c"
wayland-scanner client-header "$control" "$work/ext-data-control-client.h"
wayland-scanner private-code "$control" "$work/ext-data-control.c"
gcc -O2 -Wall -Wextra -Werror -I"$work" -o "$out" "$here/arka-paste.c" "$work/fake-input.c" "$work/ext-data-control.c" -lwayland-client
