#!/usr/bin/env bash
# The filesystem against a model, power cuts and damaged blocks, on the host.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEST_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sexos-sexfs.XXXXXX")"
trap 'rm -rf "$TEST_DIR"' EXIT
rustc --edition=2021 --test -O -C overflow-checks=on -A dead_code "$ROOT_DIR/tests/sexfs.rs" -o "$TEST_DIR/tests"
"$TEST_DIR/tests"
# At scale: hundreds of files to several MiB, verify after every operation, the offline
# checker at every remount, and replace-through-saving-name against power cuts. One run
# each: pipefail fails the gate when the test does.
rustc --edition=2021 --test -O -C overflow-checks=on -A dead_code -A private_interfaces --cfg 'feature="repair"' "$ROOT_DIR/tests/sexfs_scale.rs" -o "$TEST_DIR/scale"
"$TEST_DIR/scale" --exact hundreds_of_files_to_several_mib_match_a_model_with_verify_after_every_operation --nocapture 2>&1 | grep -E '^\[sexfs\.scale\]'
"$TEST_DIR/scale" --exact a_power_cut_while_replacing_a_file_leaves_the_old_or_the_new_whole --nocapture 2>&1 | grep -E '^\[sexfs\.replace\]'
"$TEST_DIR/scale" --exact a_power_cut_while_saving_a_version_leaves_old_or_new_and_never_loses_the_version --nocapture 2>&1 | grep -E '^\[sexfs\.keep\]'
# A volume laid out by the allocator sexfs had before tree blocks moved to the top of
# the disk (2026-11-19): the same on-disk format, tree blocks between data. Written by
# this test file built against that allocator, then mounted, read and grown by today's.
mkdir -p "$TEST_DIR/legacy/tests" "$TEST_DIR/legacy/crates/sexfs/src"
cp "$ROOT_DIR/tests/sexfs.rs" "$TEST_DIR/legacy/tests/"
# Every other sexfs module as it is; only lib.rs gets the old allocator below.
cp "$ROOT_DIR"/crates/sexfs/src/*.rs "$TEST_DIR/legacy/crates/sexfs/src/"
python3 - "$ROOT_DIR/crates/sexfs/src/lib.rs" "$TEST_DIR/legacy/crates/sexfs/src/lib.rs" <<'PY'
import sys
s=open(sys.argv[1]).read()
for head,old in (('fn alloc_meta(&mut self) -> Result<u64> {\n','return self.alloc();'),
                 ('fn alloc_data(&mut self, hint: u64) -> Result<u64> {\n','let _ = hint; return self.alloc();')):
    assert s.count(head)==1,head
    s=s.replace(head,head+'        '+old+'\n')
open(sys.argv[2],'w').write(s)
PY
rustc --edition=2021 --test -O -A dead_code -A warnings "$TEST_DIR/legacy/tests/sexfs.rs" -o "$TEST_DIR/legacy/t"
SEXFS_WRITE_LEGACY_IMAGE="$TEST_DIR/legacy.img" "$TEST_DIR/legacy/t" --exact legacy_layout_image_is_written_when_asked --nocapture 2>&1 | grep -E '^\[sexfs\.layout\]|test result' || true
test -s "$TEST_DIR/legacy.img"
SEXFS_LEGACY_IMAGE="$TEST_DIR/legacy.img" "$TEST_DIR/tests" --exact a_volume_laid_out_the_old_way_mounts_reads_and_grows --nocapture 2>&1 | grep -E '^\[sexfs\.legacy\]'
SEXFS_LEGACY_IMAGE="$TEST_DIR/legacy.img" "$TEST_DIR/tests" --exact a_volume_laid_out_the_old_way_mounts_reads_and_grows >/dev/null
# Negative controls: each broken ordering must be caught by the power-cut test.
mutant() {
  mkdir -p "$TEST_DIR/$1/tests" "$TEST_DIR/$1/crates/sexfs/src"
  cp "$ROOT_DIR/tests/sexfs.rs" "$TEST_DIR/$1/tests/"
  cp "$ROOT_DIR"/crates/sexfs/src/*.rs "$TEST_DIR/$1/crates/sexfs/src/"
  python3 - "$ROOT_DIR/crates/sexfs/src/lib.rs" "$TEST_DIR/$1/crates/sexfs/src/lib.rs" "$2" "$3" <<'PY'
import sys
s=open(sys.argv[1]).read();assert s.count(sys.argv[3])>=1,sys.argv[3]
open(sys.argv[2],'w').write(s.replace(sys.argv[3],sys.argv[4],1))
PY
  rustc --edition=2021 --test -O -A dead_code -A warnings "$TEST_DIR/$1/tests/sexfs.rs" -o "$TEST_DIR/$1/t" 2>/dev/null
  if "$TEST_DIR/$1/t" --test-threads=1 a_power_cut >/dev/null 2>&1; then echo "[sexfs.negative] FAIL survived=$1"; exit 1; fi
  echo "[sexfs.negative] rejected=$1"
}
mutant no_flush_before_superblock 'for i in 0..self.mem.slots.len() {
            if self.mem.slots[i].dirty { self.write_slot(i)?; }
        }
        self.dev.flush().map_err(|_| Error::Io)?;' 'for i in 0..self.mem.slots.len() {
            if self.mem.slots[i].dirty { self.write_slot(i)?; }
        }'
mutant overwrite_in_place 'if gen_of(&self.mem.cache[i]) == self.tx { self.mem.slots[i].dirty = true; return Ok((block, i)); }' 'self.mem.slots[i].dirty = true; return Ok((block, i));'
mutant one_superblock 'self.dev.write(generation % SB_SLOTS, self.mem.scratch)' 'self.dev.write(0, self.mem.scratch)'
# Format 2: a commit that does not save its free-space map, and a release that frees a
# block another file still shares, must be caught too.
mutant no_saved_map 'if self.v2 { self.save_map()?; }' ''
mutant_space() {
  mkdir -p "$TEST_DIR/$1/tests" "$TEST_DIR/$1/crates/sexfs/src"
  cp "$ROOT_DIR/tests/sexfs.rs" "$TEST_DIR/$1/tests/"
  cp "$ROOT_DIR"/crates/sexfs/src/*.rs "$TEST_DIR/$1/crates/sexfs/src/"
  python3 - "$ROOT_DIR/crates/sexfs/src/space.rs" "$TEST_DIR/$1/crates/sexfs/src/space.rs" "$2" "$3" <<'PY'
import sys
s=open(sys.argv[1]).read();assert s.count(sys.argv[3])==1,sys.argv[3]
open(sys.argv[2],'w').write(s.replace(sys.argv[3],sys.argv[4],1))
PY
  rustc --edition=2021 --test -O -A dead_code -A warnings "$TEST_DIR/$1/tests/sexfs.rs" -o "$TEST_DIR/$1/t" 2>/dev/null
  if "$TEST_DIR/$1/t" --test-threads=1 a_power_cut a_kept_version >/dev/null 2>&1; then echo "[sexfs.negative] FAIL survived=$1"; exit 1; fi
  echo "[sexfs.negative] rejected=$1"
}
mutant_space shared_freed_on_release 'if !self.shared {
            for b in start..start + len { self.release(b); }' 'if true {
            for b in start..start + len { self.release(b); }'
mutant_space stale_map_group 'if self.get(k)? && self.value[..self.value_len] == v[..len] { return Ok(()); }' 'if self.get(k)? { return Ok(()); }'
# The overwrite regression (x17 /bin refresh, 2026-11-29): with neither separator
# rule, replacing every file of a full folder must lose records and fail.
mkdir -p "$TEST_DIR/no_floor/tests" "$TEST_DIR/no_floor/crates/sexfs/src"
cp "$ROOT_DIR/tests/sexfs.rs" "$TEST_DIR/no_floor/tests/"
cp "$ROOT_DIR"/crates/sexfs/src/*.rs "$TEST_DIR/no_floor/crates/sexfs/src/"
python3 - "$ROOT_DIR/crates/sexfs/src/lib.rs" "$TEST_DIR/no_floor/crates/sexfs/src/lib.rs" <<'PY'
import sys
s=open(sys.argv[1]).read()
for old in ('if at == 0 && count(n) > 0 /* keep floor */ {','if at == 0 && k < key_at(&self.mem.cache[i], 0) {'):
    assert s.count(old)==1,old
    s=s.replace(old,'if false {')
open(sys.argv[2],'w').write(s)
PY
rustc --edition=2021 --test -O -A dead_code -A warnings "$TEST_DIR/no_floor/tests/sexfs.rs" -o "$TEST_DIR/no_floor/t" 2>/dev/null
if "$TEST_DIR/no_floor/t" replacing_every_file >/dev/null 2>&1; then echo "[sexfs.negative] FAIL survived=no_separator_floor"; exit 1; fi
echo "[sexfs.negative] rejected=no_separator_floor"
# The scale model test must catch the same bug on its own, from random operations
# (seed 4 runs on format 1, whose one-record-per-block tree is big enough for it).
cp "$ROOT_DIR/tests/sexfs_scale.rs" "$TEST_DIR/no_floor/tests/"
rustc --edition=2021 --test -O -A dead_code -A warnings --cfg 'feature="repair"' "$TEST_DIR/no_floor/tests/sexfs_scale.rs" -o "$TEST_DIR/no_floor/scale" 2>/dev/null
if SEXFS_SCALE_SEED=4 "$TEST_DIR/no_floor/scale" --exact hundreds_of_files_to_several_mib_match_a_model_with_verify_after_every_operation >/dev/null 2>&1; then echo "[sexfs.negative] FAIL survived=no_separator_floor_scale"; exit 1; fi
echo "[sexfs.negative] rejected=no_separator_floor_scale"
# A volume that build leaves is healed in place by today's (what Files does at mount).
SEXFS_WRITE_OVERWRITE_IMAGE="$TEST_DIR/overwrite.img" "$TEST_DIR/no_floor/t" --exact sexfs::overwrite_tests::overwrite_damage_image_is_written_when_asked >/dev/null
SEXFS_OVERWRITE_IMAGE="$TEST_DIR/overwrite.img" "$TEST_DIR/tests" --exact sexfs::overwrite_tests::an_overwrite_damaged_volume_heals --nocapture 2>&1 | grep -E '^\[sexfs\.overwrite\.heal\]'
SEXFS_OVERWRITE_IMAGE="$TEST_DIR/overwrite.img" "$TEST_DIR/tests" --exact sexfs::overwrite_tests::an_overwrite_damaged_volume_heals >/dev/null
# Handles (sex_pdx::fs::OPEN): calls that start at a folder held by id stay inside it
# and follow it through renames; Files' handle table; the request form.
cargo test --locked --manifest-path "$ROOT_DIR/crates/sexfs/Cargo.toml" --test by_object --test handle_table 2>&1 | grep -E '^test result|FAILED|panicked|^error' | tee "$TEST_DIR/handles.txt"
cargo test --locked --manifest-path "$ROOT_DIR/crates/sex-pdx/Cargo.toml" --test fs_handles 2>&1 | grep -E '^test result|FAILED|panicked|^error' | tee -a "$TEST_DIR/handles.txt"
test "$(grep -c '^test result: ok' "$TEST_DIR/handles.txt")" = 3 && ! grep -qE 'FAILED|panicked|^error' "$TEST_DIR/handles.txt"
echo "[sexfs.handles] by_object=ok handle_table=ok request_form=ok"
echo "[sexfs.host.gate] PASS scope=model_crash_damage_host_not_real_disk"
