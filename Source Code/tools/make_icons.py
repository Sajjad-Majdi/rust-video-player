"""App icon of Rust Video Player, same family as Rust File Explorer / Rust Task Manager: light gray rounded tile,
one flat dark glyph: a centred play triangle.
Usage: python tools/make_icons.py [preview.png]   -> rvp/assets/app.ico (also the icon of video files)"""
import math
import os


from PIL import Image, ImageChops, ImageDraw, ImageFilter

HERE = os.path.dirname(os.path.abspath(__file__))
S = 1024
SIZES = [(16, 16), (20, 20), (24, 24), (32, 32), (40, 40), (48, 48), (64, 64), (128, 128), (256, 256)]
TOP, BOT, INK = (236, 237, 239, 255), (214, 216, 220, 255), (72, 76, 83, 255)


def solid(c):
    return Image.new("RGBA", (S, S), c)


def rounded_triangle(pts, r):
    """Triangle with round corners: shrink about the incentre by r, then draw with a round pen of radius r."""
    a, b, c = pts
    la, lb, lc = math.dist(b, c), math.dist(a, c), math.dist(a, b)
    per = la + lb + lc
    ix = (la * a[0] + lb * b[0] + lc * c[0]) / per
    iy = (la * a[1] + lb * b[1] + lc * c[1]) / per
    area = abs((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])) / 2
    k = 1 - r / (2 * area / per)
    q = [(ix + (x - ix) * k, iy + (y - iy) * k) for x, y in pts]
    m = Image.new("L", (S, S), 0)
    d = ImageDraw.Draw(m)
    d.polygon(q, fill=255)
    for i in range(3):
        d.line([q[i], q[(i + 1) % 3]], fill=255, width=2 * r)
        x, y = q[i]
        d.ellipse([x - r, y - r, x + r, y + r], fill=255)
    m = m.filter(ImageFilter.GaussianBlur(9)).point(lambda v: 255 if v > 127 else 0)
    return m.filter(ImageFilter.GaussianBlur(1.2))


def icon(px=256):
    """Small sizes get a slightly larger triangle so it stays crisp."""
    small = px <= 24
    grad = Image.new("RGBA", (S, S))
    gd = ImageDraw.Draw(grad)
    for y in range(S):
        f = y / (S - 1)
        gd.line([(0, y), (S, y)], fill=tuple(int(TOP[i] + (BOT[i] - TOP[i]) * f) for i in range(4)))
    tile = Image.new("L", (S, S), 0)
    ImageDraw.Draw(tile).rounded_rectangle([48, 48, S - 48, S - 48], radius=230, fill=255)
    im = solid((0, 0, 0, 0))
    im.paste(grad, (0, 0), tile)

    # Triangle: the visible shape is centred (its round box, then a small optical push right:
    # a quarter of the way to the centroid).
    r, w, h = (44, 560, 600) if small else (46, 520, 560)
    tri = rounded_triangle([(200, 200), (200, 200 + h), (200 + w, 200 + h / 2)], r)
    bb = tri.getbbox()
    push = (bb[2] - bb[0]) / 24
    tri = ImageChops.offset(tri, round(S / 2 - (bb[0] + bb[2]) / 2 + push), round(S / 2 - (bb[1] + bb[3]) / 2))
    im.paste(solid(INK), (0, 0), tri)
    return im


if __name__ == "__main__":
    big = icon()
    frames = [icon(s[0]).resize(s, Image.LANCZOS) for s in SIZES]
    out = os.path.join(HERE, "..", "rvp", "assets", "app.ico")
    frames[-1].save(out, sizes=SIZES, append_images=frames[:-1])
