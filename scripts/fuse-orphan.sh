#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Crash check for unlinked open files: a 16 MiB file is unlinked while a descriptor still holds
# it, the daemon is killed, and the image is remounted. The file's blocks must come back, and
# the image must pass fsck.
#
# Requirements: as scripts/fuse-smoke.sh (Linux, /dev/fuse, root, built binaries).
#
# Usage: scripts/fuse-orphan.sh [BIN_DIR]

set -u

REPO=$(cd "$(dirname "$0")/.." && pwd)
BIN=${1:-$REPO/target/debug}
WORK=$(mktemp -d /tmp/tpt-fuse-orphan.XXXXXX)
IMG=$WORK/disk.img
MNT=$WORK/mnt
MNT2=$WORK/mnt2
trap 'for m in "$MNT" "$MNT2"; do umount "$m" 2>/dev/null || umount -l "$m" 2>/dev/null; done; rm -rf "$WORK"' EXIT

if [ "$(id -u)" != 0 ]; then echo "needs root" >&2; exit 1; fi
if [ ! -e /dev/fuse ]; then echo "no /dev/fuse on this host" >&2; exit 1; fi
for b in tpt-filesystem-mkfs tpt-filesystem-fuse tpt-filesystem-fsck; do
    [ -x "$BIN/$b" ] || { echo "missing $BIN/$b; build it first" >&2; exit 1; }
done

fail=0
mkdir "$MNT" "$MNT2"
"$BIN/tpt-filesystem-mkfs" --size 256M --block-size 4096 --log-size 8M "$IMG" >/dev/null || exit 1

"$BIN/tpt-filesystem-fuse" "$IMG" "$MNT" > "$WORK/fuse1.log" 2>&1 &
PID=$!
sleep 2
avail_before=$(df -k --output=avail "$MNT" | tail -1)
dd if=/dev/urandom of="$MNT/big" bs=1M count=16 status=none || fail=1
sync
exec 3< "$MNT/big"
rm "$MNT/big"
# The unlink is only durable after a checkpoint. A file's release makes the driver checkpoint,
# so create and remove a marker file to force one.
printf c > "$MNT/.checkpoint" && rm "$MNT/.checkpoint"
echo "file unlinked while open; avail after unlink: $(df -k --output=avail "$MNT" | tail -1) KiB"

# Crash: kill the daemon with the descriptor still open. The mount stays attached.
kill -9 "$PID"
sleep 2
exec 3<&-
umount -l "$MNT" 2>/dev/null
sleep 1

"$BIN/tpt-filesystem-fuse" "$IMG" "$MNT2" > "$WORK/fuse2.log" 2>&1 &
sleep 2
avail_after=$(df -k --output=avail "$MNT2" | tail -1)
echo "avail before the file: $avail_before KiB, after remount: $avail_after KiB"
# The orphan's 16 MiB must be back. Allow a small margin for metadata written since.
margin=$((512))
if [ "$avail_after" -lt $((avail_before - margin)) ]; then
    echo "FAIL: the orphan's blocks were not released at mount"; fail=1
fi
[ -e "$MNT2/big" ] && { echo "FAIL: the unlinked name came back"; fail=1; }
umount "$MNT2" 2>/dev/null || umount -l "$MNT2"
sleep 1

echo "--- fsck:"; "$BIN/tpt-filesystem-fsck" "$IMG" || fail=1
echo "--- daemon logs:"; cat "$WORK/fuse1.log" "$WORK/fuse2.log"
if [ "$fail" = 0 ]; then echo "fuse orphan: all checks passed"; else echo "fuse orphan: FAILURES"; fi
exit "$fail"
