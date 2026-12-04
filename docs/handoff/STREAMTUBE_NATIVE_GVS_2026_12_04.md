# Stream Tube native YouTube range failure — x17, 2026-12-04

Stream Tube 0.1.5 plays a public YouTube video directly on SexOS with no Mac
bridge. The x17 played picture and laptop audio for about 32 seconds, then
Google Video Server (GVS) returned HTTP 403 for the **audio** track at byte
offset `1,048,576`. A fresh Innertube player response supplied another URL;
seeking to `31,785 ms` reproduced the same 403 at `32,096 ms`.

The same video (`KnpBK6mWcvM`) was tested from the Mac with the app's public
Innertube Android request and fixed 256 KiB HTTP ranges. The selected AAC
track was itag 140, `9,883,728` bytes long. Ranges from `0` through
`1,048,575` returned 206; `1,048,576–1,310,719` returned 403. A fresh
signed URL produced the same result. A 16 KiB range starting at `1,048,576`
returned 206, but larger and later ranges failed. This rules out end of file,
the resize event, and ordinary URL expiry as explanations for the x17 failure.
No signed URL or token is retained in this report.

The [yt-dlp PO Token Guide](https://github.com/yt-dlp/yt-dlp/wiki/PO%20Token%20Guide)
describes a midway 403 as a sign of GVS Proof of Origin token enforcement.
Its current client matrix says Android and iOS may require GVS or player
tokens; the recommended route is an `mweb` GVS token provider. This is a
source-backed diagnosis, not yet an x17 proof that a specific token resolves
this exact video.

Changing client strings alone did not solve the control case: unauthenticated
WEB, WEB_EMBEDDED_PLAYER, and TVHTML5 player requests returned no usable direct
AAC URL; iOS returned a URL that failed the same post-1 MiB range. Two public
Piped APIs tested from the Mac returned HTTP 403 and 410. A public proxy can be
an explicit user-selected source, but neither tested endpoint qualifies as a
reliable default.

## Native acceptance gate

1. Implement a **SexOS-local** GVS token provider or another source with a
   documented, tested full-file range path. The existing `sex-js` QuickJS tier
   is a possible runtime for the web BotGuard challenge; its suitability must
   be tested. Keep any token and signed media URL out of serial logs.
2. Before starting playback, request the selected audio URL at offsets `0`
   and `1,048,576` using the same range size the player will use. Require
   HTTP 206 and matching `Content-Range` for both. Test video ranges too.
3. On the x17 with the Mac bridge off, play the same public video beyond 60
   seconds with continuing picture and audio. Record source kind, selected
   itags, range status/offset, decoded frame count, and PCM progress. A 403
   retry alone is not an acceptance result.

The [yt-dlp extractor client policies](https://github.com/yt-dlp/yt-dlp/blob/master/yt_dlp/extractor/youtube/_base.py)
and [BgUtils](https://github.com/LuanRT/BgUtils) are primary implementation
references for that lane. Stream Tube 0.1.6 also uses Shell's real fullscreen
request and hides its fullscreen toolbar after five seconds of playback; those
UI changes do not address the GVS restriction.
