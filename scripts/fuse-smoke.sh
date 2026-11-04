#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Mounts a fresh tpt-filesystem image through FUSE and exercises it with ordinary tools:
# files, directories, links, attributes, xattrs, flags (lsattr and chattr), a copy of the
# repository's source tree, and parallel writers. Then it unmounts and checks the image with
# fsck and scrub.
#
# Requirements: Linux with /dev/fuse, root, and the coreutils, attr and diff tools. Build the
# binaries first with `cargo build -p tpt-filesystem-mkfs -p tpt-filesystem-fuse -p
# tpt-filesystem-fsck -p tpt-filesystem-scrub`.
#
# Usage: scripts/fuse-smoke.sh [BIN_DIR]
#   BIN_DIR defaults to target/debug, relative to this repository.

set -u

REPO=$(cd "$(dirname "$0")/.." && pwd)
BIN=${1:-$REPO/target/debug}
WORK=$(mktemp -d /tmp/tpt-fuse-smoke.XXXXXX)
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

fail=0
step() { printf '%-30s ' "$1"; }
ok() { echo OK; }
bad() { echo "FAIL: $1"; fail=1; }

step "mkdir and create"; mkdir "$MNT/d" && printf 'hello fuse\n' > "$MNT/d/a.txt" && ok || bad create
step "read back"; [ "$(cat "$MNT/d/a.txt")" = "hello fuse" ] && ok || bad read
step "append"; printf 'more\n' >> "$MNT/d/a.txt" && [ "$(wc -l < "$MNT/d/a.txt")" = 2 ] && ok || bad append
step "1 MiB writes"; dd if=/dev/urandom of="$MNT/big.bin" bs=1M count=8 status=none && \
    cp "$MNT/big.bin" "$WORK/big.copy" && cmp "$MNT/big.bin" "$WORK/big.copy" && ok || bad large
step "500 entries in one dir"; mkdir "$MNT/many" && i=0 && while [ $i -lt 500 ]; do : > "$MNT/many/f_$i"; i=$((i+1)); done
[ "$(ls "$MNT/many" | wc -l)" = 500 ] && ok || bad listing
step "rename"; mv "$MNT/d/a.txt" "$MNT/d/b.txt" && [ -f "$MNT/d/b.txt" ] && [ ! -e "$MNT/d/a.txt" ] && ok || bad rename
step "symlink"; ln -s d/b.txt "$MNT/link" && [ "$(readlink "$MNT/link")" = "d/b.txt" ] && cat "$MNT/link" >/dev/null && ok || bad symlink
step "hard link"; ln "$MNT/d/b.txt" "$MNT/d/hard" && [ "$(stat -c %h "$MNT/d/b.txt")" = 2 ] && ok || bad hardlink
step "truncate"; truncate -s 5 "$MNT/d/b.txt" && [ "$(cat "$MNT/d/b.txt")" = "hello" ] && ok || bad truncate
step "chmod"; chmod 600 "$MNT/d/b.txt" && [ "$(stat -c %a "$MNT/d/b.txt")" = 600 ] && ok || bad chmod
step "xattr"; setfattr -n user.note -v hi "$MNT/d/b.txt" 2>/dev/null && \
    [ "$(getfattr -n user.note --only-values "$MNT/d/b.txt" 2>/dev/null)" = hi ] && ok || bad xattr
step "mtime"; touch -d '2020-01-02 03:04:05 UTC' "$MNT/d/b.txt" && [ "$(stat -c %Y "$MNT/d/b.txt")" = 1577934245 ] && ok || bad mtime
step "rmdir non-empty refused"; if rmdir "$MNT/d" 2>/dev/null; then bad "removed"; else ok; fi
step "name limits"; L=$(printf 'n%.0s' $(seq 1 255)); : > "$MNT/$L" && \
    if (: > "$MNT/$L$L") 2>/dev/null; then bad "over-long name accepted"; else ok; fi
step "immutable (chattr +i)"; chattr +i "$MNT/d/b.txt" && lsattr "$MNT/d/b.txt" | cut -d' ' -f1 | grep -q i && ok || bad chattr
step "write refused"; if (printf x >> "$MNT/d/b.txt") 2>/dev/null; then bad "write allowed"; else ok; fi
step "unlink refused"; if rm "$MNT/d/b.txt" 2>/dev/null; then bad "unlink allowed"; else ok; fi
step "clear immutable"; chattr -i "$MNT/d/b.txt" && printf x >> "$MNT/d/b.txt" && ok || bad clear
step "sparse file"; truncate -s 10M "$MNT/sparse" && printf END | dd of="$MNT/sparse" bs=1 seek=5242880 conv=notrunc status=none && \
    [ "$(stat -c %s "$MNT/sparse")" = 10485760 ] && \
    [ "$(dd if="$MNT/sparse" bs=1 skip=5242880 count=3 status=none)" = END ] && ok || bad sparse
step "copy source tree"; cp -r "$REPO/crates" "$MNT/src" && diff -r "$REPO/crates" "$MNT/src" >/dev/null && ok || bad tree
step "cross-directory move"; mkdir "$MNT/other" && mv "$MNT/src/tpt-fs" "$MNT/other/" && [ -d "$MNT/other/tpt-fs" ] && ok || bad xmove
step "parallel writers"; ( dd if=/dev/zero of="$MNT/p1" bs=64k count=64 status=none & \
    dd if=/dev/zero of="$MNT/p2" bs=64k count=64 status=none & wait ) && \
    [ "$(stat -c %s "$MNT/p1")" = 4194304 ] && [ "$(stat -c %s "$MNT/p2")" = 4194304 ] && ok || bad parallel
step "chown as root"; chown 1000:1000 "$MNT/p1" && [ "$(stat -c %u:%g "$MNT/p1")" = 1000:1000 ] && ok || bad chown
step "statfs"; df -k "$MNT" >/dev/null && ok || bad statfs
step "fsync"; dd if=/dev/zero of="$MNT/sync.bin" bs=4k count=4 conv=fsync status=none && ok || bad fsync
step "remove the tree"; rm -rf "$MNT/src" "$MNT/other" "$MNT/many" && [ ! -e "$MNT/src" ] && ok || bad rm_rf

sync
umount "$MNT" 2>/dev/null || umount -l "$MNT"
sleep 2
echo "--- daemon log:"; cat "$WORK/fuse.log"
echo "--- fsck:"; "$BIN/tpt-filesystem-fsck" "$IMG" || fail=1
echo "--- scrub:"; "$BIN/tpt-filesystem-scrub" "$IMG" || fail=1

if [ "$fail" = 0 ]; then echo "fuse smoke: all checks passed"; else echo "fuse smoke: FAILURES"; fi
exit "$fail"
