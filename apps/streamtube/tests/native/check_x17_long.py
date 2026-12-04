"""Require sustained bridge-free YouTube picture and sound on an x17 boot log."""
import argparse
import re
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("capture", type=Path)
parser.add_argument("video_id")
options = parser.parse_args()
log = options.capture.read_text(errors="replace")
source = f"[streamtube.native.source] id={options.video_id}"
if source not in log:
    raise SystemExit("Missing native source selection")
tail = log.rsplit(source, 1)[1]
if "[streamtube.native.fail]" in tail:
    raise SystemExit("Native media failed after source selection")
if not re.search(r"\[streamtube\.native\.pair\] audio=(?!none\b)\S+ hz=[1-9]\d*", tail):
    raise SystemExit("Missing paired AAC audio")
for track in ("audio", "video"):
    if not re.search(
        rf"\[streamtube\.media\.range\] track={track} status=206 offset=1048576 bytes=262144 total=[1-9]\d*",
        tail,
    ):
        raise SystemExit(f"Missing proven 1 MiB {track} range")
frames = [
    (int(ms), int(pcm))
    for ms, pcm in re.findall(
        r"\[streamtube\.player\.frame\] n=\d+ ms=(\d+) pcm_played=(\d+)", tail
    )
]
played = [ms for ms, pcm in frames if pcm > 0]
if not played or max(played) < 60_000:
    raise SystemExit("Picture and PCM did not continue for 60 seconds")
print("Native video and AAC ranges passed 1 MiB; picture and PCM reached 60 seconds")
