#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""The Vegavis mark: Vegavis iaai, the Cretaceous Antarctic diving bird the assistant
is named after, drawn as the real bird (after Andreas' drawing, 2026-11-29): slate
back, pale throat and breast, coral-red beak, orange webbed feet, on Antarctic ice.

This file is the one source of the mark. It writes:
  assets/brand/vegavis.svg          the bird, transparent (the master)
  assets/brand/vegavis-mono.svg     one colour (currentColor) silhouette, eye cut out
  assets/brand/vegavis-badge.svg    the app icon: the bird in ivory on a black tile
  assets/brand/vegavis-badge-color.svg  the colour bird on an ice rounded square
  apps/vegavis/assets/avatar-N.rgba N x N RGBA (48, 128), the ivory bird on a black disc:
                                    the avatar beside each answer and the welcome
                                    screen's logo (needs cairosvg and pillow)
With --png it also renders assets/brand/vegavis-badge-N.png (needs cairosvg).

Colours: slate #3a3f47 (#5a616b to #23272d), throat #eceae4, beak coral #d9452f to
#f4834f, feet #d9772e, ice #eef3f6 to #cfdbe3."""
import argparse, pathlib, re

ROOT = pathlib.Path(__file__).resolve().parents[2]

# Design units: a 100 x 100 square; the bird spans about x 4..96, y 10..93.
BIRD = """<path fill="#1b1e23" d="M26 79.5 L4 94 L10 92.6 L28 82.5 Z"/>
<path fill="url(#slate)" d="M60 14 C64 10 72 10 76 14 L78 16.5 L78 21 C74 23 70 24.5 68 28 C66 32 67 37 69 42 C72 49 71 58 66 64 C61 70 52 74 42 75 C36 75.5 30 77 25 80 L12 92 L7 90.5 C14 80 22 68 32 58 C40 50 50 44 55 38 C58 33 57 23 58 18 C58.5 16 59 15 60 14 Z"/>
<path fill="url(#throat)" d="M78 20.5 C74 23 70 24.5 68 28 C66 32 67 37 69 42 C72 49 71 57 67 63 C63 56 61 48 61.5 40 C62 33 64 28 68 25 C71 23 74.5 21.5 78 20.5 Z"/>
<path fill="url(#wing)" d="M60 39 C52 44 42 52 34 61 C27 69 20 79 13.5 88.5 C26 81 40 74 51 67 C59 61 63 52 60 39 Z"/>
<path fill="none" stroke="#5b6370" stroke-width="0.7" stroke-linecap="round" opacity="0.75" d="M56 47 C48 53 40 61 33 70 M53 55 C46 60 39 66 31 75 M48 62 C42 66 35 72 27 80"/>
<path fill="url(#beak)" d="M77 15.2 C83 16.6 89 18.2 95.5 20.4 C89 21.2 83 21.6 77.6 21.8 C77.6 19.6 77.4 17.4 77 15.2 Z"/>
<path fill="none" stroke="#b33a26" stroke-width="0.6" d="M78 19 L94 20.4"/>
<circle cx="71.2" cy="15.8" r="1.7" fill="#c9ced4"/><circle cx="71.4" cy="15.7" r="1.05" fill="#121417"/><circle cx="71.8" cy="15.3" r="0.35" fill="#fff"/>
<g fill="none" stroke="url(#leg)" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round">
<path d="M49 74 L47 83 L44 89"/><path d="M57 71.5 L58 80 L59.5 86"/></g>
<path fill="#d9772e" d="M44 89 L37 91.5 L41 92.2 L44.5 91.6 L48 92.6 L46.5 90 Z M59.5 86 L54 88.8 L58 89.2 L60.5 88.6 L64.5 89.4 L62 87 Z"/>"""
DEFS = """<linearGradient id="bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#eef3f6"/><stop offset="1" stop-color="#cfdbe3"/></linearGradient>
<linearGradient id="slate" x1="1" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#5a616b"/><stop offset="0.5" stop-color="#3a3f47"/><stop offset="1" stop-color="#23272d"/></linearGradient>
<linearGradient id="wing" x1="1" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3a3f47"/><stop offset="1" stop-color="#1a1d22"/></linearGradient>
<linearGradient id="throat" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#8d949c"/><stop offset="0.35" stop-color="#eceae4"/><stop offset="1" stop-color="#b9bcc0"/></linearGradient>
<linearGradient id="beak" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#d9452f"/><stop offset="1" stop-color="#f4834f"/></linearGradient>
<linearGradient id="leg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#b8612a"/><stop offset="1" stop-color="#e58a3c"/></linearGradient>"""
# The silhouette for the mono mark: body, tail, beak and feet; the eye is cut out.
SILHOUETTE = re.findall(r'<path fill="(?:url\(#slate\)|url\(#beak\)|#1b1e23|#d9772e)" d="([^"]+)"', BIRD)
LEGS = re.search(r'<g fill="none" stroke="url\(#leg\)".*?</g>', BIRD, re.S).group(0)
FIT = "translate(5 3.5) scale(0.9)"   # the bird inside a badge or disc, with air


def doc(body, defs="", size=512):
    return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="%d" height="%d"><title>Vegavis</title>'
            '<defs>%s</defs>%s</svg>\n') % (size, size, defs, body)


def mark():
    return doc(BIRD, DEFS)


def mono():
    cut = ('<mask id="cut"><rect width="100" height="100" fill="#fff"/>'
           '<circle cx="71.4" cy="15.7" r="1.4" fill="#000"/></mask>')
    body = ('<g mask="url(#cut)" fill="currentColor">%s</g>' % "".join('<path d="%s"/>' % d for d in SILHOUETTE)
            + LEGS.replace("url(#leg)", "currentColor"))
    return doc(body, cut)


TILE, IVORY = "#1c1b1b", "#f4f1ea"   # the app's tile (app colours palette) and its bird


WING = re.search(r'<path fill="url\(#wing\)" d="([^"]+)"', BIRD).group(1)
FEATHERS = re.search(r'<path fill="none" stroke="#5b6370"[^>]*d="([^"]+)"', BIRD).group(1)


def white(transform):
    """The bird in ivory, its folded wing a shade darker, the eye in the tile colour."""
    return ('<g transform="%s">%s<path fill="#d8d2c6" d="%s"/>'
            '<path fill="none" stroke="%s" stroke-opacity="0.35" stroke-width="0.7" stroke-linecap="round" d="%s"/>'
            '%s<circle cx="71.4" cy="15.7" r="1.4" fill="%s"/></g>') % (
        transform, "".join('<path fill="%s" d="%s"/>' % (IVORY, d) for d in SILHOUETTE), WING, TILE, FEATHERS,
        LEGS.replace("url(#leg)", IVORY), TILE)


def badge():
    """The app icon: the bird in ivory on a black tile (Andreas, 2026-11-29)."""
    return doc('<rect width="100" height="100" rx="22" fill="%s"/>%s' % (TILE, white(FIT)))


def badge_color():
    return doc('<rect width="100" height="100" rx="22" fill="url(#bg)"/><g transform="%s">%s</g>' % (FIT, BIRD), DEFS)


def avatar():
    return doc('<circle cx="50" cy="50" r="50" fill="%s"/>%s' % (TILE, white("translate(10 9) scale(0.8)")))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--png", action="store_true", help="also render the badge PNGs")
    args = ap.parse_args()
    out = ROOT / "assets/brand"
    for name, text in (("vegavis.svg", mark()), ("vegavis-mono.svg", mono()), ("vegavis-badge.svg", badge()), ("vegavis-badge-color.svg", badge_color())):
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
