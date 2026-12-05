# Stream Tube for SexOS

Stream Tube is a native Rust YouTube client for SexOS. This port uses the Apple Silicon branch of Stream Tube Desktop at `4866ef2ca57ae767c643a24439e626c93ba6e03d` as its feature reference. Silk draws the interface and SexOS decodes, presents, and plays the media in the watch view. A small LAN bridge handles YouTube discovery, thumbnails, stream preparation, and optional public services. [Upstream Apple Silicon branch](https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop/tree/community/macos-apple-silicon)

## Run on the x17

```text
run streamtube
run streamtube https://www.youtube.com/watch?v=aqz-KE-bpKQ
run streamtube rust programming
```

With the updated SexFiles and Silk Shell, the exact Stream Tube 0.1.8 executable deployed with x17 v320 has network access from Spotlight or `run streamtube` when copied directly to `/bin/streamtube`. If you installed that executable as a signed package, accept the network prompt in Spindle or run `pkg allow streamtube network` before opening it from Spotlight. SexOS remembers your answer.

To enable the same Spotlight behavior for a different trusted Stream Tube build, set `SEXOS_STREAM_TUBE_SHA256` to the SHA-256 of that executable when building SexFiles. For a one-time test with another executable, use `run +net streamtube`.

Stream Tube uses native standalone playback by default, even when an older launch saved a bridge address. To opt into companion features, pass the bridge address explicitly, for example `run streamtube http://MAC-IP:8797`, or reuse the saved address with `run streamtube --bridge`. Stream Tube saves an explicitly supplied address to its own data folder.

Use Enter or click a card to watch. Click the resolution in the watch toolbar to cycle the source quality limit through 240p, 360p, 480p, 720p, and 1080p. New settings start at 720p. Where space permits, the toolbar shows the active source height and frame rate next to the limit. By default the player fits decoded frames within 960×540. Turn on **High-resolution output** in Settings before starting playback to fit up to 1920×1080 on a large window. The footer shows the video buffer size separately from source quality. The window and screen mode still limit the number of visible pixels. **Stream** plays a recorded video in 30-second H.264/AAC segments, prefetches the next segment, and supports seeking across the video. Changing quality during a stream reloads the current position. A cold segment can pause playback while the Mac prepares it. Stream mode uses the original timeline and leaves SponsorBlock cuts to full-file mode. While playing, Space pauses, Left and Right seek, Up and Down change volume, M mutes, C toggles English captions, brackets change speed, and F fills the app window. Ctrl+S saves to Watch later, Ctrl+B toggles Favorites, Ctrl+U follows the creator locally, Ctrl+D downloads to the app's SexOS data folder, and Ctrl+T saves an English transcript from the watch view. Ctrl+F focuses search.

## Build and run the bridge

Build with a current SexOS SDK checkout that provides `x86_64-sex-app.json`, `sex-media`, and the higher-level SDK window and networking APIs. The x17 build used SDK commit `a195c7679` and the playback profile of the SDK's FFmpeg archives. Install Clang, LLVM, and the SDK Rust toolchain, then build the FFmpeg archives with the SDK's `scripts/build_ffmpeg.sh`.

```sh
SEXOS_FFMPEG=/path/to/sexos/target/ffmpeg apps/streamtube/build.sh /path/to/sexos
```

The build output is `target/streamtube/x86_64-sex-app/release/streamtube`. The build includes the SexOS loader's executable scan. Use the SDK's `sexpkg` tool and a trusted publisher's signing key to package the executable:

```sh
sexpkg build /path/to/signing-key apps/streamtube/package.manifest streamtube.sexpkg \
  bin/streamtube=target/streamtube/x86_64-sex-app/release/streamtube
```

On the device, run `pkg graft /path/to/streamtube.sexpkg`. If the publisher is new to the device, register its verified public key once with `pkg trust PUBLIC_KEY`. If `/bin/streamtube` was copied manually, move that executable to a backup path before grafting. Keep `/data/streamtube` to retain the bridge address and library.

