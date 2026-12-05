#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""x17 image trains: one test branch built from a proven x17 tree plus every queued series.

A *series* is a set of commits a thread wants on the x17: either an ordinary master PR
or an x17-only port (a branch made on top of an x17 test tree, opened as a draft PR).
Threads queue a series by adding the `x17-train` label to its PR. A train:

  1. picks the base: --base, else the tag `x17-proven`, else the newest test/x17-N;
  2. takes every series at its head *now* (the cutoff), in a fixed order: the static
     entries of scripts/x17/train.toml first, then labelled PRs by number;
  3. cherry-picks each series' own commits (in the head, not in the base, not on
     master; merges skipped) with `-x`, skipping commits the base already carries;
  4. drops a series whose commits do not apply, names it with the files that clashed,
     and goes on: a broken series never blocks the train;
  5. runs the fixups (ABI pins), writes .x17-train.json (base, series, heads, result,
     the check file of each series) and commits it;
  6. pushes test/x17-N with N = newest test/x17 number + 1, refusing to overwrite a
     branch that appeared meanwhile (then takes the next N).

It does nothing when no input changed since the previous train (same base, same heads).

  train.py plan  [--base REF] [--pr N ...]          what the next train would take
  train.py build [--base REF] [--pr N ...] [--push] [--version N] [--force]
  train.py port PATCH_DIR --branch NAME [--base REF] [--push]
                 an x17-only patch folder (git format-patch output) onto the base, as a
                 branch to open as a draft PR labelled x17-train (the series registry)

