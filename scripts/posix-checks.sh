#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# POSIX semantics checks on a fresh tpt-filesystem mount, written for this repository. Each
# check states the behaviour POSIX or Linux requires. Failures are reported, not hidden.
#
# Requirements: as scripts/fuse-smoke.sh (Linux, /dev/fuse, root, built binaries), plus
# setpriv (util-linux) to act as an unprivileged user.
#
# Usage: scripts/posix-checks.sh [BIN_DIR]

set -u

BIN=${1:-$(cd "$(dirname "$0")/.." && pwd)/target/debug}
WORK=$(mktemp -d /tmp/tpt-posix.XXXXXX)
# Unprivileged checks must reach the mount, so the work directory needs search permission.
chmod 755 "$WORK"
IMG=$WORK/disk.img
MNT=$WORK/mnt
trap 'umount "$MNT" 2>/dev/null || umount -l "$MNT" 2>/dev/null; rm -rf "$WORK"' EXIT

if [ "$(id -u)" != 0 ]; then echo "needs root" >&2; exit 1; fi
if [ ! -e /dev/fuse ]; then echo "no /dev/fuse on this host" >&2; exit 1; fi
for b in tpt-filesystem-mkfs tpt-filesystem-fuse; do
    [ -x "$BIN/$b" ] || { echo "missing $BIN/$b; build it first" >&2; exit 1; }
done
command -v setpriv >/dev/null || { echo "needs setpriv (util-linux)" >&2; exit 1; }

# AS runs its arguments as an unprivileged user (uid and gid 1000). A real executable, so
# that `sh -c` strings can use it.
AS=$WORK/as-user
printf '#!/bin/sh\nexec setpriv --reuid=1000 --regid=1000 --clear-groups "$@"\n' > "$AS"
chmod 755 "$AS"

mkdir "$MNT"
"$BIN/tpt-filesystem-mkfs" --size 64M --block-size 4096 --log-size 4M "$IMG" >/dev/null || exit 1
# --allow-other lets the unprivileged checks reach the mount. Without it the kernel refuses
# every user but the one that mounted, before the driver's permission checks run.
"$BIN/tpt-filesystem-fuse" --allow-other "$IMG" "$MNT" > "$WORK/fuse.log" 2>&1 &
sleep 2

# A world-writable scratch area, so unprivileged users can work in it.
T=$MNT/t
mkdir "$T" && chmod 777 "$T"

fail=0
pass=0
check() {
    # check NAME COMMAND...: runs the command in a subshell and records the result.
    name=$1; shift
    printf '%-46s ' "$name"
    if (set -e; "$@") >"$WORK/out" 2>&1; then
        echo OK; pass=$((pass + 1))
    else
        echo "FAIL"; sed 's/^/    /' "$WORK/out" | head -3; fail=$((fail + 1))
    fi
}

