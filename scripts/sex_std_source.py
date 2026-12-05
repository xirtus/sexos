#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""The Rust standard library source ordinary SexOS programs (x86_64-sex-std.json) build.

std's Hermit port, which that target uses, has no process support: `std::process` is
std's `unsupported` module, which never calls the program's library, so no answer in
crates/sex-std could make `Command` work. This script copies the toolchain's `library/`
(rust-src) to target/sex-std-src/library and adds one file,
patches/rust-std/process_sexos.rs, as std/src/sys/process/sexos.rs, chosen for
`target_os = "hermit"`, and puts patches/rust-std/paths_sexos.rs in place of
std/src/sys/paths/hermit.rs (the working folder: `current_dir`, `set_current_dir`),
whose arm then takes `chdir` from it. The file calls std's Hermit backend refuses on its
own (rename, sync, set_len, file times, locks, canonicalize, remove_dir_all) are turned
into calls to crates/sex-std by the edits listed in patches/rust-std/fs_sexos.py.
Nothing else in std changes. The build trace points cargo's
`-Z build-std` at the copy (`__CARGO_TESTS_ONLY_SRC_ROOT`) and std then builds as usual.

Prints the copy's `library` path. Does nothing when the copy is already current."""
import hashlib,os,runpy,shutil,subprocess,sys
from pathlib import Path
ROOT=Path(__file__).resolve().parents[1]
FS_EDITS_FILE=ROOT/'patches/rust-std/fs_sexos.py'
OVERLAY=ROOT/'patches/rust-std/process_sexos.rs'
PATHS=ROOT/'patches/rust-std/paths_sexos.rs'
PATHS_ANCHOR='''            pub use super::hermit::{getcwd, temp_dir};
            pub use super::unsupported::{chdir, SplitPaths, split_paths, JoinPathsError, join_paths, current_exe, home_dir};'''
PATHS_ARM='''            // SexOS: the working folder (patches/rust-std/paths_sexos.rs).
            pub use super::hermit::{chdir, getcwd, temp_dir};
            pub use super::unsupported::{SplitPaths, split_paths, JoinPathsError, join_paths, current_exe, home_dir};'''
ANCHOR="""    _ => {
        mod unsupported;
        use unsupported as imp;
    }"""
ARM="""    target_os = "hermit" => {
        // SexOS (patches/rust-std/process_sexos.rs, scripts/sex_std_source.py).
        mod sexos;
        use sexos as imp;
    }
"""
def main():
 out=Path(sys.argv[1]) if len(sys.argv)>1 else ROOT/'target/sex-std-src'
 sysroot=subprocess.run(['rustc','--print','sysroot'],cwd=ROOT,check=True,capture_output=True,text=True).stdout.strip()
 source=Path(sysroot)/'lib/rustlib/src/rust/library'
 mod=source/'std/src/sys/process/mod.rs'
 if not mod.exists():raise SystemExit(f'rust-src is missing: {mod} (rustup component add rust-src)')
 overlay=OVERLAY.read_bytes();original=mod.read_text()
 paths_mod=source/'std/src/sys/paths/mod.rs';paths_original=paths_mod.read_text();paths=PATHS.read_bytes()
 edits=runpy.run_path(str(FS_EDITS_FILE))['EDITS'];edited={}
 for name,old,new in edits:
  text=edited.get(name) or (source/name).read_text()
  if text.count(old)!=1:raise SystemExit(f'{source/name}: std changed; update {FS_EDITS_FILE.name} for this toolchain (no single match for {old.splitlines()[0]!r})')
  edited[name]=text.replace(old,new)
 stamp=hashlib.sha256(str(source).encode()+original.encode()+overlay+paths_original.encode()+paths+Path(__file__).read_bytes()+FS_EDITS_FILE.read_bytes()+''.join((source/n).read_text() for n in sorted(edited)).encode()).hexdigest()
 library=out/'library';mark=out/'stamp'
 if mark.exists() and mark.read_text()==stamp and (library/'std/src/sys/process/sexos.rs').exists():
  print(library);return
 if original.count(ANCHOR)!=1:raise SystemExit(f'{mod}: std changed; update scripts/sex_std_source.py for this toolchain')
 if paths_original.count(PATHS_ANCHOR)!=1:raise SystemExit(f'{paths_mod}: std changed; update scripts/sex_std_source.py for this toolchain')
 shutil.rmtree(out,ignore_errors=True);out.mkdir(parents=True)
 try:subprocess.run(['cp','-al',str(source),str(library)],check=True,stderr=subprocess.DEVNULL)
 except subprocess.CalledProcessError:
  shutil.rmtree(library,ignore_errors=True);shutil.copytree(source,library,symlinks=True)
 # Hard links share the toolchain's bytes: the changed file is replaced, never written through.
 target=library/'std/src/sys/process/mod.rs';target.unlink()
 target.write_text(original.replace(ANCHOR,ARM+ANCHOR))
 (library/'std/src/sys/process/sexos.rs').write_bytes(overlay)
 target=library/'std/src/sys/paths/mod.rs';target.unlink()
 target.write_text(paths_original.replace(PATHS_ANCHOR,PATHS_ARM))
 target=library/'std/src/sys/paths/hermit.rs';target.unlink()
 target.write_bytes(paths)
 for name,text in edited.items():
  target=library/name;target.unlink();target.write_text(text)
 mark.write_text(stamp)
 print(library)
if __name__=='__main__':main()
