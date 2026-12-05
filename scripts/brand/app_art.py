#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""The SexOS app icons' artwork (docs/BRAND.md, App icons): filled, softly shaded
shapes in the style of the Vegavis bird and the Zebra mark.

Each app's drawing is written here with a few helpers on a 96-unit square and
written into assets/icons/icons.txt as `art` lines (24-unit grid) between the
`# art:begin` and `# art:end` markers:

    art NAME TONE PATH          filled (nonzero winding: reversed subpaths are holes)
    art NAME TONE/WIDTH PATH    stroked WIDTH grid units, round caps and joins

TONE is `light`, `shade`, `deep`, `cut`, `ink` or `paper` (the style decides the colour: on a
coloured tile light is ivory and cut is the tile; on charcoal light is the app's
colour lifted and cut is the charcoal; ink and paper are near-black and
ivory on a tile, swapped on charcoal) or a fixed RRGGBB / RRGGBBAA. Layers draw
in order. Run this, then scripts/brand/icons.py.
"""
import math, pathlib, re

ROOT = pathlib.Path(__file__).resolve().parents[2]
SRC = ROOT / "assets/icons/icons.txt"
K = 0.5523  # cubic circle constant
S = 0.25    # 96 -> 24 grid

ART = {}


def fmt(v):
    s = "%.2f" % (v * S)
    s = s.rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


class Path:
    def __init__(self):
        self.cmds = []  # (op, [(x, y), ...])

    def M(self, x, y): self.cmds.append(("M", [(x, y)])); return self
    def L(self, x, y): self.cmds.append(("L", [(x, y)])); return self
    def Q(self, x1, y1, x, y): self.cmds.append(("Q", [(x1, y1), (x, y)])); return self
    def C(self, x1, y1, x2, y2, x, y): self.cmds.append(("C", [(x1, y1), (x2, y2), (x, y)])); return self
    def Z(self): self.cmds.append(("Z", [])); return self

    def poly(self, pts, close=True):
        self.M(*pts[0])
        for p in pts[1:]: self.L(*p)
        if close: self.Z()
        return self

    def circle(self, cx, cy, r, hole=False):
        k = K * r
        if not hole:
            self.M(cx + r, cy).C(cx + r, cy + k, cx + k, cy + r, cx, cy + r).C(cx - k, cy + r, cx - r, cy + k, cx - r, cy)
            self.C(cx - r, cy - k, cx - k, cy - r, cx, cy - r).C(cx + k, cy - r, cx + r, cy - k, cx + r, cy).Z()
        else:
            self.M(cx + r, cy).C(cx + r, cy - k, cx + k, cy - r, cx, cy - r).C(cx - k, cy - r, cx - r, cy - k, cx - r, cy)
            self.C(cx - r, cy + k, cx - k, cy + r, cx, cy + r).C(cx + k, cy + r, cx + r, cy + k, cx + r, cy).Z()
        return self

    def rrect(self, x, y, w, h, r, rot=0.0, hole=False):
        r = min(r, w / 2, h / 2)
        k = K * r
        q = Path()
        q.M(x + r, y).L(x + w - r, y).C(x + w - r + k, y, x + w, y + r - k, x + w, y + r)
        q.L(x + w, y + h - r).C(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h)
        q.L(x + r, y + h).C(x + r - k, y + h, x, y + h - r + k, x, y + h - r)
        q.L(x, y + r).C(x, y + r - k, x + r - k, y, x + r, y).Z()
        if hole: q = q.reversed()
        if rot: q = q.rotated(rot, x + w / 2, y + h / 2)
        self.cmds += q.cmds
        return self

    def map(self, f):
        p = Path(); p.cmds = [(op, [f(*pt) for pt in pts]) for op, pts in self.cmds]; return p

    def rotated(self, deg, cx, cy):
        a = math.radians(deg); c, s = math.cos(a), math.sin(a)
        return self.map(lambda x, y: (cx + (x - cx) * c - (y - cy) * s, cy + (x - cx) * s + (y - cy) * c))

    def reversed(self):
        """Reverses a single closed subpath (for holes)."""
        pts, segs = None, []
        cur = None
        for op, ps in self.cmds:
            if op == "M": start = cur = ps[0]
            elif op == "Z": pass
            else:
                segs.append((op, cur, ps)); cur = ps[-1]
        p = Path(); p.M(*cur)
        for op, a, ps in reversed(segs):
            if op == "L": p.L(*a)
            elif op == "Q": p.Q(*ps[0], *a)
            elif op == "C": p.C(*ps[1], *ps[0], *a)
        return p.Z()

    def d(self):
        out = []
        for op, ps in self.cmds:
            out.append(op + (" " if ps else "") + " ".join("%s %s" % (fmt(x), fmt(y)) for x, y in ps))
        return " ".join(out)


def art(name, tone, path, width=None):
    ART.setdefault(name, []).append((tone if width is None else "%s/%s" % (tone, fmt(width)), path.d()))


def P(): return Path()


def line(name, tone, width, *pts):
    art(name, tone, P().poly(list(pts), close=False), width)


# ---- The drawings (96-unit square; the tile spans 4..92) -------------------

def spindle(n="spindle"):
    cx, cy = 58, 36
    art(n, "shade", P().poly([(30, 52), (22, 82), (26, 82), (34, 54)]).poly([(60, 62), (70, 82), (74, 82), (64, 60)]).rrect(24, 77, 46, 3.4, 1.5))
    art(n, "light", P().circle(cx, cy, 24).circle(cx, cy, 19, hole=True))
    sp = P()
    for k in range(6):
        a = k * math.pi / 3 + 0.3
        sp.poly([(cx + 3 * math.cos(a + 1.57), cy + 3 * math.sin(a + 1.57)), (cx + 19.5 * math.cos(a), cy + 19.5 * math.sin(a)),
                 (cx - 3 * math.cos(a + 1.57), cy - 3 * math.sin(a + 1.57))])
    art(n, "light", sp.circle(cx, cy, 5))
    art(n, "deep", P().circle(cx, cy, 2))
    art(n, "light", P().M(14, 44).Q(16, 40, 21, 41).L(62, 58).Q(66, 61, 63, 65).Q(60, 67, 56, 65).L(16, 50).Q(12, 48, 14, 44).Z())
    line(n, "shade", 1.6, (18, 46), (58, 62))
    art(n, "light", P().M(20, 40).L(20, 30).Q(20, 27, 23, 27).L(27, 27).L(27, 40).Z())
    art(n, "e0a64e", P().circle(23.5, 31, 4.6))
    art(n, "b9782e", P().circle(23.5, 31, 2.2))
    line(n, "light", 0.9, (26, 28), (52, 13))


def moan(n="moan"):
    up, lo = P(), P()
    for i in range(12):
        x = 17 + i * 5.6
        t = (x - 47.8) / 31.0; a = abs(t)
        top = 46 - 24 * (1 - a ** 1.6) + 11 * math.exp(-(t / 0.2) ** 2)
        gap = 5 * (1 - a ** 1.4) + 0.8
        bot = 49 + 24 * (1 - a ** 1.8) ** 0.7
        h = max(48 - gap - top, 1.5); up.rrect(x - 1.9, 48 - gap - h, 3.8, h, 1.9)
        h = max(bot - 48 - gap, 1.5); lo.rrect(x - 1.9, 48 + gap, 3.8, h, 1.9)
    art(n, "light", up); art(n, "shade", lo)


def voyeur(n="voyeur"):
    for x, s in ((32, 1), (64, -1)):
        art(n, "light", P().M(x - 11, 62).L(x - 9, 34).Q(x - 8, 26, x, 26).Q(x + 8, 26, x + 9, 34).L(x + 11, 62).Z())
        art(n, "shade", P().poly([(x + s * 4, 28), (x + s * 9.5, 36), (x + s * 11, 62), (x + s * 5, 62)]))
        art(n, "light", P().circle(x, 66, 13))
        art(n, "0d1b2c", P().circle(x, 66, 9.5))
        art(n, "1d4d78", P().circle(x - 1.5, 64.5, 7))
        art(n, "5fd0ffcc", P().circle(x - 3.5, 62, 2.6))
    art(n, "shade", P().rrect(40, 40, 16, 9, 3))
    art(n, "light", P().circle(48, 44.5, 3.4))


def jot(n="jot"):
    def note(x, y, rot, col, edge, tape, scr):
        cx, cy = x + 15, y + 15
        art(n, edge, P().rrect(x - 0.6, y - 0.6, 31.2, 31.2, 3, rot))
        art(n, col, P().rrect(x, y, 30, 30, 2.5, rot))
        art(n, tape + "d9", P().rrect(x + 9, y - 3, 12, 6, 0.5, 0).rotated(rot, cx, cy))
        art(n, "2b2824", P().poly([(x + a, y + b) for a, b in scr], close=False).rotated(rot, cx, cy), 1.6)
    s1 = [(7, 12), (13, 9), (10, 14), (19, 10), (16, 15), (23, 12)]
    s2 = [(6, 11), (20, 11), (14, 16), (7, 20), (21, 19)]
    note(14, 16, -10, "fbe79a", "d9b94a", "e8c95c", s1)
    note(50, 14, 9, "b9e3a3", "78b45c", "8fc46f", s2)
    note(16, 50, 7, "c9b8ec", "8f78c9", "a58fd8", s2)
    note(48, 50, -6, "a9d3f2", "5f9fd2", "79b2e0", s1)
    note(32, 32, -2, "f4f1ea", "cbbfa9", "e8b8a0", s1)


def vellum(n="vellum"):
    art(n, "light", P().rrect(24, 22, 48, 52, 0))
    art(n, "shade", P().rrect(24, 22, 7, 52, 0))
    art(n, "light", P().rrect(18, 14, 60, 11, 5.5).rrect(18, 71, 60, 11, 5.5))
    art(n, "shade", P().rrect(18, 20, 60, 5, 2.5).rrect(18, 71, 60, 5, 2.5))
    art(n, "8a3a2a", P().circle(18, 19.5, 4).circle(78, 19.5, 4).circle(18, 76.5, 4).circle(78, 76.5, 4))
    art(n, "e2b04a", P().rrect(35, 31, 13, 13, 1.5))
    line(n, "7c2731", 2, (38, 34), (41.5, 41), (45, 34))
    t = P()
    for x, y, w in [(51, 32, 15), (51, 37, 15), (51, 42, 12), (35, 49, 31), (35, 54, 31), (35, 59, 26), (35, 64, 20)]:
        t.rrect(x, y, w, 2.2, 1.1)
    art(n, "8b6f55", t)


def splicy(n="splicy"):
    art(n, "light", P().rrect(16, 15, 64, 47, 7))
    h = P()
    for x in (22, 33, 44.5, 56, 67):
        for y in (21, 52): h.rrect(x, y, 7, 4.5, 1.2)
    art(n, "cut", h)
    art(n, "shade", P().rrect(21, 28, 54, 21, 3))
    art(n, "cut", P().poly([(43, 31), (55, 38.5), (43, 46)]))
    line(n, "b9b4ae", 5, (34, 50), (62, 76))
    line(n, "light", 5, (62, 50), (34, 76))
    art(n, "7a7570", P().circle(48, 63, 2.6))
    art(n, "light", P().circle(30, 80, 9).circle(30, 80, 5, hole=True))
    art(n, "b9b4ae", P().circle(66, 80, 9).circle(66, 80, 5, hole=True))


def tatami(n="tatami"):
    # Tatami mats laid in a room: panels of woven straw.
    art(n, "light", P().rrect(16, 16, 31, 30, 4).rrect(51, 46, 13, 34, 4).rrect(68, 46, 12, 34, 4))
    art(n, "shade", P().rrect(16, 50, 31, 30, 4).rrect(51, 16, 29, 26, 4))
    weave = P()
    for y in (24, 31, 38): weave.rrect(21, y - 0.8, 21, 1.6, 0.8)
    for x in (59, 66, 73): weave.rrect(x - 0.8, 21, 1.6, 16, 0.8)
    art(n, "deep", weave)


def loom(n="loom"):
    # A rigid-heddle table loom: wooden sides, the warp beam with red warp threads,
    # the heddle bar and a band of finished cloth at the front beam.
    reds = ["c8323c", "9e2240", "e0452f", "b8263f"]
    art(n, "light", P().rrect(18, 12, 9, 76, 4.5).rrect(69, 12, 9, 76, 4.5))
    art(n, "shade", P().rrect(22, 12, 5, 76, 2.5).rrect(73, 12, 5, 76, 2.5))
    art(n, "light", P().rrect(24, 14, 48, 10, 5))
    warp = P()
    for k in range(10):
        x = 29.5 + k * 4.1
        art(n, reds[k % 4], P().rrect(x - 1, 20, 2, 54, 1))
    art(n, "light", P().rrect(20, 33, 56, 5, 2.5))
    art(n, "shade", P().rrect(20, 44, 56, 4, 2))
    cloth = P()
    for r in range(4):
        cloth.rrect(28, 58 + r * 3.6, 40, 2.4, 1.2)
    art(n, "c8323c", cloth)
    art(n, "9e2240", P().M(28, 56).L(68, 56).L(68, 57.4).L(28, 57.4).Z())
    art(n, "light", P().rrect(20, 72, 56, 7, 3.5))
    art(n, "deep", P().circle(80, 18, 5.5).circle(80, 18, 2.2, hole=True))
    art(n, "deep", P().circle(80, 76, 5.5).circle(80, 76, 2.2, hole=True))


def kite_spool(n="spindle"):
    # (Unused alternative) a kite-string spindle: white thread wound between two red discs on a red handle.
    red, redk = "e0452f", "b8321f"
    rot = lambda p: p.rotated(-45, 48, 48)
    art(n, red, rot(P().M(6, 48).Q(6, 45, 10, 45).L(86, 45.6).Q(90, 46, 90, 48).Q(90, 50, 86, 50.4).L(10, 51).Q(6, 51, 6, 48).Z()))
    art(n, "light", rot(P().rrect(33, 30, 30, 36, 4)))
    bands = P()
    for x in (39, 45, 51, 57): bands.M(x, 31).Q(x + 3, 48, x, 65)
    art(n, "shade", rot(bands), 1.2)
    art(n, redk, rot(P().rrect(27.5, 25, 7, 46, 3.5).rrect(61.5, 25, 7, 46, 3.5)))
    art(n, red, rot(P().rrect(29, 25, 5.5, 46, 2.75).rrect(63, 25, 5.5, 46, 2.75)))
    art(n, "ffffff66", rot(P().rrect(35, 33, 26, 4, 2)))


def assuit(n="assuit"):
    art(n, "light", P().M(24, 12).L(60, 12).L(74, 26).L(74, 84).L(24, 84).Z())
    art(n, "shade", P().poly([(60, 12), (74, 26), (60, 26)]))
    t = P()
    for y, w in [(34, 38), (41, 38), (48, 30)]: t.rrect(32, y, w, 3, 1.5)
    art(n, "a59c90", t)
    line(n, "d2a23a", 2.6, (32, 62), (37, 56), (42, 62), (47, 56), (52, 62), (57, 56), (62, 62), (66, 58))
    line(n, "d2a23a", 2.6, (32, 72), (37, 66), (42, 72), (47, 66), (52, 72), (57, 66), (62, 72), (66, 68))


def quil(n="quil"):
    art(n, "light", P().M(76, 14).Q(46, 16, 30, 50).Q(26, 60, 28, 66).Q(36, 64, 44, 60).Q(70, 46, 76, 14).Z())
    art(n, "shade", P().M(76, 14).Q(60, 40, 44, 60).Q(36, 64, 28, 66).Q(52, 50, 76, 14).Z())
    line(n, "deep", 2, (72, 18), (34, 62))
    art(n, "deep", P().poly([(28, 66), (33, 64), (22, 80), (21, 79)]))
    art(n, "deep", P().M(20, 84).Q(22, 80, 24, 84).Q(24, 86.5, 22, 86.5).Q(20, 86.5, 20, 84).Z())


def kaleidoscope(n="kaleidoscope"):
    cx, cy, r = 48, 48, 32
    for i in range(6):
        a0, a1 = math.radians(-90 + 60 * i), math.radians(-30 + 60 * i)
        tri = P().poly([(cx, cy), (cx + r * math.cos(a0), cy + r * math.sin(a0)), (cx + r * math.cos(a1), cy + r * math.sin(a1))])
        art(n, "light" if i % 2 == 0 else "deep", tri)
    art(n, "light", P().circle(cx, cy, 9))
    art(n, "3a9fe0", P().circle(cx, cy, 5.5))


def qupid(n="qupid"):
    art(n, "light", P().M(48, 80).Q(14, 58, 14, 36).Q(14, 20, 30, 20).Q(41, 20, 48, 31).Q(55, 20, 66, 20).Q(82, 20, 82, 36).Q(82, 58, 48, 80).Z())
    art(n, "shade", P().M(48, 80).Q(70, 64, 78, 46).Q(74, 60, 48, 80).Z())
    art(n, "cut", P().poly([(41, 36), (60, 47), (41, 58)]))


def date(n="date"):
    pass  # Maya day sign (`app date @maya 6`), drawn from Dreamroot's traces


def abacus(n="abacus"):
    art(n, "light", P().rrect(16, 16, 64, 64, 6).rrect(22, 22, 52, 52, 3, hole=True))
    rods = P()
    for y in (34, 48, 62): rods.rrect(22, y - 1, 52, 2, 1)
    art(n, "shade", rods)
    for y, xs in ((34, [28, 35, 56]), (48, [28, 49, 56, 63]), (62, [28, 35, 42, 63])):
        for i, x in enumerate(xs):
            art(n, "e0a64e" if (x > 45) else "light", P().rrect(x - 3.4, y - 4.6, 6.8, 9.2, 3.4))


def bell(n="bell"):
    art(n, "light", P().M(48, 14).Q(54, 14, 54, 20).Q(72, 24, 72, 46).L(72, 62).L(80, 70).L(16, 70).L(24, 62).L(24, 46).Q(24, 24, 42, 20).Q(42, 14, 48, 14).Z())
    art(n, "shade", P().M(58, 24).Q(72, 30, 72, 46).L(72, 62).L(80, 70).L(66, 70).Q(64, 40, 58, 24).Z())
    art(n, "light", P().M(40, 74).L(56, 74).Q(56, 82, 48, 82).Q(40, 82, 40, 74).Z())
    art(n, "e8583e", P().circle(70, 22, 8))


def flirt(n="flirt"):
    # Two open mouths facing each other, chatting: lips in two tones, a dark
    # mouth with a row of teeth, and three talk lines between them.
    S = 0.075

    def mouth(side):
        def f(x, y):
            gx = 8 + (x - 130) * S
            return (gx if side == 1 else 96 - gx, 48 + (y - 700) * S)
        whole = (P().M(140, 705).C(250, 610, 380, 470, 455, 465).Q(490, 462, 515, 488).Q(540, 462, 570, 470)
                 .C(620, 490, 612, 560, 572, 610).C(532, 660, 494, 688, 490, 708)
                 .C(494, 742, 560, 790, 566, 842).C(572, 900, 530, 935, 465, 932)
                 .C(330, 930, 230, 800, 140, 705).Z())
        upper = (P().M(140, 705).C(250, 610, 380, 470, 455, 465).Q(490, 462, 515, 488).Q(540, 462, 570, 470)
                 .C(620, 490, 612, 560, 574, 606).L(528, 590).C(430, 594, 300, 650, 190, 710).Z())
        inside = (P().M(190, 710).C(300, 676, 420, 602, 520, 596).C(506, 648, 470, 688, 474, 720)
                  .C(478, 752, 524, 782, 496, 798).C(420, 808, 300, 752, 190, 710).Z())
        teeth = (P().M(312, 664).C(400, 640, 468, 604, 516, 598).C(512, 622, 506, 642, 494, 648)
                 .C(430, 658, 370, 662, 312, 664).Z())
        art(n, "a01c2e", whole.map(f))
        art(n, "d8303f", upper.map(f))
        art(n, "3a0c14", inside.map(f))
        art(n, "f4f1ea", teeth.map(f))

    mouth(1); mouth(-1)
    art(n, "light", P().M(45.2, 44.6).Q(47.6, 43.8, 50, 41.8), 2.2)
    line(n, "light", 2.2, (45.2, 48.2), (51, 48))
    art(n, "light", P().M(45.2, 51.6).Q(47.6, 52.4, 50, 54.4), 2.2)


def spreadeagle(n="spreadeagle"):
    # A bold black, red and white spread eagle: wings out, head in profile,
    # red breast with white scallops, a fanned tail. Our own drawing.
    K, R, W = "ink", "c8323c", "paper"

    def feather(px, py, deg, dist, length, wid):
        a = math.radians(deg)
        cx, cy = px + dist * math.cos(a), py + dist * math.sin(a)
        rot = deg
        art(n, K, P().rrect(cx - length / 2, cy - wid / 2, length, wid, wid / 2).rotated(rot, cx, cy))
        art(n, W, P().rrect(cx - length / 2 + 3, cy - wid / 2 + 1.6, length - 6.5, wid - 3.2, (wid - 3.2) / 2).rotated(rot, cx, cy))
        art(n, R, P().rrect(cx - length / 2 + 5.5, cy - 1.1, length - 12, 2.2, 1.1).rotated(rot, cx, cy))

    for d in (60, 75, 90, 105, 120):
        feather(48, 64, d, 15, 18, 7.5)
    for side in (1, -1):
        for k, d in enumerate((174, 158, 142, 126, 110)):
            dd = d if side == 1 else 180 - d
            feather(40 if side == 1 else 56, 40, dd, 23 - k * 2.2, 25 - k * 2.4, 8)
    # upper wing bars
    for side in (1, -1):
        x = 8 if side == 1 else 56
        art(n, K, P().rrect(x, 33, 32, 9, 4.5))
        art(n, W, P().rrect(x + 3, 35, 26, 5, 2.5))
        art(n, R, P().rrect(x + 6, 36.4, 13, 2.2, 1.1))
    # talons
    for side in (1, -1):
        f = (lambda x: x) if side == 1 else (lambda x: 96 - x)
        line(n, K, 3.4, (f(42), 63), (f(35), 70))
        line(n, K, 2, (f(35), 70), (f(30), 70), (f(28), 73))
        line(n, K, 2, (f(35), 70), (f(33), 75))
    # body and breast
    art(n, K, P().M(37, 38).Q(35, 66, 48, 72).Q(61, 66, 59, 38).Q(48, 32, 37, 38).Z())
    art(n, W, P().poly([(40, 44), (42.5, 40), (45, 44), (48, 40), (51, 44), (53.5, 40), (56, 44), (55, 46.5), (41, 46.5)]))
    art(n, R, P().M(41, 48).L(55, 48).Q(56, 62, 48, 67).Q(40, 62, 41, 48).Z())
    sc = P()
    for y, w in ((53, 6), (58, 6), (63, 3.5)):
        sc.M(48 - w, y).Q(48 - w / 2, y + 2.4, 48, y).Q(48 + w / 2, y + 2.4, 48 + w, y)
    art(n, W, sc, 1.1)
    # head in profile, facing left
    art(n, K, P().M(39, 38).Q(37, 30, 41, 24).Q(46, 16, 55, 18).Q(59, 21, 58, 30).L(57, 38).Z())
    art(n, W, P().M(44, 21.5).L(32, 23).Q(26, 25, 28.5, 31.5).Q(31, 29, 34, 28.5).L(44, 28.5).Z())
    art(n, R, P().M(43, 22.6).L(32.5, 24).Q(28.5, 25.5, 29.8, 29.4).Q(31.5, 27.8, 34, 27.5).L(43, 27.5).Z())
    art(n, W, P().M(45, 23.5).Q(49.5, 20, 54, 23).Q(49.5, 27, 45, 23.5).Z())
    art(n, K, P().circle(49.5, 23.4, 1.4))


def mesh(n="mesh"):
    nodes = [(26, 26), (70, 28), (28, 70), (68, 68), (48, 47)]
    for a, b in [(0, 4), (1, 4), (2, 4), (3, 4), (0, 1), (2, 3), (0, 2), (1, 3)]:
        line(n, "shade", 3.2, nodes[a], nodes[b])
    for i, (x, y) in enumerate(nodes):
        art(n, "light", P().circle(x, y, 9 if i == 4 else 7.5))
    art(n, "7fe0a0", P().circle(48, 47, 4))


def gaze(n="gaze"):
    art(n, "light", P().rrect(12, 20, 72, 56, 6))
    art(n, "shade", P().rrect(18, 26, 60, 44, 3))
    art(n, "deep", P().poly([(18, 70), (40, 42), (58, 62), (66, 54), (78, 66), (78, 70)]))
    art(n, "cut", P().poly([(18, 70), (30, 56), (44, 70)]))
    art(n, "f2c14e", P().circle(64, 38, 6))


def gestalt(n="gestalt"):
    art(n, "light", P().circle(36, 38, 20))
    art(n, "shade", P().rrect(44, 46, 34, 34, 4))
    art(n, "e8783e", P().poly([(28, 82), (44, 52), (60, 82)]))


def sexshop(n="sexshop"):
    line(n, "shade", 4.5, (36, 36), (36, 26))
    art(n, "light", P().poly([(20, 34), (76, 34), (72, 84), (24, 84)]))
    art(n, "shade", P().poly([(62, 34), (76, 34), (72, 84), (64, 84)]))
    art(n, "cut", P().circle(38, 44, 3).circle(58, 44, 3))
    art(n, "light", P().M(38, 44).L(38, 30).Q(38, 18, 48, 18).Q(58, 18, 58, 30).L(58, 44).L(54, 44).L(54, 30).Q(54, 22, 48, 22).Q(42, 22, 42, 30).L(42, 44).Z())
    art(n, "e2b04a", P().M(48, 74).Q(38, 67, 38, 61).Q(38, 56, 43, 56).Q(46, 56, 48, 59).Q(50, 56, 53, 56).Q(58, 56, 58, 61).Q(58, 67, 48, 74).Z())


def polyamour(n="polyamour"):
    c, t, b = (48, 48), (48, 14), (48, 84)
    l0, r0, l1, r1 = (18, 31), (78, 31), (18, 66), (78, 66)
    art(n, "light", P().poly([t, r0, c, l0]))
    art(n, "shade", P().poly([l0, c, b, l1]))
    art(n, "deep", P().poly([c, r0, r1, b]))
    art(n, "e8783e", P().circle(48, 48, 3.5))


def mirror(n="mirror"):
    art(n, "light", P().rrect(42, 60, 12, 28, 5))
    art(n, "light", P().circle(48, 40, 26))
    art(n, "2c4a63", P().circle(48, 40, 20))
    art(n, "8fd3ff", P().circle(44, 36, 13))
    art(n, "ffffffaa", P().poly([(34, 34), (44, 24), (48, 26), (36, 38)]))


def sexport(n="sexport"):
    # A game controller: two grips, a cross pad cut out of the body, and four
    # buttons in warm colours.
    body = P().M(30, 26).L(66, 26).Q(82, 26, 85, 46).L(88, 66).Q(89, 78, 79, 78).Q(72, 78, 66, 68).L(62, 62)
    body.L(34, 62).L(30, 68).Q(24, 78, 17, 78).Q(7, 78, 8, 66).L(11, 46).Q(14, 26, 30, 26).Z()
    art(n, "light", body)
    art(n, "shade", P().M(85, 46).L(88, 66).Q(89, 78, 79, 78).Q(84, 70, 82, 58).Q(80, 50, 85, 46).Z())
    art(n, "cut", P().rrect(23, 40, 6, 18, 2).rrect(17, 46, 18, 6, 2))
    for (x, y), tone in (((66, 38), "f5b942"), ((74, 45), "e8583e"), ((58, 45), "38bdf8"), ((66, 52), "34d399")):
        art(n, tone, P().circle(x, y, 4.2))
    art(n, "shade", P().rrect(40, 40, 6, 3.5, 1.7).rrect(50, 40, 6, 3.5, 1.7))


def valentine(n="valentine"):
    # A love letter: an envelope, its flap shaded, sealed with a red wax heart.
    art(n, "light", P().rrect(12, 26, 72, 48, 6))
    art(n, "shade", P().poly([(13, 29), (48, 56), (83, 29), (83, 27), (13, 27)]))
    art(n, "shade", P().poly([(13, 72), (38, 50), (42, 53), (17, 74)]).poly([(83, 72), (58, 50), (54, 53), (79, 74)]))
    art(n, "9e1230", P().circle(48, 56, 11))
    heart = P().M(48, 63).C(41, 58, 39.5, 54.5, 41, 52).C(42.5, 49.5, 46.5, 49.5, 48, 52.5).C(49.5, 49.5, 53.5, 49.5, 55, 52).C(56.5, 54.5, 55, 58, 48, 63).Z()
    art(n, "f6d4dc", heart)


DRAW = [spindle, loom, moan, voyeur, jot, vellum, splicy, tatami, assuit, quil, kaleidoscope, qupid, abacus, bell, flirt,
        spreadeagle, mesh, gaze, gestalt, sexshop, polyamour, mirror, sexport, valentine]


def main():
    for f in DRAW: f()
    lines = ["# art:begin (written by scripts/brand/app_art.py; do not edit by hand)"]
    for name, layers in ART.items():
        for tone, d in layers:
            lines.append("art %s %s %s" % (name, tone, d))
    lines.append("# art:end")
    text = SRC.read_text()
    block = "\n".join(lines)
    if "# art:begin" in text:
        text = re.sub(r"# art:begin.*?# art:end", lambda m: block, text, flags=re.S)
    else:
        text = text.replace("\nfile folder ", "\n" + block + "\n\nfile folder ", 1)
    SRC.write_text(text)
    print("app art: %d apps, %d layers" % (len(ART), sum(len(v) for v in ART.values())))


if __name__ == "__main__":
    main()
