#!/usr/bin/env python3
"""Kaleidoscope extensions (N7a, N7b): an MV3 extension packed as a .crx (from
scripts/web_site/extensions/sample) is installed from a link on about:extensions. Its
service worker starts in a realm of its own and hears onInstalled, keeps a count in
chrome.storage, registers one more content script and adds a dynamic blocking rule. On a
page served over the network both content scripts run, one asks the background a
question over chrome.runtime and gets the answer (with the stored count and the tab),
its style sheet turns the page pink, and its static and dynamic declarativeNetRequest
rules block two pictures and a script before they leave. Turned off on
about:extensions, it stays off in the next run, its background doesn't start and the
three requests reach the server. Its options page, opened in the tab, has the whole
API (N7c). Content scripts run in the extension's isolated world (N7d): page and content
script don't see each other's globals, the page has no `chrome`, and mutation observers
in each world hear the other world's changes."""
import argparse,http.server,io,os,re,shutil,struct,threading,time,zipfile
from pathlib import Path
from PIL import Image
ROOT=Path(__file__).resolve().parents[1]
SITE=ROOT/'scripts/web_site'
def crx():
 b=io.BytesIO()
 with zipfile.ZipFile(b,'w',zipfile.ZIP_DEFLATED) as z:
  for f in sorted((SITE/'extensions/sample').rglob('*')):
   if f.is_file():z.write(f,f.relative_to(SITE/'extensions/sample').as_posix())
 hdr=b'\x0a\x00';return b'Cr24'+struct.pack('<II',3,len(hdr))+hdr+b.getvalue()
CRX=crx()
hits=[]
class Handler(http.server.BaseHTTPRequestHandler):
 def do_GET(self):
  hits.append(self.path)
  if self.path=='/web':body=(ROOT/'iso_root/programs/kaleidoscope').read_bytes()
  elif self.path=='/sample.crx':body=CRX
  else:
   f=SITE/self.path.removeprefix('/site/') if self.path.startswith('/site/') else None
   if f is None or not f.is_file():self.send_response(404);self.send_header('Content-Length','0');self.end_headers();return
   body=f.read_bytes()
  self.send_response(200);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
 def log_message(self,*a):pass
