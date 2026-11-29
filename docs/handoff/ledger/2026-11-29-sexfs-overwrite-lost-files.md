# 2026-11-29: sexfs lost files after large overwrites (x17 /bin refresh)

Symptom (x17, test 49): after the Tether bridge replaced all 90 `/bin` programs, six
large ones (assuit, chess, chess3d, kaleidoscope, polyamour, python) listed with size 0
and `stat` said not found, although every `fs_write` answered `written:N ok`. Repeated
`/bin/moan-studio` overwrites exited before main; overwriting `/sexos-boot.img` failed
the signed-index check. Delete-then-write always worked.

## Root cause: a B-tree separator rule in crates/sexfs
Replacing a file is truncate(0) then write. Truncating a large file removes thousands
of block records, which empties whole leaves. When the emptied child was the first of
an internal node, `remove_in` dropped it and left the next child's (higher) key as the
node's first separator. Lookups still went to that child for lower keys (the first
child takes everything below the second separator), so new records below that key
landed there. Once that child split, its right half was placed *in front* of it (the
split key sorted below the stale separator), and from then on lookups for every key in
the left half went into the right half and missed: the directory entry stayed, the
inode or blocks were "not found". Fresh creates use new ids at the top of the key space,
which is why delete-then-write never hit it.

## Fix
- `remove_in`: removing the first child keeps the removed key as the node's floor.
- `insert_in`: a key below an internal node's first separator lowers it, so a split of
  that child always lands after it (also guards trees an older sexfs already wrote).
- Mount (`walk_mark`) checks every record against the key range its parents give it
  and counts the misplaced ones (`Fs::misplaced`). `Fs::verify` checks the same.
- `Fs::heal`: puts misplaced records back in place, in one transaction and with no
  memory beyond the block cache (each leaf holding one is detached and its records
  inserted again; where a lookup already reaches a copy of the same key, that newer
  copy wins). Files heals at mount: `[files.fs.mounted] ... misplaced=N`, then
  `[files.fs.healed] misplaced=N moved=M` (or `[files.fs.heal.failed]`, rolled back).
- `check`/`repair` (fsck): new `misplaced` count; salvage prefers the copy a lookup
  reaches over an unreachable duplicate. `sexfs-fsck` prints it.

## Proof (host)
- `cargo test --release -p sexfs --features repair --lib`: new
  `replacing_every_file_in_a_full_folder_keeps_them_all` (40 programs of 40 KB-2.7 MB,
  replaced 3 times the way Files' clients do it) failed before the fix at round 1
  (`tree invariants: Corrupt`), passes now; `a_record_lookups_cannot_reach_is_put_back`
  (heal and repair of a hand-made misrouted tree).
- `scripts/sexfs_host_gate.sh` (now in CI): negative control `no_separator_floor` (both
  rules off) must fail the overwrite test; that old-rules build then writes the volume a
  refresh leaves, and today's build mounts it, heals it and reads every file back:
  `[sexfs.overwrite.heal] misplaced=135 moved=135 files_whole=40`.

## Test 51 regression and fix
The first version healed inside mount: `Fs::heal` re-walked the whole tree from the
root for every misplaced leaf, and Files answered nothing until it was done. On the
x17's 97 GiB store that held up Files at boot (Tether and Tatami never opened; 51 was
rolled back to 49). Now mount never heals: `[files.fs.mounted] ... misplaced=N` is
logged at once, and `heal_idle` (Files' idle loop, only when no writes wait) runs
`Fs::heal_step(4)`, each step its own commit, logging `[files.fs.heal.progress]` and
finally `[files.fs.healed] steps= moved=`. A step resumes its scan where the last one
stopped (subtrees wholly before it are skipped), so a whole heal is one pass over the
tree. Mount's walk also reads each leaf with one cache lookup instead of one per record.
The gate heals one leaf per step with ordinary writes in between.

## x17
Not proven on the x17 yet (prove-before-merge). Expect the first boot of the fixed
Files to log `[files.fs.healed]` and the six files' old copies (if still damaged) to
come back or be replaced cleanly by the next `/bin` refresh, with no delete first.
