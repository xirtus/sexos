"""Screenshots for the Qupid gates: dump until the accent shows or the screen settles."""
import collections,time
from PIL import Image

ACCENT=(0xDB,0x4A,0x7E)

def accent_px(img,tol=8):
    px=img.load();r0,g0,b0=ACCENT
    return sum(1 for y in range(img.height) for x in range(img.width)
               if abs(px[x,y][0]-r0)<tol and abs(px[x,y][1]-g0)<tol and abs(px[x,y][2]-b0)<tol)

def zoom(q,wait=.8):
    """Alt+F10: the focused window is maximized, as the subtitles gate shows it (Super+F is a full-screen Space now)."""
    q.cmd('send-key',{'keys':[{'type':'qcode','data':'alt'},{'type':'qcode','data':'f10'}],'hold-time':80});time.sleep(wait)

def accent_shot(q,out,name,want,tries=12):
    """Dumps the screen up to `tries` times, 0.5 s apart, until at least `want`
    accent pixels show or two dumps match. Saves name.png; returns (count, notes)."""
    path=out/f'{name}.ppm';last=None;count=0
    for _ in range(tries):
        q.cmd('screendump',{'filename':str(path)});time.sleep(.5)
        img=Image.open(path).convert('RGB');count=accent_px(img)
        if count>=want:break
        raw=img.tobytes()
        if raw==last:break
        last=raw
    img.save(out/f'{name}.png')
    top=collections.Counter(img.getdata()).most_common(6)
    return count,f'near_accent={accent_px(img,40)} size={img.size} top_colors={[("#%02x%02x%02x"%c,n) for c,n in top]}'

def player_trace(text,limit=60):
    """The player's own records from a serial log, for a failing gate's output."""
    import re
    rows=[l for l in text.splitlines() if re.search(r'\[(qupid|play)\.',l) and not l.startswith('[play.frame]')]
    return '\n'.join(rows[-limit:])
