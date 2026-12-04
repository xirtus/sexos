# Stream Tube direct-source oracle, 2026-12-04

The installed 0.1.5 Android client plays roughly 30 seconds, then GVS rejects
AAC at byte 1,048,576 with HTTP 403. Refreshing the signed URL fails at the
same byte. The [yt-dlp YouTube client definitions](https://github.com/yt-dlp/yt-dlp/blob/master/yt_dlp/extractor/youtube/_base.py)
currently list `ios_producer` as a client without a GVS PO-token policy. This
is an upstream compatibility observation, not a durable API guarantee.

Using the public `IOS_PRODUCER` client version `0.147.945`, the same
`KnpBK6mWcvM` video returned H.264 and AAC direct URLs. A Mac-side read-only
oracle retrieved 256 KiB ranges with HTTP 206 and exact `Content-Range` at
audio offsets 0, 1, 2, 4, 8 MiB and its final 256 KiB, and video offsets 0,
1, 2, 4, 8 MiB and its final 256 KiB. The selected AAC track was itag 140
with 9,883,728 bytes. The default 720p video track was itag 298. Player
responses for `jNQXAC9IVRw`, `aqz-KE-bpKQ`, and `KnpBK6mWcvM` were all
playable and offered direct H.264 and AAC. No account cookies or PO tokens
were used, and no signed URLs were logged.

The reproducible subset is:

```text
python3 apps/streamtube/tests/native/probe_ios_producer.py KnpBK6mWcvM
```

This commit changes Stream Tube's native player request to that client and
records sparse successful 1 MiB range receipts. The x17 must still pass:

```text
python3 apps/streamtube/tests/native/check_x17_long.py SERIAL_LOG KnpBK6mWcvM
```

The gate requires both tracks' 256 KiB ranges at offset 1,048,576 and
continuing picture plus PCM beyond 60 seconds, with the Mac bridge off.
If this client later becomes gated, a native token provider is still needed.
