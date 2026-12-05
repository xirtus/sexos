# SPDX-License-Identifier: GPL-3.0-only
"""Host test for scripts/x17/train.py: a train from a fake x17 tree and three series."""
import importlib.util, json, os, subprocess, tempfile, unittest
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]


def load(root):
    spec = importlib.util.spec_from_file_location('x17train', HERE / 'x17/train.py')
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    m.ROOT = root
    m.REMOTE = 'origin'
    return m


def sh(cwd, *cmd):
    return subprocess.run(cmd, cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


def commit(cwd, path, text, msg):
    p = Path(cwd) / path
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(text)
    sh(cwd, 'git', 'add', path)
    sh(cwd, 'git', 'commit', '-q', '-m', msg)
    return sh(cwd, 'git', 'rev-parse', 'HEAD')


class TrainTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        t = Path(self.tmp.name)
        self.remote, self.work = t / 'remote.git', t / 'work'
        env = {'GIT_AUTHOR_NAME': 't', 'GIT_AUTHOR_EMAIL': 't@t', 'GIT_COMMITTER_NAME': 't',
               'GIT_COMMITTER_EMAIL': 't@t', 'GIT_CONFIG_NOSYSTEM': '1'}
        os.environ.update(env)
        os.environ.pop('GITHUB_STEP_SUMMARY', None)
        os.environ.pop('GITHUB_OUTPUT', None)
        sh(t, 'git', 'init', '-q', '--bare', '-b', 'master', str(self.remote))
        sh(t, 'git', 'init', '-q', '-b', 'master', str(self.work))
        w = self.work
        sh(w, 'git', 'remote', 'add', 'origin', str(self.remote))
        commit(w, 'a.txt', 'one\n', 'master 1')
        commit(w, 'scripts/x17/train.toml', 'fixups = []\n', 'manifest')
        sh(w, 'git', 'push', '-q', 'origin', 'master')
        # The x17 tree: master plus an x17-only commit.
        sh(w, 'git', 'checkout', '-q', '-b', 'x17')
        commit(w, 'x17.txt', 'tree\n', 'x17 only')
        commit(w, 'spec/abi_inputs.sha256', 'x17 pins\n', 'x17 pins')
        sh(w, 'git', 'push', '-q', 'origin', 'x17:refs/heads/test/x17-5')
        # Series 1 (PR 11): a master PR that applies; carries its own check file.
        sh(w, 'git', 'checkout', '-q', '-b', 'pr11', 'master')
        commit(w, 'b.txt', 'b\n', 'pr11 adds b')
        commit(w, 'scripts/x17/checks/pr-11.toml', '[[step]]\nsleep = 0\n', 'pr11 check')
        commit(w, 'spec/abi_inputs.sha256', 'pr11 pins\n', 'pr11 pins clash, resolved to the train copy')
        sh(w, 'git', 'push', '-q', 'origin', 'pr11:refs/pull/11/head')
        # Series 2 (PR 12): clashes with the x17 tree.
        sh(w, 'git', 'checkout', '-q', '-b', 'pr12', 'master')
        commit(w, 'x17.txt', 'other\n', 'pr12 clashes')
        sh(w, 'git', 'push', '-q', 'origin', 'pr12:refs/pull/12/head')
        # Series 3 (PR 13): an x17-only port, made on the x17 tree.
        sh(w, 'git', 'checkout', '-q', '-b', 'pr13', 'x17')
        commit(w, 'x17.txt', 'tree\nport\n', 'pr13 x17 port')
        sh(w, 'git', 'push', '-q', 'origin', 'pr13:refs/pull/13/head')
        sh(w, 'git', 'checkout', '-q', 'master')
        sh(w, 'git', 'fetch', '-q', 'origin')
        self.m = load(w)

    def tearDown(self):
        self.tmp.cleanup()

    def build(self, *extra):
        out = Path(self.tmp.name) / 'rec.json'
        rc = self.m.main(['build', '--no-label', '--pr', '11', '--pr', '12', '--pr', '13',
                          '--push', '--json', str(out), *extra])
        self.assertEqual(rc, 0)
        return json.loads(out.read_text())

    def test_train(self):
        rec = self.build()
        self.assertEqual(rec['branch'], 'test/x17-6')
        self.assertEqual(rec['base'], 'test/x17-5')
        got = {s['name']: s['result'] for s in rec['series']}
        self.assertEqual(got, {'pr-11': 'in', 'pr-12': 'dropped', 'pr-13': 'in'})
        s12 = next(s for s in rec['series'] if s['name'] == 'pr-12')
        self.assertIn('x17.txt', s12['why'])
        s11 = next(s for s in rec['series'] if s['name'] == 'pr-11')
        self.assertEqual(s11['check'], 'scripts/x17/checks/pr-11.toml')
        w = self.work
        sh(w, 'git', 'fetch', '-q', 'origin', 'test/x17-6')
        self.assertEqual(sh(w, 'git', 'show', 'FETCH_HEAD:x17.txt'), 'tree\nport')
        self.assertEqual(sh(w, 'git', 'show', 'FETCH_HEAD:b.txt'), 'b')
        self.assertEqual(sh(w, 'git', 'show', 'FETCH_HEAD:spec/abi_inputs.sha256'), 'x17 pins')
        self.assertEqual(json.loads(sh(w, 'git', 'show', 'FETCH_HEAD:.x17-train.json'))['version'], 6)
        # Back on the starting branch, tree clean.
        self.assertEqual(sh(w, 'git', 'rev-parse', '--abbrev-ref', 'HEAD'), 'master')

        # Same inputs again: no new train.
        rec2 = self.build()
        self.assertIsNone(rec2['branch'])
        self.assertIn('Nothing changed', rec2['note'])

        # On the train as base, the carried series are recognised, not re-applied.
        rec3 = self.build('--base', 'test/x17-6', '--force')
        got = {s['name']: s['result'] for s in rec3['series']}
        self.assertEqual(got['pr-11'], 'in base')
        self.assertEqual(got['pr-13'], 'in base')
        self.assertEqual(rec3['branch'], 'test/x17-7')

    def test_plan_touches_nothing(self):
        heads = sh(self.work, 'git', 'ls-remote', 'origin')
        self.assertEqual(self.m.main(['plan', '--no-label', '--pr', '11']), 0)
        self.assertEqual(sh(self.work, 'git', 'ls-remote', 'origin'), heads)

    def test_taken_number_moves_on(self):
        # Someone pushes test/x17-6 between the train's look and its push.
        real = self.m.remote_branches
        self.m.remote_branches = lambda: {'test/x17-5': 'x'}
        sh(self.work, 'git', 'push', '-q', 'origin', 'x17:refs/heads/test/x17-6')
        try:
            rec = self.build('--force')
        finally:
            self.m.remote_branches = real
        self.assertEqual(rec['branch'], 'test/x17-7')


class ChecksTest(unittest.TestCase):
    def test_dry_run(self):
        spec = importlib.util.spec_from_file_location('x17checks', HERE / 'x17/run_checks.py')
        m = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(m)
        with tempfile.TemporaryDirectory() as d:
            c = Path(d) / 'demo.toml'
            c.write_text('about = "demo"\n[[step]]\nsend = "hw timer"\nexpect = ["dry run"]\n'
                         '[[step]]\nkeys = "ctrl+t"\n[[step]]\nshot = "a.png"\n')
            rc = m.main(['--check', str(c), '--dry-run', '--out', d])
            self.assertEqual(rc, 0)
            res = json.loads((Path(d) / 'results.json').read_text())
            self.assertEqual(res[0]['result'], 'pass')
            self.assertEqual(res[0]['steps'], 3)
            self.assertIn('| demo | pass |', (Path(d) / 'results.md').read_text())

    def test_repo_check_files_parse(self):
        import tomllib
        for p in (HERE / 'x17/checks').glob('*.toml'):
            data = tomllib.loads(p.read_text())
            self.assertTrue(data.get('step'), p)


if __name__ == '__main__':
    unittest.main()
