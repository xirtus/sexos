"""Check a fresh x17 serial capture of run streamtube --native <YouTube URL>."""
import argparse
import re
from pathlib import Path

args = argparse.ArgumentParser(description=__doc__)
args.add_argument("capture", type=Path)
args.add_argument("video_id")
options = args.parse_args()
log = options.capture.read_text(errors="replace").rsplit("[streamtube.ready]", 1)
if len(log) < 2:
    raise SystemExit("Missing Stream Tube launch")
source = "[streamtube.native.source] id=" + options.video_id
if source not in log[1]:
    raise SystemExit("Missing native source selection for requested video")
tail = log[1].split(source, 1)[1]
if not re.search(r"\[streamtube\.native\.pair\] audio=(?!none\b)\S+ hz=[1-9]\d*", tail):
    raise SystemExit("Missing paired native audio decoder")
if not re.search(r"\[streamtube.inline.frame\] w=[1-9]\d* h=[1-9]\d* duration_ms=[1-9]\d*", tail):
    raise SystemExit("Missing decoded frame with a positive duration")
if not re.search(r"\[streamtube\.player\.frame\].*pcm_played=[1-9]\d*", tail):
    raise SystemExit("Missing a presented frame after native audio playback began")
print("Native source, paired audio, decoded picture, and played PCM observed")
