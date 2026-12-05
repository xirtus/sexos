# sexfs format 2: extents, saved free space, shared blocks (2026-12-05)

Hardening plan items 3 and 4 (extents, a saved free-space map) as one format change,
plus block reference counts so a document's kept versions share what did not change.

## Disk format change (named)

Superblock version **2** (`SEXFSB1` magic, version field 2, flags at byte 48).
Version 1 volumes still mount, read and write exactly as before.

| Record | Key | Value |
|---|---|---|
| Extent (new) | `(file, 3, first file block)` | first disk block, then one checksum per block; up to 32 side by side blocks |
| Free-space map (new) | `(0, 4, group)` | 2,048 bits (one per block, set = used); empty value = all used; no record = all free |
| Shared blocks (new) | `(0, 5, first block)` | len, count (2 or more block maps use each block) |
| Per-block map (format 1) | `(file, 2, file block)` | still read, cut and replaced; new data never written this way on format 2 |

Superblock flags: `1` = this commit's map matches its tree exactly; `2` = records sit
where lookups miss them (heal pending, mount walks to count them).

## How it stays power-cut safe

The map and the counts are records in the same copy-on-write tree, so they are exactly
as whole as the commit that holds them. At commit the changed map groups are written
from what the commit leaves used (used minus this commit's releases); writing them moves
tree blocks, which changes more groups, so it goes round until a round changes nothing
(a few rounds: each tree block is copied once per commit). A commit after an edit that
failed part way (blocks it took may be held by nothing) clears flag 1, so the next
mount walks the tree as format 1 always did, then saves an exact map again.

## Migration

- Files mounts a format 1 disk as format 1 and keeps it that way. Creating the file
  `/system/sexfs.upgrade` asks Files to upgrade at its next start
  (`[files.fs.upgraded] format=2`), then the file is removed.
- **An older system cannot mount a format 2 disk** (it reports the disk damaged and its
  repair refuses it, writing nothing). So the upgrade waits until both boot slots carry
  format 2 support. Data written before the upgrade keeps its per-block records.
- New volumes (`Fs::format`, Corset) are format 2. `Fs::format_version(.., 1)` makes a
  format 1 volume for tests and tools.

## What it buys (host tests)

- Mount reads the saved map, not every record: 504 tree reads -> 7 for 600 files plus
  96 MiB (`mount_reads_the_saved_map_not_every_record`). Rollback after a failed edit is
  the same reload, so it is that much cheaper too.
- A 64 MiB file's tree: 308 nodes -> 74 (`extents_keep_a_big_file_map_small`).
- A kept version of a 2 MiB document with two changed blocks costs 2 blocks, not 512
  (`a_kept_version_shares_every_block_that_did_not_change`).

## API

- `Fs::version`, `Fs::upgrade`, `Fs::format_version`.
- `Fs::share_unchanged(dst, src, buf)`: dst shares every block byte-for-byte equal to
  src's block at the same place (compared, not trusted to the checksum). For the
  autosave/versions thread: call it after `rename_keeping` with (new file, kept file).
- `Fs::scrub_step(leaves)` / `Fs::scrubbed`: a map mount reads only the map, so Files
  reads the rest of the tree between requests (`[files.fs.scrubbed]`). Damage found there
  is logged (`[files.fs.scrub.damaged] repair=next_start`) and the commit stops vouching
  for the map, so the next start walks, meets the damage and repairs as before.
- `Fs::audit(counts)`: recounts every block the tree names against free space and the
  counts (tests, checker).
- `check::check` / `repair` read both formats; a format 2 check also compares the saved
  map with the tree (`bad_map`) and the counts with real use (`bad_counts`); repair writes
  extents and counts again from what files really use.

## Gates

`scripts/sexfs_host_gate.sh`: everything before, plus a format 1 legacy image upgraded
in place, the scale model on both formats with a "save keeping the old version" step and
an audit at every remount, shared copies in the power-cut workload, and three new
negative controls (`no_saved_map`, `shared_freed_on_release`, `stale_map_group`). The
scale separator negative control runs seed 4 (format 1): extents make the tree too small
for that bug to show in the format 2 seeds.

## Follow-ups

- Convert old per-block records to extents between requests (Files idle step).
- Live repair when scrub finds damage (today: at the next start).
- Merge underfull nodes on remove (plan item 5); the emptied-volume test allows the tree
  a node or two more than it started with.
