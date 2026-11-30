#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Split servers/silk-shell/src/main.rs into area modules under src/shell/.

One-time migration tool, kept repeatable so a branch written against the old
single-file layout can be carried across: run it on that branch's main.rs and
it produces the same module layout master has.

    python3 scripts/shell_split.py            # rewrite the tree in place
    python3 scripts/shell_split.py --report   # only print where things would go

What it does, and nothing else:
  * cuts main.rs into its top-level items (lexer aware of strings/comments);
  * functions go to a module by the area table in shell_split_map.py
    (a function not named there follows the function above it);
  * a type, const or static goes to the one module whose functions use it, or
    to shell/{types,consts,state}.rs when several modules do;
  * an item used from another file gets `pub(crate)`; types always do, with
    their fields. No other text inside any item changes.
"""
import argparse, re, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import shell_split_map as MAP

ROOT = 'main'
IDENT = re.compile(r'[A-Za-z_][A-Za-z_0-9]*')


# ---------------------------------------------------------------- lexing
def lex_mask(src):
    """bytearray: 1 where the char is code, 0 inside comments, strings and chars."""
    n = len(src); code = bytearray(b'\x01') * n; i = 0
    while i < n:
        c = src[i]
        if c == '/' and src.startswith('//', i):
            j = src.find('\n', i); j = n if j < 0 else j
            code[i:j] = bytes(j - i); i = j; continue
        if c == '/' and src.startswith('/*', i):
            depth = 1; j = i + 2
            while j < n and depth:
                if src.startswith('/*', j): depth += 1; j += 2
                elif src.startswith('*/', j): depth -= 1; j += 2
                else: j += 1
            code[i:j] = bytes(j - i); i = j; continue
        prev_word = i > 0 and (src[i - 1].isalnum() or src[i - 1] == '_')
        if c == '"' or (c in 'rb' and not prev_word and re.match(r'b?r#*"|b"', src[i:i + 12])):
            m = re.match(r'(b?)(r?)(#*)"', src[i:i + 40])
            if m:
                j = i + m.end()
                if m.group(2):
                    end = src.find('"' + m.group(3), j); j = n if end < 0 else end + 1 + len(m.group(3))
                else:
                    while j < n and src[j] != '"':
                        j += 2 if src[j] == '\\' else 1
                    j += 1
                code[i:j] = bytes(j - i); i = j; continue
        if c == "'" or (c == 'b' and not prev_word and src.startswith("b'", i)):
            s = i + 1 if c == 'b' else i
            m = re.match(r"'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^\\'\n])'", src[s:s + 16])
            if m:
                j = s + m.end(); code[i:j] = bytes(j - i); i = j; continue
        i += 1
    return code


BRACE_ITEMS = ('fn', 'impl', 'mod', 'struct', 'enum', 'union', 'trait', 'extern')
KEYWORDS = ('fn', 'impl', 'mod', 'struct', 'enum', 'union', 'trait', 'extern', 'static', 'const', 'use', 'type')


def skip_attrs(src, code, i, end):
    """Offset of the first code token at/after i that is not an attribute."""
    while i < end:
        if not code[i] or src[i].isspace(): i += 1; continue
        if src[i] == '#':
            depth = 0
            while i < end:
                if code[i]:
                    if src[i] == '[': depth += 1
                    elif src[i] == ']':
                        depth -= 1
                        if depth == 0: i += 1; break
                i += 1
            continue
        return i
    return end


def head_info(src, code, a, b):
    """(kind, name, visibility_offset, has_pub) for the item in src[a:b]."""
    i = skip_attrs(src, code, a, b); vis_at = i; has_pub = False; kind = '?'
    while i < b:
        if not code[i] or src[i].isspace(): i += 1; continue
        m = IDENT.match(src, i)
        if not m: break
        w = m.group(0)
        if w == 'pub':
            has_pub = True; i = m.end()
            mm = re.compile(r'\s*\([^)]*\)').match(src, i)
            if mm: i = mm.end()
            continue
        if w in ('unsafe', 'async', 'default'): i = m.end(); continue
        if w == 'const':
            kind = 'fn' if re.compile(r'const\s+(?:unsafe\s+)?(?:extern\s+"[^"]*"\s+)?fn\b').match(src, i) else 'const'
            break
        if w == 'extern':
            if re.compile(r'extern\s+(?:"[^"]*"\s+)?fn\b').match(src, i): kind = 'fn'
            elif re.compile(r'extern\s+crate\b').match(src, i): kind = 'extern_crate'
            else: kind = 'extern'
            break
        kind = w if w in KEYWORDS else '?'
        break
    text = ''.join(ch if code[a + k] else ' ' for k, ch in enumerate(src[a:b]))[i - a:]
    name = None
    if kind == 'fn': m = re.search(r'\bfn\s+(\w+)', text)
    elif kind in ('struct', 'enum', 'union', 'trait', 'mod', 'type'): m = re.search(r'\b%s\s+(\w+)' % kind, text)
    elif kind in ('static', 'const'): m = re.search(r'\b%s\s+(?:mut\s+)?(\w+)' % kind, text)
    elif kind == 'impl':
        hdr = text.split('{', 1)[0]
        m = re.search(r'(\w+)\s*(?:<[^{]*>)?\s*$', hdr.strip())
        name = (m.group(1) if m else '?')
        if re.search(r'\bfor\b', hdr): kind = 'impl_trait'
        m = None
    else: m = None
    if m: name = m.group(1)
    return kind, name, vis_at, has_pub


class Item:
    __slots__ = ('index', 'lead', 'start', 'end', 'kind', 'name', 'vis_at', 'has_pub', 'module', 'tokens', 'public', 'why')


def scan(src):
    """Cut src into consecutive items; item.lead..item.end tiles the whole file."""
    code = lex_mask(src); n = len(src); out = []; depth = 0; i = 0; start = None; prev_end = 0

    def close(end):
        nonlocal start, prev_end
        # a same-line trailing comment belongs to this item
        j = end
        while j < n and src[j] in ' \t': j += 1
        if j < n and src.startswith('//', j):
            j = src.find('\n', j); j = n if j < 0 else j
            end = j
        it = Item(); it.index = len(out); it.lead = prev_end; it.start = start; it.end = end
        it.kind, it.name, it.vis_at, it.has_pub = head_info(src, code, start, end)
        it.module = None; it.public = False; it.why = ''
        out.append(it); prev_end = end; start = None
        return end

    while i < n:
        if not code[i]: i += 1; continue
        c = src[i]
        if start is None:
            if c.isspace(): i += 1; continue
            start = i
        if c in '{[(': depth += 1
        elif c in '}])':
            depth -= 1
            if depth == 0 and c == '}' and head_info(src, code, start, i)[0] in BRACE_ITEMS + ('impl_trait',):
                i = close(i + 1); continue
        elif c == ';' and depth == 0:
            i = close(i + 1); continue
        i += 1
    if start is not None: close(n)
    tail = src[prev_end:]
    if tail.strip(): raise SystemExit('unparsed tail in main.rs')
    for it in out:
        seg = ''.join(ch if code[it.start + k] else ' ' for k, ch in enumerate(src[it.start:it.end]))
        it.tokens = {}
        for m in IDENT.finditer(seg): it.tokens[m.group(0)] = it.tokens.get(m.group(0), 0) + 1
    return out, code


# ---------------------------------------------------------------- placement
def place(items):
    anchors = dict(MAP.REGIONS); rules = [(re.compile(p), m) for p, m in MAP.RULES]
    region = MAP.FIRST_REGION
    fn_like = ('fn',)
    for it in items:
        if it.kind in ('mod', 'use', 'extern_crate', 'extern', '?'):
            it.module = ROOT; it.why = 'root item'; continue
        if it.kind in fn_like:
            if it.name in anchors: region = anchors[it.name]
            if it.name in MAP.PINNED: it.module = MAP.PINNED[it.name]; it.why = 'pinned'
            else:
                for rx, mod in rules:
                    if rx.fullmatch(it.name): it.module = mod; it.why = 'rule'; break
                else: it.module = region; it.why = 'region'
        else:
            it.why = region  # remembered: where it sits, used when nothing uses it
    data = [it for it in items if it.module is None and it.kind not in ('impl', 'impl_trait')]
    by_name = {}
    for it in data:
        if it.name and it.name != '_': by_name.setdefault(it.name, []).append(it)
    dup = [n for n, v in by_name.items() if len(v) > 1]
    if dup: raise SystemExit('names defined twice at top level: %s' % dup)
    # modules whose functions use each data item
    code_items = [it for it in items if it.kind in fn_like]
    users = {it.name: {} for it in data if it.name in by_name}
    for f in code_items:
        for name in f.tokens.keys() & users.keys():
            users[name][f.module] = users[name].get(f.module, 0) + f.tokens[name]
    shared = {'struct': 'types', 'enum': 'types', 'union': 'types', 'type': 'types', 'trait': 'types', 'const': 'consts', 'static': 'state'}
    changed = True; rounds = 0
    while changed and rounds < 50:
        changed = False; rounds += 1
        for it in data:
            if it.module is not None: continue
            if it.name in MAP.PINNED: it.module = MAP.PINNED[it.name]; it.why = 'pinned'; changed = True; continue
            if it.name == '_' or it.name not in users: continue
            mods = set(users[it.name])
            # data that mentions this item pulls it along once that data is placed
            pending = False
            for other in data:
                if other is it or it.name not in other.tokens: continue
                if other.module is None: pending = True
                else: mods.add(other.module)
            for other in items:
                if other.kind in ('impl', 'impl_trait') and it.name in other.tokens and other.name != it.name:
                    owner = by_name.get(other.name)
                    if owner and owner[0].module is None: pending = True
                    elif owner: mods.add(owner[0].module)
            if pending and len(mods) < 2: continue
            if len(mods) == 1: it.module = next(iter(mods)); it.why = 'only user'
            elif len(mods) > 1: it.module = shared[it.kind]; it.why = 'shared by %d' % len(mods)
            else: continue
            changed = True
    for it in data:
        if it.module is None:
            # nothing (placed) uses it: cycles among data, or dead; keep it in its region
            it.module = it.why if isinstance(it.why, str) and it.why in MAP.MODULES else ROOT
            it.why = 'unused, stays in region'
    for it in items:
        if it.kind in ('impl', 'impl_trait'):
            owner = by_name.get(it.name)
            it.module = owner[0].module if owner else ROOT; it.why = 'with its type'
    # anonymous consts (static asserts) follow the item after them
    for k, it in enumerate(items):
        if it.name == '_' and it.kind == 'const':
            nxt = next((o for o in items[k + 1:] if o.name != '_'), None)
            it.module = nxt.module if nxt else ROOT; it.why = 'with the item below'
    return items


def mark_public(items, other_texts):
    """pub(crate) for what another file names. Types always, with their fields."""
    by_module = {}
    for it in items: by_module.setdefault(it.module, []).append(it)
    module_tokens = {}
    for mod, its in by_module.items():
        t = set()
        for it in its: t |= it.tokens.keys()
        module_tokens[mod] = t
    outside = set()
    for text in other_texts: outside |= set(IDENT.findall(text))
    for it in items:
        if it.module == ROOT or not it.name or it.name == '_': continue
        if it.kind in ('struct', 'enum', 'union', 'type', 'trait'): it.public = True; continue
        if it.kind in ('impl', 'impl_trait'): continue
        it.public = it.name in outside or any(it.name in t for m, t in module_tokens.items() if m != it.module)


# ---------------------------------------------------------------- rewriting
VIS = 'pub(crate) '


def with_visibility(src, code, it):
    """Item text with pub(crate) added where the layout needs it."""
    a, b = it.start, it.end; inserts = []
    if it.public and not it.has_pub: inserts.append(it.vis_at)
    if it.kind == 'struct' and it.public: inserts += field_offsets(src, code, it.vis_at, b)
    if it.kind == 'impl': inserts += method_offsets(src, code, it.vis_at, b)
    out = []; last = a
    for off in sorted(set(inserts)):
        out.append(src[last:off]); out.append(VIS); last = off
    out.append(src[last:b])
    return ''.join(out)


def field_offsets(src, code, a, b):
    i = a
    while i < b and not (code[i] and src[i] in '{(;'): i += 1
    if i >= b or src[i] == ';': return []
    opener = src[i]; out = []; depth = 0; expect = False; angle = 0
    while i < b:
        if not code[i]: i += 1; continue
        c = src[i]
        if c in '{[(':
            depth += 1
            if depth == 1: expect = True
        elif c in '}])': depth -= 1
        elif c == '<' and depth == 1: angle += 1
        elif c == '>' and depth == 1 and angle and src[i - 1] != '-': angle -= 1
        elif c == ',' and depth == 1 and angle == 0: expect = True
        elif expect and depth == 1 and not c.isspace():
            j = skip_attrs(src, code, i, b)
            m = IDENT.match(src, j)
            if m and m.group(0) != 'pub':
                if opener == '(' or re.compile(r'\s*:(?!:)').match(src, m.end()): out.append(j)
            elif not m and opener == '(' and src[j] in '[(&*': out.append(j)
            expect = False; i = j; continue
        i += 1
    return out


def method_offsets(src, code, a, b):
    i = a
    while i < b and not (code[i] and src[i] == '{'): i += 1
    out = []; depth = 0; expect = False
    while i < b:
        if not code[i]: i += 1; continue
        c = src[i]
        if c in '{[(':
            depth += 1
            if depth == 1 and c == '{': expect = True
        elif c in '}])':
            depth -= 1
            if depth == 1 and c == '}': expect = True
        elif c == ';' and depth == 1: expect = True
        elif expect and depth == 1 and not c.isspace():
            j = skip_attrs(src, code, i, b)
            m = IDENT.match(src, j)
            if m and m.group(0) in ('fn', 'const', 'unsafe', 'async', 'type', 'extern'): out.append(j)
            expect = False; i = j; continue
        i += 1
    return out


def emit(src, code, items, module):
    """Text of one module: its items in their original order."""
    mine = [it for it in items if it.module == module]; out = []; prev = None
    for it in mine:
        lead = src[it.lead:it.start]
        # the gap before the item: keep comments, normalise blank lines
        lead_lines = lead.split('\n')
        first_code_line_prefix = lead_lines[-1]
        comment = '\n'.join(l for l in lead_lines[:-1]).strip('\n')
        if prev is not None and prev.index + 1 == it.index and it.lead == prev.end:
            # original neighbours: byte-for-byte as it was
            out.append(lead)
        else:
            if out: out.append('\n\n' if (comment or it.kind == 'fn' or prev.kind == 'fn' or '\n\n' in lead or prev.kind != it.kind) else '\n')
            comment = re.sub(r'\A(?:[ \t]*\n)+', '', comment)
            if comment: out.append(comment + '\n')
            out.append(first_code_line_prefix)
        out.append(with_visibility(src, code, it)); prev = it
    return ''.join(out).rstrip('\n') + '\n'


def build(src, other_texts):
    items, code = scan(src)
    place(items)
    used = {it.module for it in items}
    unknown = used - set(MAP.MODULES) - {ROOT}
    if unknown: raise SystemExit('modules not described in shell_split_map.MODULES: %s' % sorted(unknown))
    mark_public(items, other_texts)
    files = {}
    order = [m for m in MAP.MODULES if m in used]
    for mod in order:
        body = emit(src, code, items, mod)
        files['shell/%s.rs' % mod] = '// SPDX-License-Identifier: GPL-3.0-only\n//! %s\nuse crate::*;\n\n%s' % (MAP.MODULES[mod], body)
    exporting = [m for m in order if any(it.module == m and (it.public or it.has_pub) for it in items)]
    files['shell/mod.rs'] = ('// SPDX-License-Identifier: GPL-3.0-only\n' + MAP.MOD_DOC
                             + ''.join('mod %s;\n' % m for m in order) + '\n'
                             + ''.join('pub(crate) use self::%s::*;\n' % m for m in exporting))
    # main.rs: what stays, with the module hooked in after the last `mod x;`
    root = [it for it in items if it.module == ROOT]
    last_mod = max(it.index for it in root if it.kind == 'mod')
    out = []; prev = None
    for it in root:
        lead = src[it.lead:it.start]
        if prev is not None and prev.index + 1 != it.index:
            lines = lead.split('\n'); comment = re.sub(r'\A(?:[ \t]*\n)+', '', '\n'.join(lines[:-1]).strip('\n'))
            lead = '\n\n' + (comment + '\n' if comment else '') + lines[-1]
        out.append(lead); out.append(src[it.start:it.end])
        if it.index == last_mod: out.append('\n' + MAP.ROOT_HOOK.rstrip('\n'))
        prev = it
    files['main.rs'] = ''.join(out).rstrip('\n') + '\n'
    return items, files


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--src', default=str(HERE.parent / 'servers/silk-shell/src'))
    ap.add_argument('--report', action='store_true')
    args = ap.parse_args()
    srcdir = Path(args.src); main_rs = srcdir / 'main.rs'
    src = main_rs.read_text()
    if 'mod shell;' in src: raise SystemExit('main.rs is already split')
    others = [p.read_text() for p in sorted(srcdir.glob('*.rs')) if p.name != 'main.rs']
    items, files = build(src, others)
    if args.report:
        sizes = {k: v.count('\n') for k, v in files.items()}
        for k in sorted(sizes, key=sizes.get, reverse=True): print('%6d  %s' % (sizes[k], k))
        print('%6d  total (was %d)' % (sum(sizes.values()), src.count('\n')))
        for it in items:
            print('%s\t%s\t%s\t%s\t%s' % (it.module, it.kind, it.name, 'pub' if it.public else '', it.why), file=sys.stderr)
        return
    (srcdir / 'shell').mkdir(exist_ok=True)
    for name, text in files.items(): (srcdir / name).write_text(text)
    print('wrote %d files under %s' % (len(files), srcdir))


if __name__ == '__main__':
    main()