Writes a Markdown summary to stdout and to $GITHUB_STEP_SUMMARY when set; `--json PATH`
writes the manifest as well. Exit 0 with a built (or skipped) train, 1 on an error.
"""
import argparse, datetime, hashlib, json, os, re, subprocess, sys, tempfile
from pathlib import Path

try:
    import tomllib
except ModuleNotFoundError:  # Python < 3.11: the static manifest is optional
    tomllib = None

ROOT = Path(__file__).resolve().parents[2]
LABEL = 'x17-train'
MANIFEST = 'scripts/x17/train.toml'
RECORD = '.x17-train.json'
PROVEN_TAG = 'x17-proven'
REMOTE = os.environ.get('X17_TRAIN_REMOTE', 'origin')
REPO = os.environ.get('X17_TRAIN_REPO') or os.environ.get('GITHUB_REPOSITORY') or 'Xaebia/sexos'
MERGED_DAYS = 14  # merged PRs stay in trains this long, until a proven base carries them
FIXUPS = ['bash scripts/update_abi_hashes.sh']  # stale ABI pins fail the image's build gate
REGENERATED = {'spec/abi_inputs.sha256'}  # clashes here resolve to the train's copy
VERSION_RE = re.compile(r'^test/x17-(\d+)$')


class Fail(Exception):
    pass


def git(*args, check=True, cwd=None, inp=None):
    r = subprocess.run(['git', *args], cwd=cwd or ROOT, capture_output=True, text=True, input=inp,
                       encoding='utf-8', errors='replace')
    if check and r.returncode:
        raise Fail(f'git {" ".join(args)}: {r.stderr.strip() or r.stdout.strip()}')
    return r.stdout.strip()


def gh_json(path):
    r = subprocess.run(['gh', 'api', '-X', 'GET', path], capture_output=True, text=True)
    if r.returncode:
        raise Fail(f'gh api {path}: {r.stderr.strip()}')
    return json.loads(r.stdout or 'null')


# ---- inputs ---------------------------------------------------------------------------

def remote_branches():
    out = git('ls-remote', '--heads', REMOTE, 'refs/heads/test/x17-*')
    heads = {}
    for line in out.splitlines():
        sha, ref = line.split('\t')
        heads[ref.removeprefix('refs/heads/')] = sha
    return heads


def newest_version(heads):
    nums = [int(m.group(1)) for b in heads if (m := VERSION_RE.match(b))]
    return max(nums, default=0)


def pick_base(arg, heads):
    """The tree the train builds on, as (name, sha)."""
    if arg:
        if not re.fullmatch(r'[0-9a-f]{7,40}', arg):
            git('fetch', '-q', REMOTE, arg)
            return arg, git('rev-parse', 'FETCH_HEAD^{commit}')
        return arg, git('rev-parse', '--verify', f'{arg}^{{commit}}')
    tag = git('ls-remote', '--tags', REMOTE, f'refs/tags/{PROVEN_TAG}', check=False)
    if tag:
        git('fetch', '-q', '-f', REMOTE, f'refs/tags/{PROVEN_TAG}:refs/tags/{PROVEN_TAG}')
        return PROVEN_TAG, git('rev-parse', f'{PROVEN_TAG}^{{commit}}')
    # No proven tag yet: the newest hand-made tree (trains never build on trains).
    nums = sorted((int(m.group(1)) for b in heads if (m := VERSION_RE.match(b))), reverse=True)
    for n in nums[:40]:
        name = f'test/x17-{n}'
        git('fetch', '-q', REMOTE, name)
        sha = git('rev-parse', 'FETCH_HEAD')
        if subprocess.run(['git', 'cat-file', '-e', f'{sha}:{RECORD}'], cwd=ROOT,
                          capture_output=True).returncode != 0:
            return name, sha
    raise Fail('no base: give --base, tag x17-proven or push a test/x17-N branch')


def static_series():
    p = ROOT / MANIFEST
    if not p.exists() or tomllib is None:
        return [], list(FIXUPS)
    data = tomllib.loads(p.read_text())
    return data.get('series', []), data.get('fixups', list(FIXUPS))


def labelled_prs():
    """Open PRs with the label, and merged ones from the last MERGED_DAYS days."""
    since = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(days=MERGED_DAYS)
    prs, page = [], 1
    while True:
        items = gh_json(f'repos/{REPO}/issues?labels={LABEL}&state=all&per_page=100&page={page}')
        if not items:
            break
        for it in items:
            if 'pull_request' not in it:
                continue
            if it['state'] == 'closed':
                merged = (it.get('pull_request') or {}).get('merged_at')
                if not merged or datetime.datetime.fromisoformat(merged.replace('Z', '+00:00')) < since:
                    continue
            prs.append(it['number'])
        if len(items) < 100:
            break
        page += 1
    return sorted(set(prs))


def gather(base_name, pr_args, use_label):
    entries, fixups = static_series()
    series = []
    for e in entries:
        if 'pr' in e:
            series.append({'name': e.get('name') or f'pr-{e["pr"]}', 'pr': int(e['pr']), 'check': e.get('check')})
        elif 'ref' in e:
            series.append({'name': e['name'], 'ref': e['ref'], 'check': e.get('check')})
    seen = {s.get('pr') for s in series}
    prs = list(pr_args or [])
    if use_label:
        prs += labelled_prs()
    for n in prs:
        if n not in seen:
            seen.add(n)
            series.append({'name': f'pr-{n}', 'pr': n, 'check': None})
    return series, fixups


def fetch_head(s):
    ref = f'refs/pull/{s["pr"]}/head' if 'pr' in s else s['ref']
    git('fetch', '-q', REMOTE, ref)
    s['head'] = git('rev-parse', 'FETCH_HEAD')
    return s['head']


# ---- what a series adds ---------------------------------------------------------------

def carried(base):
    """Commits the base already has: by `cherry picked from` trailer and by patch id."""
    mb = git('merge-base', base, f'{REMOTE}/master', check=False)
    rng = f'{mb}..{base}' if mb else base
    picked = set(re.findall(r'\(cherry picked from commit ([0-9a-f]{40})\)', git('log', '--format=%B', rng)))
    ids = {line.split()[0] for line in patch_ids(['log', '-p', '--no-merges', '--format=commit %H', rng])}
    return picked, ids


def patch_ids(show_args):
    """`git patch-id --stable` over a git log/show, as bytes (patches may hold any bytes)."""
    src = subprocess.Popen(['git', *show_args], cwd=ROOT, stdout=subprocess.PIPE)
    out = subprocess.run(['git', 'patch-id', '--stable'], cwd=ROOT, stdin=src.stdout, capture_output=True)
    src.stdout.close()
    src.wait()
    return out.stdout.decode('ascii', 'replace').splitlines()


def patch_id(sha):
    out = patch_ids(['show', '--format=commit %H', sha])
    return out[0].split()[0] if out else ''


def own_commits(head, base):
    out = git('rev-list', '--reverse', '--topo-order', '--no-merges', head, f'^{base}', f'^{REMOTE}/master')
    return out.split()


# ---- building -------------------------------------------------------------------------

def apply_series(s, base, picked, ids):
    start = git('rev-parse', 'HEAD')
    commits = own_commits(s['head'], base)
    todo = [c for c in commits if c not in picked and patch_id(c) not in ids]
    s['commits'], s['skipped'] = len(todo), len(commits) - len(todo)
    if not commits:
        s['result'], s['why'] = 'empty', 'no commits beyond the base and master'
        return
    if not todo:
        s['result'], s['why'] = 'in base', 'the base already carries every commit'
        return
    for c in todo:
        r = subprocess.run(['git', 'cherry-pick', '-x', c], cwd=ROOT, capture_output=True, text=True)
        if r.returncode == 0:
            continue
        clashes = git('diff', '--name-only', '--diff-filter=U', check=False).split()
        if clashes and set(clashes) <= REGENERATED:
            # Files the fixups rewrite anyway (ABI pins): keep the train's, carry on.
            git('checkout', '--ours', '--', *clashes)
            git('add', '--', *clashes)
            if subprocess.run(['git', '-c', 'core.editor=true', 'cherry-pick', '--continue'], cwd=ROOT,
                              capture_output=True).returncode == 0:
                continue
            if subprocess.run(['git', 'diff', '--cached', '--quiet'], cwd=ROOT).returncode == 0:
                git('cherry-pick', '--skip')  # it only changed the pins
                continue
            clashes = git('diff', '--name-only', '--diff-filter=U', check=False).split()
        if not clashes and 'empty' in (r.stdout + r.stderr):
            git('cherry-pick', '--skip')  # already there in another shape
            s['skipped'] += 1
            continue
        git('cherry-pick', '--abort', check=False)
        git('reset', '-q', '--hard', start)
        s['result'] = 'dropped'
        s['why'] = f'{c[:10]} does not apply' + (f': {", ".join(clashes[:6])}' if clashes else f': {(r.stderr or r.stdout).strip().splitlines()[-1][:160]}')
        return
    applied = int(git('rev-list', '--count', f'{start}..HEAD'))
    s['commits'], s['skipped'] = applied, len(commits) - applied
    s['result'] = 'in' if applied else 'in base'
    if not applied:
        s['why'] = 'every commit is already in the base in another shape'


def run_fixups(fixups):
    done = []
    for cmd in fixups:
        r = subprocess.run(cmd, shell=True, cwd=ROOT, capture_output=True, text=True)
        if r.returncode:
            raise Fail(f'fixup `{cmd}` failed: {r.stderr.strip()[-400:]}')
        if git('status', '--porcelain', '--untracked-files=no'):
            git('add', '-u')
            git('commit', '-q', '-m', f'x17 train: {cmd}')
            done.append(cmd)
    return done


def check_file(s):
    """scripts/x17/checks/<name>.toml as the built tree has it, or the series' own choice."""
    for name in filter(None, [s.get('check'), s['name']]):
        rel = f'scripts/x17/checks/{name}.toml'
        if (ROOT / rel).exists():
            return rel
    return None


