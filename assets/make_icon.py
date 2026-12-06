"""Talaria's icon: a 32x32 pixel-art girl (black bob, straight bangs, white headband) glancing to
the side, black on an off-white tile like the Hermes logo, with one grey for shading. Placed by hand,
row by row. Big sizes are whole-pixel upscales; small ones are reduced and snapped back to the three
colours, so nothing blurs. Run from the repo root: python assets/make_icon.py"""
import sys
from PIL import Image

N = 32
INK, PAPER, GREY = "#", ".", "+"

def grid():
    return [[PAPER] * N for _ in range(N)]

def spans(g, rows, ch):
    for y, segs in rows.items():
        for x0, x1 in segs:
            for x in range(x0, x1 + 1):
                g[y][x] = ch

def dots(g, pts, ch):
    for x, y in pts:
        g[y][x] = ch

def clothes(g, neck=(13, 17), collar=True):
    a, b = neck
    spans(g, {27: [(9, 26)], 28: [(7, 28)], 29: [(5, 29)], 30: [(4, 30)], 31: [(3, 30)]}, INK)
    if collar:  # a V collar showing the neck
        spans(g, {27: [(a, b)], 28: [(a + 1, b - 1)], 29: [(a + 2, b - 2)]}, PAPER)

def glance(shade):
    g = grid()
    hair = {1: [(12, 19)], 2: [(10, 21)], 3: [(8, 23)], 4: [(7, 24)], 5: [(6, 25)], 6: [(5, 26)], 7: [(5, 26)]}
    for y in range(8, 24):
        hair[y] = [(4, 27)]
    hair.update({24: [(3, 9), (22, 28)], 25: [(3, 7), (24, 28)], 26: [(3, 5), (26, 28)]})  # flicked ends
    spans(g, hair, INK)
    dots(g, [(6, 7), (7, 6), (8, 5), (9, 5), (10, 4), (11, 4)] + [(x, 3) for x in range(12, 20)] + [(20, 4), (21, 4), (22, 5), (23, 5), (24, 6), (25, 7)], PAPER)
    face = {12: [(8, 23)], 13: [(8, 23)], 14: [(8, 23)], 15: [(8, 23)], 16: [(8, 23)], 17: [(8, 23)], 18: [(9, 22)],
            19: [(9, 22)], 20: [(10, 21)], 21: [(11, 20)], 22: [(13, 18)], 23: [(14, 17)]}
    spans(g, face, PAPER)
    dots(g, [(9, 12), (13, 12), (18, 12), (22, 12)], INK)
    # Eyes looking to our left: the dark pupil sits at the left of each eye.
    spans(g, {14: [(10, 13), (18, 21)], 15: [(10, 11), (18, 19)], 16: [(10, 11), (18, 19)]}, INK)
    if shade:
        spans(g, {15: [(12, 13), (20, 21)]}, GREY)
    dots(g, [(14, 20), (15, 20)], INK)  # mouth
    spans(g, {24: [(13, 18)], 25: [(13, 18)], 26: [(13, 18)]}, PAPER)
    clothes(g, neck=(13, 18))
    if shade:
        dots(g, [(23, 13), (23, 14), (23, 15), (22, 18), (22, 19), (21, 20), (20, 21)], GREY)
        spans(g, {24: [(14, 17)]}, GREY)
        dots(g, [(21, 6), (22, 7), (23, 8), (24, 9)], GREY)
    return g


COLOURS = {INK: (22, 20, 28), PAPER: (246, 244, 238), GREY: (150, 148, 144)}


def sprite():
    g = glance(True)
    im = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    r = 4  # stepped rounded corners
    for y in range(N):
        for x in range(N):
            dx = max(r - 1 - x, x - (N - r), 0); dy = max(r - 1 - y, y - (N - r), 0)
            if dx * dx + dy * dy <= (r - 0.5) ** 2:
                im.putpixel((x, y), (*COLOURS[g[y][x]], 255))
    return im


def reduced(im, size):
    """A smaller copy snapped to the three colours (and clear or opaque), so it stays crisp."""
    small = im.resize((size, size), Image.BOX)
    out = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    for y in range(size):
        for x in range(size):
            r, g, b, a = small.getpixel((x, y))
            if a < 128:
                continue
            nearest = min(COLOURS.values(), key=lambda c: sum((p - q) ** 2 for p, q in zip(c, (r, g, b))))
            out.putpixel((x, y), (*nearest, 255))
    return out


def build(root):
    base = sprite()
    up = lambda k: base.resize((N * k, N * k), Image.NEAREST)
    sizes = {16: reduced(base, 16), 20: reduced(base, 20), 24: reduced(base, 24), 32: base, 40: reduced(up(2), 40),
             48: reduced(up(2), 48), 64: up(2), 96: up(3), 128: up(4), 256: up(8)}
    sizes[256].save(f"{root}/assets/icon.png")
    order = sorted(sizes, reverse=True)
    sizes[256].save(f"{root}/assets/icon.ico", format="ICO", bitmap_format="bmp", sizes=[(s, s) for s in order],
                    append_images=[sizes[s] for s in order[1:]])
    return sizes


if __name__ == "__main__":
    build(sys.argv[1] if len(sys.argv) > 1 else ".")
