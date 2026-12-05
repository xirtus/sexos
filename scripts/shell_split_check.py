#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Show that two builds of the Shell are the same program, wherever its items live.

Compares two `rustc -Zunpretty=mir` dumps of silk-shell: one from the tree
before a move (or before scripts/shell_split.py ran), one after. Module paths,
source positions and constant numbering are ignored; every function, static,
const and promoted value must otherwise match.

    dump() { RUSTFLAGS="-C relocation-model=pic -C link-arg=-pie" cargo rustc --locked \
        -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem \
        --manifest-path servers/silk-shell/Cargo.toml --target x86_64-sex.json \
        --profile release --bin silk-shell -- -Zunpretty=mir > "$1"; }
    dump /tmp/after.mir            # in this tree
    dump /tmp/before.mir           # in a worktree of the commit before the move
    python3 scripts/shell_split_check.py /tmp/before.mir /tmp/after.mir

Exit status 0 means no item differs. The printer numbers closures by
definition order, so a handful of closure-heavy items can differ in `DefId`
numbers alone; those are listed and not counted when --allow-def-ids is given.
"""
import argparse, collections, re, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import shell_split_map as MAP

MODS = re.compile(r'(?<![\w:])(?:shell::)?(?:' + '|'.join(MAP.MODULES) + r')::')


def norm(text):
    text = MODS.sub('', text)
    text = re.sub(r'servers/silk-shell/src/[\w/]+\.rs:\d+:\d+: \d+:\d+', 'LOC', text)
    text = re.sub(r'\balloc\d+\b', 'allocN', text)
    return re.sub(r'\b(?:[A-Za-z_]\w*::)+(?=[A-Za-z_<{])', '', text)


def items(path):
    out = collections.OrderedDict(); key = None; buf = []
    for line in open(path):
        if line[:1] not in (' ', '\n', '}', '\t') and re.match(r'(fn |static |const |promoted\[)', line):
            if key is not None: out.setdefault(key, []).append(''.join(buf))
            key = norm(line).rstrip(' {\n') if line.startswith('fn ') else norm(line).split(' = ')[0].split('{')[0].strip()
            buf = []
        buf.append(norm(line))
    if key is not None: out.setdefault(key, []).append(''.join(buf))
    return out


def canon(body, def_ids=False):
    parts = re.split(r'\n(?=allocN \()', body)
    body = parts[0] + '\n' + '\n'.join(sorted(part.rstrip() for part in parts[1:]))
    if def_ids:
        body = re.sub(r'DefId\(\d+:\d+ ~', 'DefId(N ~', body)
        body = re.sub(r'\n\s*\n', '\n', body)
    return body


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('before'); ap.add_argument('after')
    ap.add_argument('--allow-def-ids', action='store_true')
    args = ap.parse_args()
    a = items(args.before); b = items(args.after)
    only_a = [k for k in a if k not in b]; only_b = [k for k in b if k not in a]
    def same(k, def_ids): return sorted(canon(x, def_ids) for x in a[k]) == sorted(canon(x, def_ids) for x in b[k])
    differ = [k for k in a if k in b and not same(k, False)]
    benign = [k for k in differ if same(k, True)]
    real = [k for k in differ if k not in benign] if args.allow_def_ids else differ
    print('items before=%d after=%d bodies before=%d after=%d only_before=%d only_after=%d differing=%d def_id_only=%d'
          % (len(a), len(b), sum(map(len, a.values())), sum(map(len, b.values())), len(only_a), len(only_b), len(differ), len(benign)))
    for mark, names in (('-', only_a), ('+', only_b), ('~', differ)):
        for name in names[:40]: print('  %s %s%s' % (mark, name[:160], '  (DefId numbers only)' if name in benign else ''))
    sys.exit(1 if only_a or only_b or real else 0)


if __name__ == '__main__':
    main()