def inputs_key(base_sha, series):
    raw = base_sha + ''.join(f'|{s["name"]}={s.get("head", "")}' for s in series)
    return hashlib.sha256(raw.encode()).hexdigest()[:16]


def previous_key(heads):
    n = newest_version(heads)
    for v in range(n, max(n - 8, 0), -1):
        b = f'test/x17-{v}'
        if b not in heads:
            continue
        git('fetch', '-q', REMOTE, b, check=False)
        rec = git('show', f'{heads[b]}:{RECORD}', check=False)
        if rec:
            try:
                return json.loads(rec).get('inputs')
            except ValueError:
                return None
    return None


def push(version, heads):
    for _ in range(4):
        branch = f'test/x17-{version}'
        if branch not in heads:
            r = subprocess.run(['git', 'push', REMOTE, f'HEAD:refs/heads/{branch}',
                                f'--force-with-lease=refs/heads/{branch}:'], cwd=ROOT, capture_output=True, text=True)
            if r.returncode == 0:
                return branch
        heads = remote_branches()
        version = max(version, newest_version(heads)) + 1
    raise Fail('could not claim a test/x17-N branch (others kept taking the numbers)')


def summary(rec):
    lines = [f'## x17 train {rec.get("branch") or "(not pushed)"}', '',
             f'Base `{rec["base"]}` {rec["base_sha"][:10]}, cutoff {rec["cutoff"]}, '
             f'{sum(s["result"] == "in" for s in rec["series"])} of {len(rec["series"])} series in.', '',
             '| Series | Head | Result | Commits | Check | Why |', '|---|---|---|---|---|---|']
    for s in rec['series']:
        lines.append(f'| {s["name"]} | {s.get("head", "")[:10]} | {s["result"]} | {s.get("commits", 0)}'
                     f'{" (+" + str(s["skipped"]) + " carried)" if s.get("skipped") else ""} | {s.get("check") or "none"} | {s.get("why", "")} |')
    if rec.get('fixups'):
        lines += ['', 'Fixups committed: ' + ', '.join(f'`{f}`' for f in rec['fixups'])]
    if rec.get('note'):
        lines += ['', rec['note']]
    return '\n'.join(lines) + '\n'


def emit(rec, json_path):
    text = summary(rec)
    print(text)
    if os.environ.get('GITHUB_STEP_SUMMARY'):
        with open(os.environ['GITHUB_STEP_SUMMARY'], 'a') as f:
            f.write(text)
    if os.environ.get('GITHUB_OUTPUT'):
        with open(os.environ['GITHUB_OUTPUT'], 'a') as f:
            f.write(f'branch={rec.get("branch") or ""}\nbuilt={"1" if rec.get("branch") else "0"}\n')
    if json_path:
        Path(json_path).write_text(json.dumps(rec, indent=1) + '\n')


