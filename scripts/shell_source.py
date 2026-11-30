#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""The Shell's own source, wherever its functions live.

servers/silk-shell/src/main.rs used to be one file. It is now main.rs (entry
point and event loop) plus one module per area in servers/silk-shell/src/shell/
(see shell/mod.rs). A gate that reads Shell source asks here instead of opening
main.rs, so moving a function to another module, or making it `pub(crate)`,
never needs a gate edit:

    import shell_source
    text = shell_source.flat(root)                    # the whole Shell as one text
    body = shell_source.function('desktop_shortcut', root)
    body = shell_source.function('shell::wm_glue::desktop_shortcut', root)  # also pins the module
    path = shell_source.owner('fn desktop_shortcut(', root)   # 'servers/silk-shell/src/shell/wm_glue.rs'

`flat` drops `pub(crate) ` so a pattern such as `^unsafe fn name\\b` matches
whatever the item's visibility is. `files` lists the sources in a fixed order:
main.rs, then the modules as shell/mod.rs declares them.

    python3 scripts/shell_source.py where desktop_shortcut handle_hid_event
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SRC = 'servers/silk-shell/src'
MAIN = SRC + '/main.rs'
MOD = SRC + '/shell/mod.rs'
_VIS = re.compile(r'\bpub\(crate\) ')
_FN = r'^(?:pub(?:\([a-z]+\))? )?(?:const )?(?:unsafe )?(?:extern "C" )?fn %s\b'


def files(root=ROOT):
    """Repository-relative paths of the Shell's own sources, in a fixed order."""
    root = Path(root)
    names = [MAIN]
    mod = root / SRC / 'shell' / 'mod.rs'
    if mod.is_file():
        names.append(MOD)
        for name in re.findall(r'^mod (\w+);', mod.read_text(), re.M):
            names.append('%s/shell/%s.rs' % (SRC, name))
    return names


def read(root=ROOT):
    """{path: text} of every Shell source file."""
    root = Path(root)
    return {name: (root / name).read_text() for name in files(root)}


def flat(root=ROOT):
    """The whole Shell as one text, visibility dropped (see the module docstring).

    shell/mod.rs only lists the modules and is left out.
    """
    return '\n'.join(_VIS.sub('', text) for name, text in read(root).items() if name != MOD)


def owner(needle, root=ROOT):
    """The one Shell source file that holds `needle` (visibility ignored)."""
    found = [name for name, text in read(root).items() if name != MOD and (needle in text or needle in _VIS.sub('', text))]
    if len(found) != 1:
        raise ValueError('expected one Shell file to hold %r, found %s' % (needle, found))
    return found[0]


def copy(src, dst, old=None, new=None):
    """Copy the Shell's sources from tree `src` into tree `dst`, for a gate's own tests.

    With `old`, exactly one file must hold it; its first `old` becomes `new`
    and that file's path is returned.
    """
    texts = read(src)
    hit = None
    if old is not None:
        hit = [name for name, text in texts.items() if old in text]
        if len(hit) != 1:
            raise ValueError('expected one Shell file to hold %r, found %s' % (old, hit))
        hit = hit[0]
        texts[hit] = texts[hit].replace(old, new, 1)
    for name, text in texts.items():
        target = Path(dst) / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)
    return hit


def module_of(name, root=ROOT):
    """'main' or 'shell::<module>' for the file that defines function `name`."""
    path = _function(name, root)[0]
    return 'main' if path == MAIN else 'shell::' + Path(path).stem


def _function(name, root):
    module, _, bare = name.rpartition('::')
    hits = []
    for path, text in read(root).items():
        if path == MOD:
            continue
        text = _VIS.sub('', text)
        for match in re.finditer(_FN % re.escape(bare), text, re.M):
            hits.append((path, text, match.start()))
    if module:
        want = MAIN if module in ('main', 'crate') else '%s/%s.rs' % (SRC, module.replace('crate::', '').replace('::', '/'))
        hits = [hit for hit in hits if hit[0] == want]
    if len(hits) != 1:
        raise ValueError('expected one Shell function %s, found %d' % (name, len(hits)))
    path, text, start = hits[0]
    return path, text[start:_item_end(text, text.index('{', start))]


def _item_end(text, i):
    """Offset just past the brace that closes the one at `i`; skips strings, chars and comments."""
    depth = 0
    while True:
        char = text[i]
        if char == '/' and text.startswith('//', i):
            i = text.index('\n', i)
            continue
        if char == '/' and text.startswith('/*', i):
            i = text.index('*/', i) + 2
            continue
        if char == '"':
            i += 1
            while text[i] != '"':
                i += 2 if text[i] == '\\' else 1
            i += 1
            continue
        if char == 'r' and re.match(r'r#*"', text[i:i + 8]) and not (text[i - 1].isalnum() or text[i - 1] == '_'):
            hashes = re.match(r'r(#*)"', text[i:i + 8]).group(1)
            i = text.index('"' + hashes, i + 2 + len(hashes)) + 1 + len(hashes)
            continue
        if char == "'":
            literal = re.match(r"'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^\\'\n])'", text[i:i + 16])
            if literal:
                i += literal.end()
                continue
        depth += (char == '{') - (char == '}')
        i += 1
        if depth == 0:
            return i


def function(name, root=ROOT):
    """Source of one top-level Shell function, from `fn`/`unsafe fn` to its closing brace.

    `name` is the bare function name, or `shell::<module>::name` / `main::name`
    to also require where it lives.
    """
    return _function(name, root)[1]


if __name__ == '__main__':
    if len(sys.argv) > 2 and sys.argv[1] == 'where':
        for fn in sys.argv[2:]:
            print('%s  %s' % (_function(fn, ROOT)[0], fn))
    elif len(sys.argv) == 2 and sys.argv[1] == 'files':
        print('\n'.join(files()))
    else:
        raise SystemExit(__doc__)
