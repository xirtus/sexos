"""Read-only public data sources for Stream Tube's SexOS relay.

Used services: https://sponsor.ajay.app, https://dearrow.ajay.app and
https://returnyoutubedislike.com. SponsorBlock and DeArrow receive a four-digit
hash prefix, as in the upstream Apple Silicon branch.
"""
from collections import OrderedDict
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from functools import lru_cache
from hashlib import sha256
import json
import math
import re
import subprocess
from threading import Lock
from time import monotonic
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen
import xml.etree.ElementTree as ET

VIDEO_ID = re.compile(r"[A-Za-z0-9_-]{11}")
CHANNEL_ID = re.compile(r"UC[A-Za-z0-9_-]{22}")
SB_CATEGORIES = frozenset({
    "sponsor", "selfpromo", "interaction", "intro", "outro", "preview",
    "hook", "music_offtopic", "filler", "poi_highlight", "exclusive_access",
})
DEFAULT_SKIP = ("sponsor", "selfpromo", "interaction")
MAX_RESPONSE = 256 * 1024
BACKOFF = {}
BACKOFF_LOCK = Lock()
ATOM = {
    "atom": "http://www.w3.org/2005/Atom",
    "yt": "http://www.youtube.com/xml/schemas/2015",
}


@dataclass(frozen=True)
class Segment:
    start: float
    end: float
    category: str
    id: str


def _field(value):
    if not isinstance(value, str):
        return ""
    return " ".join(value.split())[:320]


