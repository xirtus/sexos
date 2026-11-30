#!/usr/bin/env python3
"""Zebra, SexOS's own LLM engine (github.com/xirtus/Zebra, built for x86_64-sex-std.json),
as an ordinary program:

* `run +net zebra pull http://10.0.2.2:PORT/tiny-llama.gguf tiny-llama.gguf`: streams a model
  from a host file server into the program's folder over std::net, and the bytes must
  match the host's file.
* `run zebra info tiny-llama.gguf`: parses the GGUF from sexfs (std::fs).
* `run +net zebra serve tiny-llama.gguf -c 256 -t 1`: the OpenAI-compatible API, reached
  through a forwarded port: /health, /v1/models, /v1/completions (greedy, asked twice:
  the same text, the second from the prompt cache), /v1/chat/completions, and a
  streamed chat that ends with [DONE]. The window then closes and the run retires.

The model is Zebra's tiny-llama test fixture (Zebra's scripts/make_fixtures.py), given
with --model. No KERNEL PANIC, page fault or std abort may appear."""
import argparse,hashlib,http.server,json,os,re,shutil,socket,socketserver,threading,time,urllib.request
from functools import partial
from pathlib import Path
from install_program import install

def free_port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
LISTEN=8080;FORWARD=free_port()
os.environ['SEXOS_GATE_NIC']=f'-netdev user,id=n0,hostfwd=tcp:127.0.0.1:{FORWARD}-:{LISTEN} -device e1000e,netdev=n0'
os.environ.setdefault('SEXOS_GATE_BOUND','1500')
from quil_autosave_gate import boot
ROOT=Path(__file__).resolve().parents[1]
SURFACE={int(a):int(b)for a,b in re.findall(r'app: App::Program, ordinal: \d+, target: (\d+), surface: (\d+)',(ROOT/'crates/sex-pdx/src/app_catalog.rs').read_text())}
# Spindle takes keys: what each character of a command line is, as QEMU key codes.
SHIFTED={'+':'equal',':':'semicolon','_':'minus'}
PLAIN={' ':'spc','.':'dot','/':'slash','-':'minus'}

