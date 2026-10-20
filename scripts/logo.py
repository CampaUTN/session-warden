"""Draws the Session Warden logo, a camera-lens eye, and writes every asset the app uses.

    py -3 scripts/logo.py        # needs Pillow

  assets/warden.svg                vector version (README, anything that scales)
  assets/warden-1024.png, -256.png the logo (README, About, window icon)
  assets/warden.ico                the Windows exe and .warden files (32-256 px)
  assets/tray-<n>.png              the tray, one per size Windows uses (100%-300% scaling)

Everything comes from the same shapes below, so changing the logo means changing them here.
"""
import math
import struct
from pathlib import Path

from PIL import Image, ImageDraw

ASSETS = Path(__file__).resolve().parent.parent / "assets"
N = 2048  # drawn large and scaled down, for smooth edges

GOLD = (240, 200, 60, 255)
DARK = (34, 28, 10, 255)
LENS = (20, 22, 30, 255)
PUPIL = (5, 5, 8, 255)
RED = (230, 40, 40, 255)
GLINT = (255, 255, 255, 235)


def almond(cx, cy, w, h, steps=200):
    """An eye outline: two arcs meeting at sharp corners."""
    top = [(cx + w * t, cy - h * (1 - t * t) ** 0.85) for t in (-1 + 2 * i / steps for i in range(steps + 1))]
    bottom = [(cx + w * t, cy + h * (1 - t * t) ** 0.85) for t in (1 - 2 * i / steps for i in range(steps + 1))]
    return top + bottom


def shapes(size, rec=True):
    """The logo as a list of (kind, geometry, fill, stroke, width) in a size×size box."""
    s, c = size, size / 2
    hexagon = [(c + s * 0.11 * math.cos(math.radians(60 * k + 30)), c + s * 0.11 * math.sin(math.radians(60 * k + 30))) for k in range(6)]
    blades = []
    for k, (x, y) in enumerate(hexagon):
        a = math.radians(60 * k + 120)
        blades.append(("line", (x, y, x + s * 0.07 * math.cos(a), y + s * 0.07 * math.sin(a)), None, GOLD, s * 0.01))
    out = [
        ("polygon", almond(c, c, s * 0.47, s * 0.30), DARK, None, 0),  # rim
        ("polygon", almond(c, c, s * 0.445, s * 0.275), GOLD, None, 0),  # eye
        ("polygon", almond(c, c, s * 0.40, s * 0.235), DARK, None, 0),  # inner edge
        ("circle", (c, c, s * 0.215), GOLD, None, 0),  # lens barrel
        ("circle", (c, c, s * 0.185), LENS, None, 0),  # glass
        ("circle", (c, c, s * 0.165), None, GOLD, s * 0.012),  # focus ring
        *blades,  # aperture blades
        ("polygon", hexagon, None, GOLD, s * 0.012),  # aperture
        ("circle", (c, c, s * 0.05), PUPIL, None, 0),  # pupil
        ("circle", (c - s * 0.075, c - s * 0.075, s * 0.03), GLINT, None, 0),  # glint
    ]
    if rec:  # the "recording" light
        out.append(("circle", (s * 0.86, s * 0.2, s * 0.055), RED, DARK, s * 0.012))
    return out


def raster(size, rec=True):
    im = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    for kind, g, fill, stroke, width in shapes(N, rec):
        w = int(round(width))
        if kind == "polygon":
            d.polygon(g, fill=fill, outline=stroke, width=w if stroke else 1)
        elif kind == "circle":
            x, y, r = g
            d.ellipse((x - r, y - r, x + r, y + r), fill=fill, outline=stroke, width=w if stroke else 1)
        elif kind == "line":
            d.line(g, fill=stroke, width=w)
    return im if size == N else im.resize((size, size), Image.LANCZOS)


def svg(size=512):
    def col(c):
        return "#%02x%02x%02x" % c[:3], c[3] / 255

    parts = []
    for kind, g, fill, stroke, width in shapes(size):
        f = 'fill="%s" fill-opacity="%.2f"' % col(fill) if fill else 'fill="none"'
        st = ' stroke="%s" stroke-width="%.1f"' % (col(stroke)[0], width) if stroke else ""
        if kind == "polygon":
            pts = " ".join("%.1f,%.1f" % p for p in g)
            parts.append('<polygon points="%s" %s%s/>' % (pts, f, st))
        elif kind == "circle":
            x, y, r = g
            parts.append('<circle cx="%.1f" cy="%.1f" r="%.1f" %s%s/>' % (x, y, r, f, st))
        elif kind == "line":
            parts.append('<line x1="%.1f" y1="%.1f" x2="%.1f" y2="%.1f"%s stroke-linecap="round"/>' % (*g, st))
    return '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 %d %d" width="%d" height="%d">\n  %s\n</svg>\n' % (size, size, size, size, "\n  ".join(parts))


def ico(images):
    """A PNG-compressed .ico (Windows Vista and later)."""
    blobs = []
    for im in images:
        from io import BytesIO
        buf = BytesIO()
        im.save(buf, "PNG")
        blobs.append((im.size[0], buf.getvalue()))
    header = struct.pack("<HHH", 0, 1, len(blobs))
    offset = 6 + 16 * len(blobs)
    entries, data = b"", b""
    for size, blob in blobs:
        entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
        data += blob
    return header + entries + data


def tray(size):
    """The eye fills the square: crop the transparent margin, keep the recording light."""
    big = raster(N)
    bb = big.getchannel("A").point(lambda v: 255 if v > 20 else 0).getbbox()
    side = max(bb[2] - bb[0], bb[3] - bb[1])
    cx, cy = (bb[0] + bb[2]) // 2, (bb[1] + bb[3]) // 2
    half = side // 2 + side // 50
    return big.crop((cx - half, cy - half, cx + half, cy + half)).resize((size, size), Image.LANCZOS)


if __name__ == "__main__":
    big = raster(N)
    big.resize((1024, 1024), Image.LANCZOS).save(ASSETS / "warden-1024.png")
    big.resize((256, 256), Image.LANCZOS).save(ASSETS / "warden-256.png")
    (ASSETS / "warden.svg").write_text(svg(), encoding="utf-8")
    (ASSETS / "warden.ico").write_bytes(ico([big.resize((s, s), Image.LANCZOS) for s in (32, 48, 64, 128, 256)]))
    for s in (16, 20, 24, 32, 40, 48, 64):
        tray(s).save(ASSETS / f"tray-{s}.png")
    print("assets written:", sorted(p.name for p in ASSETS.iterdir()))