On the Mac, install Python 3, yt-dlp, FFmpeg, and a yt-dlp-supported JavaScript runtime such as Deno. Bind the bridge to the Mac's LAN IP and allow the x17's current IP:

```sh
python3 apps/streamtube/bridge.py --bind MAC_IP --allow X17_IP --cache target/streamtube-cache
```

## Feature coverage

The port includes discovery feeds, search and suggestions, public playlist links, video details and comments, related recommendations, public read-only live chat, local history, Watch later, Favorites, creator following, quality and audio-only settings, and inline video. SponsorBlock can prepare a copy with supported segment categories removed. DeArrow and Return YouTube Dislike are optional public lookups. Captions and transcripts currently use English. Cold videos may need to be prepared and cached on the Mac before playback. For on-demand media, the bridge selects compatible formats up to the requested resolution and skips known sources larger than 96 MiB. The prepared file must fit within 128 MiB. Use **Stream** to play a long video without caching the full file. Download and ordinary playback still use the full-file limit.

Full upstream parity remains open. Google sign-in and account sync, posting to live chat, picture-in-picture, independent tabs, customizable captions, and import/export are among the missing features. The public discovery topics use YouTube search and local subscriptions use public channel feeds.

## Standalone (native) mode

Stream Tube works on its own; the Mac bridge is optional and being retired. Without a bridge it searches through YouTube's compact search service with further pages as you scroll (up to 400 results), loads thumbnails from YouTube's image host, shows search suggestions, reads video details, related videos and Top or Newest comments from the watch-next service, follows creators through their public upload feeds (all followed creators, newest first), shows Return YouTube Dislike votes, and loads English captions and transcripts from the player's caption track. It also plays live broadcasts from YouTube's HLS stream (MPEG-TS segments, which needs SexOS FFmpeg archives built with the `mpegts` demuxer), polls live chat (Top or all messages), shows DeArrow titles, skips SponsorBlock segments during playback on the original timeline (so captions keep working), and downloads videos onto SexOS (picture and sound saved as `ID.v.mp4` and `ID.m4a`, played back together). The bridge is no longer needed for any feature.

Use `run streamtube --native jNQXAC9IVRw` to try a watch URL or video ID while ignoring a saved bridge. Use `run streamtube --native animation` for native YouTube search. Fresh installations use this path by default. Explicitly configured bridges still provide the companion features.

The native path fetches public search results and calls YouTube's player API on SexOS. It uses the public `IOS_PRODUCER` player client for signed H.264 and AAC MP4 sources within the selected quality limit, reads both tracks directly from Googlevideo with HTTPS range requests, and plays them on one clock. It falls back to a compatible muxed H.264/AAC source when one is available. This client is an observed working source, not a guaranteed long-term YouTube API. SABR-only responses, signature-cipher transforms, live video, and native downloads remain open.

Run the parser fixtures with `cargo +stable test --manifest-path apps/streamtube/tests/native/Cargo.toml`. For device qualification, stop the Mac bridge and capture a fresh `run +net streamtube --native KnpBK6mWcvM` x17 launch. Run `python3 apps/streamtube/tests/native/check_x17_long.py SERIAL_LOG KnpBK6mWcvM`. The long gate requires successful 256 KiB audio and video ranges starting at byte 1 MiB and continuing picture and PCM beyond 60 seconds. A short preview or a URL refresh does not qualify.

### x17 native playback result (2026-12-04)

Signed Stream Tube 0.1.4 was installed on the x17 under signed SexOS v273. With the Mac bridge stopped and port 8797 refusing connections, `run +net streamtube --native KnpBK6mWcvM` selected H.264 video and a separate AAC track, opened a 960×540 picture, and advanced to frame 1800 at 30,030 ms with `pcm_played=1440786`. The user saw picture on the x17 and LG and heard audio from the laptop. Raw serial evidence and manifest are in private `sexosdotfiles` commit `3643cdc`. This qualifies standalone playback for that public video. HDMI audio, broader source compatibility, source quality above 1080p, and native 4K video remain open. The installed package is runnable directly but did not appear in Spotlight during this test.
