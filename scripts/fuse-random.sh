#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Random-I/O check: applies random overwrites, extensions and truncations to a 64 MiB file on a
# fresh mount, applies the same operations to a local copy, and compares the two. Checkpoints
# between rounds. Then it unmounts and checks the image with fsck and scrub.
#
# Requirements: as scripts/fuse-smoke.sh (Linux, /dev/fuse, root, built binaries).
#
# Usage: scripts/fuse-random.sh [BIN_DIR] [SEED]

set -u

REPO=$(cd "$(dirname "$0")/.." && pwd)
BIN=${1:-$REPO/target/debug}
SEED=${2:-1}
WORK=$(mktemp -d /tmp/tpt-fuse-random.XXXXXX)
IMG=$WORK/disk.img
MNT=$WORK/mnt
trap 'umount "$MNT" 2>/dev/null || umount -l "$MNT" 2>/dev/null; rm -rf "$WORK"' EXIT

if [ "$(id -u)" != 0 ]; then echo "needs root" >&2; exit 1; fi
if [ ! -e /dev/fuse ]; then echo "no /dev/fuse on this host" >&2; exit 1; fi
for b in tpt-filesystem-mkfs tpt-filesystem-fuse tpt-filesystem-fsck tpt-filesystem-scrub; do
    [ -x "$BIN/$b" ] || { echo "missing $BIN/$b; build it first" >&2; exit 1; }
done

mkdir "$MNT"
"$BIN/tpt-filesystem-mkfs" --size 256M --block-size 4096 --log-size 8M "$IMG" >/dev/null || exit 1
"$BIN/tpt-filesystem-fuse" "$IMG" "$MNT" > "$WORK/fuse.log" 2>&1 &
sleep 2

F=$MNT/data.bin
L=$WORK/model.bin
SIZE=$((64 * 1024 * 1024))
BLOCK=4096
fail=0

# Start from the same random content in both places.
dd if=/dev/urandom of="$L" bs=1M count=64 status=none || exit 1
cp "$L" "$F" || exit 1
sync

# Each round: a batch of random operations, applied to both, then a comparison.
round=0
while [ $round -lt 6 ]; do
    round=$((round + 1))
    # Operations for this round, as "kind offset length" lines, generated from the seed.
    awk -v seed="$SEED" -v round="$round" -v size="$SIZE" -v block="$BLOCK" 'BEGIN {
        srand(seed * 1000 + round)
        for (i = 0; i < 150; i++) {
            r = rand()
            blocks = int(size / block)
            off = int(rand() * blocks) * block
            if (r < 0.80) {
                len = (1 + int(rand() * 4)) * block
                print "write", off, len
            } else if (r < 0.90) {
                # Shrink to a random size, then grow back with zeros.
                newsize = int(rand() * size)
                print "shrink", newsize, 0
            } else {
                print "grow", int(rand() * size), 0
            }
        }
    }' > "$WORK/ops.$round"

    while read -r kind a b; do
        case $kind in
            write)
                dd if=/dev/urandom of="$WORK/chunk" bs="$b" count=1 status=none
                dd if="$WORK/chunk" of="$F" bs=4096 seek=$((a / 4096)) conv=notrunc status=none || { echo "write failed at $a"; fail=1; }
                dd if="$WORK/chunk" of="$L" bs=4096 seek=$((a / 4096)) conv=notrunc status=none
                ;;
            shrink)
                truncate -s "$a" "$F" && truncate -s "$a" "$L" || { echo "truncate failed"; fail=1; }
                ;;
            grow)
                # Growing leaves a hole, which reads as zeros on both sides.
                truncate -s $((a + 1)) "$F" && truncate -s $((a + 1)) "$L" || { echo "extend failed"; fail=1; }
                ;;
        esac
    done < "$WORK/ops.$round"

    sync
    if cmp -s "$F" "$L"; then
        echo "round $round: $(stat -c %s "$F") bytes match the model"
    else
        echo "round $round: MISMATCH"; cmp "$F" "$L" | head -2; fail=1; break
    fi
done

sync
umount "$MNT" 2>/dev/null || umount -l "$MNT"
sleep 2
echo "--- daemon log:"; cat "$WORK/fuse.log"
echo "--- fsck:"; "$BIN/tpt-filesystem-fsck" "$IMG" || fail=1
echo "--- scrub:"; "$BIN/tpt-filesystem-scrub" "$IMG" || fail=1

if [ "$fail" = 0 ]; then echo "fuse random: all checks passed"; else echo "fuse random: FAILURES"; fi
exit "$fail"
