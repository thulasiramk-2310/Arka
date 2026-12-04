#!/bin/bash
# make-dynamic.sh: how wallpapers/dynamic/arka-peaks.avif was made. Run by hand, not by the image build.
#
#   make-dynamic.sh MORNING.png DAY.png EVENING.png NIGHT.png [OUTDIR]
#
# The four pictures are one artwork lit for morning, day, evening and night. The originals were 820x461;
# they were enlarged 4x with Real-ESRGAN (realesrgan-ncnn-vulkan v0.2.5.0, model realesrgan-x4plus),
# which this script expects on PATH, then scaled to 3840x2160 with a little grain against banding.
#
# The result is a "solar" dynamic wallpaper for plasma-wallpapers-dynamic: manifest.json places each
# picture on the sun's path (Night until dawn, Morning from sunrise, Day from mid-morning, Evening late
# afternoon, Night again after dusk) and the wallpaper blends between them as the sun moves.
#
# kdynamicwallpaperbuilder (5.0.1) always encodes at libavif's default quality, which leaves visible
# blocks in the night sky. This script builds a copy of it in a Fedora container that reads the quality
# from KDW_QUALITY, and encodes at 92. The system itself uses Fedora's unchanged plugin to show it.
#
# The image build also pulls the four pictures back out of the AVIF with ImageMagick as plain wallpapers;
# those come out 2 to 4 levels (of 255) brighter than the pictures that went in.
set -euo pipefail

[ $# -ge 4 ] || { echo "usage: make-dynamic.sh MORNING DAY EVENING NIGHT [OUTDIR]" >&2; exit 2; }
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${5:-$HERE}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

i=0
for name in Morning Day Evening Night; do
    i=$((i + 1))
    src=${!i}
    realesrgan-ncnn-vulkan -i "$src" -o "$WORK/$name-x4.png" -n realesrgan-x4plus -s 4 >/dev/null
    magick "$WORK/$name-x4.png" -depth 16 -filter Lanczos -resize '3840x2160!' -attenuate 0.06 +noise Gaussian \
        -depth 8 -quality 95 -sampling-factor 4:4:4 "$WORK/Arka-Peaks-$name.jpg"
done
cp "$HERE/manifest.json" "$WORK/"

podman run --rm -v "$WORK:/w:Z" docker.io/library/fedora:44 bash -c '
    set -e
    dnf install -y -q dnf-plugins-core cpio >/dev/null
    dnf builddep -y -q plasma-wallpapers-dynamic >/dev/null
    cd /tmp && dnf download -q --source plasma-wallpapers-dynamic
    rpm2cpio plasma-wallpapers-dynamic-*.src.rpm | cpio -id --quiet
    tar xf plasma5-wallpapers-dynamic-*.tar.* && cd plasma5-wallpapers-dynamic-*/
    sed -i "s/    encoder->speed = speed.value_or(AVIF_SPEED_DEFAULT);/&\n    encoder->quality = qEnvironmentVariableIntValue(\"KDW_QUALITY\") ? qEnvironmentVariableIntValue(\"KDW_QUALITY\") : AVIF_QUALITY_DEFAULT;/" \
        src/lib/kdynamicwallpaperwriter.cpp
    grep -q "encoder->quality" src/lib/kdynamicwallpaperwriter.cpp
    cmake -S . -B build -DCMAKE_BUILD_TYPE=Release >/dev/null
    cmake --build build --target kdynamicwallpaperbuilder -j"$(nproc)" >/dev/null
    cd /w && KDW_QUALITY=92 LD_LIBRARY_PATH=/tmp/plasma5-wallpapers-dynamic-5.0.1/build/bin \
        /tmp/plasma5-wallpapers-dynamic-5.0.1/build/bin/kdynamicwallpaperbuilder manifest.json --output arka-peaks.avif
'
cp "$WORK/arka-peaks.avif" "$OUT/arka-peaks.avif"
echo "$OUT/arka-peaks.avif"
