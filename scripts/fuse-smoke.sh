#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Mounts a fresh tpt-filesystem image through the FUSE driver and drives it with ordinary
# shell tools, so the kernel path (mount(2), the FUSE protocol, and the attribute ioctls) is
# exercised for real. Then it unmounts and checks the image with scrub and fsck.
#
# Needs Linux with /dev/fuse, root (mount(2) is not available to users here), and the
# tools `attr` (setfattr, getfattr) and `e2fsprogs` (chattr, lsattr). Usage:
#
#   sudo scripts/fuse-smoke.sh [BIN_DIR]     # BIN_DIR defaults to target/debug
#
# Exits 0 when every check passes and the image is clean afterwards.

set -euo pipefail

BIN="${1:-target/debug}"
for tool in tpt-filesystem-mkfs tpt-filesystem-fuse tpt-filesystem-fsck tpt-filesystem-scrub; do
    [ -x "$BIN/$tool" ] || { echo "missing $BIN/$tool (run cargo build first)" >&2; exit 1; }
done
[ -c /dev/fuse ] || { echo "/dev/fuse is not available" >&2; exit 1; }
[ "$(id -u)" -eq 0 ] || { echo "run as root: mount(2) needs it" >&2; exit 1; }

work="$(mktemp -d)"
image="$work/disk.img"
mnt="$work/mnt"
mkdir "$mnt"
fuse_pid=""