def _bucket():
    return int(monotonic() // 300)


def _get(url, service, mime):
    with BACKOFF_LOCK:
        if monotonic() < BACKOFF.get(service, 0):
            return None
    try:
        request = Request(url, headers={"Accept": mime, "User-Agent": "StreamTube-SexOS/0.1"})
        with urlopen(request, timeout=3) as reply:
            body = reply.read(MAX_RESPONSE + 1)
        return body if len(body) <= MAX_RESPONSE else None
    except HTTPError as error:
        if error.code == 429:
            try:
                delay = int(error.headers.get("Retry-After", "60"))
            except ValueError:
                delay = 60
            with BACKOFF_LOCK:
                BACKOFF[service] = monotonic() + min(3600, max(60, delay))
        return None
    except (URLError, OSError):
        return None


def _json(url, service):
    body = _get(url, service, "application/json")
    if body is None:
        return None
    try:
        return json.loads(body)
    except (ValueError, RecursionError):
        return None


def _prefix(video_id):
    return sha256(video_id.encode("ascii")).hexdigest()[:4]


def _time(value):
    if type(value) in (int, float) and 0 <= value <= 86_400 and math.isfinite(value):
        return float(value)
    return None


def _normalize_segments(data, video_id, categories):
    if not isinstance(data, list):
        return ()
    segments = set()
    for match in data:
        if not isinstance(match, dict) or match.get("videoID") != video_id:
            continue
        entries = match.get("segments")
        if not isinstance(entries, list):
            continue
        for row in entries[:128]:
            if not isinstance(row, dict) or row.get("actionType", "skip") != "skip":
                continue
            category, uuid, interval = (row.get(name) for name in ("category", "UUID", "segment"))
            if category not in categories or not isinstance(interval, list) or len(interval) != 2:
                continue
            start, end = map(_time, interval)
            if start is not None and end is not None and start < end:
                segments.add(Segment(start, end, category, _field(uuid)))
    return tuple(sorted(segments, key=lambda row: (row.start, row.end, row.category, row.id)))


@lru_cache(maxsize=192)
def _sponsor_cached(video_id, categories, time_slot):
    params = urlencode({"categories": json.dumps(categories), "actionType": "skip"})
    data = _json(f"https://sponsor.ajay.app/api/skipSegments/{_prefix(video_id)}?{params}",
                 "SponsorBlock")
    return _normalize_segments(data, video_id, categories)


def sponsor_segments(video_id, categories=DEFAULT_SKIP):
    """Return sorted, validated skip intervals in seconds for this exact video."""
    allowed = tuple(sorted({category for category in categories if category in SB_CATEGORIES}))
    return _sponsor_cached(video_id, allowed, _bucket()) if allowed and VIDEO_ID.fullmatch(video_id) else ()


def _trusted(row):
    votes = row.get("votes")
    return not row.get("original") and (row.get("locked") is True or type(votes) is int and votes >= 0)


def _submissions(rows):
    if isinstance(rows, list):
        return (row for row in rows if isinstance(row, dict) and _trusted(row))
    return iter(())


@lru_cache(maxsize=256)
def _branding(video_id, time_slot):
    data = _json(f"https://sponsor.ajay.app/api/branding/{_prefix(video_id)}", "DeArrow")
    branding = data.get(video_id) if isinstance(data, dict) else None
    if not isinstance(branding, dict):
        return "", None
    titles = (_field(row.get("title")).replace(">", "") for row in _submissions(branding.get("titles")))
    stamps = (_time(row.get("timestamp")) for row in _submissions(branding.get("thumbnails")))
    title = next((title for title in titles if title), "")
    stamp = next((stamp for stamp in stamps if stamp is not None), None)
    return title, stamp


@lru_cache(maxsize=48)
def _dearrow_thumbnail(video_id, time_slot):
    _, stamp = _branding(video_id, time_slot)
    if stamp is None:
        return None
    query = urlencode({"videoID": video_id, "time": stamp})
    body = _get(f"https://dearrow-thumb.ajay.app/api/v1/getThumbnail?{query}",
                "DeArrow thumbnails", "image/jpeg,image/webp")
    if not body or len(body) > 40_000:
        return None
    if body.startswith(b"\xff\xd8"):
        return body, "image/jpeg"
    if body.startswith(b"RIFF") and body[8:12] == b"WEBP":
        return body, "image/webp"
    return None


def dearrow_thumbnail(video_id):
    """Return validated thumbnail bytes and MIME, or None for the original image."""
    return _dearrow_thumbnail(video_id, _bucket()) if VIDEO_ID.fullmatch(video_id) else None


@lru_cache(maxsize=192)
def _votes(video_id, time_slot):
    query = urlencode({"videoId": video_id})
    data = _json(f"https://returnyoutubedislikeapi.com/votes?{query}", "Return YouTube Dislike")
    if not isinstance(data, dict) or data.get("deleted") or data.get("id", video_id) != video_id:
        return ()
    fields = {"likes": "likes", "dislikes": "dislikes", "views": "viewCount"}
    counts = tuple((label, data[key]) for label, key in fields.items()
                   if type(data.get(key)) is int and 0 <= data[key] <= 10**15)
    return counts if any(count for _, count in counts) else ()


def video_metadata(video_id, *, dearrow=True, dislikes=True, segments=False):
    """Return available public fields as TSV. An unavailable service omits its rows."""
    if not VIDEO_ID.fullmatch(video_id):
        return b""
    rows = []
    if dearrow:
        title, stamp = _branding(video_id, _bucket())
        if title:
            rows.append(f"dearrow\t{title}")
        if stamp is not None:
            rows.append(f"dearrow_thumbnail_ms\t{round(stamp * 1000)}")
        if title or stamp is not None:
            rows.append("dearrow_source\thttps://dearrow.ajay.app")
    if dislikes:
        counts = _votes(video_id, _bucket())
        if counts:
            rows.extend(f"{label}\t{count}" for label, count in counts)
            rows.append("votes_source\thttps://www.returnyoutubedislike.com")
    if segments:
        marks = sponsor_segments(video_id)
        if marks:
            rows.extend(f"segment\t{round(row.start * 1000)}\t{round(row.end * 1000)}\t{row.category}"
                        for row in marks)
            rows.append("segments_source\thttps://sponsor.ajay.app")
    return "\n".join(rows).encode()


@lru_cache(maxsize=128)
def _channel_feed(channel_id, time_slot):
    query = urlencode({"channel_id": channel_id})
    body = _get(f"https://www.youtube.com/feeds/videos.xml?{query}", "YouTube RSS", "application/atom+xml")
    if not body:
        return b""
    try:
        root = ET.fromstring(body)
    except ET.ParseError:
        return b""
    channel_name = _field(root.findtext("atom:title", namespaces=ATOM))
    rows = []
    for entry in root.findall("atom:entry", ATOM)[:15]:
        video_id = entry.findtext("yt:videoId", default="", namespaces=ATOM)
        title = _field(entry.findtext("atom:title", namespaces=ATOM))
        if title and VIDEO_ID.fullmatch(video_id):
            rows.append("\t".join((video_id, title, channel_name, "0", channel_id)))
    return "\n".join(rows).encode()


def channel_feed(channel_id):
    """Return recent public uploads as video, title, channel, duration, channel ID TSV."""
    return _channel_feed(channel_id, _bucket()) if CHANNEL_ID.fullmatch(channel_id) else b""


DETAIL_FIELDS = (
    "title", "channel", "channel_id", "description", "duration", "view_count",
    "like_count", "chapters", "comments", "live_status",
)


def _details_tsv(data):
    if not isinstance(data, dict):
        return b""
    rows = []
    for name in ("title", "channel", "channel_id", "description", "live_status"):
        value = _field(data.get(name))
        if value:
            rows.append(f"{name}\t{value}")
    for name in ("duration", "view_count", "like_count"):
        value = data.get(name)
        if type(value) is int and value >= 0:
            rows.append(f"{name}\t{value}")
    chapters = data.get("chapters")
    if isinstance(chapters, list):
        for chapter in chapters[:20]:
            if not isinstance(chapter, dict):
                continue
            start = _time(chapter.get("start_time"))
            end = _time(chapter.get("end_time"))
            if start is not None and end is not None and start < end:
                rows.append(f"chapter\t{round(start * 1000)}\t{round(end * 1000)}\t{_field(chapter.get('title'))[:100]}")
    comments = data.get("comments")
    if isinstance(comments, list):
        for comment in comments[:8]:
            if not isinstance(comment, dict):
                continue
            comment_id = _field(comment.get("id"))[:80]
            text = _field(comment.get("text"))[:160]
            if comment_id and text:
                parent = _field(comment.get("parent"))[:80]
                author = _field(comment.get("author"))[:80]
                likes = comment.get("like_count")
                rows.append(f"comment\t{comment_id}\t{parent}\t{author}\t"
                            f"{likes if type(likes) is int and likes >= 0 else 0}\t{text}")
    return "\n".join(rows).encode()


@lru_cache(maxsize=80)
def _video_details(video_id, comment_sort, time_slot):
    args = ["yt-dlp", "--ignore-config", "--no-playlist", "--skip-download",
            "--ignore-no-formats-error", "--socket-timeout", "6", "--retries", "0", "--no-warnings"]
    if comment_sort:
        args.extend(["--get-comments", "--extractor-args",
                     f"youtube:comment_sort={comment_sort};max_comments=8,4,2,2"])
    fields = ",".join(DETAIL_FIELDS)
    args.extend(["--print", "%(.{" + fields + "})j", "--",
                 f"https://www.youtube.com/watch?v={video_id}"])
    try:
        reply = subprocess.run(args, capture_output=True, check=True, timeout=18).stdout
        return _details_tsv(json.loads(reply)) if len(reply) <= MAX_RESPONSE else b""
    except (subprocess.SubprocessError, OSError, ValueError, RecursionError):
        return b""


def video_details(video_id, comment_sort=""):
    """Return public video details and optionally top or newest comments as TSV."""
    if not VIDEO_ID.fullmatch(video_id) or comment_sort not in ("", "top", "new"):
        return b""
    return _video_details(video_id, comment_sort, _bucket())


@lru_cache(maxsize=128)
def _suggestions(query, time_slot):
    params = urlencode({"client": "firefox", "ds": "yt", "q": query})
    data = _json(f"https://suggestqueries.google.com/complete/search?{params}", "YouTube suggestions")
    if not isinstance(data, list) or len(data) < 2 or not isinstance(data[1], list):
        return b""
    return "\n".join(word for row in data[1][:8] if (word := _field(row))).encode()


def suggestions(query):
    """Return up to eight public search suggestions, one per line."""
    query = query.strip()
    return _suggestions(query, _bucket()) if 2 <= len(query) <= 100 else b""


CHAT_USER_AGENT = (
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
)
CHAT_ORIGIN = "https://www.youtube.com"
CHAT_POOL = ThreadPoolExecutor(max_workers=2)
CHAT_LOCK = Lock()
CHAT_STATES = OrderedDict()
MAX_CHAT_STATES = 12
MAX_CHAT_ROWS = 25
MAX_CHAT_BYTES = 6000


@dataclass
class _ChatState:
    context: dict | None = None
    cursor: str | None = None
    messages: OrderedDict = field(default_factory=OrderedDict)
    next_poll: float = 0
    snapshot: bytes = b""
    pending: bool = False
    errors: int = 0


def _at(value, *keys):
    for key in keys:
        if isinstance(value, dict):
            value = value.get(key)
        elif isinstance(value, list) and isinstance(key, int) and 0 <= key < len(value):
            value = value[key]
        else:
            return None
    return value


def _chat_request(path, payload=None, version=None, limit=1024 * 1024):
    headers = {"User-Agent": CHAT_USER_AGENT, "Accept-Language": "en-US,en;q=0.9"}
    body = None
    if payload is not None:
        body = json.dumps(payload).encode()
        headers.update({"Content-Type": "application/json", "Origin": CHAT_ORIGIN,
                        "X-YouTube-Client-Name": "1", "X-YouTube-Client-Version": version})
    request = Request(CHAT_ORIGIN + path, data=body, headers=headers)
    with urlopen(request, timeout=5) as reply:
        data = reply.read(limit + 1)
    return data if len(data) <= limit else b""


def _inline_json(page, pattern):
    decoder = json.JSONDecoder()
    for match in re.finditer(pattern, page):
        try:
            return decoder.raw_decode(page, match.end())[0]
        except ValueError:
            continue
    return None


def _chat_seed(video_id):
    query = urlencode({"v": video_id, "hl": "en"})
    page = _chat_request(f"/watch?{query}", limit=5 * 1024 * 1024).decode("utf-8", errors="replace")
    initial = _inline_json(page, r"\bytInitialData\s*=\s*(?=\{)")
    cfg = _inline_json(page, r"\bytcfg\.set\(\s*(?=\{)")
    chat = _at(initial, "contents", "twoColumnWatchNextResults", "conversationBar", "liveChatRenderer")
    client = _at(cfg, "INNERTUBE_CONTEXT", "client")
    if not isinstance(chat, dict) or chat.get("isReplay") or not isinstance(client, dict):
        return None, None
    cursor = _at(chat, "continuations", 0, "reloadContinuationData", "continuation")
    version = client.get("clientVersion")
    if not isinstance(cursor, str) or not isinstance(version, str):
        return None, None
    context = {"client": {name: client[name] for name in
                          ("clientName", "clientVersion", "hl", "gl", "visitorData") if name in client}}
    return context, cursor


def _chat_batch(context, cursor):
    raw = _chat_request("/youtubei/v1/live_chat/get_live_chat?prettyPrint=false",
                        {"context": context, "continuation": cursor},
                        context["client"]["clientVersion"])
    batch = _at(json.loads(raw), "continuationContents", "liveChatContinuation")
    if not isinstance(batch, dict):
        raise ValueError("No public live chat batch")
    return batch


def _chat_mode_cursor(batch, mode):
    menu = _at(batch, "header", "liveChatHeaderRenderer", "viewSelector", "sortFilterSubMenuRenderer", "subMenuItems")
    if isinstance(menu, list):
        for item in menu:
            if _at(item, "title") == ("Live chat" if mode == "all" else "Top chat"):
                return _at(item, "continuation", "reloadContinuationData", "continuation")
    return None


def _chat_text(value):
    runs = _at(value, "runs")
    if not isinstance(runs, list):
        return _field(_at(value, "simpleText"))
    parts = []
    for run in runs[:64]:
        text = _at(run, "text")
        if text is None:
            emoji = _at(run, "emoji")
            text = _at(emoji, "shortcuts", 0) if _at(emoji, "isCustomEmoji") else _at(emoji, "emojiId")
        if isinstance(text, str):
            parts.append(text[:320])
    return _field("".join(parts))


def _chat_item(action, messages):
    item = (_at(action, "addChatItemAction", "item")
            or _at(action, "replaceChatItemAction", "replacementItem"))
    if not isinstance(item, dict):
        return
    for kind in ("liveChatTextMessageRenderer", "liveChatPaidMessageRenderer", "liveChatMembershipItemRenderer"):
        renderer = item.get(kind)
        if isinstance(renderer, dict):
            break
    else:
        return
    msg_id = renderer.get("id")
    text = _chat_text(renderer.get("message"))
    if not isinstance(msg_id, str) or not text:
        return
    author = _chat_text(renderer.get("authorName"))[:48]
    channel = renderer.get("authorExternalChannelId")
    replaced = _at(action, "replaceChatItemAction", "targetItemId")
    if isinstance(replaced, str):
        messages.pop(replaced, None)
    messages[msg_id] = (channel, author, text[:180])
    while len(messages) > MAX_CHAT_ROWS:
        messages.popitem(last=False)


def _chat_update(messages, batch):
    actions = batch.get("actions")
    for action in actions if isinstance(actions, list) else ():
        _chat_item(action, messages)
        for kind in ("removeChatItemAction", "markChatItemAsDeletedAction"):
            removed = _at(action, kind, "targetItemId")
            if isinstance(removed, str):
                messages.pop(removed, None)
        author = _at(action, "markChatItemsByAuthorAsDeletedAction", "externalChannelId")
        if isinstance(author, str):
            for msg_id in [msg_id for msg_id, data in messages.items() if data[0] == author]:
                messages.pop(msg_id)
    rows = []
    size = 0
    for _, author, message in reversed(messages.values()):
        line = f"{author}\t{message}\n".encode()
        if size + len(line) > MAX_CHAT_BYTES:
            break
        rows.append(line)
        size += len(line)
    return b"".join(reversed(rows))


def _chat_next(batch):
    continuations = batch.get("continuations")
    for entry in continuations if isinstance(continuations, list) else ():
        if not isinstance(entry, dict):
            continue
        for value in entry.values():
            token = _at(value, "continuation")
            delay = _at(value, "timeoutMs")
            if isinstance(token, str):
                return token, min(30, max(2, delay / 1000)) if type(delay) is int else 5
    return None, 25


def _refresh_chat(video_id, mode, state):
    context, cursor = state.context, state.cursor
    try:
        if context is None or cursor is None:
            context, cursor = _chat_seed(video_id)
            if context is None or cursor is None:
                raise ValueError("No public live chat")
            batch = _chat_batch(context, cursor)
            if mode == "all":
                cursor = _chat_mode_cursor(batch, mode)
                if not isinstance(cursor, str):
                    raise ValueError("All chat is unavailable")
                batch = _chat_batch(context, cursor)
        else:
            batch = _chat_batch(context, cursor)
        snapshot = _chat_update(state.messages, batch)
        cursor, delay = _chat_next(batch)
        errors = 0
    except (URLError, OSError, ValueError, RecursionError):
        errors = state.errors + 1
        snapshot = state.snapshot
        delay = min(30, errors * 5)
        if errors >= 2:
            context, cursor = None, None
        if errors >= 4:
            state.messages.clear()
            snapshot = b""
    with CHAT_LOCK:
        state.context, state.cursor = context, cursor
        state.snapshot = snapshot
        state.errors = errors
        state.next_poll = monotonic() + delay
        state.pending = False


def live_chat(video_id, mode="top"):
    """Return a cached public chat snapshot and schedule a refresh when due."""
    if not VIDEO_ID.fullmatch(video_id) or mode not in ("top", "all"):
        return b""
    key = (video_id, mode)
    with CHAT_LOCK:
        if key not in CHAT_STATES:
            if len(CHAT_STATES) >= MAX_CHAT_STATES:
                idle = next((key for key, state in CHAT_STATES.items() if not state.pending), None)
                if idle is None:
                    return b""
                del CHAT_STATES[idle]
            CHAT_STATES[key] = _ChatState()
        CHAT_STATES.move_to_end(key)
        state = CHAT_STATES[key]
        if not state.pending and monotonic() >= state.next_poll:
            state.pending = True
            CHAT_POOL.submit(_refresh_chat, video_id, mode, state)
        return state.snapshot
