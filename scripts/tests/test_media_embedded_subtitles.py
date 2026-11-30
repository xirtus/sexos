"""Decode a real MP4 and MKV through sex-media's callback bridge (system FFmpeg)."""
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
MEDIA = ROOT / "crates/sex-media/src"


@unittest.skipUnless(all(shutil.which(x) for x in ("ffmpeg", "pkg-config", "cc")), "host FFmpeg required")
class EmbeddedSubtitles(unittest.TestCase):
    def test_demux_and_seek(self):
        harness = r'''
#include <stdio.h>
#include <stdlib.h>
#include "bridge.c"
struct reader { FILE *file; int cues, expected; };
static int rd(void *p, uint8_t *b, int n) {
    int got = fread(b, 1, n, ((struct reader *)p)->file);
    return got ? got : AVERROR_EOF;
}
static int64_t sk(void *p, int64_t off, int whence) {
    FILE *f = ((struct reader *)p)->file;
    if (whence == AVSEEK_SIZE) {
        long at = ftell(f); fseek(f, 0, SEEK_END);
        long size = ftell(f); fseek(f, at, SEEK_SET); return size;
    }
    return fseek(f, off, whence) == 0 ? ftell(f) : -1;
}
static void collect(void *p, int kind, int64_t at, int64_t dur, const uint8_t *data, int size) {
    struct reader *r = p;
    if (kind != r->expected) abort();
    if (kind == 1 && size >= 2) {
        int len = data[0]*256 + data[1]; if (!len) return;
        if (len > size-2) abort(); data += 2; size = len;
    }
    if (at != 500 || dur != 750 || size < 5 || memcmp(data+size-5, "hello", 5)) abort();
    r->cues++;
}
static void drain(struct sx *s) {
    uint32_t pixels[64*64]; int16_t pcm[8192]; int frames; int64_t at; int result;
    do { result = sx_next(s, pixels, 64, 64, pcm, 4096, &frames, &at); } while (result > 0);
    if (result) abort();
}
int main(int argc, char **argv) {
    struct reader r = { fopen(argv[1], "rb"), 0, atoi(argv[2]) };
    struct sx_info info; int err;
    struct sx *s = sx_open(&r, rd, sk, &info, &err, 0);
    if (!s || text_kind(AV_CODEC_ID_HDMV_PGS_SUBTITLE) || text_kind(AV_CODEC_ID_DVD_SUBTITLE)) abort();
    char title[128], lang[128];
    if (!sx_track_label(s, 1, 0, title, lang, 128) || strcmp(lang, "eng") ||
        !sx_track_label(s, 0, 0, title, lang, 128) || strcmp(lang, "fra") ||
        sx_track_label(s, 1, 1, title, lang, 128)) abort();
    if (r.expected == 1) {
        if (!sx_track_label(s, 1, 0, title, lang, 128) || title[0]) abort();
        if (!sx_track_label(s, 0, 0, title, lang, 128) || title[0]) abort();
    }
    drain(s);
    if (r.cues || sx_set_subtitle(s, 1, collect) >= 0 || sx_set_subtitle(s, 0, collect)) abort();
    for (int i=1; i<=2; i++) {
        if (sx_seek(s, 0)) abort(); drain(s); if (r.cues != i) abort();
    }
    if (sx_set_subtitle(s, -1, collect) || sx_seek(s, 0)) abort();
    drain(s); if (r.cues != 2) abort();
    sx_close(s); fclose(r.file); return 0;
}
'''
        with tempfile.TemporaryDirectory() as d:
            folder = Path(d)
            source = folder / "test.c"
            source.write_text(harness)
            flags = subprocess.check_output(
                ["pkg-config", "--cflags", "--libs", "libavformat", "libavcodec", "libavutil",
                 "libswscale", "libswresample"], text=True)
            binary = folder / "test"
            subprocess.run(["cc", "-I", str(MEDIA), str(source), *shlex.split(flags),
                            "-o", str(binary)], check=True)
            subtitle = folder / "captions.srt"
            subtitle.write_text("1\n00:00:00,500 --> 00:00:01,250\nhello\n")
            for extension, codec, kind in (("mp4", "mov_text", 1), ("mkv", "ass", 2), ("mkv", "srt", 3)):
                clip = folder / f"{codec}.{extension}"
                subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                                "anullsrc=r=48000:d=2", "-i", str(subtitle), "-map", "0:a", "-map", "1:s",
                                "-c:a", "aac", "-c:s", codec, "-metadata:s:a:0", "language=fra",
                                "-metadata:s:s:0", "language=eng", "-avoid_negative_ts", "disabled",
                                str(clip)], check=True)
                subprocess.run([str(binary), str(clip), str(kind)], check=True)
