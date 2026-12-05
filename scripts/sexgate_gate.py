#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""sexgate on a booted SexOS, reached by the real OpenSSH `sftp` client.

The guest gets an `authorized_keys` over HTTP (Spindle's `fetch`), holding one key
whose only cap is `cap://sexfiles/in?ops=rwcd`. Then, in Spindle:

    run +net sexgate --port 8022 --classic-kex --dir @gate --share @pub

and from the host, through a forwarded port:

1. sftp uploads a 300 KB file into `/in` (the key's one folder, where it also lands), lists it, renames it, makes and removes a
   folder, and downloads the file again: the bytes match.
2. Spindle's `sum` of the file on the guest's disk matches the host's FNV: the
   upload really is a file in the person's folder.
3. The same key cannot write outside `in`, and cannot read a file beside it.
4. A key the guest does not list is refused.

5. xsh (X9's shell protocol, on its own port) with the real `xsh` client, built from
   github.com/xirtus/x9 at the commit sexgate-core pins: it uploads the file into the
   key's folder, lists it and fetches it back unchanged; the file on the guest's disk
   matches; `xsh HOST "ls | get name"` runs Spindle's shell there; a write outside the
   key's folder is refused; and a key the guest does not list is turned away.

`--classic-kex` because the CI runner's OpenSSH (9.6) has no ML-KEM; the post-quantum
exchange is covered by `cargo test -p sex-ssh`.
"""
import argparse, http.server, os, random, re, shutil, socket, subprocess, sys, threading, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'scripts'))
from install_program import install  # noqa: E402


def free_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


LISTEN = 8022
FORWARD = free_port()
XSH_LISTEN = 9022
XSH_FORWARD = free_port()
os.environ['SEXOS_GATE_NIC'] = f'-netdev user,id=n0,hostfwd=tcp:127.0.0.1:{FORWARD}-:{LISTEN},hostfwd=tcp:127.0.0.1:{XSH_FORWARD}-:{XSH_LISTEN} -device e1000e,netdev=n0'
from quil_autosave_gate import boot  # noqa: E402

KEYS = {' ': 'spc', '/': 'slash', '.': 'dot', '-': 'minus'}
SHIFTED = {':': 'semicolon', '_': 'minus', '@': '2', '+': 'equal'}
SIZE = 300 * 1024


def fnv(data):
    h = 0xcbf29ce484222325
    for b in data:
        h = ((h ^ b) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
    return h


def xsh_client(out):
    """The real xsh client, from the commit of xirtus/x9 that sexgate-core builds against."""
    rev = re.search(r'xsh = \{ git = "https://github.com/xirtus/x9", rev = "([0-9a-f]{40})"', (ROOT / 'crates/sexgate-core/Cargo.toml').read_text())[1]
    root = out / 'xsh-tools'
    subprocess.run(['cargo', 'install', '--quiet', '--debug', '--locked', '--git', 'https://github.com/xirtus/x9', '--rev', rev, '--root', str(root), '--bin', 'xsh', 'xsh-tools'], check=True, cwd=ROOT, timeout=1800)
    return root / 'bin/xsh'


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--iso', required=True, type=Path)
    p.add_argument('--source-disk', required=True, type=Path)
    p.add_argument('--out', required=True, type=Path)
    p.add_argument('--resolution', default='1280x800')
    p.add_argument('--xsh', type=Path, help='an xsh client already built (default: build the pinned one)')
    a = p.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)
    elf = (ROOT / 'iso_root/programs/sexgate').read_bytes()
    assert elf[:4] == b'\x7fELF'
    disk = a.out / 'nvme.img'
    shutil.copyfile(a.source_disk, disk)
    with disk.open('r+b') as f:
        f.truncate(1024 ** 3)
    install(disk, [('sexgate', elf)])

    # Two keys: one the guest will list, one it will not.
    for name in ('listed', 'stranger'):
        (a.out / name).unlink(missing_ok=True)
        (a.out / f'{name}.pub').unlink(missing_ok=True)
        subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', name, '-f', str(a.out / name)], check=True)
    authorized = ('caps="cap://sexfiles/in?ops=rwcd" ' + (a.out / 'listed.pub').read_text().strip() + '\n').encode()
    body = random.Random(11).randbytes(SIZE)
    (a.out / 'up.bin').write_bytes(body)

    # The xsh client and two identities: one the guest will list (files in `in`, and a shell).
    xsh_bin = a.xsh or xsh_client(a.out)

    def xsh(home, *args, timeout=900):
        return subprocess.run([str(xsh_bin), '-p', str(XSH_FORWARD), *args], env={**os.environ, 'XSH_HOME': str(a.out / home)},
                              capture_output=True, text=True, timeout=timeout, cwd=a.out, stdin=subprocess.DEVNULL)

    for home in ('xsh-listed', 'xsh-stranger'):
        shutil.rmtree(a.out / home, ignore_errors=True)
    listed_fp = xsh('xsh-listed', 'keygen').stdout.strip()
    assert listed_fp.startswith('xsh-sha384:') and xsh('xsh-stranger', 'keygen').returncode == 0
    xsh_authorized = f'{listed_fp} cap://sexfiles/in?ops=rwcd cap://sexshell the gate\n'.encode()

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = 'HTTP/1.0'

        def do_GET(self):
            what = xsh_authorized if self.path == '/x' else authorized
            self.send_response(200)
            self.send_header('Content-Length', str(len(what)))
            self.end_headers()
            self.wfile.write(what)

        def log_message(self, *x):
            pass

    class Quiet(http.server.ThreadingHTTPServer):
        daemon_threads = True

    server = Quiet(('0.0.0.0', 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()

    g = boot(a.iso, disk, a.out, 'sexgate', a.resolution)
    t, q = g['text'], g['q']

    def line(text):
        for k in text:
            if k in SHIFTED:
                q.cmd('send-key', {'keys': [{'type': 'qcode', 'data': 'shift'}, {'type': 'qcode', 'data': SHIFTED[k]}], 'hold-time': 80})
            else:
                q.key(KEYS.get(k, k))
            time.sleep(.04)
        q.key('ret')
        time.sleep(1.5)

    def sftp(key, batch):
        (a.out / 'batch').write_text(batch)
        return subprocess.run(
            ['sftp', '-P', str(FORWARD), '-i', str(a.out / key), '-b', str(a.out / 'batch'),
             '-o', 'IdentitiesOnly=yes', '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null',
             '-o', 'KexAlgorithms=curve25519-sha256', '-o', 'ConnectTimeout=120', '-o', 'BatchMode=yes', 'gate@127.0.0.1'],
            capture_output=True, text=True, timeout=900, cwd=a.out)

    report = {}
    try:
        g['wait'](r'\[app.private.retired\] target=41 ', 0, 180)
        time.sleep(2)
        g['focus'](153)
        time.sleep(.5)
        for folder in ('gate', 'pub', 'pub/in'):
            line(f'mkdir {folder}')
        s = len(t())
        line(f'fetch http://10.0.2.2:{server.server_address[1]}/k gate/authorized_keys')
        m = g['wait'](r'\[spindle\.fetch\.done\] bytes=(\d+)|\[spindle\.fetch\.line\] fetch: [^\n]*', s, 300)
        assert m[1] == str(len(authorized)), m[0]
        s = len(t())
        line(f'fetch http://10.0.2.2:{server.server_address[1]}/x gate/xsh_authorized')
        m = g['wait'](r'\[spindle\.fetch\.done\] bytes=(\d+)|\[spindle\.fetch\.line\] fetch: [^\n]*', s, 300)
        assert m[1] == str(len(xsh_authorized)), m[0]
        s = len(t())
        line(f'run +net sexgate --port {LISTEN} --classic-kex --dir @gate --share @pub')
        m = g['wait'](r'\[sexgate\] listening on port 8022, (\d+) keys[^\n]*|\[sexgate\] (?:can\'t|no hardware|no usable)[^\n]*', s, 900)
        assert m[1] == '1', f'sexgate did not start with the one key: {m[0]}'
        assert re.search(r'\[sexgate\] made a new host key', t()[s:]), 'no host key was made'

        # 1. Upload, list, rename, folders, download.
        (a.out / 'back.bin').unlink(missing_ok=True)
        r = None
        for _ in range(20):
            r = sftp('listed', 'put up.bin /in/up.bin\nls -l /in\nrename /in/up.bin /in/moved.bin\nmkdir /in/sub\nrmdir /in/sub\nget /in/moved.bin back.bin\n')
            if r.returncode == 0 or 'Connection refused' not in r.stderr and 'Connection reset' not in r.stderr and 'closed by remote' not in r.stderr:
                break
            time.sleep(3)
        assert r.returncode == 0, f'sftp failed:\n{r.stdout}\n{r.stderr}\n' + '\n'.join(re.findall(r'\[sexgate\][^\n]*', t()[s:])[-12:])
        assert 'up.bin' in r.stdout, r.stdout
        assert (a.out / 'back.bin').read_bytes() == body, 'the download differs from the upload'
        report['round_trip'] = SIZE

        # 2. The file is on the guest's disk under the shared folder.
        s2 = len(t())
        g['focus'](153)
        time.sleep(.5)
        line('sum pub/in/moved.bin')
        m = g['wait'](r'(\d+) bytes, fnv ([0-9a-f]{16})', s2, 120)
        assert m[1] == str(SIZE) and m[2] == f'{fnv(body):016x}', (m[0], f'{fnv(body):016x}')
        report['on_disk'] = m[2]

        # 3. The caps hold: nothing outside `in`, and nothing beside it is readable.
        r = sftp('listed', 'put up.bin /outside.bin\n')
        assert r.returncode != 0, f'a write outside the cap went through:\n{r.stdout}\n{r.stderr}'
        r = sftp('listed', 'mkdir /other\n')
        assert r.returncode != 0, f'a folder outside the cap was made:\n{r.stdout}\n{r.stderr}'
        s3 = len(t())
        line('ls pub')
        time.sleep(3)
        assert 'outside.bin' not in t()[s3:] and 'other' not in t()[s3:], t()[s3:][-400:]
        report['held'] = True

        # 4. A key the guest does not list gets nothing.
        r = sftp('stranger', 'ls\n')
        assert r.returncode != 0 and 'Permission denied' in r.stderr, f'a stranger was not refused:\n{r.stdout}\n{r.stderr}'
        report['stranger_refused'] = True

        # 5. xsh: the real client against the guest, on its own port.
        m = g['wait'](r'\[sexgate\] xsh listening on port 9022, (\d+) keys|\[sexgate\] can\'t (?:listen for xsh|start the xsh|use|save)[^\n]*', s, 300)
        assert m[1] == '1', f'xsh did not start with the one key: {m[0]}'
        said = lambda: '\n'.join(re.findall(r'\[sexgate\][^\n]*', t()[s:])[-12:])
        # A first visit shows the server's fingerprint and sends nothing about the client.
        fp = None
        for _ in range(20):
            r = xsh('xsh-listed', '127.0.0.1', 'ls')
            found = re.search(r'xsh-sha384:[0-9a-f]{96}', r.stderr)
            if found:
                fp = found[0]
                break
            time.sleep(3)
        assert fp, f'no fingerprint from the guest:\n{r.stderr}\n{said()}'
        logged = re.search(r'\[sexgate\] xsh server fingerprint: (xsh-sha384:[0-9a-f]{96})', t()[s:])
        assert not logged or logged[1] == fp, 'the fingerprint shown to the client is not the one sexgate logged'
        at = lambda path: f'127.0.0.1:{path}'
        r = xsh('xsh-listed', '-k', fp, 'put', 'up.bin', at('in/x-up.bin'))
        assert r.returncode == 0, f'xsh put failed:\n{r.stderr}\n{said()}'
        r = xsh('xsh-listed', '-k', fp, 'ls', at('in'))
        assert r.returncode == 0 and re.search(rf'{SIZE}\s+x-up\.bin', r.stdout), f'{r.stdout}\n{r.stderr}'
        (a.out / 'x-back.bin').unlink(missing_ok=True)
        r = xsh('xsh-listed', '-k', fp, 'get', at('in/x-up.bin'), 'x-back.bin')
        assert r.returncode == 0, f'xsh get failed:\n{r.stderr}\n{said()}'
        assert (a.out / 'x-back.bin').read_bytes() == body, 'the xsh download differs from the upload'
        s5 = len(t())
        g['focus'](153)
        time.sleep(.5)
        line('sum pub/in/x-up.bin')
        m = g['wait'](r'(\d+) bytes, fnv ([0-9a-f]{16})', s5, 120)
        assert m[1] == str(SIZE) and m[2] == f'{fnv(body):016x}', (m[0], f'{fnv(body):016x}')
        # Spindle's shell, in the key's folder.
        r = xsh('xsh-listed', '-k', fp, '127.0.0.1', 'ls | get name')
        assert r.returncode == 0 and 'x-up.bin' in r.stdout and 'moved.bin' in r.stdout, f'{r.stdout}\n{r.stderr}\n{said()}'
        # The caps hold over xsh too.
        r = xsh('xsh-listed', '-k', fp, 'put', 'up.bin', at('x-outside.bin'))
        assert r.returncode != 0 and 'not allowed' in r.stderr, f'{r.stdout}\n{r.stderr}'
        r = xsh('xsh-listed', '-k', fp, '127.0.0.1', 'ls /')
        assert 'x-outside.bin' not in r.stdout, r.stdout
        r = xsh('xsh-stranger', '-k', fp, 'ls', at('in'))
        assert r.returncode != 0 and 'does not know your key' in r.stderr, f'{r.stdout}\n{r.stderr}'
        report['xsh'] = {'files': SIZE, 'shell': True, 'held': True, 'stranger_refused': True}

        text = t()
        assert 'KERNEL PANIC' not in text and '[std.abort]' not in text and 'KERNEL PAGE FAULT' not in text
    finally:
        g['stop']()
        server.shutdown()
    print({'ok': True, **report})


if __name__ == '__main__':
    main()
