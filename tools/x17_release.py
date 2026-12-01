#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Ship one CI build to the x17 over the tether, unattended: system and apps together.

  tools/x17_release.py --run CI_RUN_ID --version N [--host 192.168.1.177] [--port 8792]

For a component test, pass --overlay BOOT_IMG --overlay-receipt JSON and
use the parent build as CI_RUN_ID. Programs and firmware come from that run.

1. Downloads the run's `sexos-image` artifact and takes `iso_root/boot.img`, every program
   in `iso_root/programs/`, and (for --nvidia) the NVIDIA GSP pack `iso_root/firmware/NVGSP.PAK`.
2. Signs the boot image as release N with ~/sexos-release-key/release.key and serves it.
3. Over the Spindle tether (`sexwork/tether`, tether_host.py serve must be running and the
   x17 connected): `update URL`, then `restart`; waits for the x17 to come back and for
   Files to report version N healthy.
4. Writes every program of the same build into the x17's `/bin`, replacing older copies
   (an OTA only replaces the boot slot; `/bin` copies override the program store, so a
   release that skipped this would leave stale apps). Through the Tether app's bridge
   (`tether-bridge call fs_write`) when it is connected, else Spindle's push-file (16 MiB
   at most per file). With --fetch-programs, Spindle fetches each file over HTTP and
   checks its byte count before atomically replacing the file in /bin.
"""
from contextlib import closing
import argparse, functools, http.server, json, os, re, runpy, shutil, subprocess, sys, tarfile, tempfile, threading, time
from pathlib import Path
from urllib.parse import quote
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
WORK = Path.home() / 'Projects/Sex/sexwork'
TETHER = WORK / 'tether'
BRIDGE = WORK / 'bridge/tether-bridge'
KEY = Path.home() / 'sexos-release-key/release.key'
PUSHFILE_MAX = 16 * 1024 * 1024


class ReleaseHandler(http.server.SimpleHTTPRequestHandler):
    """Serve Spindle's open-ended byte range when a transfer resumes."""

    def send_head(self):
        request = re.fullmatch(r'bytes=([0-9]{1,20})-', self.headers.get('Range', ''))
        path = self.translate_path(self.path)
        if request is None or not os.path.isfile(path):
            return super().send_head()
        try:
            stream = open(path, 'rb')
        except OSError:
            self.send_error(404, 'File not found')
            return None
        try:
            info = os.fstat(stream.fileno())
            start, size = int(request[1]), info.st_size
            if start >= size:
                stream.close()
                self.send_response(416)
                self.send_header('Content-Range', f'bytes */{size}')
                self.send_header('Content-Length', '0')
                self.end_headers()
                return None
            stream.seek(start)
            self.send_response(206)
            self.send_header('Content-Type', self.guess_type(path))
            self.send_header('Content-Range', f'bytes {start}-{size - 1}/{size}')
            self.send_header('Content-Length', str(size - start))
            self.send_header('Last-Modified', self.date_time_string(info.st_mtime))
            self.end_headers()
            return stream
        except BaseException:
            stream.close()
            raise

    def copyfile(self, source, outputfile):
        try:
            super().copyfile(source, outputfile)
        except (BrokenPipeError, ConnectionResetError):
            # The client can request the remaining bytes on a new connection.
            pass


def sh(*cmd, **kw):
    return subprocess.run(cmd, check=True, capture_output=True, text=True, **kw).stdout


def tether(*args, timeout=60):
    return subprocess.run([sys.executable, str(TETHER / 'tether_host.py'), '--dir', str(TETHER / 'logs'), *args],
                          capture_output=True, text=True, timeout=timeout)


def state():
    try:
        return json.loads((TETHER / 'logs/state.json').read_text())
    except (OSError, ValueError):
        return {}


def log_text():
    c = TETHER / 'logs/current.log'
    return c.read_text(errors='replace') if c.exists() else ''


def session_name():
    """The tether session file current.log names (a reconnect starts a new one)."""
    c = TETHER / 'logs/current.log'
    try:
        return os.readlink(c)
    except OSError:
        t = TETHER / 'logs/current.txt'
        return t.read_text().strip() if t.exists() else ''


def wait_log(pattern, since, timeout):
    end = time.time() + timeout
    while time.time() < end:
        m = re.search(pattern, log_text()[since:])
        if m:
            return m
        time.sleep(2)
    return None