class Quiet(http.server.ThreadingHTTPServer):daemon_threads=True
server=Quiet(('127.0.0.1',0),Handler);PORT=server.server_address[1]
threading.Thread(target=server.serve_forever,daemon=True).start()
os.environ['SEXOS_GATE_NIC']='-netdev user,id=n0 -device e1000e,netdev=n0'
from quil_autosave_gate import boot
KEYS={' ':'spc','/':'slash','.':'dot','-':'minus','=':'equal'}
SHIFTED={':':'semicolon','?':'slash','+':'equal','_':'minus'}
BLOCKED=['/site/extensions/blocked-by-extension.png','/site/extensions/blocked-by-extension.js','/site/extensions/blocked-dynamic.png']
def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path);p.add_argument('--out',required=True,type=Path);p.add_argument('--resolution',default='1280x800');a=p.parse_args()
 a.out.mkdir(parents=True,exist_ok=True);disk=a.out/'nvme.img';shutil.copyfile(a.source_disk,disk)
 with disk.open('r+b') as f:f.truncate(1024**3)
 base=f'http://10.0.2.2:{PORT}';page=f'{base}/site/extensions/page.html'
 g=boot(a.iso,disk,a.out,'extensions',a.resolution);t=g['text'];q=g['q']
 def keys(text):
  for k in text:
   if k in SHIFTED:q.cmd('send-key',{'keys':[{'type':'qcode','data':'shift'},{'type':'qcode','data':SHIFTED[k]}],'hold-time':80})
   else:q.key(KEYS.get(k,k))
   time.sleep(.06)
 def go(url):
  # The omnibox logs what it holds after every key ([web.suggest] typed=). A key lost on
  # the way once turned "http://" into "http:/" and the page into a search (three runs on
  # 2026-12-05, docs/ci/FLAKES.md): check the text before Enter, and type it again once.
  for attempt in (1,2):
   s=len(t());q.key('slash');time.sleep(.3);keys(url);time.sleep(.3)
   typed=re.findall(r'\[web.suggest\] typed=(\S*) count=',t()[s:])
   if typed and typed[-1]==url:break
   print(f'[gate.extensions.retype] attempt={attempt} wanted={url} typed={typed[-1] if typed else None}',flush=True)
   if attempt==2:raise AssertionError(f'omnibox holds {typed[-1] if typed else None!r}, not {url!r}')
   q.key('esc');time.sleep(.5)
  q.key('ret');return s
 def pink(name):
  shot=a.out/f'{name}.ppm';q.cmd('screendump',{'filename':str(shot)});time.sleep(.5)
  img=Image.open(shot).convert('RGB');img.save(a.out/f'{name}.png')
  return sum(1 for px in img.getdata() if px==(255,224,240))
 loaded=r'\[web.loaded\] bytes_ok=1 '
 try:
  g['wait'](r'\[app.private.retired\] target=41 ',0,120);time.sleep(2)
  g['focus'](153);time.sleep(.5);s=len(t());keys(f'fetch {base}/web /bin/kaleidoscope');q.key('ret')
  m=g['wait'](r'\[spindle.fetch.line\] (Saved \d+ bytes|fetch: [^\n]*)',s,240);assert m[1].startswith('Saved'),m[1]
  g['focus'](153);time.sleep(.5);s=len(t());keys(f'run +net kaleidoscope {page}');q.key('ret')
  g['wait'](loaded,s,1200);m=g['wait'](r'\[web.ready\] target=(\d+) task=(\d+)',s,60);target,task=m[1],m[2]
  assert '[web.extension.' not in t()[s:],'an extension before any was installed'
  hits.clear()
  s=go(f'about:extensions?install={base}/sample.crx')
  g['wait'](r'\[web.extension.installed\] id=recolour-sample files=12 name=Recolour Sample',s,300)
  g['wait'](r'\[web.extension.loaded\] id=recolour-sample mv=3 enabled=1 rules=1 skipped=0 content_scripts=1 background=1',s,60)
  g['wait'](r'\[web.extension.background\] id=recolour-sample scripts=1 module=0 ',s,120)
  for line in ('background installed install','content script registered','dynamic rule added'):g['wait'](rf'\[web.extension.console\] id=recolour-sample level=0 {line}',s,120)
  g['wait'](r'\[web.extension.rules\] id=recolour-sample dynamic=1 session=0 rules=2',s,60)
  assert '/sample.crx' in hits,hits
  s=go(page);g['wait'](loaded,s,600)
  g['wait'](r'\[web.console\] level=0 extension content script ran',s,60)
  # Isolated worlds (N7d): the content script has a world of its own over the page's
  # document. Neither sees the other's globals; each one's mutation observers hear the
  # other's changes; the page never sees `chrome`.
  g['wait'](r'\[web.console\] level=0 content sees undefined undefined\n',s,5)
  g['wait'](r'\[web.console\] level=0 page saw data-recoloured\n',s,60)
  g['wait'](r'\[web.console\] level=0 page sees undefined undefined yes\n',s,120)
  g['wait'](r'\[web.console\] level=0 content saw late\n',s,60)
  g['wait'](r'\[web.extension.content\] css=1 early=0 late=2 url=\S+page.html',s,5)
  g['wait'](r'\[web.console\] level=0 registered content script ran recolour-sample',s,60)
  reply=g['wait'](r'\[web.console\] level=0 extension reply (\{[^\n]*\})',s,120)[1]
  assert reply==f'{{"ok":true,"host":"10.0.2.2:{PORT}","installs":1,"tab":"{page}"}}',reply
  blocked=re.findall(r'\[web.extension.blocked\] id=recolour-sample kind=(\S+) ',t()[s:])
  assert sorted(blocked)==['image','image','script'],blocked
  assert not [h for h in hits if h in BLOCKED],hits
  time.sleep(2);on=pink('extension-on');assert on>3000,f'page not recoloured ({on} pink pixels)'
  # Its options page (N7c), opened in the tab, has the whole API: it asks the background
  # and reads the extension's storage. Content scripts don't run there.
  opts='kaleidoscope-extension://recolour-sample/options.html'
  s=go(opts);g['wait'](rf'\[web.extension.page\] id=recolour-sample url={re.escape(opts)}',s,120)
  g['wait'](r'\[web.loaded\] bytes_ok=1 [^\n]* sheets=1 [^\n]*scripted=1',s,120)
  g['wait'](rf'\[web.console\] level=0 options storage 1 {re.escape(opts)}',s,120)
  reply=g['wait'](r'\[web.console\] level=0 options reply (\{[^\n]*\})',s,120)[1]
  assert reply==f'{{"ok":true,"host":"options","installs":1,"tab":"{opts}"}}',reply
  assert '[web.extension.content]' not in t()[s:],'content scripts ran on an extension page'
  s=go('about:extensions?toggle=recolour-sample');g['wait'](r'\[web.extension.toggle\] id=recolour-sample enabled=0',s,120)
  # Let the page finish before closing: a close that lands mid-load is not this gate's subject.
  g['wait'](r'\[web.loaded\] ',s,120);time.sleep(1)
  s=len(t());q.key('f11');g['wait'](rf'\[web.closed\] target={target} task={task}',s,60)
  # The next run: still installed, still off; nothing blocked or recoloured.
  hits.clear();g['focus'](153);time.sleep(.5);s=len(t());keys(f'run +net kaleidoscope {page}');q.key('ret')
  g['wait'](r'\[web.extension.loaded\] id=recolour-sample mv=3 enabled=0 ',s,600);g['wait'](loaded,s,1200)
  g['wait'](r'\[web.console\] level=0 blocked script ran',s,120)
  assert '[web.extension.blocked]' not in t()[s:] and '[web.extension.content]' not in t()[s:] and '[web.extension.background]' not in t()[s:]
  assert sorted(h for h in hits if h in BLOCKED)==sorted(BLOCKED),hits
  time.sleep(2);off=pink('extension-off');assert off<on/10,(on,off)
  text=t();assert 'KERNEL PANIC' not in text and '[web.fatal]' not in text and 'panicked' not in text
  print({'ok':True,'blocked':blocked,'pink_on':on,'pink_off':off})
 finally:g['stop']()
if __name__=='__main__':main()
