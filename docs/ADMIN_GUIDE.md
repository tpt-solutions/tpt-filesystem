# tpt-filesystem admin guide

For people who run tpt-filesystem images: routine checks, recovery, and capacity. For the
tools' flags, see the [user guide](USER_GUIDE.md). For how the code is laid out, see
[ARCHITECTURE.md](ARCHITECTURE.md).

Status: **pre-release.** The on-disk format is not frozen for users, and the Linux mount has
run on one kernel only (6.18, under WSL2). Keep a backup of anything you cannot lose.

## Routine checks

Run both tools on unmounted images. Each exits 0 when clean, 2 when it finds damage, and 1
when the image cannot be opened. Scripts should treat anything but 0 as an alert.

| Check | Frequency | Changes the image? |
| --- | --- | --- |
| `tpt-filesystem-scrub IMAGE` | Regularly, for example weekly | No (replays a pending intent log, as any open does) |
| `tpt-filesystem-scrub --repair IMAGE` | After a scrub alert, when snapshots exist | Yes: rewrites damaged data blocks from snapshots |
| `tpt-filesystem-fsck IMAGE` | After any crash, I/O error, or scrub alert | No, without `--repair` |

Scrub reads every metadata node and every mapped data block through its checksum, and lists
each damaged block. Fsck checks structure: directories, inode and link counts, extent maps,
checksums, and block accounting.

There is no background daemon. Scheduling is up to you (cron or a systemd timer).

## Recovery

### After an unclean shutdown

Mounting or opening the image replays the intent log automatically. Changes made after the
last `sync` or `commit` are lost, and nothing is half-applied. Run `fsck` once to confirm,
especially if the host had storage errors.

A torn last record is normal after a crash and is not reported. If the intent log's header is
itself damaged, mount discards the whole log, and `fsck` reports that changes were lost
("intent log header is damaged"). Nothing can recover them from the image. Say so in your
incident notes, and restore from a copy if one exists.

### After an I/O error

A device error during a write stops the operation and returns an error. The image stays
mountable, but the change that failed is not on disk. Do this:

1. Stop using the image. Do not retry writes against a failing device.
2. Copy the image file to another device if the disk is still readable.
3. Run `tpt-filesystem-scrub` and then `tpt-filesystem-fsck` (read-only).
4. If damaged data blocks are listed and a snapshot exists, run `tpt-fs IMAGE repair-data`.
   It rewrites each damaged block from the first snapshot copy that verifies. It exits 1 and
   names each block that no snapshot can repair. Metadata damage is not repaired this way.
5. Only then run `tpt-filesystem-fsck --repair`. It fixes dangling entries, orphans, counts
   and stale checksums. It does not rebuild trees or the free-space map, and it reports but
   does not fix corrupt inodes or extents. Add `--log FILE` to append a dated line for each
   repair and a summary line for the pass, so the change can be audited later:

   ```bash
   tpt-filesystem-fsck --repair --log /var/log/tpt-repairs.log disk.img
   ```

If fsck reports corrupt inodes, extents, or metadata, restore from your backup. Do not use
`--repair` to paper over them.

### Short writes

A write that fails after some of its bytes reached the image returns a short count, as POSIX
`write(2)` does. Applications must check the count. Tools built on the library must treat a
short count as an error.

### Damaged superblock

The superblock is kept in two copies, and the newer valid copy is used. Losing one copy is
tolerated. `tpt-filesystem-fsck` reports a damaged copy as `superblock copy N is damaged`.
`--repair` rewrites it from the valid copy. If both are damaged, the image does not mount
(`NoValidSuperblock`). Restore from backup.

## Snapshots and subvolumes

Subvolumes are managed with `tpt-fs IMAGE subvolume ...`. Snapshots are copies, not
copy-on-write links, so each one costs as much space as its source.

- Keep snapshots as a damage source for `Volume::repair_from_snapshots`, not as backups. A
  snapshot on the same device does not protect against losing the device.
- Check usage before creating snapshots: `tpt-fs IMAGE subvolume usage ID` reports the
  blocks each subvolume holds.
- Delete old snapshots with `tpt-fs IMAGE subvolume delete ID`. Blocks are released at the
  next checkpoint, so the space comes back after the command completes.