def bridge(method, params, timeout=900):
    r = subprocess.run([str(BRIDGE), 'call', method, json.dumps(params)], capture_output=True, text=True, timeout=timeout)
    try:
        return json.loads(r.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        return {'ok': False, 'error': r.stdout + r.stderr}


class SpindleReceiptTimeout(RuntimeError):
    pass


def spindle_receipts(command, timeout, *, replay=True):
    """Read an exact command echo, optionally following same-boot reconnects."""
    current = state()
    session = current.get('session')
    if not current.get('connected') or not session:
        raise RuntimeError('x17 is disconnected from Spindle')
    logs = TETHER / 'logs'
    boot_line = re.compile(rb'^\[boot\.kernel_entry\] tsc=\d+\r?\n', re.M)
    receipts = (logs / session).open('rb')
    try:
        ready_deadline = time.monotonic() + min(timeout, 60)
        while time.monotonic() < ready_deadline:
            transcript = receipts.read()
            if b'\n--- spindle ---\n' in transcript:
                break
            if session_name() != session:
                raise RuntimeError('Spindle reconnected before the command was sent')
            receipts.seek(0)
            time.sleep(0.2)
        else:
            raise RuntimeError('Spindle boot log did not finish before the command')
        boot = boot_line.search(transcript[:8192])
        receipts.seek(0, 2)
        sent = tether('send', command, '--wait', '0')
        if sent.returncode:
            raise RuntimeError(sent.stderr.strip() or 'Spindle send failed')
        echoed = False
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            cursor = receipts.tell()
            raw = receipts.readline()
            if not raw.endswith(b'\n'):
                receipts.seek(cursor)
                new_session = session_name()
                if new_session and new_session != session:
                    if not replay or boot is None:
                        raise RuntimeError('Spindle reconnected before the receipt')
                    with (logs / new_session).open('rb') as replay:
                        new_boot = boot_line.search(replay.read(8192))
                    if new_boot is not None:
                        if new_boot[0] != boot[0]:
                            raise RuntimeError('x17 changed boot before the Spindle receipt')
                        receipts.close()
                        receipts = (logs / new_session).open('rb')
                        session = new_session
                        echoed = False
                time.sleep(0.2)
                continue
            line = raw.decode('utf-8', 'replace').strip()
            if line == f'remote> {command}':
                echoed = True
            elif echoed:
                yield line
    finally:
        receipts.close()
    raise SpindleReceiptTimeout('timed out waiting for the Spindle receipt')


def live_spindle_boot():
    """Get the running kernel's identity from a fresh read-only Spindle reply."""
    with closing(spindle_receipts('hw boot.kernel_entry', 30, replay=False)) as lines:
        for line in lines:
            if match := re.fullmatch(r'\[boot\.kernel_entry\] tsc=(\d+)', line):
                return match[1]
    raise RuntimeError('Spindle did not confirm its running boot')


def install_system_release(host, port, version):
    boot = live_spindle_boot()
    command = f'update http://{host}:{port}/'
    success = re.compile(rf'Version {version} is in system slot (\w)\b')
    with closing(spindle_receipts(command, 1800)) as lines:
        for line in lines:
            if match := success.match(line):
                slot = match[1]
                print(f'[release] {line}', flush=True)
                break
            if line.startswith(('Not updated', 'update: ', 'Up to date', 'An update is already running')):
                raise RuntimeError(f'update failed: {line}')
        else:
            raise RuntimeError('no update installation receipt')
    if live_spindle_boot() != boot:
        raise RuntimeError('x17 changed boot before the update restart')
    sent = tether('send', 'restart', '--wait', '0')
    if sent.returncode:
        raise RuntimeError(sent.stderr.strip() or 'Spindle restart send failed')
    print('[release] restarting; waiting for the x17 to come back on the tether', flush=True)
    accepted = re.compile(rf'^\[files\.update\.healthy\] slot={slot} trial=None version={version} '
                          r'.*\b(?:ok|unchanged)=1\b', re.M)
    end = time.monotonic() + 900
    while time.monotonic() < end:
        transcript = log_text()
        accepted_boot = re.search(r'^\[boot\.kernel_entry\] tsc=(\d+)\b', transcript[:8192], re.M)
        if accepted_boot and accepted_boot[1] != boot and accepted.search(transcript):
            try:
                confirmed = live_spindle_boot()
            except (OSError, RuntimeError):
                pass  # The socket may still be reconnecting after the reboot.
            else:
                if confirmed == accepted_boot[1]:
                    print(f'[release] version {version} is running and accepted on slot {slot}', flush=True)
                    return
        time.sleep(5)
    raise RuntimeError('version did not come up healthy within 15 minutes')


def fetch_exact(url, staging, expected, timeout):
    command = f'fetch {url} {staging}'
    for line in spindle_receipts(command, timeout):
        if line.startswith(('remote> fetch ', 'spindle> fetch ', 'remote> pkg ', 'spindle> pkg ')):
            raise RuntimeError('another Spindle download command appeared before the receipt')
        if line.startswith('fetch: ') and '; resuming (' in line:
            print(f'[release] {line}', flush=True)
        elif (
            line == 'A download is already running.' or line.startswith(('fetch: ', 'Not saved'))
        ):
            raise RuntimeError(line)
        if match := re.fullmatch(r'Saved (\d+) bytes', line):
            received = int(match[1])
            if received != expected:
                raise RuntimeError(f'expected {expected} bytes, received {received}')
            return


def replace_staged(staging, destination):
    for line in spindle_receipts(f'mv {staging} {destination}', 30):
        if line == 'ok':
            return
        if line:
            raise RuntimeError(line)


def fetch_program(host, port, program, timeout=None):
    destination = f'/bin/{program.name}'
    # Spindle keeps 110 bytes of the remote command echo. Including the
    # program name twice can truncate the exact echo while the fetch succeeds.
    staging = f'/bin/.ota-{uuid4().hex[:12]}'
    size = program.stat().st_size
    # Leave large transfers enough time to finish Spindle's in-place resumes.
    if timeout is None:
        timeout = max(300, 60 + size // (32 * 1024))
    try:
        fetch_exact(f'http://{host}:{port}/programs/{quote(program.name)}', staging, size, timeout)
    except SpindleReceiptTimeout:
        # A completed download can outlive its console receipt. The unique
        # staging path and exact size/checksum let us recover it safely.
        if spindle_file_sum(staging, replay=True) != local_file_sum(program):
            raise
        print(f'[release] {program.name}: verified staged bytes after missing transfer receipt', flush=True)
    replace_staged(staging, destination)


def local_file_sum(path):
    size = 0
    checksum = 0xcbf29ce484222325
    with path.open('rb') as stream:
        while chunk := stream.read(1024 * 1024):
            size += len(chunk)
            for byte in chunk:
                checksum = ((checksum ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    return size, checksum


def spindle_file_sum(path, *, replay=False):
    # Only a unique staging path can distinguish its echo across reconnects.
    for line in spindle_receipts(f'sum {path}', 180, replay=replay):
        if match := re.fullmatch(r'(\d+) bytes, fnv ([0-9a-fA-F]{16})', line):
            return int(match[1]), int(match[2], 16)
        if line:
            return None


def stage_nvidia_pack(host, port, pack):
    destination = '/NVGSP.PAK'
    expected = local_file_sum(pack)
    if spindle_file_sum(destination) == expected:
        print(f'[release] verified the existing GSP pack in the x17 store ({expected[0]} bytes)',
              flush=True)
        return
    staging = f'/.sexos-ota-nvgsp-{uuid4().hex[:12]}'
    fetch_exact(f'http://{host}:{port}/NVGSP.PAK', staging, expected[0], 1800)
    if spindle_file_sum(staging, replay=True) != expected:
        raise RuntimeError('the downloaded GSP pack checksum does not match')
    replace_staged(staging, destination)


def stage_overlay(parent, source, receipt_path):
    candidate = parent.with_name('boot-overlay.img')
    shutil.copyfile(source, candidate)
    receipt = json.loads(receipt_path.read_text())
    verify = runpy.run_path(str(ROOT / 'scripts/x17_boot_overlay.py'))['verify']
    verify(parent, candidate, receipt)
    print(f"[release] verified component image {receipt['image_sha256']}", flush=True)
    return candidate


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--run', required=True, help='GitHub Actions run id with a sexos-image artifact')
    p.add_argument('--overlay', type=Path, help='local component boot image built from this run')
    p.add_argument('--overlay-receipt', type=Path, help='JSON from scripts/x17_boot_overlay.py')
    p.add_argument('--version', required=True, type=int)
    p.add_argument('--host', default='192.168.1.177', help="this Mac's address as the x17 sees it")
    p.add_argument('--port', type=int, default=8792)
    p.add_argument('--skip-update', action='store_true', help='only push the programs')
    p.add_argument('--no-programs', action='store_true',
                   help="test images: leave the x17's /bin alone (only the boot slot changes)")
    p.add_argument('--fetch-programs', action='store_true',
                   help='use Spindle HTTP fetch for /bin instead of bridge or push-file')
    p.add_argument('--nvidia', action='store_true',
                   help='afterwards put the GSP pack on the ESP (firmware nvidia), start the "SexOS with NVIDIA GPU" entry once and print its receipt')
    p.add_argument('--nvidia-first', action='store_true',
                   help='collect the NVIDIA receipt after the signed boot, before refreshing the apps')
    a = p.parse_args()
    if a.no_programs and a.fetch_programs:
        p.error('--no-programs and --fetch-programs are mutually exclusive')
    if a.nvidia_first and (not a.nvidia or a.no_programs):
        p.error('--nvidia-first requires --nvidia and an app refresh')
    if a.nvidia_first and a.skip_update:
        accepted = rf'^\[files\.update\.healthy\] slot=\w trial=None version={a.version}\b'
        if not state().get('connected') or not re.search(accepted, log_text(), re.M):
            p.error('--nvidia-first with --skip-update requires the accepted signed version on Tether')
    if bool(a.overlay) != bool(a.overlay_receipt):
        p.error('--overlay and --overlay-receipt are required together')

    work = Path(tempfile.mkdtemp(prefix='x17-release-'))
    print(f'[release] work dir {work}', flush=True)
    sh('gh', 'run', 'download', a.run, '-R', 'xirtus/sexos', '-n', 'sexos-image', '-D', str(work))
    members = ['iso_root/boot.img']
    if not a.no_programs:
        members.append('iso_root/programs')
    if a.nvidia:
        members.append('iso_root/firmware/NVGSP.PAK')
    sh('tar', '--zstd', '-xf', str(work / 'image.tar.zst'), '-C', str(work), *members)
    (work / 'image.tar.zst').unlink()
    image = work / 'iso_root/boot.img'
    if a.overlay:
        try:
            image = stage_overlay(image, a.overlay, a.overlay_receipt)
        except (OSError, ValueError) as error:
            shutil.rmtree(work, ignore_errors=True)
            sys.exit(f'[release] invalid boot overlay: {error}')
    ota = work / 'ota'
    ota.mkdir()
    sh('cargo', 'run', '-q', '--release', '--manifest-path', str(ROOT / 'tools/sexos-release/Cargo.toml'), '--',
       'sign', str(KEY), str(a.version), str(image), str(ota))
    shutil.copyfile(image, ota / 'sexos-boot.img')
    if a.nvidia:
        shutil.copyfile(work / 'iso_root/firmware/NVGSP.PAK', ota / 'NVGSP.PAK')
        a.nvidia_pack = ota / 'NVGSP.PAK'
    print('[release] ' + (ota / 'sexos-update.txt').read_text().replace('\n', ' '), flush=True)

    server = None
    if a.fetch_programs:
        (ota / 'programs').symlink_to(work / 'iso_root/programs', target_is_directory=True)
    if not a.skip_update or a.nvidia or a.fetch_programs:
        handler = functools.partial(ReleaseHandler, directory=str(ota))
        server = http.server.ThreadingHTTPServer(('0.0.0.0', a.port), handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
    if not a.skip_update:
        try:
            install_system_release(a.host, a.port, a.version)
        except (OSError, RuntimeError) as error:
            server.shutdown()
            server.server_close()
            shutil.rmtree(work, ignore_errors=True)
            sys.exit(f'[release] {error}')

    if a.nvidia_first:
        try:
            nvidia_receipt(a)
        except BaseException:
            finish(a, server, work)
            raise
        print('[release] NVIDIA boot sampled; continuing the app refresh', flush=True)
    if a.no_programs:
        print('[release] done: boot slot only (--no-programs)', flush=True)
        finish(a, server, work)
        return
    programs = sorted((work / 'iso_root/programs').iterdir())
    use_bridge = not a.fetch_programs and BRIDGE.exists() and bridge('status', {}).get('result', {}).get('connected')
    transport = 'Spindle HTTP fetch' if a.fetch_programs else 'the Tether bridge' if use_bridge else 'Spindle push-file'
    print(f'[release] writing {len(programs)} programs to /bin via {transport}', flush=True)
    failed = []
    for prog in programs:
        if not prog.is_file():
            continue
        if a.fetch_programs:
            try:
                fetch_program(a.host, a.port, prog)
            except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
                server.shutdown()
                server.server_close()
                shutil.rmtree(work, ignore_errors=True)
                sys.exit(f'[release] programs not refreshed after {prog.name}: {error}')
            ok = True
        elif use_bridge:
            r = bridge('fs_write', {'path': f'/bin/{prog.name}', 'local_path': str(prog)})
            ok = r.get('ok') is True
        elif prog.stat().st_size <= PUSHFILE_MAX:
            r = tether('push-file', str(prog), f'/bin/{prog.name}', '--wait', '300', timeout=330)
            ok = r.returncode == 0
        else:
            ok, r = False, 'too large for push-file; open the Tether app and run again with --skip-update'
        print(f'[release]   {prog.name}: {"ok" if ok else "FAILED " + str(r)[:200]}', flush=True)
        if not ok:
            failed.append(prog.name)
    if failed:
        shutil.rmtree(work, ignore_errors=True)
        sys.exit(f'[release] programs not written: {", ".join(failed)}')
    print('[release] done: system and every app are from one build', flush=True)
    finish(a, server, work)


def finish(a, server, work):
    """The NVIDIA run when asked (it still needs the server and the pack), then clean up."""
    try:
        if a.nvidia and not a.nvidia_first:
            nvidia_receipt(a)
    finally:
        if server:
            server.shutdown()
            server.server_close()
        shutil.rmtree(work, ignore_errors=True)


NVIDIA_DONE = r'\[nvidia\.(?:rm\.ready|rm\.failed|gsp\.failed)\][^\n]*|\[sexgpu-nv\.(?:idle|panic)\][^\n]*'


def nvidia_receipt(a):
    """The GSP pack onto the x17's EFI system partition (served by this script's HTTP server,
    still up), then one start of the NVIDIA GPU entry (Files puts the usual default back as
    it starts), then every [nvidia.*] / [sexgpu-nv.*] line of that start."""
    try:
        stage_nvidia_pack(a.host, a.port, a.nvidia_pack)
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
        sys.exit(f'[release] nvidia: pack staging: {error}')
    since = len(log_text())
    tether('send', 'firmware nvidia')
    m = wait_log(r'Firmware copied to[^\n]*|Not copied[^\n]*', since, 300)
    if not m or 'Firmware copied' not in m[0]:
        sys.exit(f'[release] nvidia: {m[0] if m else "no answer to firmware nvidia"}')
    print(f'[release] {m[0]}', flush=True)
    since = len(log_text())
    tether('send', 'boot once nvidia')
    m = wait_log(r'The next start runs[^\n]*|Not changed[^\n]*', since, 120)
    if not m or 'next start runs' not in m[0]:
        sys.exit(f'[release] nvidia: {m[0] if m else "no answer to boot once"}')
    before = session_name()
    since = len(log_text())
    tether('send', 'restart')
    print('[release] nvidia: restarting into "SexOS with NVIDIA GPU"', flush=True)
    # The restart reconnects as a new tether session (tether_host.py points current.log at
    # a new file): read that one from its start, not from the old log's offset.
    end = time.time() + 900
    while time.time() < end and session_name() == before:
        time.sleep(2)
    if session_name() != before:
        since = 0
    m = wait_log(NVIDIA_DONE, since, max(60, end - time.time()))
    lines = [l for l in log_text()[since:].splitlines() if '[nvidia' in l or '[sexgpu-nv' in l or 'kind=NvidiaGpu' in l]
    for l in lines:
        print(f'[release] {l}', flush=True)
    if not m:
        sys.exit('[release] nvidia: no receipt within 15 minutes (did it start that entry? is the tether back?)')
    print(f'[release] nvidia receipt done: {m[0]}', flush=True)


if __name__ == '__main__':
    main()
