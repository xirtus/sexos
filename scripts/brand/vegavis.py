#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""The Vegavis mark: Vegavis iaai, the Cretaceous diving bird the assistant is named
after, in profile, in SexOS rose gold. Its wing is the upper lip of the SexOS mark,
which also reads as a bird in flight; the beak is lip rose.

This file is the one source of the mark. It writes:
  assets/brand/vegavis.svg          the mark, transparent, rich gradient (the master)
  assets/brand/vegavis-mono.svg     one colour (currentColor), the wing cut out
  assets/brand/vegavis-badge.svg    the mark on a charcoal rounded square
  apps/vegavis/assets/avatar-N.rgba N x N RGBA (48, 128), the mark on a charcoal disc:
                                    the avatar beside each answer and the welcome
                                    screen's logo (needs cairosvg and pillow)
With --png it also renders assets/brand/vegavis-badge-N.png (needs cairosvg).

The wing is read from assets/brand/sexos-lips.svg (written by lips.py), so it follows
the lips if they ever change. The launcher icon is the line glyph `app vegavis` in
assets/icons/icons.txt, drawn in the same pose."""
import argparse, pathlib, re

ROOT = pathlib.Path(__file__).resolve().parents[2]
CHARCOAL = "#2e2a2b"
RICH = [(0.0, "#5e3f37"), (0.38, "#9c6e5e"), (0.75, "#f5aa8d"), (1.0, "#ffc4a6")]
BEAK = [(0.0, "#d9606c"), (1.0, "#ff9486")]

# Design units: a 100 x 100 square; the bird spans about x 6..96, y 9..92.
BODY = ("M63 16.5 C64 11 68 8.5 72 9 C74.6 9.3 76.4 10.6 77.3 12.6 L77.6 16.6 "
        "C74.5 17.6 71.6 18.8 70 21 C67.6 24.5 68 30 69.6 36 C74 50 70.5 65 58 72.5 "
        "C47.5 79 32 80 21.5 77 L6 81 L13 72.5 C15 61.5 26 54 39 52.5 "
        "C50 51.3 58.5 45.5 60.6 37.5 C62.2 31 61.5 22.5 63 16.5 Z")
BEAK_PATH = "M76.6 11.8 C83 13 89.5 14.6 96 17 C89.5 17.6 83.5 17.8 77.8 17.6 C77.2 15.6 76.9 13.7 76.6 11.8 Z"
LEGS = "M41 78.5 L43 90 L37.5 92.5 M43 90 L48.5 92.5 M50 77.5 L53 89 L48 91.5 M53 89 L58.5 91"
EYE = (72, 13.6, 1.4)
WING_AT = "translate(27 56) rotate(-8) scale(0.14)"


def upper_lip():
    svg = (ROOT / "assets/brand/sexos-lips.svg").read_text()
    return re.findall(r' d="([^"]+)"', svg)[0]


def grad(gid, stops, x1=0, y1=1, x2=1, y2=0):
    s = "".join('<stop offset="%g" stop-color="%s"/>' % st for st in stops)
    return '<linearGradient id="%s" x1="%g" y1="%g" x2="%g" y2="%g">%s</linearGradient>' % (gid, x1, y1, x2, y2, s)


def bird(ink, beak, wing, eye, legs_ink):
    return ('<path fill="%s" d="%s"/>' % (ink, BODY)
            + '<path fill="%s" d="%s"/>' % (beak, BEAK_PATH)
            + '<g transform="%s" fill="%s"><path d="%s"/></g>' % (WING_AT, wing, upper_lip())
            + '<path fill="none" stroke="%s" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" d="%s"/>' % (legs_ink, LEGS)
            + '<circle cx="%g" cy="%g" r="%g" fill="%s"/>' % (*EYE, eye))


def doc(body, defs="", box="0 0 100 100", size=512):
    return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="%s" width="%d" height="%d"><title>Vegavis</title>'
            '<defs>%s</defs>%s</svg>\n') % (box, size, size, defs, body)


def rich_defs():
    return grad("vrose", RICH) + grad("vbeak", BEAK, 0, 0, 1, 0)


def mark():
    return doc(bird("url(#vrose)", "url(#vbeak)", CHARCOAL, CHARCOAL, "url(#vrose)"), rich_defs())


def mono():
    hole = ('<mask id="cut"><rect width="100" height="100" fill="#fff"/>'
            '<g transform="%s" fill="#000"><path d="%s"/></g>'
            '<circle cx="%g" cy="%g" r="%g" fill="#000"/></mask>') % (WING_AT, upper_lip(), *EYE)
    body = ('<g mask="url(#cut)" fill="currentColor"><path d="%s"/><path d="%s"/></g>'
            '<path fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" d="%s"/>') % (BODY, BEAK_PATH, LEGS)
    return doc(body, hole)


def badge():
    return doc('<rect width="100" height="100" rx="22" fill="%s"/>' % CHARCOAL
               + bird("url(#vrose)", "url(#vbeak)", CHARCOAL, CHARCOAL, "url(#vrose)"), rich_defs())


def avatar():
    # The bird, centred and a little smaller, on a charcoal disc.
    return doc('<circle cx="50" cy="50" r="50" fill="%s"/>' % CHARCOAL
               + '<g transform="translate(9.5 10) scale(0.8)">'
               + bird("url(#vrose)", "url(#vbeak)", CHARCOAL, CHARCOAL, "url(#vrose)") + "</g>",
               rich_defs())


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--png", action="store_true", help="also render the badge PNGs")
    args = ap.parse_args()
    out = ROOT / "assets/brand"
    for name, text in (("vegavis.svg", mark()), ("vegavis-mono.svg", mono()), ("vegavis-badge.svg", badge())):
        (out / name).write_text(text)
    try:
        import cairosvg, io
        from PIL import Image
    except ImportError:
        print("vegavis: SVGs written; avatar and PNGs need `pip install cairosvg pillow`")
        return
    (ROOT / "apps/vegavis/assets").mkdir(exist_ok=True)
    for n in (48, 128):
        png = cairosvg.svg2png(bytestring=avatar().encode(), output_width=n, output_height=n)
        im = Image.open(io.BytesIO(png)).convert("RGBA")
        (ROOT / ("apps/vegavis/assets/avatar-%d.rgba" % n)).write_bytes(im.tobytes())
    if args.png:
        for n in (16, 32, 64, 128, 256, 512, 1024):
            cairosvg.svg2png(bytestring=badge().encode(), write_to=str(out / ("vegavis-badge-%d.png" % n)), output_width=n, output_height=n)
    print("vegavis: mark written")


if __name__ == "__main__":
    main()
