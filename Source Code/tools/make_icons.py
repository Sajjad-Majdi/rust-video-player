"""Icons of RPlayer, same family as Rust File Explorer / Rust Task Manager:
- app.ico: light gray rounded tile with a centred dark play triangle (app + video files)
- sub.ico: same shape with a subtle slate-blue tint (subtitle files)
- music.ico: same light gray rounded tile with a centred dark music note (music files)
Usage: python tools/make_icons.py [preview.png]"""
import io
import math
import os
import struct
import sys

from PIL import Image, ImageDraw, ImageFilter

HERE = os.path.dirname(os.path.abspath(__file__))
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
APP_PAL = ((236, 237, 239), (214, 216, 220), (72, 76, 83))
SUB_PAL = ((216, 229, 248), (186, 205, 236), (54, 76, 132))


def rounded_triangle_mask(ss, pts, r):
    """Exact rounded triangle mask (Minkowski sum of inset triangle and disk of radius r)."""
    a, b, c = pts
    la, lb, lc = math.dist(b, c), math.dist(a, c), math.dist(a, b)
    per = la + lb + lc
    ix = (la * a[0] + lb * b[0] + lc * c[0]) / per
    iy = (la * a[1] + lb * b[1] + lc * c[1]) / per
    area = abs((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])) / 2
    k = 1.0 - r / (2.0 * area / per)
    q = [(ix + (x - ix) * k, iy + (y - iy) * k) for x, y in pts]

    m = Image.new("L", (ss, ss), 0)
    d = ImageDraw.Draw(m)
    d.polygon(q, fill=255)
    for i in range(3):
        p0, p1 = q[i], q[(i + 1) % 3]
        dx, dy = p1[0] - p0[0], p1[1] - p0[1]
        length = math.hypot(dx, dy)
        nx, ny = -dy / length * r, dx / length * r
        d.polygon(
            [
                (p0[0] + nx, p0[1] + ny),
                (p1[0] + nx, p1[1] + ny),
                (p1[0] - nx, p1[1] - ny),
                (p0[0] - nx, p0[1] - ny),
            ],
            fill=255,
        )
        d.ellipse([p0[0] - r, p0[1] - r, p0[0] + r, p0[1] + r], fill=255)
    return m


def music_note_mask(ss, small):
    """Two beamed notes; all corners soft like the ones of the play triangle."""
    m = Image.new("L", (ss, ss), 0)
    d = ImageDraw.Draw(m)
    w, h, rx, ry = [k * ss for k in ((0.074, 0.12, 0.106, 0.084) if small else (0.066, 0.108, 0.1, 0.078))]
    heads = ((0.345 * ss, 0.69 * ss), (0.64 * ss, 0.635 * ss))
    (x1, y1), (x2, y2) = [(cx + rx - w, cy) for cx, cy in heads]
    t1, t2 = 0.3 * ss, 0.245 * ss
    d.polygon([(x1, t1), (x2 + w, t2), (x2 + w, t2 + h), (x1, t1 + h)], fill=255)
    d.rectangle([x1, t1 + h / 4, x1 + w, y1], fill=255)
    d.rectangle([x2, t2 + h / 4, x2 + w, y2], fill=255)
    ca, sa = math.cos(math.radians(-18)), math.sin(math.radians(-18))
    for cx, cy in heads:
        ring = [(rx * math.cos(a), ry * math.sin(a)) for a in (math.tau * k / 72 for k in range(72))]
        d.polygon([(cx + x * ca - y * sa, cy + x * sa + y * ca) for x, y in ring], fill=255)
    soft = m.filter(ImageFilter.GaussianBlur(0.016 * ss))
    return soft.point(lambda v: 255 if v > 127 else 0)


