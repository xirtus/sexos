#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Programs run programs through the standard libraries (crates/sex-std/src/process.rs,
crates/sex-libc/src/posix_process.rs), over sex_pdx::launch.

Each run is typed into Spindle as a person would:

* `run stdspawn`: Rust `std::process::Command` (the test program apps/stdspawn starts
  copies of itself): a child that exits with 7 gives status 7; `/bin/NAME`; arguments
  with blanks and quotes arrive whole; `try_wait` is None before a child ends and
  `wait` then gives success; a long child is killed (no code, not success); a missing
  program is NotFound; asking for the network from a run without it is refused by
  Shell (PermissionDenied); `output()` with null streams works; a windowed child runs
  too. Pipes, environment and working folder (pipe runs, Files' relay slots):
  `output()` takes stdout, stderr and the status; 20 000 bytes through stdin and back
  through stdout; 300 000 + 70 000 bytes at once through both output streams; a child
  whose reader went away still ends; stdin of an ended child is BrokenPipe; null stdin;
  one child's stdout as the next one's stdin (150 000 bytes); a `File` as stdout and as
  stdin; `std::io::pipe` as a child's stdout and stderr and between threads; inherited
  stdout and stderr come out of the parent's; 121 arguments in 8 KiB with an `@file`
  word among them, and 70 000 bytes refused; a 28 KiB environment; a folder shared
  with another program (stdhello writes into stdspawn's folder, from a working folder
  inside it, and as a grandchild); 24 children at once, more than there are pipe slots
  or program rows; `env`, an inherited variable
  and `env_clear`; `current_dir` in the program's own folder (handed to the child as a
  grant), one relative to the working folder, ones refused as NotFound (not held,
  missing, a file, a name with a space that would read as a grant), and
  `set_current_dir`.
* `run +net stdspawn net`: a run that has the network may hand it on.
* `run +net stdspawn fetch 10.0.2.2 PORT`: a program file that arrives in the program's
  own folder runs from there (`./built/debug/tool`), and again sharing the folder from
  a working folder that its own child (stdhello) starts in too, as a build's tools do.
* `run chello spawn`: C `system()` (wait status 7, quoted words, 127 for a missing
  program), `posix_spawnp` + `waitpid(WNOHANG)` + `kill(SIGKILL)` + `waitpid`
  (WIFSIGNALED), ECHILD after reaping, `posix_spawn` + `waitpid` (status 5), ENOENT,
  ENOSYS for file actions, `envp` and `system()` handing on `environ`, `getcwd`.

