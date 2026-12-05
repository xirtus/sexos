# 2026-12-05 Small saves: no whole-disk walk, one commit per save

Thread "Make x17 disk reads and saves fast".

## What was slow
On the x17 one Qupid resume save (remove the saving name, create, write, rename a tiny
file) took about 3.9 s. Two causes in Files and sexfs, none in the drive:

1. **A refused request re-walked the whole disk.** Files rolled the filesystem back
   after every request that failed. `Fs::rollback` is a full reload: it walks every
   record on the disk to rebuild the free map (the same walk as mount). The first step
   of every save removes a saving name that is normally not there, so every save paid
   a mount-sized walk. So did every `mkdir` of a folder that exists, every create of a
   name that is taken, every stat-then-remove of a missing file.
2. **Every small change was its own commit.** Create, remove, rename, truncate, set
   time and new folder each committed alone: two drive flushes and a superblock write
   apiece, and before that one more commit for any waiting write.

## What changed
- `sexfs`: `Fs::rollback` returns at once when nothing changed since the last commit
  and the filesystem is not poisoned. `Fs::edits()` counts tree edits so a caller can
  tell a call that failed before changing anything.
- Files (`fs_service`): a failed request rolls back only if it edited the tree. Small
  changes join the write group commit (`groups`, `settle`): committed together on
  SYNC, before any larger change, at 8 MiB waiting, after 20 quiet ticks, and at most
  250 ticks after the first. A change waits for the group only while 64 MiB is free
  and the files it frees are at most 16 MiB, so it cannot run out of room half way;
  otherwise it commits alone as before. The encrypted home and other volumes are
  unchanged.
- Durability: a rename commits the group before it replies, so a save (write the
  saving name, rename it over the file) is on the disk when the program hears "saved",
  in one commit instead of three or four (the Chastity autofill gate cuts power right
  after `[chastity.saved]`). A create, remove or truncate alone is on the disk a moment
  after its reply, as on Linux. A commit is all or nothing, so a power cut leaves the old file or the
  new one, never a mix. Programs that need the bytes down first use SYNC (`fsync`).
- Spindle: `sweep save [FOLDER]` times a small save step by step (refused remove,
  create, write 4 KiB, rename, sync), 16 rounds, and records `[spindle.sweep.save]`.

## Proof
- Host: `tests/sexfs.rs` `a_refused_request_edits_nothing_and_its_rollback_reads_nothing`;
  `scripts/sexfs_host_gate.sh` passes.
- x17: run `sweep save /data` before and after; expected `refused` from seconds to
  well under a millisecond and `save` to a few milliseconds.
