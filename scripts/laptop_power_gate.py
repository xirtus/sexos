#!/usr/bin/env python3
"""Laptop power through ACPI: battery, AC, lid, brightness, profiles, power button, thermal trip.

QEMU gets laptop firmware (tests/acpi/laptop_gate_ssdt.asl): an unplugged AC adapter, a
half-full battery drawing 21.5 W, a lid that closes for a moment every 40 reads, a thermal
zone, and a panel with ACPI brightness. The battery's _BST sends the panel the brightness-up
notification once, as a laptop's EC event method does for the Fn key.

Boot 1 checks: the ACPI service finds every device and reports 50%, 2:00 left, 96% health,
on battery; Notify reaches the service (it used to stop the interpreter) and raises the
brightness; the panel shows "50%  2:00 left"; the Shell sees the lid close and open; the
launcher's Power Saver, Brightness Down and Battery Stop at 80% reach the kernel and the firmware; the power
button opens the power dialog instead of cutting power, and Enter on it shuts down cleanly.
An Alienware WMI device (AWCC) is found with its fans, sensors and profiles, its hotkey
event decodes to mic mute, and Power Saver also puts the fans in the firmware's quiet
profile.
Boot 2 (-DTHERMAL_TRIP): the zone passes its critical trip point and the machine shuts
itself down cleanly, Files flushing first.
"""
import argparse,os,re,shutil,subprocess,sys,time
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
from desktop_close_gate import QMP
from quil_workflow_gate import palette_commands,palette_select
ROOT=Path(__file__).resolve().parents[1]
FAIL=r'KERNEL PANIC|KERNEL PAGE FAULT|DOUBLE FAULT|GP FAULT|panicked at|\[sexacpi\.aml\.panic\]|\[acpi\.power\.off\] failed=1'

def ssdt(out,thermal):
 aml=out/('laptop_trip.aml' if thermal else 'laptop.aml')
 subprocess.run(['iasl',*(['-DTHERMAL_TRIP']if thermal else[]),'-p',str(aml.with_suffix('')),str(ROOT/'tests/acpi/laptop_gate_ssdt.asl')],check=True,stdout=subprocess.DEVNULL)
 return aml

def dell_tokens(out):
 """SMBIOS type 0xDA (Dell token table) with the battery charge-mode tokens, for QEMU's -smbios file=."""
 import struct
 toks=[(0x0341,1),(0x0342,1),(0x0343,1),(0x0346,1),(0x0349,0),(0x034A,0),(0xFFFF,0)]
 body=struct.pack('<HBI',0xB2,0xDA,0x20003)+b''.join(struct.pack('<HHH',t,t if t!=0xFFFF else 0,v)for t,v in toks)
 data=bytes([0xDA,4+len(body)])+struct.pack('<H',0xDA00)+body+b'\0\0'
 f=out/'dell_tokens.smbios';f.write_bytes(data);return f

def stick(out):
 f=out/'laptop-stick.img'
 with f.open('wb')as h:h.truncate(4<<20)
 return f

def launch(iso,disk,out,tag,thermal):
 serial=out/f'{tag}-serial.log';debug=out/f'{tag}-debugcon.log';sock=Path('/tmp')/f'sex-laptop-{os.getpid()}-{tag}.sock'
 for f in(serial,debug):f.unlink(missing_ok=True)
 cmd=['qemu-system-x86_64','-M','q35','-cpu','max,+pku,+rdseed','-smp',os.environ.get('SEXOS_GATE_CORES','1'),'-m','512M','-vga','none','-device','VGA,xres=1280,yres=800',
      '-acpitable',f'file={ssdt(out,thermal)}','-smbios','type=1,manufacturer=Alienware,product=Alienware x17 R1,sku=0A69','-smbios',f'file={dell_tokens(out)}','-chardev',f'file,id=sxdbg,path={debug}','-device','isa-debugcon,iobase=0x402,chardev=sxdbg',
      '-device','nec-usb-xhci,id=xhci','-device','usb-tablet,bus=xhci.0','-cdrom',str(iso),
      # A USB stick: its port goes to U3 while the machine sleeps (the tablet's stays up).
      '-drive',f'if=none,id=stick,file={stick(out)},format=raw','-device','usb-storage,bus=xhci.0,drive=stick','-drive',f'if=none,id=nvm,file={disk},format=raw',
      # The SSD sits behind a PCIe root port, as on a laptop: a real link for ASPM.
      '-device','pcie-root-port,id=rp1,chassis=1,slot=1','-device','nvme,serial=sexos01,drive=nvm,bus=rp1',
      '-serial',f'file:{serial}','-qmp',f'unix:{sock},server=on,wait=off','-display','none','-nic','none','-no-reboot']
 proc=subprocess.Popen(cmd,stdout=(out/f'{tag}-qemu.log').open('w'),stderr=subprocess.STDOUT)
 def text():return serial.read_text(errors='replace').replace('\\_SB_.','\\_SB.')if serial.exists()else''
 def wait(pattern,start=0,timeout=240,exited_ok=False):
  d=time.monotonic()+timeout
  while time.monotonic()<d:
   t=text();bad=re.search(FAIL,t)
   if bad:raise RuntimeError(f'{tag}: guest failure {bad[0]}')
   m=re.search(pattern,t[start:])
   if m:return m
   if proc.poll()is not None and not exited_ok:raise RuntimeError(f'{tag}: guest exited early')
   time.sleep(.05)
  raise TimeoutError(f'{tag}: {pattern}')
 d=time.monotonic()+15
 while not sock.exists():
  if time.monotonic()>d:raise TimeoutError('QMP unavailable')
  time.sleep(.05)
 q=QMP(sock)
 def ended(timeout=30):
  try:return proc.wait(timeout)
  except subprocess.TimeoutExpired:raise TimeoutError(f'{tag}: QEMU still running after S5')
 def stop():
  if proc.poll()is None:proc.kill();proc.wait()
  sock.unlink(missing_ok=True)
 def firmware():return debug.read_bytes().decode(errors='replace')if debug.exists()else''
 return dict(q=q,text=text,wait=wait,ended=ended,stop=stop,firmware=firmware)

