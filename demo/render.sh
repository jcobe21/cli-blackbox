#!/bin/bash
# Render demo.tape into terminal.mp4 with VHS in a container (nothing is
# installed on the host). Needs podman, and `bbx` (static musl build) and
# `glow` binaries copied into this folder.
set -e
cd "$(dirname "$0")"
for b in bbx glow; do [ -x "$b" ] || { echo "copy a $b binary into $(pwd) first" >&2; exit 1; }; done
podman image exists localhost/bbx-vhs || podman build -q -t bbx-vhs -f Containerfile .
podman run --rm --hostname lab -v "$PWD":/vhs:Z -w /vhs localhost/bbx-vhs demo.tape
