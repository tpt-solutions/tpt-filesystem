#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Real-workload check: clones this repository into a fresh tpt-filesystem mount, reads its
# history, commits, runs garbage collection, and checks the repository with git fsck. Then it
# unmounts and runs fsck on the image.
#
# Requirements: as scripts/fuse-smoke.sh, plus git.
#
# Usage: scripts/fuse-git.sh [BIN_DIR]

set -u

REPO=$(cd "$(dirname "$0")/.." && pwd)
BIN=${1:-$REPO/target/debug}
WORK=$(mktemp -d /tmp/tpt-fuse-git.XXXXXX)
IMG=$WORK/disk.img
MNT=$WORK/mnt
trap 'umount "$MNT" 2>/dev/null || umount -l "$MNT" 2>/dev/null; rm -rf "$WORK"' EXIT

if [ "$(id -u)" != 0 ]; then echo "needs root" >&2; exit 1; fi
if [ ! -e /dev/fuse ]; then echo "no /dev/fuse on this host" >&2; exit 1; fi
command -v git >/dev/null || { echo "needs git" >&2; exit 1; }
for b in tpt-filesystem-mkfs tpt-filesystem-fuse tpt-filesystem-fsck; do
    [ -x "$BIN/$b" ] || { echo "missing $BIN/$b; build it first" >&2; exit 1; }
done

mkdir "$MNT"
"$BIN/tpt-filesystem-mkfs" --size 512M --block-size 4096 --log-size 16M "$IMG" >/dev/null || exit 1
"$BIN/tpt-filesystem-fuse" "$IMG" "$MNT" > "$WORK/fuse.log" 2>&1 &
sleep 2

fail=0
step() { printf '%-30s ' "$1"; }
ok() { echo OK; }
bad() { echo "FAIL: $1"; fail=1; }
G="$MNT/repo"

step "clone"; git clone -q "$REPO" "$G" && ok || bad clone
step "history readable"; [ "$(git -C "$G" log --oneline | wc -l)" -gt 1 ] && ok || bad log
step "status clean"; [ -z "$(git -C "$G" status --short)" ] && ok || bad status
step "git fsck"; git -C "$G" fsck --full >"$WORK/fsck1" 2>&1 && ok || bad "fsck: $(head -3 "$WORK/fsck1")"
step "branch and commit"; git -C "$G" checkout -q -b scratch && echo changed >> "$G/README.md" && \
    git -C "$G" -c user.name=check -c user.email=check@example.invalid commit -qam "scratch change" && ok || bad commit
step "gc"; git -C "$G" gc -q >"$WORK/gc" 2>&1 && ok || bad "gc: $(head -3 "$WORK/gc")"
step "git fsck after gc"; git -C "$G" fsck --full >"$WORK/fsck2" 2>&1 && ok || bad "fsck after gc: $(head -3 "$WORK/fsck2")"

cd / || exit 1
sync
umount "$MNT" 2>/dev/null || umount -l "$MNT"
sleep 2
echo "--- daemon log:"; cat "$WORK/fuse.log"
echo "--- fsck:"; "$BIN/tpt-filesystem-fsck" "$IMG" || fail=1

if [ "$fail" = 0 ]; then echo "fuse git: all checks passed"; else echo "fuse git: FAILURES"; fi
exit "$fail"