def desktop(g):
 g['wait'](r'\[shell.app.registered.reply\] target=15 .*committed=1')
 g['wait'](r'\[linen.disk.publish.done\]')

def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',type=Path);p.add_argument('--out',required=True,type=Path);a=p.parse_args()
 a.out.mkdir(parents=True,exist_ok=True);disk=a.out/'nvme.img'
 if a.source_disk:shutil.copyfile(a.source_disk,disk)
 else:
  with disk.open('wb')as f:f.truncate(256*1024*1024)
 commands=palette_commands(ROOT);result={}
 g=launch(a.iso,disk,a.out,'laptop',thermal=False)
 try:
  ready=g['wait'](r'\[sexacpi\.ready\] aml=1 ([^\n]*)\n')[1];result['ready']=ready
  for want in('batteries=1 ','ac=1 ','lids=1 ','backlight=1'):
   if want not in ready:raise RuntimeError(f'inventory: {ready}')
  g['wait'](r'\[sexacpi\.backlight\] path=\\_SB\.PCI0\.GFX0\.DD1F levels=10 current=50')
  # The touchpad: described from _CRS/_DSM/_ADR/FMCN and handed to Input, which holds no
  # Serial IO controller under QEMU.
  if 'i2c_hid=1' not in ready:raise RuntimeError(f'touchpad inventory: {ready}')
  result['touchpad']=g['wait'](r'\[sexacpi\.touchpad\] path=\\_SB\.PCI0\.I2C1\.TPD0 pci=00:15\.1 address=0x2c ten_bit=0 khz=400 hid_register=0x20 gpio=348 counts=82/156/30')[0]
  g['wait'](r'\[sexacpi\.touchpad\.sent\] pci=00:15\.1 status=0x0')
  g['wait'](r'\[sexinput\.touchpad\.found\] pci=00:15\.1 address=0x2c khz=400 hid_register=0x20')
  g['wait'](r'\[sexinput\.touchpad\.absent\] reason=controller_not_leased')
  # Alienware Command Center over WMI: the fan controller and the hotkey event block.
  g['wait'](r'\[sexacpi\.wmi\] path=\\_SB\.AMW0 guid=A70591CE-A997-11DA-B012-B622A1EF5492 name=alienware_wmax id=4158 instances=1 flags=0x2')
  g['wait'](r'\[sexacpi\.wmi\] path=\\_SB\.AMW0 guid=9DBB5994-A997-11DA-B012-B622A1EF5492 name=dell_event id=d000 instances=1 flags=0x8')
  result['awcc']=g['wait'](r'\[sexacpi\.awcc\] path=\\_SB\.AMW0 method=WMAX description=0x04000302 fans=2 sensors=3 profiles=3 current=balanced')[0]
  g['wait'](r'\[sexacpi\.awcc\.fan\] id=0x32 name=cpu rpm=2400 min=0 max=5600')
  g['wait'](r'\[sexacpi\.awcc\.fan\] id=0x33 name=gpu rpm=2100 min=0 max=5900')
  g['wait'](r'\[sexacpi\.awcc\.temp\] id=0x01 name=cpu celsius=41')
  g['wait'](r'\[sexacpi\.awcc\.profile\] id=0xa3 kind=quiet')
  # SMBIOS from the kernel: the machine model, and Dell's token table for charge modes.
  g['wait'](r'\[acpi\.smbios\] version=\d+\.\d+ table=0x[0-9a-f]+ length=\d+ readable=1')
  g['wait'](r'\[sexacpi\.smbios\] vendor=Alienware product=Alienware x17 R1 sku=0A69 bios=[^ ]+ dell_tokens=6 x17r1=1')
  result['charge']=g['wait'](r'\[sexacpi\.charge\.state\] modes=primarily_ac,standard,adaptive,custom mode=standard start=50 end=90')[0]
  g['wait'](r'\[sexacpi\.charge\] path=\\_SB\.DWMI method=WMBC buffer=40 descriptor=1')
  g['wait'](r'\[sexacpi\.vendor\] awcc=1 hotkeys=1 charge=1 asus=0 smbios=\d+')
  g['wait'](r'\[sexacpi\.hotkey\] key=mic_mute code=0x0000 act=1')
  sensors=g['wait'](r'\[sexacpi\.sensors\] battery=50 charging=0 minutes=120 health=96 ac=0 lid=1 temp_dk=3182 crit_dk=3732 brightness=\d+ critical=0')
  # The brightness-up key, as firmware Notify: it used to stop the interpreter.
  g['wait'](r'\[sexacpi\.notify\] path=\\_SB\.PCI0\.GFX0\.DD1F value=0x86 kind=backlight')
  # Since #853 the key goes through Input to Shell's native backlight step (by=desktop);
  # ACPI steps by itself (by=key) only when Input does not take it.
  g['wait'](r'\[sexacpi\.hotkey\.brightness\] up=1 input_status=0')
  g['wait'](r'\[sexacpi\.backlight\.set\] level=60 by=desktop bcm=1 bqc=60')
  g['wait'](r'\[display\.panel\.battery\] text=50%  2:00 left width=\d+')
  # BOOT turned on the link power states both ends offer (QEMU's ports offer L0s).
  aspm=g['wait'](r'\[pci\.aspm\] link=00:[0-9a-f]{2}\.0->01:00\.0 id=1b36:0010 support=l0s before=none after=l0s l12_threshold_us=0 skip=none lnkctl=(\d+)/(\d+)')
  # Read back for the record: QEMU may keep its link-control bits read-only.
  result['aspm_lnkctl']=f'{aspm[1]}/{aspm[2]}'
  g['wait'](r'\[pci\.aspm\.summary\] links=[1-9]\d* changed=[1-9]\d* ltr_enabled=\d+ ltr_already=\d+ ecam_pages=[1-9]\d* fadt_no_aspm=0')
  desktop(g)
  # The lid closes and opens again (the firmware's _LID, read by the service).
  closed=g['wait'](r'\[shell\.lid\] open=0 ',0,180).end()
  # Closing the lid suspends to idle: firmware's LPS0 screen-off and entry, panel dark.
  g['wait'](r'\[shell\.sleep\] enter=1 by=lid ok=1',closed,30)
  g['wait'](r'\[acpi\.sleep\] enter=1 firmware_told=1',closed,30)
  # Idle entries per state are counted (QEMU has no _CST, so all are HLT here).
  usage=g['wait'](r'\[acpi\.idle\.usage\] states=(\d+) entries=\[([1-9]\d*)',closed,30)
  result['idle_usage']=dict(states=int(usage[1]),hlt=int(usage[2]))
  g['wait'](r'\[sexacpi\.sleep\] enter=1 lps0=\\_SB\.PEPD ran=intel:3 intel:5 panel=10',closed,30)
  # Every driver holding a device hears it; the disk flushes before the machine sleeps.
  g['wait'](r'\[pci\.power\.sleep\] asleep=1 drivers_told=[2-9]',closed,30)
  g['wait'](r'\[sexdrive\.sleep\] asleep=1 flush=0x0',closed,30)
  g['wait'](r'\[sexusb\.suspend\] port=\d+ slot=\d+ id=46f4:0001 storage=1 flushed=1 ok=1',closed,30)
  g['wait'](r'\[sexusb\.sleep\] asleep=1 devices=\d+ ports=1',closed,30)
  opened=g['wait'](r'\[shell\.lid\] open=1 ',closed,120).end()
  g['wait'](r'\[shell\.sleep\] enter=0 by=lid ok=1',opened,30)
  g['wait'](r'\[sexacpi\.sleep\] enter=0 lps0=\\_SB\.PEPD ran=intel:6 intel:4 panel=60',opened,30)
  g['wait'](r'\[pci\.power\.sleep\] asleep=0 drivers_told=[2-9]',opened,30)
  g['wait'](r'\[sexdrive\.sleep\] asleep=0 ',opened,30)
  g['wait'](r'\[sexusb\.resume\] port=\d+ ok=1',opened,30)
  g['wait'](r'\[sexusb\.sleep\] asleep=0 devices=\d+ ports=1',opened,30)
  if 'dSWD' not in g['firmware']().replace('B','').replace('P',''):raise RuntimeError(f"LPS0 order: {g['firmware']()!r}")
  def key(code,pattern):s=len(g['text']());g['q'].key(code);return g['wait'](pattern,s,30)
  # Launcher: Power Saver, then Brightness Down.
  s=len(g['text']());palette_select(key,'PowerSaver',commands);g['q'].key('ret')
  g['wait'](r'\[shell\.laptop\.command\] what=profile_saver ok=1',s,30)
  result['profile']=g['wait'](r'\[acpi\.profile\] profile=saver epp=0xc0 ([^\n]*)',s,30)[1]
  # The fans follow: the firmware's quiet profile, read back from the controller.
  g['wait'](r'\[sexacpi\.awcc\.set\] desktop=saver firmware=0xa3 kind=quiet ok=1',s,30)
  g['wait'](r'\[sexacpi\.awcc\.reading\] rpm=cpu:2400 gpu:2100 celsius=cpu:41 gpu:38 front:-1 profile=quiet',s,30)
  s=len(g['text']());palette_select(key,'BrightnessDown',commands);g['q'].key('ret')
  g['wait'](r'\[shell\.laptop\.command\] what=brightness_down ok=1',s,30)
  g['wait'](r'\[sexacpi\.backlight\.set\] level=50 by=desktop bcm=1 bqc=50',s,30)
  g['wait'](r'\[sexacpi\.sensors\] [^\n]*brightness=50 ',s,30)
  # Battery Stop at 80%: Dell custom charging, 70-80%, read back from the tokens.
  s=len(g['text']());palette_select(key,'ChargeLimit',commands);g['q'].key('ret')
  g['wait'](r'\[shell\.laptop\.command\] what=charge_limit_80 ok=1',s,30)
  g['wait'](r'\[sexacpi\.charge\.set\] value=80 mode=custom ok=1',s,30)
  result['charge_limit']=g['wait'](r'\[sexacpi\.charge\.state\] modes=[^ ]+ mode=custom start=70 end=80',s,30)[0]
  fw=g['firmware']()
  if fw.count('B')<2:raise RuntimeError(f'_BCM did not run twice: {fw!r}')
  if fw.count('P')<2:raise RuntimeError(f'touchpad and controller _PS0 did not run: {fw!r}')
  # The power button opens the power dialog; Enter shuts down cleanly.
  s=len(g['text']());g['q'].cmd('system_powerdown')
  g['wait'](r'\[acpi\.power_button\] pressed=1 to_desktop=1',s,30)
  g['wait'](r'\[shell\.power\.dialog\] open=1 selected=Shut Down',s,30)
  if re.search(r'\[acpi\.power\.begin\]',g['text']()[s:]):raise RuntimeError('power button cut power before the dialog')
  g['q'].key('ret')
  g['wait'](r'\[shell\.power\.request\] op=off ok=1',s,30,exited_ok=True)
  g['wait'](r'\[acpi\.power\.off\] s5=0x[0-9a-f]+ entering=1',s,30,exited_ok=True)
  code=g['ended']();result['dialog_off']=code
  if code!=0:raise RuntimeError(f'QEMU exit {code} after S5')
 except Exception:
  print('\n'.join(l for l in g['text']().splitlines() if re.search(r'\[(sexacpi|sexinput\.touchpad|boot\.touchpad|acpi|pci\.(aspm|power)|sex(drive|usb)\.(sleep|suspend|resume)|shell\.(lid|power|laptop|sleep)|display\.panel\.battery)',l)),file=sys.stderr);raise
 finally:g['stop']()
 # Boot 2: a thermal zone past its critical trip point shuts the machine down.
 g=launch(a.iso,disk,a.out,'thermal',thermal=True)
 try:
  crit=g['wait'](r'\[acpi\.power\.critical\] reason=thermal_critical [^\n]*trip_dk=3732',0,300)
  g['wait'](r'\[acpi\.power\.begin\] kind=off by=thermal_critical ',crit.start(),30,exited_ok=True)
  g['wait'](r'\[acpi\.power\.off\] s5=0x[0-9a-f]+ entering=1',crit.start(),60,exited_ok=True)
  code=g['ended']();result['thermal_off']=code
  if code!=0:raise RuntimeError(f'QEMU exit {code} after S5')
 except Exception:
  print('\n'.join(l for l in g['text']().splitlines() if re.search(r'\[(sexacpi|acpi)',l)),file=sys.stderr);raise
 finally:g['stop']()
 print({'ok':True,**result})
if __name__=='__main__':main()
