#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Run the unattended x17 checks of one image train over the tether, and table the results.

  run_checks.py --train test/x17-N [--only NAME ...] [--out DIR]
  run_checks.py --check scripts/x17/checks/foo.toml          one file, no train needed

Run it on the Mac after the train is installed and the x17 is tethered (tether_host.py
serve running, Spindle connected). For every series the train carries, it runs the
series' check file (scripts/x17/checks/<name>.toml, as the train's tree has it) step by
step through tether_host.py, then writes DIR/results.md (post it as the train's result
table) and DIR/results.json. Screenshots land in DIR too.

A check file:

  name  = "pr-1131"                       # defaults to the file name
  about = "live RTX on/off keeps 01:00.1 parked"
  proof = "P3"
  [[step]]
  send   = "gpu nvidia on"                # a Spindle command over the tether
  wait   = 10                             # seconds of reply to read (default 6)
  expect = ['action=on ok=1']             # regexes that must all appear in the reply
  forbid = ['panic', 'fault']             # regexes that must not
  [[step]]
  grep   = '\\[lease\\] .* parked'          # regex in the session log since this check began
  within = 20                             # seconds to keep looking (default 5)
  [[step]]
  keys = "ctrl+alt+t"                     # Tether hands (PR 1097): keys, type, click,
  [[step]]                                # point, scroll, shot; they need Full Control
  type = "hello"                          # on the x17 (red TH in the tray)
  enter = true
  [[step]]
  click = [640, 400]
  [[step]]
  shot = "after.png"
  [[step]]
  sleep = 2