Hidden children never open a window and never wait to be dismissed; every check must
pass, Shell's log must show the refused network and the kill, and each parent must
end with status 0."""
import argparse,os,re,shutil,socket,threading,time
from pathlib import Path
from install_program import install
os.environ.setdefault('SEXOS_GATE_NIC','-netdev user,id=n0 -device e1000e,netdev=n0')
os.environ.setdefault('SEXOS_GATE_BOUND','1500')
from quil_autosave_gate import boot
ROOT=Path(__file__).resolve().parents[1]
SURFACE={int(a):int(b)for a,b in re.findall(r'app: App::Program, ordinal: \d+, target: (\d+), surface: (\d+)',(ROOT/'crates/sex-pdx/src/app_catalog.rs').read_text())}
def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path);p.add_argument('--binding',type=Path);p.add_argument('--out',required=True,type=Path);p.add_argument('--resolution',default='1280x800');a=p.parse_args()
 elfs=[(n,(ROOT/'iso_root/programs'/n).read_bytes()) for n in ['stdspawn','chello','stdhello']]
 assert all(e[:4]==b'\x7fELF' for _,e in elfs)
 if b'This build has no C compiler output (musl headers were missing).' in dict(elfs)['chello']:
  raise SystemExit('chello is the no-compiler fallback: install musl headers or set MUSL_INCLUDE, then rebuild before running this gate')
 a.out.mkdir(parents=True,exist_ok=True);disk=a.out/'nvme.img';shutil.copyfile(a.source_disk,disk)
 install(disk,elfs)
 g=boot(a.iso,disk,a.out,'process',a.resolution);t=g['text'];q=g['q']
 def run(line):
  g['focus'](153);time.sleep(.5)
  for k in line:
   if k=='+':q.cmd('send-key',{'keys':[{'type':'qcode','data':'shift'},{'type':'qcode','data':'equal'}],'hold-time':80})
   else:q.key({' ':'spc','.':'dot'}.get(k,k))
   time.sleep(.05)
  q.key('ret')
 def scored(line,score,least):
  s=len(t());run(line)
  m=g['wait'](score,s,900)
  if m[1]!='ok':
   time.sleep(1);raise AssertionError(f'{line}: checks failed:\n'+''.join(re.findall(r'\[(?:stdspawn\.check\] FAIL|std\.out\] FAIL)[^\n]*\n',t()[s:])))
  assert int(m[3])>=least and m[2]==m[3],f'not every check ran: {m[0]}'
  e=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s+m.end(),120)
  return s,dict(line=line,target=int(e[1]),task=int(e[2]),passed=int(m[2]))
 def close(r):
  s=len(t());g['focus'](SURFACE[r['target']]);time.sleep(.5);q.key('f11')
  g['wait'](rf'\[app\.private\.retired\] target={r["target"]} task={r["task"]} ',s,180)
 try:
  g['wait'](r'\[app.private.retired\] target=41 ',0,120)
  runs=[]
  s,r=scored('run stdspawn',r'\[stdspawn\.(ok|fail)\] passed=(\d+)/(\d+)\n',34)
  log=t()[s:]
  # Files held the pipe runs' streams and handed the working folder on as a grant.
  assert re.search(r'\[files\.pipe\.attached\] starter_row=\d+ slot=\d+ target=\d+ task=\d+ stdio=0x',log),'Files attached no pipe run'
  assert '[files.pipe.cwd] starter_row=' in log and 'cwd=@/data/stdspawn/work' in log,'Files did not hand on the working folder'
  assert re.search(r'\[shell\.launch\.denied\] parent=\d+ cookie=\d+ reason=network',log),'Shell did not refuse the network'
  assert re.search(r'\[shell\.launch\.kill\] parent=\d+ child=\d+ task=\d+ ok=1',log),'Shell did not end the killed child'
  assert re.search(r'\[shell\.launch\.done\] parent=\d+ child=\d+ task=\d+ status=Some\(7\)',log),'Shell did not report status 7'
  assert re.search(r'\[shell\.launch\.done\] parent=\d+ child=\d+ task=\d+ status=None',log),'Shell did not report the killed child'
  assert '[stdspawn.child] args=["exit", "7"] exit=7' in log
  # Hidden helpers' output stays in the serial record; they never wait to be closed.
  assert '[std.out] sleeping' in log
  # Inherited streams reach the serial record through the parent's own.
  assert '[std.out] to stdout' in log and '[std.err] to stderr' in log,'a child\'s inherited streams did not come out of its parent\'s'
  assert re.search(r'\[files\.pipe\.shared\] row=\d+ starter_row=\d+ root=/data/stdspawn\n',log),'Files shared no folder'
  assert log.count('[stdhello.put] file=')>=4,'stdhello did not run as a child'
  time.sleep(1);q.cmd('screendump',{'filename':str(a.out/'stdspawn.ppm')})
  close(r);runs.append(r)
  s=len(t());run('run +net stdspawn net')
  m=g['wait'](r'\[stdspawn\.net\] (ok|fail) ([^\n]*)\n',s,600)
  assert m[1]=='ok',f'a run with the network could not hand it on: {m[2]}'
  e=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s+m.end(),120)
  r=dict(line='run +net stdspawn net',target=int(e[1]),task=int(e[2]));close(r);runs.append(r)
  # A program file served to the run, as a build's output would appear in its folder.
  served=socket.socket();served.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1);served.bind(('0.0.0.0',0));served.listen(2);port=served.getsockname()[1]
  def serve():
   c,_=served.accept();c.sendall(dict(elfs)['stdspawn']);c.close()
  threading.Thread(target=serve,daemon=True).start()
  s=len(t());run(f'run +net stdspawn fetch 10.0.2.2 {port}')
  m=g['wait'](r'\[stdspawn\.fetch\] (ok|fail) ([^\n]*)\n',s,900)
  assert m[1]=='ok',f'a program file in the run\'s own folder did not run: {m[2]}'
  e=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s+m.end(),120)
  r=dict(line='run +net stdspawn fetch',target=int(e[1]),task=int(e[2]));close(r);runs.append(r)
  s,r=scored('run chello spawn',r'\[chello\.spawn\.(ok|fail)\] passed=(\d+)/(\d+)\n',16)
  log=t()[s:]
  assert re.search(r'\[shell\.launch\.kill\] parent=\d+ child=\d+ task=\d+ ok=1',log),'Shell did not end the C program\'s child'
  assert '[stdspawn.child] args=["exit", "5"] exit=5' in log
  time.sleep(1);q.cmd('screendump',{'filename':str(a.out/'chello-spawn.ppm')})
  close(r);runs.append(r)
  text=t();assert 'KERNEL PANIC' not in text and '[std.abort]' not in text and 'KERNEL PAGE FAULT' not in text
  print({'ok':True,'runs':runs})
 finally:g['stop']()
if __name__=='__main__':main()
