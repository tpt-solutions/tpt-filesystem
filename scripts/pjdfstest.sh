#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Runs the pjdfstest POSIX suite (https://github.com/pjd/pjdfstest) against a fresh
# tpt-filesystem image mounted through FUSE, then unmounts and checks the image.
#
# pjdfstest is GPL-2.0 and is fetched at run time, pinned to a commit. It is not part of
# this repository, and nothing from it is shipped.
#
# Needs Linux with /dev/fuse, root (mount(2) and pjdfstest's user switching), git, autoconf,
# automake, libtool, make, and perl with the TAP harness (prove). Usage:
#
#   sudo scripts/pjdfstest.sh [BIN_DIR]      # BIN_DIR defaults to target/debug
#
# Exits 0 only when every test passes and the image is clean afterwards.

set -euo pipefail

PJDFSTEST_REF=85a8aea9e685999ef0540392fd80535f873d7ff7
BIN="${1:-target/debug}"
for tool in tpt-filesystem-mkfs tpt-filesystem-fuse tpt-filesystem-fsck tpt-filesystem-scrub; do
    [ -x "$BIN/$tool" ] || { echo "missing $BIN/$tool (run cargo build first)" >&2; exit 1; }
done
[ -c /dev/fuse ] || { echo "/dev/fuse is not available" >&2; exit 1; }
[ "$(id -u)" -eq 0 ] || { echo "run as root" >&2; exit 1; }

work="$(mktemp -d)"
image="$work/disk.img"
mnt="$work/mnt"
src="$work/pjdfstest"
mkdir "$mnt"
fuse_pid=""

unmount() {
    if mountpoint -q "$mnt"; then
        umount "$mnt" || fusermount3 -u "$mnt" || true
    fi
    if [ -n "$fuse_pid" ]; then
        for _ in $(seq 50); do kill -0 "$fuse_pid" 2>/dev/null || break; sleep 0.1; done
        kill "$fuse_pid" 2>/dev/null || true
        wait "$fuse_pid" 2>/dev/null || true
        fuse_pid=""
    fi
}
cleanup() {
    unmount
    rm -rf "$work"
}
trap cleanup EXIT

echo "fetching pjdfstest at $PJDFSTEST_REF"
git clone --quiet https://github.com/pjd/pjdfstest "$src"
git -C "$src" checkout --quiet "$PJDFSTEST_REF"

echo "building pjdfstest"
(cd "$src" && autoreconf -ifs >/dev/null && ./configure >/dev/null && make pjdfstest >/dev/null)

echo "formatting $image"
"$BIN/tpt-filesystem-mkfs" --size 512M --block-size 4096 --log-size 4M "$image" >/dev/null

echo "mounting $mnt (with --allow-other, so pjdfstest can switch users)"
"$BIN/tpt-filesystem-fuse" --allow-other "$image" "$mnt" &
fuse_pid=$!
for _ in $(seq 100); do mountpoint -q "$mnt" && break; sleep 0.1; done
mountpoint -q "$mnt" || { echo "the filesystem did not mount" >&2; exit 1; }

echo "running the suite (this takes a few minutes)"
status=0
(cd "$mnt" && prove -r "$src/tests") || status=$?

unmount
echo "checking the image after unmount"
"$BIN/tpt-filesystem-scrub" "$image"
"$BIN/tpt-filesystem-fsck" "$image"
if [ "$status" -ne 0 ]; then
    echo "pjdfstest reported failures (prove exit $status)" >&2
    exit "$status"
fi
echo "pjdfstest passed and the image is clean"