def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path);p.add_argument('--model',required=True,type=Path);p.add_argument('--out',required=True,type=Path);p.add_argument('--resolution',default='1280x800');a=p.parse_args()
 elf=(ROOT/'iso_root/programs/zebra').read_bytes();assert elf[:4]==b'\x7fELF'
 model=a.model.read_bytes();digest=hashlib.sha256(model).hexdigest()
 # The host file server the program pulls from (QEMU's user network: 10.0.2.2).
 class Quiet(http.server.SimpleHTTPRequestHandler):
  def log_message(self,*_):pass
 files=socketserver.ThreadingTCPServer(('127.0.0.1',0),partial(Quiet,directory=str(a.model.parent)));files.daemon_threads=True
 threading.Thread(target=files.serve_forever,daemon=True).start();fport=files.server_address[1]
 a.out.mkdir(parents=True,exist_ok=True);disk=a.out/'nvme.img';shutil.copyfile(a.source_disk,disk)
 install(disk,[('zebra',elf)])
 g=boot(a.iso,disk,a.out,'zebra',a.resolution);t=g['text'];q=g['q']
 def key(k,shift=False):
  if shift:q.cmd('send-key',{'keys':[{'type':'qcode','data':'shift'},{'type':'qcode','data':k}],'hold-time':80})
  else:q.key(k)
 def run(line):
  g['focus'](153);time.sleep(.5)
  for c in line:
   if c in SHIFTED:key(SHIFTED[c],True)
   else:key(PLAIN.get(c,c))
   time.sleep(.05)
  q.key('ret')
 def close(target,task):
  s=len(t());g['focus'](SURFACE[target]);time.sleep(.5);q.key('f11')
  g['wait'](rf'\[app\.private\.retired\] target={target} task={task} ',s,180)
 def api(path,body=None,stream=False):
  req=urllib.request.Request(f'http://127.0.0.1:{FORWARD}{path}',data=None if body is None else json.dumps(body).encode(),headers={'Content-Type':'application/json'})
  with urllib.request.urlopen(req,timeout=600) as r:
   raw=r.read().decode()
  return raw if stream else json.loads(raw)
 report={}
 try:
  g['wait'](r'\[app.private.retired\] target=41 ',0,120)
  # Pull the model over the network into the program's folder.
  s=len(t());run(f'run +net zebra pull http://10.0.2.2:{fport}/{a.model.name} tiny-llama.gguf')
  m=g['wait'](r'\[std\.out\] \[zebra\.pulled\] tiny-llama\.gguf bytes=(\d+)\n',s,900)
  assert int(m[1])==len(model),f'pulled {m[1]} of {len(model)} bytes'
  e=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s,60);close(int(e[1]),int(e[2]))
  # Parse it from sexfs.
  s=len(t());run('run zebra info tiny-llama.gguf')
  m=g['wait'](r'\[std\.out\] GGUF v(\d) \S+ (\d+) tensors \S+ (\d+) metadata keys\n',s,600)
  report['info']=m[0].strip()
  e=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s,60);close(int(e[1]),int(e[2]))
  # Serve it.
  s=len(t());run(f'run +net zebra serve tiny-llama.gguf -c 256 -t 1 --host 0.0.0.0 --port {LISTEN}')
  r=g['wait'](r'\[std\.err\] \[zebra\] read tiny-llama\.gguf: \d+ MiB in ([\d.]+) s\n',s,600);report['read_s']=float(r[1])
  g['wait'](rf'\[std\.err\] \[zebra\] serving tiny-llama on http://0\.0\.0\.0:{LISTEN}/v1',s,600)
  launch=re.findall(r'\[shell\.program\.launch\] target=(\d+) task=(\d+) surface=\d+\n',t()[s:])
  assert launch,'no launch receipt for zebra serve'
  health=None
  for _ in range(120):
   try:health=api('/health');break
   except OSError:time.sleep(1)
  assert health=={'status':'ok'},f'health: {health}'
  models=api('/v1/models');assert [d['id'] for d in models['data']]==['tiny-llama'],models
  body={'prompt':'Once upon a time','max_tokens':8,'temperature':0}
  t0=time.monotonic();c1=api('/v1/completions',body);report['completion_s']=round(time.monotonic()-t0,2)
  c2=api('/v1/completions',body)
  assert c1['choices'][0]['text']==c2['choices'][0]['text'],f'greedy runs differ: {c1} {c2}'
  assert c1['usage']['completion_tokens']>0 and c2['usage']['prompt_tokens_details']['cached_tokens']>0,(c1,c2)
  chat=api('/v1/chat/completions',{'messages':[{'role':'user','content':'hi'}],'max_tokens':6,'temperature':0})
  assert chat['choices'][0]['message']['role']=='assistant' and chat['usage']['completion_tokens']>0,chat
  sse=api('/v1/chat/completions',{'messages':[{'role':'user','content':'hi'}],'max_tokens':4,'temperature':0,'stream':True},stream=True)
  assert sse.rstrip().endswith('data: [DONE]') and sse.count('data: ')>=2,sse[-400:]
  time.sleep(1);q.cmd('screendump',{'filename':str(a.out/'zebra-serve.ppm')})
  # serve never returns: its window closes it.
  close(int(launch[-1][0]),int(launch[-1][1]))
  text=t();assert 'KERNEL PANIC' not in text and '[std.abort]' not in text and 'KERNEL PAGE FAULT' not in text
  report.update(ok=True,model_sha256=digest[:16],text=c1['choices'][0]['text'])
  print(report)
 finally:g['stop']();files.shutdown()
if __name__=='__main__':main()
