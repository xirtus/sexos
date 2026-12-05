#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Makes the SexOS sysroot's C headers say exactly what sex-libc provides.

The headers are musl's (the C types sex-libc implements), and musl declares far more
than sex-libc has: `fork`, `epoll_create`, `dlopen` ... A program that calls one would
compile and then fail at link time, deep in a big build, with a bare "undefined
symbol". This marks every function declared in the headers that the sysroot's
`libc.a` does not define as unavailable, so the call fails at compile time with:

    error: 'fork' is unavailable: not in SexOS's C library (sex-libc) yet

Configure checks still see the declaration but fail to link it, as they should. The
list comes from the archive itself each time the sysroot is built, so headers and
library cannot drift apart. A report of what is missing, header by header, goes to
lib/sexos-libc-missing.txt (porting work starts there).

  sysroot_headers.py SYSROOT
"""
import json, os, subprocess, sys
from collections import defaultdict
from pathlib import Path

NOTE = ' __attribute__((__unavailable__("not in SexOS\'s C library (sex-libc) yet")))'


def provided(libc):
    out = subprocess.run([os.environ.get('SEXOS_NM', 'llvm-nm'), '--defined-only', '--extern-only', str(libc)],
                         capture_output=True, text=True, check=True).stdout
    return {p[2] for p in (l.split() for l in out.splitlines()) if len(p) == 3 and p[1] in 'TWDBRVi'}


def declarations(sysroot, header):
    """(file, insertion offset, name) of each function declaration (no body) the header
    brings in, in files under the sysroot's include folder."""
    inc = sysroot / 'include'
    cmd = [os.environ.get('SEXOS_CLANG', 'clang'), '--target=x86_64-unknown-none-elf', '-x', 'c', '-std=gnu11', '-fsyntax-only',
           '-nostdlibinc', '-idirafter', str(inc), '-D_GNU_SOURCE', '-D_ALL_SOURCE', '-D__sexos__',
           '-Xclang', '-ast-dump=json', str(header)]
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode != 0:
        return None  # a header that does not stand alone (Linux-only or needs another first)
    ast = json.loads(r.stdout)
    found, state = [], {'file': None}

    def track(loc):
        if not loc:
            return None
        if 'spellingLoc' in loc or 'expansionLoc' in loc:
            return 'macro'
        if 'file' in loc:
            state['file'] = loc['file']
        return state['file']

    def walk(node):
        loc_file = track(node.get('loc'))
        rng = node.get('range', {})
        track(rng.get('begin'))
        end_file = track(rng.get('end'))
        if (node.get('kind') == 'FunctionDecl' and not node.get('isImplicit')
                and node.get('storageClass') != 'static' and loc_file not in (None, 'macro')
                and end_file == loc_file and Path(loc_file).resolve().is_relative_to(inc.resolve())
                and not any(c.get('kind') == 'CompoundStmt' for c in node.get('inner', []))):
            end = rng['end']
            found.append((str(Path(loc_file).resolve()), end['offset'] + end.get('tokLen', 0), node['name']))
        for child in node.get('inner', []):
            walk(child)

    walk(ast)
    return found


def check(sysroot, standalone):
    """Every C header that stood alone still does, and every libc++ header compiles
    together, through the sysroot's own compilers."""
    cc, cxx = sysroot / 'bin/x86_64-sexos-clang', sysroot / 'bin/x86_64-sexos-clang++'
    for h in standalone:
        r = subprocess.run([str(cc), '-x', 'c', '-std=gnu11', '-fsyntax-only', '-D_GNU_SOURCE', str(h)], capture_output=True, text=True)
        if r.returncode:
            sys.exit(f'sysroot headers: {h} no longer compiles after marking:\n{r.stderr[-2000:]}')
    v1 = sysroot / 'include/c++/v1'
    names = sorted(p.name for p in v1.iterdir() if p.is_file() and '.' not in p.name and not p.name.startswith('__')
                   and p.name not in ('cxxabi', 'experimental', 'ext'))
    src = ''.join(f'#include <{n}>\n' for n in names) + 'int main() { return 0; }\n'
    for std in ('c++17', 'c++20', 'c++23'):
        r = subprocess.run([str(cxx), f'-std={std}', '-x', 'c++', '-fsyntax-only', '-'], input=src, capture_output=True, text=True)
        if r.returncode:
            sys.exit(f'sysroot headers: the libc++ headers do not compile ({std}): an inline call needs a function sex-libc lacks:\n{r.stderr[-3000:]}')


def main():
    sysroot = Path(sys.argv[1]).resolve()
    have = provided(sysroot / 'lib/libc.a')
    edits, missing = defaultdict(set), defaultdict(set)
    headers = sorted(p for p in (sysroot / 'include').rglob('*.h') if 'c++' not in p.parts)
    standalone = []
    for h in headers:
        found = declarations(sysroot, h)
        if found is not None:
            standalone.append(h)
        for file, at, name in found or []:
            if name not in have and not name.startswith('__builtin'):
                edits[file].add((at, name))
                missing[file].add(name)
    marked, unsure = 0, []
    for file, spots in edits.items():
        text = Path(file).read_bytes()
        for at, name in sorted(spots, reverse=True):
            # Only where the source is plainly `... name(...)` followed by `;`: anything
            # else (macros, odd layouts) is left as it is and listed.
            rest = text[at:].lstrip()
            head = text[max(0, text.rfind(b';', 0, at), text.rfind(b'}', 0, at), text.rfind(b'\n#', 0, at)):at]
            if not rest.startswith(b';') or name.encode() + b'(' not in head.replace(b' (', b'('):
                unsure.append(f'{Path(file).name}:{name}')
                missing[file].discard(name)
                continue
            text = text[:at] + NOTE.encode() + text[at:]
            marked += 1
        Path(file).write_bytes(text)
    report = sysroot / 'lib/sexos-libc-missing.txt'
    with report.open('w') as f:
        f.write('# Functions musl\'s headers declare that sex-libc does not provide (marked unavailable).\n')
        for file in sorted(missing):
            f.write(f'{Path(file).relative_to(sysroot / "include")}: {" ".join(sorted(missing[file]))}\n')
        if unsure:
            f.write('# Not marked (declaration not in a plain form): ' + ' '.join(sorted(unsure)) + '\n')
    check(sysroot, standalone)
    print(f'sysroot headers: {marked} declarations marked unavailable in {len(edits)} headers, {len(unsure)} left unmarked; report {report}')


if __name__ == '__main__':
    main()