unmount() {
    if mountpoint -q "$mnt"; then
        umount "$mnt" || fusermount3 -u "$mnt" || true
    fi
    if [ -n "$fuse_pid" ]; then
        # The driver exits once the kernel reports the unmount.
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

step() { printf '  %-58s' "$1"; }
ok() { echo "ok"; }
fail() { echo "FAILED: $1" >&2; exit 1; }
check() { # check DESCRIPTION COMMAND...
    local what="$1"; shift
    step "$what"
    if "$@"; then ok; else fail "$what"; fi
}

echo "formatting $image"
"$BIN/tpt-filesystem-mkfs" --size 64M --block-size 4096 --log-size 1M "$image" >/dev/null

echo "mounting $mnt"
"$BIN/tpt-filesystem-fuse" "$image" "$mnt" &
fuse_pid=$!
for _ in $(seq 100); do mountpoint -q "$mnt" && break; sleep 0.1; done
mountpoint -q "$mnt" || fail "the filesystem did not mount"

echo "running checks"
check "create and read back a file" bash -c "echo hello > '$mnt/a' && [ \"\$(cat '$mnt/a')\" = hello ]"
check "mkdir, rename into it" bash -c "mkdir '$mnt/d' && mv '$mnt/a' '$mnt/d/b' && [ -f '$mnt/d/b' ]"
check "hard link raises the link count" bash -c "ln '$mnt/d/b' '$mnt/hard' && [ \"\$(stat -c %h '$mnt/d/b')\" = 2 ]"
check "symbolic link reads back its target" bash -c "ln -s d/b '$mnt/sym' && [ \"\$(readlink '$mnt/sym')\" = d/b ]"
check "chmod sets the mode" bash -c "chmod 640 '$mnt/d/b' && [ \"\$(stat -c %a '$mnt/d/b')\" = 640 ]"
check "a 20 KiB random file copies byte for byte" bash -c "head -c 20000 /dev/urandom > '$work/src' && cp '$work/src' '$mnt/r' && cmp '$work/src' '$mnt/r'"
check "truncate grows a file to its size" bash -c "truncate -s 10000 '$mnt/big' && [ \$(stat -c %s '$mnt/big') = 10000 ]"
check "extended attribute round trip" bash -c "setfattr -n user.k -v v '$mnt/d/b' && [ \"\$(getfattr --absolute-names --only-values -n user.k '$mnt/d/b')\" = v ]"
check "immutable flag refuses a write (chattr +i)" bash -c "chattr +i '$mnt/d/b' && ! (echo x >> '$mnt/d/b') 2>/dev/null && chattr -i '$mnt/d/b'"
check "SEEK_DATA and SEEK_HOLE find the data in a sparse file" python3 - "$mnt/sparse" <<'PY'
import os, sys
path = sys.argv[1]
fd = os.open(path, os.O_CREAT | os.O_RDWR, 0o644)
os.pwrite(fd, b"x", 8192)            # blocks 0 and 1 are a hole
assert os.lseek(fd, 0, os.SEEK_DATA) == 8192, "SEEK_DATA skips the hole"
assert os.lseek(fd, 0, os.SEEK_HOLE) == 0, "SEEK_HOLE at the start"
assert os.lseek(fd, 8192, os.SEEK_HOLE) == 8193, "the end of the file is a hole"
os.close(fd)
PY
check "a 1 MiB file written in 4 KiB pieces reads back" bash -c "head -c 1048576 /dev/urandom > '$work/big-src' && dd if='$work/big-src' of='$mnt/big-file' bs=4096 status=none && cmp '$work/big-src' '$mnt/big-file'"
check "readdir lists every name" python3 - "$mnt" <<'PY'
import os, sys
names = sorted(os.listdir(sys.argv[1]))
want = sorted(["big", "big-file", "d", "hard", "r", "sparse", "sym"])
assert names == want, names
PY
check "fsync succeeds on an open file" python3 -c "import os,sys; fd=os.open(sys.argv[1], os.O_WRONLY); os.write(fd,b'z'); os.fsync(fd); os.close(fd)" "$mnt/big"
check "statfs answers (df)" df -P "$mnt"
check "a directory tree removes with rm -r" bash -c "mkdir -p '$mnt/t/x/y' && touch '$mnt/t/x/y/f' && rm -r '$mnt/t' && [ ! -e '$mnt/t' ]"
check "unlink and rmdir remove the names" bash -c "rm '$mnt/hard' '$mnt/sym' '$mnt/r' '$mnt/big' '$mnt/sparse' && rm '$mnt/d/b' && rmdir '$mnt/d'"

repo="$(cd "$(dirname "$0")/.." && pwd)"

name_limits() {
    local long
    long="$(printf 'n%.0s' $(seq 255))"
    : > "$mnt/$long" && [ -e "$mnt/$long" ] && ! (: > "$mnt/$long$long") 2>/dev/null
}
many_entries() {
    mkdir "$mnt/many" || return 1
    local i
    for i in $(seq 500); do : > "$mnt/many/f$i" || return 1; done
    [ "$(ls "$mnt/many" | wc -l)" = 500 ]
}
rmdir_refuses_a_non_empty_directory() {
    mkdir "$mnt/ne" && : > "$mnt/ne/x" && ! rmdir "$mnt/ne" 2>/dev/null
}
mtime_is_set() {
    : > "$mnt/mt" && touch -d '2020-01-02 03:04:05 UTC' "$mnt/mt" && [ "$(stat -c %Y "$mnt/mt")" = 1577934245 ]
}
chown_as_root() {
    : > "$mnt/co" && chown 1000:1000 "$mnt/co" && [ "$(stat -c %u:%g "$mnt/co")" = 1000:1000 ]
}
copy_source_tree() {
    cp -r "$repo/crates" "$mnt/src" && diff -r "$repo/crates" "$mnt/src" >/dev/null
}
cross_directory_move() {
    mkdir "$mnt/other" && mv "$mnt/src/tpt-fs" "$mnt/other/" && [ -d "$mnt/other/tpt-fs" ]
}
parallel_writers() {
    ( dd if=/dev/zero of="$mnt/p1" bs=64k count=64 status=none &
      dd if=/dev/zero of="$mnt/p2" bs=64k count=64 status=none & wait ) &&
    [ "$(stat -c %s "$mnt/p1")" = 4194304 ] && [ "$(stat -c %s "$mnt/p2")" = 4194304 ]
}
check "a 255-byte name works and 256 bytes is refused" name_limits
check "500 entries in one directory" many_entries
check "rmdir refuses a non-empty directory" rmdir_refuses_a_non_empty_directory
check "mtime is set to an explicit time" mtime_is_set
check "chown as root changes the owner" chown_as_root
check "a source tree copies and compares" copy_source_tree
check "a directory moves across directories" cross_directory_move
check "two parallel writers keep their data" parallel_writers
check "the extra trees remove" rm -rf "$mnt/src" "$mnt/other" "$mnt/many" "$mnt/p1" "$mnt/p2" "$mnt/ne" "$mnt/mt" "$mnt/co" "$mnt/$(printf 'n%.0s' $(seq 255))"

echo "unmounting"
unmount
check "the image scrubs clean after unmount" "$BIN/tpt-filesystem-scrub" "$image"
check "the image checks clean after unmount" "$BIN/tpt-filesystem-fsck" "$image"
echo "all FUSE checks passed"
