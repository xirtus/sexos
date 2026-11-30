#!/usr/bin/env python3
"""Self-build step 1 (docs/handoff/SELF_BUILD_PLAN_2026_11_30.md): the smallest source tree
that builds one SexOS program with no network.

  bundle_source.py PACKAGE OUT_DIR [--target x86_64-sex-app.json]

OUT_DIR gets the package and every in-tree crate it depends on at their usual paths, a
workspace Cargo.toml naming only those, the target file, Cargo.lock cut down to what they
use (same versions as the tree's lock), and `vendor/` with the crates.io sources. The Linux
guest on the x17 (and native SexOS `cargo` from B6) builds from this with `cargo build --offline`.
"""
import argparse,json,re,shutil,subprocess,sys
from pathlib import Path
ROOT=Path(__file__).resolve().parents[2]

def closure(package):
    meta=json.loads(subprocess.run(['cargo','metadata','--format-version','1','--locked'],cwd=ROOT,check=True,capture_output=True,text=True).stdout)
    by_id={p['id']:p for p in meta['packages']};nodes={n['id']:n for n in meta['resolve']['nodes']}
    roots=[p['id'] for p in meta['packages'] if p['name']==package and p['source'] is None]
    assert len(roots)==1,f'{package}: {len(roots)} in-tree packages by that name'
    seen=set();stack=[roots[0]]
    while stack:
        i=stack.pop()
        if i in seen:continue
        seen.add(i);stack+=[d['pkg'] for d in nodes[i]['deps']]
    local=sorted(Path(by_id[i]['manifest_path']).parent.relative_to(ROOT) for i in seen if by_id[i]['source'] is None)
    foreign=[by_id[i] for i in seen if by_id[i]['source'] and not by_id[i]['source'].startswith('registry+')]
    assert not foreign,'git dependencies are not bundled yet: '+', '.join(p['name'] for p in foreign)
    return roots[0],by_id,local

def main():
    p=argparse.ArgumentParser();p.add_argument('package');p.add_argument('out',type=Path);p.add_argument('--target',default='x86_64-sex-app.json');a=p.parse_args()
    root_id,by_id,local=closure(a.package)
    out=a.out
    if out.exists():shutil.rmtree(out)
    out.mkdir(parents=True)
    for d in local:
        shutil.copytree(ROOT/d,out/d,ignore=shutil.ignore_patterns('target','.git'))
    shutil.copy(ROOT/a.target,out/a.target);shutil.copy(ROOT/'rust-toolchain.toml',out/'rust-toolchain.toml');shutil.copy(ROOT/'Cargo.lock',out/'Cargo.lock')
    # The tree's profiles, so the program is built the way the image builds it. Per-package
    # sections for crates outside the bundle only warn, so they are left out.
    text=(ROOT/'Cargo.toml').read_text();names={Path(d).name for d in local}|{by_id[i]['name'] for i in by_id}
    profiles=[]
    for block in re.split(r'(?m)^(?=\[)',text):
        # Tables members inherit from (`license.workspace = true`).
        if re.match(r'\[workspace\.(package|dependencies|lints)\b',block):profiles.append(block.rstrip()+'\n');continue
        m=re.match(r'\[profile\.([a-z-]+)(?:\.package\.("?)([^"\]]+)\2)?\]',block)
        if not m:continue
        if m[3] is None or m[3].split('@')[0] in {by_id[root_id]['name']}:profiles.append(block.rstrip()+'\n')
    members=',\n'.join(f'    "{d.as_posix()}"' for d in local)
    (out/'Cargo.toml').write_text(f'[workspace]\nresolver = "2"\nmembers = [\n{members}\n]\n\n'+'\n'.join(profiles))
    (out/'.cargo').mkdir()
    # -Z build-std resolves the standard library's own workspace against the same vendor
    # folder, so its crates.io sources are vendored too.
    sysroot=subprocess.run(['rustc','--print','sysroot'],cwd=ROOT,check=True,capture_output=True,text=True).stdout.strip()
    library=Path(sysroot)/'lib/rustlib/src/rust/library/Cargo.toml'
    assert library.exists(),'the toolchain has no rust-src component'
    vendor=subprocess.run(['cargo','vendor','--versioned-dirs','--sync',str(library),'vendor'],cwd=out,check=True,capture_output=True,text=True).stdout
    (out/'.cargo/config.toml').write_text('[unstable]\njson-target-spec = true\n\n'+vendor)
    manifest=Path(by_id[root_id]['manifest_path']).relative_to(ROOT).as_posix()
    (out/'SELFBUILD').write_text(f'package={a.package}\nmanifest={manifest}\ntarget={a.target}\nartifact=target/{Path(a.target).stem}/release/{a.package}\n')
    print(f'bundle {out}: {len(local)} in-tree crates, manifest {manifest}')
if __name__=='__main__':main()
