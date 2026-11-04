#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Durability check: commits 2000 rows to an SQLite database on a fresh mount, one transaction
# each, then kills the FUSE daemon without unmounting, as a power cut would. The image must
# pass fsck, and a remount must show every committed row and an intact database.
#
# Requirements: as scripts/fuse-smoke.sh, plus sqlite3.
#
# Usage: scripts/fuse-sqlite.sh [BIN_DIR]

set -u

REPO=$(cd "$(dirname "$0")/.." && pwd)
BIN=${1:-$REPO/target/debug}
WORK=$(mktemp -d /tmp/tpt-fuse-sqlite.XXXXXX)
IMG=$WORK/disk.img
MNT=$WORK/mnt
MNT2=$WORK/mnt2
trap 'for m in "$MNT" "$MNT2"; do umount "$m" 2>/dev/null || umount -l "$m" 2>/dev/null; done; rm -rf "$WORK"' EXIT

if [ "$(id -u)" != 0 ]; then echo "needs root" >&2; exit 1; fi
if [ ! -e /dev/fuse ]; then echo "no /dev/fuse on this host" >&2; exit 1; fi
command -v sqlite3 >/dev/null || { echo "needs sqlite3" >&2; exit 1; }
for b in tpt-filesystem-mkfs tpt-filesystem-fuse tpt-filesystem-fsck; do
    [ -x "$BIN/$b" ] || { echo "missing $BIN/$b; build it first" >&2; exit 1; }
done

fail=0
mkdir "$MNT" "$MNT2"
"$BIN/tpt-filesystem-mkfs" --size 256M --block-size 4096 --log-size 16M "$IMG" >/dev/null || exit 1

"$BIN/tpt-filesystem-fuse" "$IMG" "$MNT" > "$WORK/fuse1.log" 2>&1 &
PID=$!
sleep 2
DB=$MNT/test.db
sqlite3 "$DB" 'PRAGMA journal_mode=DELETE; CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT);'
i=0
while [ $i -lt 2000 ]; do
    sqlite3 "$DB" "INSERT INTO t(v) VALUES('row $i');" || { echo "insert $i failed"; fail=1; break; }
    i=$((i + 1))
done
committed=$(sqlite3 "$DB" 'SELECT count(*) FROM t;')
echo "committed before the kill: $committed"
[ "$committed" = 2000 ] || fail=1

# Power loss: kill the daemon. The mount is left attached, so unmount it lazily afterwards.
kill -9 "$PID"
sleep 2
umount -l "$MNT" 2>/dev/null
sleep 1

echo "--- fsck after the kill:"
"$BIN/tpt-filesystem-fsck" "$IMG" || fail=1

"$BIN/tpt-filesystem-fuse" "$IMG" "$MNT2" > "$WORK/fuse2.log" 2>&1 &
sleep 2
DB2=$MNT2/test.db
rows=$(sqlite3 "$DB2" 'SELECT count(*) FROM t;')
integrity=$(sqlite3 "$DB2" 'PRAGMA integrity_check;')
echo "rows after remount: $rows"
echo "integrity after remount: $integrity"
[ "$rows" = 2000 ] || fail=1
[ "$integrity" = ok ] || fail=1
umount "$MNT2" 2>/dev/null || umount -l "$MNT2"
sleep 1

echo "--- daemon logs:"; cat "$WORK/fuse1.log" "$WORK/fuse2.log"
if [ "$fail" = 0 ]; then echo "fuse sqlite: all checks passed"; else echo "fuse sqlite: FAILURES"; fi
exit "$fail"