def cmd_train(a, build):
    if build and git('status', '--porcelain', '--untracked-files=no'):
        raise Fail('the working tree has changes; a train needs a clean checkout')
    git('fetch', '-q', REMOTE, 'master')
    heads = remote_branches()
    base_name, base_sha = pick_base(a.base, heads)
    series, fixups = gather(base_name, a.pr, not a.no_label)
    for s in series:
        try:
            fetch_head(s)
        except Fail as e:
            s['result'], s['why'] = 'dropped', f'head not found: {e}'
    key = inputs_key(base_sha, series)
    rec = {'version': None, 'branch': None, 'base': base_name, 'base_sha': base_sha,
           'cutoff': datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%MZ'),
           'inputs': key, 'series': series, 'fixups': []}
    if not build:
        for s in series:
            s.setdefault('result', 'queued')
        emit(rec, a.json)
        return 0
    if not a.force and previous_key(heads) == key:
        for s in series:
            s.setdefault('result', 'unchanged')
        rec['note'] = 'Nothing changed since the previous train (same base, same heads): no new image.'
        emit(rec, a.json)
        return 0
    start = git('rev-parse', '--abbrev-ref', 'HEAD')
    if start == 'HEAD':
        start = git('rev-parse', 'HEAD')
    git('checkout', '-q', '--detach', base_sha)
    try:
        picked, ids = carried(base_sha)
        for s in series:
            if 'head' in s:
                apply_series(s, base_sha, picked, ids)
            s['check'] = check_file(s) if s['result'] == 'in' else s.get('check')
        rec['fixups'] = run_fixups(fixups)
        version = a.version or newest_version(heads) + 1
        rec['version'] = version
        (ROOT / RECORD).write_text(json.dumps(rec, indent=1) + '\n')
        git('add', '-f', RECORD)
        n_in = sum(s['result'] == 'in' for s in series)
        dropped = [s['name'] for s in series if s['result'] == 'dropped']
        body = '\n'.join(f'{s["name"]} {s.get("head", "")[:10]}: {s["result"]}' for s in series)
        git('commit', '-q', '-m', f'x17 train v{version}: {n_in} series on {base_name}'
            + (f', dropped {", ".join(dropped)}' if dropped else '') + f'\n\n{body}\n')
        if a.push:
            branch = push(version, heads)
            rec['branch'] = branch
            rec['version'] = int(VERSION_RE.match(branch).group(1))
        emit(rec, a.json)
    finally:
        if not a.stay:
            git('checkout', '-q', start, check=False)
    return 0


def cmd_port(a):
    """An x17-only patch folder onto the base, as a branch for a labelled draft PR."""
    git('fetch', '-q', REMOTE, 'master')
    heads = remote_branches()
    base_name, base_sha = pick_base(a.base, heads)
    patches = sorted(Path(a.patch_dir).glob('*.patch'))
    if not patches:
        raise Fail(f'no *.patch files in {a.patch_dir}')
    git('checkout', '-q', '-B', a.branch, base_sha)
    r = subprocess.run(['git', 'am', '-3', *map(str, patches)], cwd=ROOT, capture_output=True, text=True)
    if r.returncode:
        git('am', '--abort', check=False)
        raise Fail(f'{a.patch_dir} does not apply on {base_name}: {r.stdout.strip().splitlines()[-1:]}')
    print(f'{len(patches)} patches on {base_name} ({base_sha[:10]}) as branch {a.branch}')
    if a.push:
        git('push', '-u', REMOTE, a.branch)
        print(f'pushed; open it as a draft PR against master with the `{LABEL}` label (x17-only series)')
    return 0


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='what', required=True)
    for name in ('plan', 'build'):
        c = sub.add_parser(name)
        c.add_argument('--base', help='tree to build on (default: tag x17-proven, else newest test/x17-N)')
        c.add_argument('--pr', type=int, action='append', help='add this PR as a series (repeatable)')
        c.add_argument('--no-label', action='store_true', help=f'ignore PRs labelled {LABEL}')
        c.add_argument('--json', help='also write the manifest here')
        if name == 'build':
            c.add_argument('--push', action='store_true', help='push as test/x17-N')
            c.add_argument('--version', type=int, help='N (default newest + 1)')
            c.add_argument('--force', action='store_true', help='build even when nothing changed')
            c.add_argument('--stay', action='store_true', help='leave the train checked out')
    po = sub.add_parser('port')
    po.add_argument('patch_dir')
    po.add_argument('--branch', required=True)
    po.add_argument('--base')
    po.add_argument('--push', action='store_true')
    a = p.parse_args(argv)
    try:
        if a.what == 'port':
            return cmd_port(a)
        return cmd_train(a, a.what == 'build')
    except Fail as e:
        print(f'x17 train: {e}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
