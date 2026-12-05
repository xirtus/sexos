#!/usr/bin/env python3
"""flakes.py — CI gate failures of the last N hours, flakes first.

Usage: python3 scripts/ci/flakes.py [HOURS=72] [REPO ...]
Default repos: Xaebia/sexos and the overflow fork xirtus/sexos-surculus.

A *flake* is a job that failed on one attempt of a run and passed on a later attempt of
the same run (same commit). Other failures are listed under "failed once" so a gate that
fails on unrelated PRs shows up too. Each line names the job, the failed step and the
run, so the entry can go straight into docs/ci/FLAKES.md. Needs `gh` (authenticated).
"""
import collections, concurrent.futures as cf, datetime as dt, json, subprocess, sys

WORKFLOW = '.github/workflows/ci.yml'
SKIP_JOBS = {'build'}  # the aggregate: it fails whenever a gate does


def gh(path):
    return json.loads(subprocess.check_output(['gh', 'api', path], stderr=subprocess.DEVNULL))


def runs_of(repo, since):
    out = []
    for page in range(1, 21):
        d = gh(f'repos/{repo}/actions/runs?per_page=100&page={page}&created=>={since:%Y-%m-%dT%H:%M:%SZ}')
        out += [r for r in d['workflow_runs'] if r.get('path') == WORKFLOW]
        if len(d['workflow_runs']) < 100:
            return out
    return out


def attempt_jobs(repo, rid, attempt):
    try:
        return gh(f'repos/{repo}/actions/runs/{rid}/attempts/{attempt}/jobs?per_page=100')['jobs']
    except Exception:
        return []


def failures(repo, run):
    """(job, step, attempt, passed_later) for each failed gate job of the run."""
    n = run['run_attempt']
    by_attempt = {a: attempt_jobs(repo, run['id'], a) for a in range(1, n + 1)}
    out = []
    for a, jobs in by_attempt.items():
        for j in jobs:
            if j['conclusion'] != 'failure' or j['name'] in SKIP_JOBS:
                continue
            step = ' | '.join(s['name'] for s in j.get('steps') or [] if s['conclusion'] == 'failure')
            later = any(k['name'] == j['name'] and k['conclusion'] == 'success'
                        for b in range(a + 1, n + 1) for k in by_attempt[b])
            out.append((j['name'], step, a, later, j['html_url']))
    return out


def main():
    hours = int(sys.argv[1]) if len(sys.argv) > 1 else 72
    repos = sys.argv[2:] or ['Xaebia/sexos', 'xirtus/sexos-surculus']
    since = dt.datetime.now(dt.timezone.utc) - dt.timedelta(hours=hours)
    rows = []
    for repo in repos:
        runs = [r for r in runs_of(repo, since) if r['conclusion'] == 'failure' or r['run_attempt'] > 1]
        with cf.ThreadPoolExecutor(8) as ex:
            for run, fails in zip(runs, ex.map(lambda r: failures(repo, r), runs)):
                for job, step, a, later, url in fails:
                    rows.append((later, job, step, run['head_branch'], f'{a}/{run["run_attempt"]}', url))
    flaky = collections.Counter((r[1], r[2]) for r in rows if r[0])
    once = collections.Counter((r[1], r[2]) for r in rows if not r[0])
    print(f'===== CI gate failures since {since:%Y-%m-%d %H:%M}Z ({", ".join(repos)})')
    print('--- flakes (failed, then passed on a re-run of the same commit)')
    for (job, step), n in flaky.most_common():
        print(f'{n:3d}  {job} :: {step}')
    print('--- failed with no passing re-run (flake or real; a step that fails on unrelated PRs is a flake)')
    for (job, step), n in once.most_common():
        print(f'{n:3d}  {job} :: {step}')
    print('--- runs')
    for later, job, step, branch, att, url in sorted(rows, key=lambda r: (r[1], r[2])):
        print(f'{"flake" if later else "fail ":5s} {att:4s} {branch[:40]:40s} {job} :: {step[:90]}  {url}')


if __name__ == '__main__':
    main()
