#!/usr/bin/env python3
"""pool_stats.py — how busy the CI runner pools were, and where time went.

Usage: python3 scripts/ci/pool_stats.py [HOURS=24] [REPO ...]
Default repos: Xaebia/sexos and the overflow fork xirtus/sexos-surculus.
Needs `gh` (authenticated). Prints, per repo: per-workflow wall time (median,
p90) and longest job, job queue time (median, p90) in 3-hour windows, running
jobs (average/maximum, sampled every 5 minutes) and job-hours by workflow.
"""
import collections, concurrent.futures as cf, datetime as dt, json, statistics as st, subprocess, sys

def gh(path):
    return json.loads(subprocess.check_output(['gh', 'api', path], stderr=subprocess.DEVNULL))

def t(s):
    return dt.datetime.fromisoformat(s.replace('Z', '+00:00')) if s else None

def jobs_of(repo, rid):
    out, page = [], 1
    while True:
        try:
            d = gh(f'repos/{repo}/actions/runs/{rid}/jobs?per_page=100&page={page}&filter=all')
        except Exception:
            return out
        out += d['jobs']
        if len(d['jobs']) < 100:
            return out
        page += 1

def report(repo, since):
    runs = []
    for page in range(1, 21):
        d = gh(f'repos/{repo}/actions/runs?per_page=100&page={page}&created=>={since:%Y-%m-%dT%H:%M:%SZ}')
        runs += d['workflow_runs']
        if len(d['workflow_runs']) < 100:
            break
    with cf.ThreadPoolExecutor(8) as ex:
        jobs = dict(zip([r['id'] for r in runs], ex.map(lambda r: jobs_of(repo, r['id']), runs)))
    print(f'===== {repo}: {len(runs)} runs since {since:%Y-%m-%d %H:%M}Z')
    byw, allj = collections.defaultdict(list), []
    for r in runs:
        js = [j for j in jobs[r['id']] if j['started_at'] and j['completed_at'] and j['conclusion'] != 'skipped' and j.get('runner_name')]
        for j in js:
            allj.append((t(j['started_at']), t(j['completed_at']),
                         (t(j['started_at']) - t(j['created_at'])).total_seconds() / 60,
                         (t(j['completed_at']) - t(j['started_at'])).total_seconds() / 60, r['name']))
        if js and r['conclusion'] not in ('cancelled', None):
            wall = (max(t(j['completed_at']) for j in js) - t(r['created_at'])).total_seconds() / 60
            crit = max((t(j['completed_at']) - t(j['started_at'])).total_seconds() for j in js) / 60
            byw[r['name']].append((wall, crit))
    for w, v in sorted(byw.items(), key=lambda x: -len(x[1])):
        walls = sorted(x[0] for x in v)
        print(f'  {w:36s} n={len(v):3d} wall med {st.median(walls):6.1f}m p90 {walls[max(0, int(.9 * len(walls)) - 1)]:6.1f}m  longest job med {st.median(x[1] for x in v):5.1f}m')
    if not allj:
        return
    qs = sorted(x[2] for x in allj)
    print(f'  jobs {len(allj)}: queue med {st.median(qs):.1f}m p90 {qs[int(.9 * len(qs))]:.1f}m max {qs[-1]:.0f}m')
    win = lambda c: c.replace(minute=0, second=0, microsecond=0) - dt.timedelta(hours=c.hour % 3)
    bw = collections.defaultdict(list)
    for s, e, q, d, n in allj:
        bw[win(s)].append(q)
    print('  queue med/max by 3h window: ' + ' '.join(f'{w:%dT%H}:{st.median(v):.0f}/{max(v):.0f}m' for w, v in sorted(bw.items())))
    conc, c, end = collections.defaultdict(list), min(x[0] for x in allj), max(x[1] for x in allj)
    while c < end:
        conc[win(c)].append(sum(1 for s, e, *_ in allj if s <= c < e))
        c += dt.timedelta(minutes=5)
    print('  running jobs avg/max by 3h window: ' + ' '.join(f'{w:%dT%H}:{st.mean(v):.0f}/{max(v)}' for w, v in sorted(conc.items())))
    hours = collections.Counter()
    for s, e, q, d, n in allj:
        hours[n] += d / 60
    print('  job-hours: ' + ', '.join(f'{k} {v:.0f}' for k, v in hours.most_common(8)))
    # Pull request gates (ci.yml): jobs and job-minutes per run, skipped jobs left out, and
    # job-minutes per merged PR (all PR runs, re-runs and superseded ones included).
    pr = [r for r in runs if r.get('path') == '.github/workflows/ci.yml' and r['event'] == 'pull_request'
          and r['conclusion'] in ('success', 'failure')]
    per = []
    for r in pr:
        js = [j for j in jobs[r['id']] if j['started_at'] and j['completed_at'] and j['conclusion'] not in ('skipped', None)]
        if js:
            per.append((len(js), sum((t(j['completed_at']) - t(j['started_at'])).total_seconds() for j in js) / 60,
                        (max(t(j['completed_at']) for j in js) - t(r['created_at'])).total_seconds() / 60))
    if per:
        walls = sorted(x[2] for x in per)
        print(f'  PR gate runs {len(per)}: jobs med {st.median(x[0] for x in per):.0f}, job-minutes med {st.median(x[1] for x in per):.0f}, '
              f'wall med {st.median(walls):.0f}m p90 {walls[max(0, int(.9 * len(walls)) - 1)]:.0f}m (target: median full run under 45 min)')
        merged = merged_prs(repo, since)
        if merged:
            spent = sum(sum((t(j['completed_at']) - t(j['started_at'])).total_seconds() for j in jobs[r['id']]
                            if j['started_at'] and j['completed_at']) for r in runs
                        if r.get('path') == '.github/workflows/ci.yml' and r['event'] == 'pull_request') / 60
            print(f'  merged PRs {merged}: {spent / merged:.0f} PR-gate job-minutes per merge')

def merged_prs(repo, since):
    n = 0
    for page in range(1, 11):
        try:
            d = gh(f'repos/{repo}/pulls?state=closed&sort=updated&direction=desc&per_page=100&page={page}')
        except Exception:
            return n
        n += sum(1 for p in d if p.get('merged_at') and t(p['merged_at']) >= since)
        if len(d) < 100 or (d and t(d[-1]['updated_at']) < since):
            return n
    return n

if __name__ == '__main__':
    args = sys.argv[1:]
    hours = int(args.pop(0)) if args and args[0].isdigit() else 24
    since = dt.datetime.now(dt.timezone.utc) - dt.timedelta(hours=hours)
    for repo in args or ['Xaebia/sexos', 'xirtus/sexos-surculus']:
        report(repo, since)
