#!/usr/bin/env python3
"""Type-to-search in the one launcher on a booted desktop: Super opens Spotlight,
typed letters rank the app tiles and list Voyeur's other results, Backspace edits
the search, Esc closes, Enter opens the best match. Screens are saved for review."""
import argparse,re,shutil,time
from pathlib import Path
from quil_autosave_gate import boot
SEARCH=r'\[shell.spotlight.search\] query={} tiles=(\d+) top=(\S+) results=(\d+) first=([^\n]*)'
def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path);p.add_argument('--out',required=True,type=Path);p.add_argument('--resolution',default='1280x800');a=p.parse_args()
 a.out.mkdir(parents=True,exist_ok=True);disk=a.out/'nvme.img';shutil.copyfile(a.source_disk,disk)
 g=boot(a.iso,disk,a.out,'search',a.resolution);t=g['text'];q=g['q']
 def send(down,keys):q.cmd('input-send-event',{'events':[{'type':'key','data':{'down':down,'key':{'type':'qcode','data':k}}}for k in keys]});time.sleep(.08)
 def tap(k):send(True,[k]);send(False,[k])
 def typed(keys,query):
  s=len(t())
  for k in keys:tap(k)
  m=g['wait'](SEARCH.format(re.escape(query)),s,30)
  return int(m[1]),m[2].strip()
 def shot(name):time.sleep(1.5);q.cmd('screendump',{'filename':str(a.out/f'{name}.ppm')});time.sleep(.5)
 results={}
 try:
  g['wait'](r'\[app.private.retired\] target=41 ',0,120);time.sleep(3)
  def opened():
   s=len(t());tap('meta_l');g['wait'](r'\[shell.spotlight\] open=1',s,30);time.sleep(1)
  opened()
  assert '[shell.palette.open]' not in t(),'Super showed the old text palette'
  n,top=typed(['w','e','b'],'web');assert top=='kaleidoscope',(n,top);results['web']=(n,top)
  shot('01-search-web')
  for _ in range(3):tap('backspace')
  n,top=typed(['t','e','r','m'],'term');assert top=='spindle',(n,top);results['term']=(n,top)
  n,top=typed(['q','q'],'termqq');assert n==0,(n,top)
  shot('02-no-match')
  # Esc closes the launcher.
  s=len(t());tap('esc');g['wait'](r'\[shell.spotlight\] open=0 reason=escape',s,30)
  # Super+Shift+D is the same launcher.
  s=len(t())
  for k in ['meta_l','shift','d']:send(True,[k])
  for k in ['d','shift','meta_l']:send(False,[k])
  g['wait'](r'\[shell.spotlight\] open=1',s,30);time.sleep(1)
  # Old palette commands are tiles too: Restart is found, not run.
  n,top=typed(['r','e','s','t','a','r','t'],'restart');assert top=='do-restart',(n,top);results['restart']=(n,top)
  for _ in range(7):tap('backspace')
  n,top=typed(['q','u','i'],'qui');assert top=='quil',(n,top)
  s=len(t());tap('ret');g['wait'](r'\[shell.spotlight\] open=0 reason=enter',s,30);results['enter']='quil'
  assert 'KERNEL PANIC' not in t()
  print({'ok':True,**{k:str(v) for k,v in results.items()}})
 finally:g['stop']()
if __name__=='__main__':main()
