#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Add compact anonymous watch documents to the SexOS Stream Tube media companion."""
import argparse
from collections import Counter
from dataclasses import dataclass
from functools import lru_cache
from http import HTTPStatus
import json
from pathlib import Path
import re
import sys
from time import monotonic
from urllib.parse import parse_qs, urlsplit
from urllib.request import Request, urlopen

WATCH_ID = re.compile(r"/watch/([A-Za-z0-9_-]{11})\.html")
MAX_HTML = 4 * 1024 * 1024


def assignment(html, key):
    match = re.search(r"\bvar\s+" + key + r"\s*=\s*", html)
    if not match:
        return {}
    return json.JSONDecoder().raw_decode(html, match.end())[0]


def compact_document(html, video_id):
    player = assignment(html, "ytInitialPlayerResponse")
    details = player.get("videoDetails", {})
    if details.get("videoId") != video_id or not details.get("title"):
        raise ValueError("Watch response has no matching public video")
    fields = ("videoId", "title", "author", "channelId", "shortDescription", "thumbnail",
              "viewCount", "lengthSeconds", "isLive", "isLiveContent")
    projected = {"videoDetails": {k: details[k] for k in fields if k in details}}
    micro = player.get("microformat", {}).get("playerMicroformatRenderer", {})
    projected["microformat"] = {"playerMicroformatRenderer": {
        k: micro[k] for k in ("liveBroadcastDetails", "ownerChannelName") if k in micro}}
    if "captions" in player:
        projected["captions"] = player["captions"]

    page = assignment(html, "ytInitialData")
    secondary = page.get("contents", {}).get("twoColumnWatchNextResults", {}).get("secondaryResults", {})
    source = secondary.get("secondaryResults", secondary).get("results", [])
    cards = []
    for group in source:
        for entry in group.get("itemSectionRenderer", {}).get("contents", [group]):
            if "compactVideoRenderer" in entry:
                card = entry["compactVideoRenderer"]
                cards.append({"compactVideoRenderer": {k: card[k] for k in
                              ("videoId", "title", "shortBylineText", "longBylineText", "thumbnail") if k in card}})
            elif "lockupViewModel" in entry:
                card = entry["lockupViewModel"]
                if card.get("contentType") != "LOCKUP_CONTENT_TYPE_VIDEO":
                    continue
                meta = card.get("metadata", {}).get("lockupMetadataViewModel", {})
                rows = meta.get("metadata", {}).get("contentMetadataViewModel", {}).get("metadataRows", [])
                parts = rows[0].get("metadataParts", []) if rows else []
                image = card.get("contentImage", {}).get("thumbnailViewModel", {}).get("image", {})
                cards.append({"compactVideoRenderer": {"videoId": card.get("contentId"),
                              "title": meta.get("title"), "shortBylineText": parts[0].get("text", {}) if parts else {},
                              "thumbnail": {"thumbnails": image.get("sources", [])}}})
            if len(cards) == 24:
                break
        if len(cards) == 24:
            break
    initial = {"currentVideoEndpoint": {"watchEndpoint": {"videoId": video_id}},
               "contents": {"twoColumnWatchNextResults": {"secondaryResults": {"results": cards}}}}

    def script(key, value):
        data = json.dumps(value, ensure_ascii=False, separators=(",", ":")).replace("<", "\\u003c")
        return f'<script type="application/json" id="{key}">{data}</script>'

    return (script("yt-initial-player-response", projected) + script("yt-initial-data", initial)).encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--streamtube", type=Path, required=True, help="SexOS apps/streamtube directory")
    parser.add_argument("--bind", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8799)
    parser.add_argument("--allow", action="append", default=[])
    parser.add_argument("--cache", type=Path, required=True)
    args = parser.parse_args()
    sys.path.insert(0, str(args.streamtube.resolve()))
    import bridge

    @lru_cache(maxsize=24)
    def load(video_id, time_slot):
        request = Request(f"https://www.youtube.com/watch?v={video_id}&hl=en",
                          headers={"User-Agent": bridge.WATCH_AGENT, "Accept-Language": "en"})
        with urlopen(request, timeout=10) as response:
            raw = response.read(MAX_HTML + 1)
        if len(raw) > MAX_HTML:
            raise ValueError("Oversized watch page")
        return compact_document(raw.decode("utf-8"), video_id)

    @dataclass(frozen=True, kw_only=True)
    class LiveSession(bridge.Media):
        viewer: str
        sid: str

    class Companion(bridge.Bridge):
        def __init__(self, *args):
            super().__init__(*args)
            self.range_readers = Counter()

        def prepare_session(self, session):
            status, body = self.prepare_live(session)
            if status == 503:
                with self.lock:
                    now = monotonic()
                    for key, relay in self.live.items():
                        if (isinstance(key, LiveSession) and not self.range_readers[key]
                                and now - relay.touched > 20 and not relay.job.done()):
                            # Wake the existing worker's idle cutoff; it owns subprocess cleanup.
                            relay.touched = now - bridge.LIVE_IDLE_SECONDS - 1
            return status, body

    class Handler(bridge.Handler):
        def do_GET(self):
            url = urlsplit(self.path)
            resource, _, item = url.path.removeprefix("/").partition("/")
            if resource in ("prepare", "live"):
                try:
                    params = parse_qs(url.query, keep_blank_values=True, max_num_fields=12)
                except ValueError:
                    return self.respond(400, b"Invalid media request.")
                if "sid" in params:
                    sid = params["sid"]
                    if (len(sid) != 1 or not re.fullmatch(r"[0-9a-f]{32}", sid[0])
                            or params.get("live") != ["1"]):
                        return self.respond(400, b"Invalid live session.")
                    if resource == "live":
                        if not item.endswith(".webm"):
                            return self.respond(400, b"Expected WebM.")
                        item = item.removesuffix(".webm")
                    if not bridge.VIDEO_ID.fullmatch(item):
                        return self.respond(400, b"Invalid video ID.")
                    media = bridge.media_for(resource, item, params)
                    if media is None:
                        return self.respond(400, b"Invalid media request.")
                    session = LiveSession(media.video_id, media.quality, media.audio, media.skip,
                                          viewer=self.client_address[0], sid=sid[0])
                    if resource == "live":
                        with self.server.lock:
                            self.server.range_readers[session] += 1
                        try:
                            return self.serve_live(session)
                        finally:
                            with self.server.lock:
                                self.server.range_readers[session] -= 1
                                if not self.server.range_readers[session]:
                                    del self.server.range_readers[session]
                    if self.command != "GET":
                        return self.respond(405, b"Use GET to start a live session.")
                    return self.respond(*self.server.prepare_session(session))
            match = WATCH_ID.fullmatch(url.path)
            if not match:
                return super().do_GET()
            if not self.server.lookups.acquire(blocking=False):
                return self.respond(HTTPStatus.SERVICE_UNAVAILABLE, b"Busy")
            try:
                body = load(match[1], int(monotonic() // 60))
                return self.respond(200, body, "text/html; charset=utf-8")
            except (ValueError, OSError, RecursionError):
                return self.respond(HTTPStatus.BAD_GATEWAY, b"Public watch data unavailable")
            finally:
                self.server.lookups.release()

    args.cache.mkdir(parents=True, exist_ok=True)
    with Companion((args.bind, args.port), args.cache, args.allow) as server:
        server.RequestHandlerClass = Handler
        server.serve_forever()


if __name__ == "__main__":
    main()