Exit 0 when every check that ran passed, 1 when one failed, 2 when the tether is down.
"""
import argparse, json, os, re, subprocess, sys, time
from pathlib import Path

try:
    import tomllib
except ModuleNotFoundError:
    sys.exit('run_checks.py needs Python 3.11+ (tomllib)')

ROOT = Path(__file__).resolve().parents[2]
WORK = Path.home() / 'Projects/Sex/sexwork/tether'
RECORD = '.x17-train.json'


def default_host():
    w = WORK / 'tether_host.py'
    return w if w.exists() else ROOT / 'scripts/tether_host.py'


def default_dir():
    if os.environ.get('SEXOS_TETHER_DIR'):
        return Path(os.environ['SEXOS_TETHER_DIR'])
    return WORK / 'logs' if (WORK / 'logs').exists() else Path('tether-logs')


class Tether:
    def __init__(self, host, d, dry=False):
        self.host, self.dir, self.dry = Path(host), Path(d), dry

    def run(self, *args, timeout=120):
        if self.dry:
            return 0, f'(dry run) tether {" ".join(map(str, args))}\n'
        r = subprocess.run([sys.executable, str(self.host), '--dir', str(self.dir), *map(str, args)],
                           capture_output=True, text=True, timeout=timeout)
        return r.returncode, r.stdout + r.stderr

    def connected(self):
        if self.dry:
            return True
        try:
            return bool(json.loads((self.dir / 'state.json').read_text()).get('connected'))
        except (OSError, ValueError):
            return False

    def log(self):
        for name in ('current.log',):
            p = self.dir / name
            if p.exists():
                return p
        t = self.dir / 'current.txt'
        if t.exists():
            p = self.dir / t.read_text().strip()
            if p.exists():
                return p
        return None

    def log_size(self):
        p = self.log()
        return p.stat().st_size if p else 0

    def log_since(self, at):
        p = self.log()
        if not p:
            return ''
        with p.open('rb') as f:
            f.seek(at if p.stat().st_size >= at else 0)  # a reconnect starts a new log
            return f.read().decode('utf-8', 'replace')


def step_text(step):
    for k in ('send', 'grep', 'keys', 'type', 'click', 'point', 'scroll', 'shot', 'sleep'):
        if k in step:
            return f'{k} {step[k]}'
    return json.dumps(step)


def run_step(t, step, out, log_at):
    """Returns (ok, detail)."""
    if 'send' in step:
        code, reply = t.run('send', step['send'], '--wait', step.get('wait', 6), timeout=step.get('wait', 6) + 60)
        if code:
            return False, reply.strip()[-200:] or f'send exited {code}'
        for rx in step.get('expect', []):
            if not re.search(rx, reply):
                return False, f'reply lacks /{rx}/'
        for rx in step.get('forbid', []):
            if m := re.search(rx, reply):
                return False, f'reply has /{rx}/: {m.group(0)[:80]}'
        return True, ''
    if 'grep' in step:
        end = time.time() + step.get('within', 5)
        while True:
            if t.dry or re.search(step['grep'], t.log_since(log_at)):
                return True, ''
            if time.time() > end:
                return False, f'log lacks /{step["grep"]}/ after {step.get("within", 5)} s'
            time.sleep(0.5)
    if 'sleep' in step:
        if not t.dry:
            time.sleep(float(step['sleep']))
        return True, ''
    if 'keys' in step:
        args = ['keys', step['keys']]
    elif 'type' in step:
        args = ['type', step['type']] + (['--enter'] if step.get('enter') else [])
    elif 'click' in step:
        x, y = step['click']
        args = ['click', x, y] + (['--double'] if step.get('double') else []) \
            + (['--button', step['button']] if step.get('button') else [])
    elif 'point' in step:
        args = ['point', *step['point']]
    elif 'scroll' in step:
        args = ['scroll', *map(str, step['scroll'] if isinstance(step['scroll'], list) else [step['scroll']])]
    elif 'shot' in step:
        args = ['shot', out / step['shot']]
    else:
        return False, f'unknown step {step}'
    code, reply = t.run(*args)
    if code:
        return False, reply.strip().splitlines()[-1][:200] if reply.strip() else f'{args[0]} exited {code}'
    return True, ''


def run_check(t, name, text, out):
    data = tomllib.loads(text)
    res = {'name': data.get('name', name), 'about': data.get('about', ''), 'proof': data.get('proof', ''),
           'result': 'pass', 'steps': 0, 'detail': '', 'seconds': 0}
    if not t.connected():
        res.update(result='no tether', detail='the x17 is not connected')
        return res
    began, log_at = time.time(), t.log_size()
    for i, step in enumerate(data.get('step', []), 1):
        ok, detail = run_step(t, step, out, log_at)
        res['steps'] = i
        if not ok:
            res.update(result='fail', detail=f'step {i} ({step_text(step)[:60]}): {detail}')
            break
    res['seconds'] = round(time.time() - began, 1)
    return res


def train_checks(train, only):
    subprocess.run(['git', 'fetch', '-q', 'origin', train], cwd=ROOT, check=True)
    rec = json.loads(subprocess.run(['git', 'show', f'FETCH_HEAD:{RECORD}'], cwd=ROOT, check=True,
                                    capture_output=True, text=True).stdout)
    todo = []
    base = subprocess.run(['git', 'show', 'FETCH_HEAD:scripts/x17/checks/train.toml'], cwd=ROOT, capture_output=True, text=True)
    if base.returncode == 0 and not only:
        todo.append(('train', base.stdout))  # every train: the x17 came up healthy
    for s in rec['series']:
        if only and s['name'] not in only:
            continue
        if s['result'] != 'in':
            continue
        if not s.get('check'):
            todo.append((s['name'], None))
            continue
        text = subprocess.run(['git', 'show', f'FETCH_HEAD:{s["check"]}'], cwd=ROOT, capture_output=True, text=True)
        todo.append((s['name'], text.stdout if text.returncode == 0 else None))
    return rec, todo


def table(title, results):
    lines = [f'## {title}', '', '| Check | Result | Steps | Time | Detail |', '|---|---|---|---|---|']
    for r in results:
        lines.append(f'| {r["name"]} | {r["result"]} | {r["steps"]} | {r["seconds"]} s | {r["detail"] or r["about"]} |')
    passed = sum(r['result'] == 'pass' for r in results)
    lines += ['', f'{passed} of {len(results)} passed; {sum(r["result"] == "no check" for r in results)} series have no check file.']
    return '\n'.join(lines) + '\n'


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    g = p.add_mutually_exclusive_group(required=True)
    g.add_argument('--train', help='test/x17-N branch whose series to check')
    g.add_argument('--check', type=Path, action='append', help='run this check file (repeatable)')
    p.add_argument('--only', action='append', help='only these series names')
    p.add_argument('--out', type=Path, help='results folder (default x17-checks/<train>)')
    p.add_argument('--tether-host', type=Path, default=default_host())
    p.add_argument('--tether-dir', type=Path, default=default_dir())
    p.add_argument('--dry-run', action='store_true', help='print the steps, touch nothing')
    a = p.parse_args(argv)
    t = Tether(a.tether_host, a.tether_dir, a.dry_run)
    if a.train:
        rec, todo = train_checks(a.train, a.only)
        title = f'x17 checks for {a.train} (base {rec["base"]})'
    else:
        todo = [(c.stem, c.read_text()) for c in a.check]
        title = 'x17 checks'
    out = a.out or Path('x17-checks') / (a.train or 'adhoc').replace('/', '-')
    out.mkdir(parents=True, exist_ok=True)
    if not t.connected():
        print('x17 checks: the tether is down (serve on the Mac, `tether` in Spindle)', file=sys.stderr)
        return 2
    results = []
    for name, text in todo:
        if text is None:
            results.append({'name': name, 'about': '', 'proof': '', 'result': 'no check', 'steps': 0,
                            'detail': f'add scripts/x17/checks/{name}.toml', 'seconds': 0})
            continue
        r = run_check(t, name, text, out)
        results.append(r)
        print(f'{r["name"]}: {r["result"]} {r["detail"]}', flush=True)
    md = table(title, results)
    (out / 'results.md').write_text(md)
    (out / 'results.json').write_text(json.dumps(results, indent=1) + '\n')
    print(md)
    return 1 if any(r['result'] in ('fail', 'no tether') for r in results) else 0


if __name__ == '__main__':
    sys.exit(main())
