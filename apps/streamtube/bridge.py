#!/usr/bin/env python3
"""YouTube metadata and bounded MP4 cache for the SexOS Stream Tube client."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from functools import lru_cache
from html import unescape
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import tempfile
from threading import Lock, Semaphore
from time import monotonic, sleep
from urllib.error import URLError
from urllib.parse import parse_qs, urlsplit
from urllib.request import Request, urlopen

VIDEO_ID = re.compile(r"[a-zA-Z0-9_-]{11}")
MEDIA_RANGE = re.compile(r"bytes=(\d{0,12})-(\d{0,12})", re.ASCII)
PLAYLIST_ID = re.compile(r"[a-zA-Z0-9_-]{12,80}")
CAPTION_LANG = re.compile(r"[a-zA-Z]{2,3}(?:-[a-zA-Z0-9]{2,10}){0,3}")
MAX_SOURCE_MIB = 96
SEGMENT_SECONDS = 30
MAX_SEGMENTS = 24 * 60 * 60 // SEGMENT_SECONDS
MAX_VIDEO = 128 * 1024 * 1024
MAX_CACHE = 768 * 1024 * 1024
MAX_SUBTITLES = 2 * 1024 * 1024
QUALITIES = (240, 360, 480, 720, 1080)
SPONSOR_CATEGORIES = "sponsor,selfpromo,interaction"
MAX_LIVE_SECONDS = 30 * 60
LIVE_START_BYTES = 96 * 1024
LIVE_READ_WAIT = 6
LIVE_IDLE_SECONDS = 90
WATCH_MAX = 4 * 1024 * 1024
RELATED_LIMIT = 12
WATCH_AGENT = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"


@dataclass(frozen=True)
class Media:
    video_id: str
    quality: int = 360
    audio: bool = False
    skip: bool = False
    segment: int | None = None

    @property
    def filename(self):
        quality = f"-{self.quality}p" if not self.audio and self.quality != 360 else ""
        sponsor = "-sponsorblock" if self.skip else ""
        piece = f"-segment-{self.segment}" if self.segment is not None else ""
        return f"{self.video_id}{quality}{sponsor}{piece}.{'m4a' if self.audio else 'mp4'}"

    @property
    def watch_url(self):
        return f"https://www.youtube.com/watch?v={self.video_id}"

    @property
    def formats(self):
        # Skip known oversized formats before selecting the best resolution.
        # Keep formats without a size estimate eligible for the download guard.
        size = f"[filesize<=?{MAX_SOURCE_MIB}MiB][filesize_approx<=?{MAX_SOURCE_MIB}MiB]"
        if self.segment is not None:
            size = ""
        aac = f"ba[ext=m4a][acodec^=mp4a][protocol=https]{size}"
        if self.audio:
            return f"{aac}/ba[protocol=https]{size}/ba[protocol^=m3u8]{size}"
        avc = f"[height<={self.quality}][vcodec^=avc1]{size}"
        combined = f"b{avc}[ext=mp4][acodec^=mp4a]"
        return (f"bv{avc}[ext=mp4][protocol=https]+{aac}/"
                f"{combined}[protocol=https]/{combined}[protocol^=m3u8]/"
                f"b{avc}[ext=mp4][protocol^=m3u8]/"
                f"bv{avc}[ext=mp4][protocol^=m3u8]+ba[protocol^=m3u8]{size}")


class MediaTooLarge(ValueError):
    pass


class SegmentUnavailable(ValueError):
    pass


@dataclass
class LiveRelay:
    path: Path
    touched: float
    job: object = None

    @property
    def size(self):
        try:
            return self.path.stat().st_size
        except FileNotFoundError:
            return 0


def media_range(header, size):
    match = MEDIA_RANGE.fullmatch(header)
    if not match or not (match[1] or match[2]) or not size:
        return None
    if not match[1]:
        suffix = int(match[2])
        return (max(0, size - suffix), size - 1) if suffix else None
    start = int(match[1])
    end = min(size - 1, int(match[2])) if match[2] else size - 1
    return (start, end) if start <= end else None


def media_for(resource, item, params):
    video_id, dot, extension = item.partition(".")
    if not VIDEO_ID.fullmatch(video_id) or (dot and extension not in ("mp4", "m4a")):
        return None
    quality = params.get("quality", ["360"])[0]
    if quality not in tuple(map(str, QUALITIES)):
        return None
    audio = extension == "m4a" or params.get("audio") == ["1"]
    if resource in ("video", "download") and extension != ("m4a" if audio else "mp4"):
        return None
    segment = None
    if "segment" in params:
        value = params["segment"][0]
        if (resource not in ("prepare", "video") or audio or params.get("live") == ["1"]
                or not re.fullmatch(r"[0-9]{1,4}", value) or int(value) >= MAX_SEGMENTS):
            return None
        segment = int(value)
    return Media(video_id, 360 if audio else int(quality), audio,
                 segment is None and params.get("skip") == ["1"], segment)


def run_ytdlp(*args, timeout=20):
    command = ["yt-dlp", "--ignore-config", "--no-warnings", "--socket-timeout", "10",
               "--retries", "1", *args]
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          start_new_session=True) as process:
        try:
            output, errors = process.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.communicate()
            raise
        if process.returncode:
            raise subprocess.CalledProcessError(process.returncode, command, output, errors)
        return output


def field(value):
    return " ".join(str(value or "").split())[:160]


def video_row(video_id, title, channel, duration, channel_id, live=False, short=False):
    return "\t".join((video_id, field(title), field(channel), str(int(duration)), field(channel_id),
                      "live" if live else "", "short" if short else ""))


@lru_cache(maxsize=80)
def search(mode, query, time_slot):
    if mode == "playlist":
        target = "https://www.youtube.com/playlist?list=" + query
    else:
        target = "ytsearch18:" + query
    result = json.loads(run_ytdlp("--flat-playlist", "--playlist-end", "18",
                                  "--skip-download", "--dump-single-json", "--", target))
    rows = []
    for entry in result.get("entries") or []:
        if not entry or not VIDEO_ID.fullmatch(entry.get("id") or ""):
            continue
        duration = entry.get("duration") or 0
        is_short = entry.get("is_short") is True or any(
            urlsplit(entry.get(key) or "").path.startswith("/shorts/")
            for key in ("url", "webpage_url", "original_url")
        )
        rows.append(video_row(entry["id"], entry.get("title"), entry.get("channel") or entry.get("uploader"),
                              duration, entry.get("channel_id"), entry.get("live_status") == "is_live", is_short))
    return "\n".join(rows).encode()


def nested(node, *path, default=None):
    for key in path:
        if not isinstance(node, dict) or key not in node:
            return default
        node = node[key]
    return node if node is not None else default


def label(node):
    return nested(node, "simpleText") or nested(node, "content") or "".join(
        nested(run, "text", default="") for run in nested(node, "runs", default=[])
    )


def timestamp_seconds(text):
    if not re.fullmatch(r"\d{1,4}(?::\d{2}){1,2}", text):
        return 0
    seconds = 0
    for token in text.split(":"):
        seconds = 60 * seconds + int(token)
    return seconds


def related_card(card):
    if lockup := nested(card, "lockupViewModel"):
        if lockup.get("contentType") != "LOCKUP_CONTENT_TYPE_VIDEO":
            return None
        metadata = nested(lockup, "metadata", "lockupMetadataViewModel", default={})
        entries = nested(metadata, "metadata", "contentMetadataViewModel", "metadataRows", default=[])
        parts = nested(next(iter(entries), {}), "metadataParts", default=[])
        channel = label(nested(next(iter(parts), {}), "text"))
        channel_id = nested(metadata, "image", "decoratedAvatarViewModel", "rendererContext", "commandContext",
                            "onTap", "innertubeCommand", "browseEndpoint", "browseId", default="")
        overlays = nested(lockup, "contentImage", "thumbnailViewModel", "overlays", default=[])
        duration, live = 0, False
        for overlay in overlays:
            for badge in nested(overlay, "thumbnailBottomOverlayViewModel", "badges", default=[]):
                model = nested(badge, "thumbnailBadgeViewModel", default={})
                text = nested(model, "text", default="")
                duration = duration or timestamp_seconds(text)
                live |= "LIVE" in nested(model, "badgeStyle", default="") or text == "LIVE"
        command = nested(lockup, "rendererContext", "commandContext", "onTap", "innertubeCommand", default={})
        path = nested(command, "commandMetadata", "webCommandMetadata", "url", default="")
        return (lockup.get("contentId"), label(metadata.get("title")), channel, duration,
                channel_id, live, path.startswith("/shorts/"))
    renderer = nested(card, "compactVideoRenderer") or nested(card, "videoRenderer")
    if not renderer:
        return None
    byline = renderer.get("shortBylineText") or renderer.get("longBylineText")
    author = next(iter(nested(byline, "runs", default=[])), {})
    channel_id = nested(author, "navigationEndpoint", "browseEndpoint", "browseId", default="")
    overlays = nested(renderer, "thumbnailOverlays", default=[])
    time = next((overlay["thumbnailOverlayTimeStatusRenderer"] for overlay in overlays
                 if "thumbnailOverlayTimeStatusRenderer" in overlay), {})
    path = nested(renderer, "navigationEndpoint", "commandMetadata", "webCommandMetadata", "url", default="")
    return (renderer.get("videoId"), label(renderer.get("title")), label(byline),
            timestamp_seconds(label(renderer.get("lengthText")) or label(time.get("text"))),
            channel_id, time.get("style") == "LIVE", time.get("style") == "SHORTS" or path.startswith("/shorts/"))


def watch_related(video_id):
    request = Request(Media(video_id).watch_url + "&hl=en", headers={"User-Agent": WATCH_AGENT})
    with urlopen(request, timeout=7) as reply:
        data = reply.read(WATCH_MAX + 1)
    if len(data) > WATCH_MAX:
        return b""
    html = data.decode("utf-8", errors="replace")
    script = re.search(r"\bytInitialData\s*=\s*", html)
    if not script:
        return b""
    page, _ = json.JSONDecoder().raw_decode(html, script.end())
    cards = nested(page, "contents", "twoColumnWatchNextResults", "secondaryResults", "secondaryResults",
                   "results", default=[])
    rows = []
    seen = {video_id}
    for card in cards:
        for item in nested(card, "itemSectionRenderer", "contents", default=[card]):
            entry = related_card(item)
            if entry and VIDEO_ID.fullmatch(entry[0] or "") and entry[0] not in seen and entry[1]:
                seen.add(entry[0])
                rows.append(video_row(*entry))
                if len(rows) == RELATED_LIMIT:
                    return "\n".join(rows).encode()
    return "\n".join(rows).encode()


@lru_cache(maxsize=80)
def related(video_id, time_slot):
    try:
        rows = watch_related(video_id)
    except (URLError, OSError, ValueError, TypeError, RecursionError):
        rows = b""
    if rows:
        return rows, "youtube"
    from services import video_details
    details = dict(line.split("\t", 1) for line in video_details(video_id).decode().splitlines() if "\t" in line)
    title, channel = details.get("title", ""), details.get("channel", "")
    query = f"{title[:100]} {channel[:40]}".strip()
    if not query:
        return b"", "search-fallback"
    rows = [row for row in search("search", query, time_slot).splitlines()
            if row.split(b"\t", 1)[0].decode() != video_id]
    return b"\n".join(rows[:RELATED_LIMIT]), "search-fallback"


@lru_cache(maxsize=72)
def thumbnail(video_id):
    with urlopen(f"https://i.ytimg.com/vi/{video_id}/mqdefault.jpg", timeout=7) as reply:
        data = reply.read(40_001)
    if len(data) > 40_000 or not data.startswith(b"\xff\xd8"):
        raise ValueError("Invalid thumbnail")
    return data


@lru_cache(maxsize=24)
def captions(video_id, language, time_slot):
    with tempfile.TemporaryDirectory(prefix="streamtube-captions-") as temp:
        dest = Path(temp) / "caption.%(ext)s"
        run_ytdlp("--no-playlist", "--skip-download", "--write-subs", "--write-auto-subs",
                  "--sub-langs", f"^{language}$", "--sub-format", "vtt/best", "--convert-subs", "srt",
                  "-o", str(dest), "--", Media(video_id).watch_url)
        source = next(Path(temp).glob("caption.*.srt"), None)
        if source is None:
            return b""
        with source.open("rb") as stream:
            data = stream.read(MAX_SUBTITLES + 1)
        if len(data) > MAX_SUBTITLES:
            raise ValueError("Caption track exceeds the response limit")
        return data


def plain_transcript(srt):
    lines = []
    for line in srt.decode("utf-8-sig", errors="replace").splitlines():
        if not line or line.isdecimal() or " --> " in line:
            continue
        line = unescape(re.sub(r"<[^>]{1,80}>", "", line)).strip()
        if line and (not lines or lines[-1] != line):
            lines.append(line)
    return "\n".join(lines).encode()


class Bridge(ThreadingHTTPServer):
    def __init__(self, address, cache, allowed):
        super().__init__(address, Handler)
        self.cache = cache
        self.allowed = {"127.0.0.1", address[0], *allowed}
        self.pool = ThreadPoolExecutor(max_workers=2)
        self.jobs = {}
        self.live_pool = ThreadPoolExecutor(max_workers=2)
        self.live = {}
        self.lookups = Semaphore(4)
        self.lock = Lock()

    def verify_request(self, request, address):
        return address[0] in self.allowed

    def prepare(self, media):
        dest = self.cache / media.filename
        with self.lock:
            if dest.is_file():
                if media.segment is None:
                    dest.touch()
                    return 200, b"Ready"
                try:
                    duration = dest.with_suffix(".duration").read_bytes()
                except FileNotFoundError:
                    dest.unlink()
                else:
                    dest.touch()
                    return 200, duration
            now = monotonic()
            self.jobs = {key: entry for key, entry in self.jobs.items()
                         if not entry[0].done() or now - entry[1] < 30}
            if media in self.jobs:
                job, _ = self.jobs[media]
                if not job.done():
                    return 202, b"Preparing media on the Mac..."
                if error := job.exception():
                    if isinstance(error, SegmentUnavailable):
                        return 416, b"This segment is outside the video duration."
                    if isinstance(error, MediaTooLarge):
                        return 413, b"Prepared media exceeds 128 MiB. Try lower quality or audio only."
                    if isinstance(error, OSError):
                        return 502, b"The Mac bridge could not access its media cache or tools."
                    if isinstance(error, subprocess.TimeoutExpired):
                        return 504, b"The Mac bridge timed out preparing this media."
                    return 502, b"The Mac bridge could not prepare this media. Try lower quality or another video."
                del self.jobs[media]
            if sum(not job.done() for job, _ in self.jobs.values()) >= 4:
                return 503, b"The video bridge is busy. Try again."
            self.jobs[media] = self.pool.submit(self.prepare_file, media, dest), now
            return 202, b"Preparing media on the Mac..."

    def prepare_file(self, media, dest):
        try:
            self.download(media, dest)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            print(f"media preparation failed for {media.filename}: {type(error).__name__}", flush=True)
            raise

    def download(self, media, dest):
        self.cache.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=self.cache) as temp:
            output_pattern = str(Path(temp) / "source.%(ext)s")
            # Keep AAC for Qupid; other extracted audio is converted by FFmpeg.
            kind = ["--match-filter", "!is_live"]
            if not media.audio:
                kind.extend(("--merge-output-format", "mp4"))
            sponsor = ["--sponsorblock-remove", SPONSOR_CATEGORIES] if media.skip else []
            limits = ["--max-filesize", f"{MAX_SOURCE_MIB}M"]
            report = "after_move:filepath"
            if media.segment is not None:
                start = media.segment * SEGMENT_SECONDS
                limits = ["--download-sections", f"*{start}-{start + SEGMENT_SECONDS}",
                          "--downloader-args", f"ffmpeg_o:-fs {MAX_SOURCE_MIB * 1024 * 1024}"]
                report = "after_move:%(filepath)s\t%(duration)j"
            result = run_ytdlp("--no-playlist", "--no-progress", *limits,
                               "-f", media.formats, *kind, *sponsor,
                               "--print", report, "--no-simulate",
                               "-o", output_pattern, "--", media.watch_url, timeout=95)
            paths = result.decode().strip().splitlines()
            if not paths:
                raise ValueError("Media extraction returned no file")
            duration = None
            if media.segment is not None:
                path, _, source_duration = paths[-1].rpartition("\t")
                seconds = json.loads(source_duration)
                if not isinstance(seconds, (int, float)) or not start < seconds <= MAX_SEGMENTS * SEGMENT_SECONDS:
                    raise SegmentUnavailable("Segment offset is outside the video")
                duration = str(round(seconds * 1000))
            else:
                path = paths[-1]
            source = Path(path)
            ready = Path(temp) / ("ready.m4a" if media.audio else "ready.mp4")
            tracks = ["-map", "0:a:0"] if media.audio else ["-map", "0:v:0", "-map", "0:a:0"]
            codec = ["-c", "copy"] if media.audio else ["-c:v", "copy", "-c:a", "aac", "-b:a", "128k"]
            if media.audio and source.suffix != ".m4a":
                codec = ["-c:a", "aac", "-b:a", "128k"]
            subprocess.run(
                ["ffmpeg", "-nostdin", "-v", "error", "-i", str(source), *tracks,
                 *codec, "-movflags", "+faststart", str(ready)],
                check=True, capture_output=True, timeout=20,
            )
            size = ready.stat().st_size
            if size > MAX_VIDEO:
                raise MediaTooLarge("Prepared media exceeds cache object limit")
            if not size:
                raise ValueError("Media preparation returned an empty file")
            with self.lock:
                videos = sorted((path for path in self.cache.iterdir()
                                 if path.suffix in (".mp4", ".m4a") and path.is_file()),
                                key=lambda path: path.stat().st_mtime)
                total = sum(path.stat().st_size for path in videos) + ready.stat().st_size
                for path in videos:
                    if total <= MAX_CACHE:
                        break
                    total -= path.stat().st_size
                    path.unlink()
                    path.with_suffix(".duration").unlink(missing_ok=True)
                if duration is not None:
                    marker = Path(temp) / "duration"
                    marker.write_text(duration, encoding="ascii")
                    marker.rename(dest.with_suffix(".duration"))
                ready.rename(dest)
                print(f"ready {media.filename} {dest.stat().st_size} bytes", flush=True)

    def prepare_live(self, media):
        self.cache.mkdir(parents=True, exist_ok=True)
        with self.lock:
            now = monotonic()
            for key, relay in list(self.live.items()):
                if relay.job.done() and now - relay.touched > 30:
                    relay.path.unlink(missing_ok=True)
                    del self.live[key]
            relay = self.live.get(media)
            if relay is None:
                if sum(not relay.job.done() for relay in self.live.values()) >= 2:
                    return 503, b"Both live playback slots are busy."
                with tempfile.NamedTemporaryFile(dir=self.cache, prefix="live-", suffix=".part", delete=False) as file:
                    relay = LiveRelay(Path(file.name), now)
                relay.job = self.live_pool.submit(self.relay_live, media, relay)
                self.live[media] = relay
            relay.touched = now
            if relay.size >= LIVE_START_BYTES:
                return 200, b"Ready"
            if relay.job.done():
                return 502, b"The live broadcast is unavailable."
            return 202, b"Buffering the live broadcast..."

    def relay_live(self, media, relay):
        quality = min(media.quality, 720)
        hls = "[protocol^=m3u8]"
        selector = f"ba{hls}" if media.audio else (
            f"b{hls}[height<={quality}][vcodec^=avc1]/"
            f"bv{hls}[height<={quality}][vcodec^=avc1]+ba{hls}/b{hls}[height<={quality}]"
        )
        metadata = json.loads(run_ytdlp("--no-playlist", "--skip-download", "--dump-json",
                                       "-f", selector, "--", media.watch_url))
        sources = [urlsplit(part.get("url") or "") for part in (metadata.get("requested_formats") or [metadata])]
        if not metadata.get("is_live") or any(
            url.scheme != "https" or not (url.hostname or "").endswith(".googlevideo.com") for url in sources
        ):
            raise ValueError("Expected a YouTube live manifest")
        inputs = [arg for url in sources for arg in ("-rw_timeout", "10000000", "-i", url.geturl())]
        tracks = ["-map", "0:a:0"] if media.audio else ["-map", "0:v:0", "-map", f"{len(sources) - 1}:a:0"]
        video = [] if media.audio else ["-c:v", "libvpx", "-deadline", "realtime", "-cpu-used", "8",
                                       "-vf", f"scale=-2:'min(ih,{quality})'", "-b:v", "650k", "-g", "30"]
        args = ["ffmpeg", "-nostdin", "-loglevel", "error", "-y", *inputs,
                *tracks, *video, "-c:a", "libopus", "-b:a", "80k", "-threads", "4",
                "-t", str(MAX_LIVE_SECONDS), "-fs", str(MAX_VIDEO), "-f", "webm", "-live", "1",
                "-cluster_time_limit", "900", "-flush_packets", "1", str(relay.path)]
        with subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as process:
            while process.poll() is None:
                if monotonic() - relay.touched > LIVE_IDLE_SECONDS:
                    process.terminate()
                    try:
                        process.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        process.kill()
                    break
                sleep(1)


class Handler(BaseHTTPRequestHandler):
    def respond(self, status, body, content_type="text/plain; charset=utf-8", headers=()):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        url = urlsplit(self.path)
        params = parse_qs(url.query)
        resource, _, item = url.path.removeprefix("/").partition("/")
        try:
            if resource == "search":
                query = params.get("q", [""])[0].strip()
                playlist = params.get("list", [""])[0]
                if not (PLAYLIST_ID.fullmatch(playlist) or 0 < len(query) <= 150):
                    return self.respond(400, b"Enter a search or YouTube playlist.")
                if not self.server.lookups.acquire(blocking=False):
                    return self.respond(503, b"Search is busy. Try again.")
                try:
                    mode, term = ("playlist", playlist) if PLAYLIST_ID.fullmatch(playlist) else ("search", query)
                    body = search(mode, term, int(monotonic() // 300))
                finally:
                    self.server.lookups.release()
                return self.respond(200, body)
            if resource == "thumb" and VIDEO_ID.fullmatch(item):
                if params.get("dearrow") == ["1"]:
                    from services import dearrow_thumbnail
                    alternate = dearrow_thumbnail(item)
                    if alternate is not None:
                        return self.respond(200, *alternate)
                return self.respond(200, thumbnail(item), "image/jpeg")
            if resource == "metadata" and VIDEO_ID.fullmatch(item):
                from services import video_metadata
                return self.respond(200, video_metadata(item, segments=params.get("segments") == ["1"],
                                    dearrow=params.get("dearrow") != ["0"], dislikes=params.get("dislikes") != ["0"]))
            if resource == "channel" and re.fullmatch(r"UC[a-zA-Z0-9_-]{22}", item):
                from services import channel_feed
                return self.respond(200, channel_feed(item))
            if resource == "related" and VIDEO_ID.fullmatch(item):
                if not self.server.lookups.acquire(blocking=False):
                    return self.respond(503, b"Lookup is busy. Try again.")
                try:
                    body, source = related(item, int(monotonic() // 300))
                finally:
                    self.server.lookups.release()
                return self.respond(200, body, headers=(("X-Stream-Tube-Recommendations", source),))
            if resource == "chat" and VIDEO_ID.fullmatch(item):
                mode = params.get("mode", ["top"])[0]
                if mode not in ("top", "all"):
                    return self.respond(400, b"Invalid live chat mode.")
                from services import live_chat
                return self.respond(200, live_chat(item, mode=mode))
            if resource == "details" and VIDEO_ID.fullmatch(item):
                from services import video_details
                comments = params.get("comments", [""])[0]
                if comments not in ("", "top", "new"):
                    return self.respond(400, b"Invalid comments sort.")
                if not self.server.lookups.acquire(blocking=False):
                    return self.respond(503, b"Lookup is busy. Try again.")
                try:
                    return self.respond(200, video_details(item, comment_sort=comments))
                finally:
                    self.server.lookups.release()
            if resource == "suggest":
                from services import suggestions
                query = params.get("q", [""])[0].strip()
                if not 0 < len(query) <= 150:
                    return self.respond(400, b"Enter a search query.")
                return self.respond(200, suggestions(query))
            if resource in ("captions", "transcript"):
                suffix = ".srt" if resource == "captions" else ".txt"
                video_id = item.removesuffix(suffix)
                language = params.get("lang", ["en"])[0]
                if not item.endswith(suffix) or not VIDEO_ID.fullmatch(video_id) or not CAPTION_LANG.fullmatch(language):
                    return self.respond(400, b"Invalid caption request.")
                if not self.server.lookups.acquire(blocking=False):
                    return self.respond(503, b"Lookup is busy. Try again.")
                try:
                    data = captions(video_id, language, int(monotonic() // 1200))
                finally:
                    self.server.lookups.release()
                if not data:
                    return self.respond(404, b"No caption track for this language.")
                return self.respond(200, data if resource == "captions" else plain_transcript(data))
            if resource in ("prepare", "video", "download", "live"):
                media = media_for(resource, item.removesuffix(".webm") if resource == "live" else item, params)
                if media is None:
                    return self.respond(400, b"Invalid media request.")
                if resource == "prepare":
                    if params.get("live") == ["1"]:
                        return self.respond(*self.server.prepare_live(media))
                    return self.respond(*self.server.prepare(media))
                if resource == "live":
                    return self.serve_live(media)
                return self.serve_video(media, resource == "download")
            self.respond(404, b"Unknown Stream Tube route.")
        except (BrokenPipeError, ConnectionResetError):
            pass
        except (URLError, ValueError, OSError, subprocess.SubprocessError):
            self.respond(502, b"YouTube lookup failed. Try again.")

    def serve_live(self, media):
        with self.server.lock:
            relay = self.server.live.get(media)
            if relay is None or not relay.size:
                return self.respond(404, b"Prepare this live broadcast first.")
            relay.touched = monotonic()
        content_type = "audio/webm" if media.audio else "video/webm"
        if self.command == "HEAD":
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Accept-Ranges", "bytes")
            if relay.job.done():
                self.send_header("Content-Length", str(relay.size))
            self.end_headers()
            return
        request = self.headers.get("Range")
        if not request:
            return self.respond(400, b"Request a live byte range.")
        match = MEDIA_RANGE.fullmatch(request)
        if not match or not match[1]:
            return self.range_error(relay.size)
        start = int(match[1])
        end = min(start + 256 * 1024 - 1, int(match[2])) if match[2] else start + 256 * 1024 - 1
        if end < start or start >= MAX_VIDEO:
            return self.range_error(relay.size)
        deadline = monotonic() + LIVE_READ_WAIT
        while relay.size <= end and not relay.job.done() and monotonic() < deadline:
            sleep(0.1)
        size = relay.size
        if start >= size:
            if relay.job.done():
                return self.range_error(size)
            return self.respond(503, b"Waiting for the live broadcast.")
        end = min(end, size - 1)
        with relay.path.open("rb") as stream:
            self.send_response(206)
            self.send_header("Content-Type", content_type)
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Content-Length", str(end - start + 1))
            self.send_header("Content-Range", f"bytes {start}-{end}/{size if relay.job.done() else '*'}")
            self.end_headers()
            stream.seek(start)
            self.wfile.write(stream.read(end - start + 1))

    def serve_video(self, media, attachment):
        path = self.server.cache / media.filename
        try:
            stream = path.open("rb")
        except FileNotFoundError:
            return self.respond(404, b"Prepare this video first.")
        with stream:
            size = stream.seek(0, 2)
            start, end = 0, size - 1
            request = self.headers.get("Range")
            if request:
                span = media_range(request, size)
                if span is None:
                    return self.range_error(size)
                start, end = span
            self.send_response(206 if request else 200)
            self.send_header("Content-Type", "audio/mp4" if media.audio else "video/mp4")
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Content-Length", str(end - start + 1))
            if attachment:
                self.send_header("Content-Disposition", f'attachment; filename="{media.filename}"')
            if request:
                self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
            self.end_headers()
            if self.command == "HEAD":
                return
            stream.seek(start)
            remaining = end - start + 1
            while remaining:
                chunk = stream.read(min(remaining, 256 * 1024))
                if not chunk:
                    break
                self.wfile.write(chunk)
                remaining -= len(chunk)

    def range_error(self, size):
        self.send_response(416)
        self.send_header("Content-Range", f"bytes */{size}")
        self.send_header("Content-Length", "0")
        self.end_headers()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", default="127.0.0.1")
    parser.add_argument("--port", default=8797, type=int)
    parser.add_argument("--allow", action="append", default=[])
    parser.add_argument("--cache", required=True, type=Path)
    args = parser.parse_args()
    for program in ("yt-dlp", "ffmpeg"):
        if not shutil.which(program):
            parser.error(f"{program} is required")
    args.cache.mkdir(parents=True, exist_ok=True)
    with Bridge((args.bind, args.port), args.cache, args.allow) as server:
        print(f"Stream Tube bridge listening on {args.bind}:{args.port}", flush=True)
        server.serve_forever()