def render_icon(px, pal, glyph="play"):
    """Render directly at an exact integer supersampling factor and box-filter down.

    Full-bleed RGB + separate alpha box-averaging eliminates Lanczos overshoot halos
    and dark corner fringes that otherwise make small (16-24 px) icons look blocky.
    """
    top, bot, ink = pal
    scale = 16 if px <= 64 else (8 if px <= 128 else 4)
    ss = px * scale

    margin = max(1, round(px * 0.05)) * scale
    y0, y1 = margin, ss - margin - 1
    rgb = Image.new("RGB", (ss, ss))
    rd = ImageDraw.Draw(rgb)
    for y in range(ss):
        f = max(0.0, min(1.0, (y - y0) / max(1, y1 - y0)))
        col = tuple(int(round(top[i] + (bot[i] - top[i]) * f)) for i in range(3))
        rd.line([(0, y), (ss - 1, y)], fill=col)

    rad = round(px * 0.22 * scale)
    tile = Image.new("L", (ss, ss), 0)
    ImageDraw.Draw(tile).rounded_rectangle([margin, margin, ss - margin - 1, ss - margin - 1], radius=rad, fill=255)

    small = px <= 24
    if glyph == "music":
        mask = music_note_mask(ss, small)
    else:
        tw = (0.46 if small else 0.43) * ss
        th = (0.50 if small else 0.47) * ss
        tr = (0.042 if small else 0.044) * ss
        x_left = (ss - tw) * 0.5 + tw * 0.055
        if px <= 32:
            x_left = round(x_left / scale) * scale
        y_top = (ss - th) * 0.5
        mask = rounded_triangle_mask(
            ss,
            [(x_left, y_top), (x_left, y_top + th), (x_left + tw, y_top + th * 0.5)],
            tr,
        )
    rgb.paste(Image.new("RGB", (ss, ss), ink), (0, 0), mask)

    out_rgb = rgb.resize((px, px), Image.BOX)
    out_a = tile.resize((px, px), Image.BOX)
    out = out_rgb.convert("RGBA")
    out.putalpha(out_a)
    return out


def encode_dib_32(im):
    """32-bit BGRA ICO DIB (XOR + 1-bit AND mask) for maximum Windows Shell fidelity."""
    w, h = im.size
    rgba = im.tobytes("raw", "RGBA")
    xor = bytearray(w * h * 4)
    and_stride = ((w + 31) // 32) * 4
    and_mask = bytearray(and_stride * h)
    for y in range(h):
        src_y = h - 1 - y
        src_row = src_y * w * 4
        dst_row = y * w * 4
        and_row = y * and_stride
        for x in range(w):
            si = src_row + x * 4
            di = dst_row + x * 4
            r, g, b, a = rgba[si], rgba[si + 1], rgba[si + 2], rgba[si + 3]
            xor[di] = b
            xor[di + 1] = g
            xor[di + 2] = r
            xor[di + 3] = a
            if a == 0:
                and_mask[and_row + (x >> 3)] |= 0x80 >> (x & 7)
    hdr = struct.pack("<IIIHHIIIIII", 40, w, h * 2, 1, 32, 0, len(xor) + len(and_mask), 0, 0, 0, 0)
    return hdr + bytes(xor) + bytes(and_mask)


def encode_png(im):
    buf = io.BytesIO()
    im.save(buf, format="PNG", optimize=True)
    return buf.getvalue()


def save_ico(path, pal, glyph="play"):
    payloads = []
    for sz in SIZES:
        im = render_icon(sz, pal, glyph)
        data = encode_dib_32(im) if sz <= 64 else encode_png(im)
        payloads.append((sz, data))

    offset = 6 + 16 * len(payloads)
    header = struct.pack("<HHH", 0, 1, len(payloads))
    entries = bytearray()
    body = bytearray()
    for sz, data in payloads:
        w = 0 if sz >= 256 else sz
        entries.extend(struct.pack("<BBBBHHII", w, w, 0, 0, 1, 32, len(data), offset))
        body.extend(data)
        offset += len(data)
    with open(path, "wb") as f:
        f.write(header)
        f.write(entries)
        f.write(body)


if __name__ == "__main__":
    assets = os.path.join(HERE, "..", "rvp", "assets")
    save_ico(os.path.join(assets, "app.ico"), APP_PAL, "play")
    save_ico(os.path.join(assets, "sub.ico"), SUB_PAL, "play")
    save_ico(os.path.join(assets, "music.ico"), APP_PAL, "music")
    if len(sys.argv) > 1:
        sheet = Image.new("RGBA", (340, 204), (16, 28, 42, 255))
        for row, (pal, glyph) in enumerate(((APP_PAL, "play"), (SUB_PAL, "play"), (APP_PAL, "music"))):
            x = 16
            for sz in (48, 32, 24, 20, 16):
                im = render_icon(sz, pal, glyph)
                sheet.alpha_composite(im, (x, 12 + row * 64 + (48 - sz) // 2))
                x += sz + 18
        sheet.save(sys.argv[1])
