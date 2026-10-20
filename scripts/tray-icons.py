"""Builds the tray icons from assets/warden-1024.png.

The tray shows the logo at 16-48 px, where its thin rays get lost. This version trims the tips
of the rays (so the eye is bigger), thickens the strokes and adds a dark rim so it reads on light
and dark taskbars. One file per size Windows uses (100%-300% scaling), so it's never resampled.

    py -3 scripts/tray-icons.py      # needs Pillow
"""
from pathlib import Path

from PIL import Image, ImageFilter

ASSETS = Path(__file__).resolve().parent.parent / "assets"
GOLD = (232, 206, 96, 255)
RIM = (40, 32, 8, 235)
SIZES = [16, 20, 24, 32, 40, 48, 64]

src = Image.open(ASSETS / "warden-1024.png").convert("RGBA")
alpha = src.getchannel("A").filter(ImageFilter.MaxFilter(15))  # thicker strokes
bb = alpha.point(lambda v: 255 if v > 20 else 0).getbbox()
cx, cy = (bb[0] + bb[2]) // 2, (bb[1] + bb[3]) // 2
half = int(max(bb[2] - bb[0], bb[3] - bb[1]) * 0.84 / 2)  # trim the ray tips
alpha = alpha.crop((cx - half, cy - half, cx + half, cy + half))

icon = Image.new("RGBA", alpha.size, (0, 0, 0, 0))
rim = Image.new("RGBA", alpha.size, RIM)
rim.putalpha(alpha.filter(ImageFilter.MaxFilter(29)).point(lambda v: int(v * 0.92)))
icon.alpha_composite(rim)
gold = Image.new("RGBA", alpha.size, GOLD)
gold.putalpha(alpha)
icon.alpha_composite(gold)

for size in SIZES:
    icon.resize((size, size), Image.LANCZOS).save(ASSETS / f"tray-{size}.png")
    print("assets/tray-%d.png" % size)
