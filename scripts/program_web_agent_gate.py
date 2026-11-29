#!/usr/bin/env python3
"""Kaleidoscope agent control (Vegavis co-browsing): `run +net kaleidoscope
--agent-selftest URL` turns on the MCP server on 127.0.0.1:9223 and is its own client
over loopback, driving scripts/web_site/agent.html through every tool: pairing (the
card's Allow hands over the token), token checks,
initialize, tools/list, open, snapshot (the password field's value never shows),
typing (refused for the password field), a pick, a click, a submit, a handoff
answered by the card's Give Back button, a stale element number and a screenshot.
Then this host connects to the port through QEMU's forward, as another machine on
the network would, and must be turned away without an answer."""
import argparse,http.server,os,shutil,socket,threading,time
from pathlib import Path
ROOT=Path(__file__).resolve().parents[1]
SITE=ROOT/'scripts/web_site'
STEPS=20
class Handler(http.server.BaseHTTPRequestHandler):
 def do_GET(self):
  if self.path=='/web':body=(ROOT/'iso_root/programs/kaleidoscope').read_bytes()
  else:
   f=SITE/self.path.split('?')[0].removeprefix('/site/')
   if not self.path.startswith('/site/') or not f.is_file():self.send_response(404);self.end_headers();return
   body=f.read_bytes()
  self.send_response(200);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
 def log_message(self,*a):pass
class Quiet(http.server.ThreadingHTTPServer):daemon_threads=True
server=Quiet(('127.0.0.1',0),Handler);PORT=server.server_address[1]
threading.Thread(target=server.serve_forever,daemon=True).start()
def free_port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
FORWARD=free_port()
os.environ['SEXOS_GATE_NIC']=f'-netdev user,id=n0,hostfwd=tcp:127.0.0.1:{FORWARD}-:9223 -device e1000e,netdev=n0'
os.environ.setdefault('SEXOS_GATE_BOUND','900')
from quil_autosave_gate import boot
KEYS={' ':'spc','/':'slash','.':'dot','-':'minus'}
def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path);p.add_argument('--binding',type=Path);p.add_argument('--out',required=True,type=Path);p.add_argument('--resolution',default='1280x800');a=p.parse_args()
 a.out.mkdir(parents=True,exist_ok=True);disk=a.out/'nvme.img';shutil.copyfile(a.source_disk,disk)
 with disk.open('r+b') as f:f.truncate(1024**3)
 base=f'http://10.0.2.2:{PORT}'
 g=boot(a.iso,disk,a.out,'webagent',a.resolution);t=g['text'];q=g['q']
 def keys(text):
  for k in text:
   if k==':':q.cmd('send-key',{'keys':[{'type':'qcode','data':'shift'},{'type':'qcode','data':'semicolon'}],'hold-time':80})
   elif k=='+':q.cmd('send-key',{'keys':[{'type':'qcode','data':'shift'},{'type':'qcode','data':'equal'}],'hold-time':80})
   else:q.key(KEYS.get(k,k))
   time.sleep(.06)
 try:
  g['wait'](r'\[app.private.retired\] target=41 ',0,120);time.sleep(2)
  g['focus'](153);time.sleep(.5);s=len(t());keys(f'fetch {base}/web /bin/kaleidoscope');q.key('ret')
  m=g['wait'](r'\[spindle.fetch.line\] (Saved \d+ bytes|fetch: [^\n]*)',s,240);assert m[1].startswith('Saved'),m[1]
  g['focus'](153);time.sleep(.5);s=len(t());keys(f'run +net kaleidoscope --agent-selftest {base}/site/agent.html');q.key('ret')
  m=g['wait'](r'\[web.agent\] on=1 port=9223 token_kept=(\d)',s,300);assert m[1]=='1','the token file could not be written'
  m=g['wait'](r'\[web.agent.selftest\] passed=(\d+)/(\d+) steps=(\d+)',s,600)
  text=t()
  fails=[l for l in text[s:].splitlines() if '[web.agent.selftest.fail]' in l]
  assert (int(m[1]),int(m[2]))==(STEPS,STEPS),(m[0],fails)
  for tool in ['browser_open','browser_snapshot','browser_type','browser_select','browser_click','browser_handoff','browser_screenshot','browser_tabs']:
   assert f'[web.agent.call] tool={tool} ' in text[s:],tool
  assert '[web.agent.handoff] open=0 answer=returned' in text[s:]
  assert '[web.agent.pair] allowed=1' in text[s:]
  # Another machine (this host, through the forward) is turned away unanswered.
  s=len(t())
  with socket.create_connection(('127.0.0.1',FORWARD),timeout=20) as c:
   c.settimeout(20)
   try:c.sendall(b'POST /mcp HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{}')
   except OSError:pass
   got=b''
   try:
    while True:
     b=c.recv(4096)
     if not b:break
     got+=b
   except (socket.timeout,OSError):pass
  assert not got.startswith(b'HTTP/'),got[:80]
  g['wait'](r'\[web.agent.refused\] peer=',s,60)
  text=t();assert 'KERNEL PANIC' not in text and '[web.fatal]' not in text and 'panicked' not in text
  print({'ok':True,'steps':STEPS})
 finally:g['stop']()
if __name__=='__main__':main()
