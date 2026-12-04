"""Read-only public-player range oracle; never prints signed media URLs."""
import argparse
import json
import urllib.request


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("video_id")
options = parser.parse_args()
version = "0.147.945"
user_agent = (
    "com.google.ios.youtubeproducer/0.147.945 "
    "(iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
)
client = {
    "clientName": "IOS_PRODUCER",
    "clientVersion": version,
    "deviceMake": "Apple",
    "deviceModel": "iPhone16,2",
    "osName": "iPhone",
    "osVersion": "18.3.2.22D82",
}
body = json.dumps({"context": {"client": client}, "videoId": options.video_id}).encode()
request = urllib.request.Request(
    "https://www.youtube.com/youtubei/v1/player?prettyPrint=false",
    data=body,
    headers={
        "Content-Type": "application/json",
        "User-Agent": user_agent,
        "X-YouTube-Client-Name": "92",
        "X-YouTube-Client-Version": version,
    },
)
with urllib.request.urlopen(request, timeout=20) as reply:
    player = json.load(reply)
if player.get("playabilityStatus", {}).get("status") != "OK":
    raise SystemExit("Public player request was not playable")
formats = player.get("streamingData", {}).get("adaptiveFormats", [])
audio = next((item for item in formats if item.get("itag") == 140 and item.get("url")), None)
video = max(
    (
        item for item in formats
        if 0 < item.get("height", 0) <= 720
        and item.get("mimeType", "").startswith("video/mp4;")
        and "avc1." in item.get("mimeType", "")
        and item.get("url")
    ),
    key=lambda item: item["height"],
    default=None,
)
if not audio or not video:
    raise SystemExit("Missing direct AAC/H.264 public formats")
for kind, item in (("audio", audio), ("video", video)):
    for offset in (0, 1_048_576):
        end = offset + 262_144 - 1
        read = urllib.request.Request(
            item["url"], headers={"Range": f"bytes={offset}-{end}"}
        )
        with urllib.request.urlopen(read, timeout=20) as reply:
            data = reply.read()
            content_range = reply.headers.get("Content-Range", "")
            if reply.status != 206 or not content_range.startswith(
                f"bytes {offset}-{end}/"
            ) or len(data) != 262_144:
                raise SystemExit(f"{kind} range {offset} failed validation")
            print(f"{kind} itag={item['itag']} offset={offset} status=206 bytes={len(data)}")