## Quotas

Quotas limit data blocks and inodes per subvolume. Only root may set them.

```bash
tpt-fs IMAGE quota set --blocks 10000 --inodes 5000
tpt-fs IMAGE quota show --json
tpt-fs IMAGE quota clear
```

Limits apply to new allocations, and existing usage counts from the time the quota is set.
Owner quotas limit the files one user or group holds in a subvolume. They are set with
`tpt-fs IMAGE quota owner set user|group ID --blocks N --inodes N`, and checked with
`quota owner show`. A file counts against its owner in its inode, so `chown` moves its usage,
and a chown is refused if the new owner has no room. Owner quotas are per subvolume. Fsck
checks the subvolume and owner quota counters, and `--repair` fixes them.

## Capacity

- Growing is supported and shrinking is not. Grow the image file first, then the filesystem:
  `tpt-fs IMAGE grow 1G`. The command handles both steps.
- Blocks are the unit of allocation. With a 4 KiB block size, a 1-byte file uses 4 KiB. Pick
  the block size for the workload, not for the default.
- There is no compression. Expect data on disk to be its logical size plus metadata.
- Watch free space with `tpt-fs IMAGE subvolume usage`. Writes near the reserve checkpoint
  first to release superseded blocks, and stop short only if that is not enough.

## Backup

Two methods work today.

- **Stream backup (`send` and `receive`).** Take a snapshot, then send it to a file:

  ```bash
  tpt-fs IMAGE subvolume snapshot nightly
  tpt-fs IMAGE send nightly > nightly.tpt
  ```

  The next night, send only the changes from the previous snapshot. The base must still
  exist on the image you send from, and on the image you receive into:

  ```bash
  tpt-fs IMAGE subvolume snapshot tonight
  tpt-fs IMAGE send tonight --base nightly > tonight.tpt
  ```

  Restore into a new image with `tpt-fs OTHER.img receive NAME < nightly.tpt`. An
  incremental stream needs its base on the receiving image, with the same contents. The
  receive refuses a base that differs and removes its partial subvolume after a failure,
  unless an I/O error on the device stops the cleanup. Then delete the subvolume it names
  with `tpt-fs IMAGE subvolume delete ID`. The
  stream ends with the digest of the tree it builds, and the receiver checks it before it
  commits.

  Limits: a stream holds regular files, directories and symbolic links. Devices, FIFOs and
  sockets are refused. Inode numbers are not kept, and a hard link becomes two copies of its
  data. Keep the stream file itself safe, since it is not encrypted.

  The digest covers the non-zero 4 KiB chunks of each file and its size, so holes and zero
  blocks do not change it, and sending a sparse file takes time in proportion to its data.
  Receive refuses any data that lies past the end of the target image, so a sparse file
  larger than the target cannot be received. Streams made before this digest change do not
  verify.

- **Image copy.** Copy the image file while it is not mounted, then verify the copy with
  `tpt-filesystem-scrub`. Copy the file atomically (to a new name, then rename) and keep at
  least one older copy. Copies are only as good as the last `sync` or `commit` before they
  were taken, so unmount the image first.

## Limits to plan around

- The FUSE mount is open to all local users. Their access follows the image's owners,
  permission bits and ACLs. Anyone who can read the image file can read its data directly.
- An unlinked file that is still open is kept on disk until it is closed. If the mount stops
  while such a file is open, the next mount releases it, so its space comes back. Until then,
  `fsck` reports nothing for it, because it is recorded as pending.

- One device only. There is no pooling, mirroring, or device replacement. A failed device
  means restoring from backup.
- No shrink or reflinks.
- Defragmentation (`tpt-fs IMAGE defrag`) moves each split file into one free run. It needs
  a free run as long as the file, so on a nearly full image some files stay split. Run it on
  an unmounted image.
- Single-writer: the store has one writer at a time, so concurrency does not add throughput.
- Torn writes inside one block are not modelled by the crash tests. Checksums detect them,
  but do not repair them without a snapshot or backup.
- The Linux FUSE mount has run on one kernel only (6.18, under WSL2). On any other host, run
  `scripts/fuse-smoke.sh` on a scratch image first.