# The wrapper must work, or the unprivileged checks below would pass for the wrong reason.
check "sanity: unprivileged wrapper runs as 1000" sh -c "
    [ \"\$($AS id -u)\" = 1000 ]"

# --- rename and unlink ------------------------------------------------------------------
check "rename over a file replaces it" sh -c "
    printf new > $T/r1 && printf old > $T/r2 && mv $T/r1 $T/r2 && [ \"\$(cat $T/r2)\" = new ] && [ ! -e $T/r1 ]"
check "rename dir over empty dir" sh -c "
    mkdir $T/rd1 $T/rd2 && mv -T $T/rd1 $T/rd2 && [ -d $T/rd2 ] && [ ! -e $T/rd1 ]"
check "rename dir over non-empty dir fails" sh -c "
    mkdir $T/rn1 $T/rn2 && : > $T/rn2/x && if mv -T $T/rn1 $T/rn2 2>/dev/null; then exit 1; fi"
check "unlinked open file stays readable" sh -c "
    printf 'keep\n' > $T/open1 && exec 3< $T/open1 && rm $T/open1 && read -r v <&3 && [ \"\$v\" = keep ] && exec 3<&-"
check "rename a directory into itself fails" sh -c "
    mkdir -p $T/self/a && if mv $T/self $T/self/a/ 2>/dev/null; then exit 1; fi"

# --- link counts ------------------------------------------------------------------------
check "subdirectory raises parent link count" sh -c "
    mkdir $T/lc && n1=\$(stat -c %h $T/lc) && mkdir $T/lc/sub && [ \"\$(stat -c %h $T/lc)\" = \$((n1 + 1)) ]"
check "empty directory has link count 2" sh -c "
    mkdir $T/empty1 && [ \"\$(stat -c %h $T/empty1)\" = 2 ]"
check "hard link to a directory is refused" sh -c "
    mkdir $T/hd && if ln $T/hd $T/hdlink 2>/dev/null; then exit 1; fi"
check "hard link shares contents and count" sh -c "
    printf one > $T/h1 && ln $T/h1 $T/h2 && [ \"\$(stat -c %h $T/h1)\" = 2 ] && [ \"\$(cat $T/h2)\" = one ]"

# --- data semantics ---------------------------------------------------------------------
check "truncate extends with zeros" sh -c "
    printf ab > $T/z && truncate -s 6 $T/z && [ \"\$(od -An -tx1 $T/z | tr -d ' \n')\" = 616200000000 ]"
check "O_APPEND always writes at the end" sh -c "
    printf 1 > $T/ap && exec 4>>$T/ap && printf 2 >&4 && printf 3 >&4 && exec 4>&- && [ \"\$(cat $T/ap)\" = 123 ]"
check "O_EXCL refuses an existing file" sh -c "
    : > $T/ex && if (set -C; : > $T/ex) 2>/dev/null; then exit 1; fi"
check "write past EOF leaves a hole" sh -c "
    : > $T/hole && printf X | dd of=$T/hole bs=1 seek=100 conv=notrunc status=none && [ \"\$(stat -c %s $T/hole)\" = 101 ]"
check "mtime changes on write" sh -c "
    printf a > $T/mt && touch -d '2000-01-01' $T/mt && printf b >> $T/mt && [ \"\$(stat -c %Y $T/mt)\" -gt 946684800 ]"
check "ctime changes on chmod" sh -c "
    printf a > $T/ct && c1=\$(stat -c %Z $T/ct) && sleep 1 && chmod 600 $T/ct && [ \"\$(stat -c %Z $T/ct)\" -gt \"\$c1\" ]"

# --- permissions as an unprivileged user ------------------------------------------------
check "unprivileged create in a root dir is denied" sh -c "
    mkdir $MNT/rootonly && chmod 755 $MNT/rootonly && if $AS sh -c ': > $MNT/rootonly/x' 2>/dev/null; then exit 1; fi"
check "unprivileged read of a 0600 file is denied" sh -c "
    printf secret > $T/priv && chmod 600 $T/priv && if $AS cat $T/priv >/dev/null 2>&1; then exit 1; fi"
check "non-owner chmod is denied" sh -c "
    printf a > $T/own && chmod 644 $T/own && if $AS chmod 777 $T/own 2>/dev/null; then exit 1; fi"
check "owner can chmod their own file" sh -c "
    $AS sh -c ': > $T/mine' && $AS chmod 640 $T/mine && [ \"\$(stat -c %a $T/mine)\" = 640 ]"
check "unprivileged chown is denied" sh -c "
    $AS sh -c ': > $T/cown' && if $AS chown 2000 $T/cown 2>/dev/null; then exit 1; fi"

# --- umask and modes --------------------------------------------------------------------
check "umask 077 gives mkdir mode 700" sh -c "
    (umask 077; mkdir $T/um) && [ \"\$(stat -c %a $T/um)\" = 700 ]"
check "umask applies to create" sh -c "
    (umask 027; : > $T/umf) && [ \"\$(stat -c %a $T/umf)\" = 640 ]"

# --- links and special files ------------------------------------------------------------
check "symlink loop gives ELOOP" sh -c "
    ln -s $T/lb $T/la && ln -s $T/la $T/lb && if cat $T/la >/dev/null 2>&1; then exit 1; fi"
check "dangling symlink reads as missing" sh -c "
    ln -s nowhere $T/dang && [ ! -e $T/dang ] && [ -L $T/dang ]"
check "fifo can be created" sh -c "
    mkfifo $T/fifo && [ -p $T/fifo ]"
check "device node needs root" sh -c "
    if $AS mknod $T/dev1 c 1 3 2>/dev/null; then exit 1; fi"

echo
echo "posix checks: $pass passed, $fail failed"
echo "--- daemon log:"; cat "$WORK/fuse.log"
exit "$fail"
