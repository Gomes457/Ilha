"""Generates assets/ilha.ico and assets/ilha.png: a minimal lion head in black, orange and gold."""
import math
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

S = 1024
OUT = Path(__file__).parent
GOLD, ORANGE, DEEP = (0xFF, 0xC2, 0x3D), (0xFF, 0x8A, 0x1F), (0xFF, 0x54, 0x18)
INK = (14, 13, 12)


def diagonal_gradient():
    """Gold at the top-left to deep orange at the bottom-right, same stops as the app."""
    y, x = np.mgrid[0:S, 0:S]
    t = np.clip((x + y) / (2 * S) * 1.3 - 0.15, 0, 1)[..., None]
    a = np.where(t < 0.5, t / 0.5, 0)[..., 0][..., None]
    b = np.where(t >= 0.5, (t - 0.5) / 0.5, 0)[..., 0][..., None]
    lo = np.array(GOLD) * (1 - a) + np.array(ORANGE) * a
    hi = np.array(ORANGE) * (1 - b) + np.array(DEEP) * b
    rgb = np.where(t < 0.5, lo, hi).astype(np.uint8)
    return Image.fromarray(rgb, "RGB").convert("RGBA")


def mask(draw_fn, blur=0):
    m = Image.new("L", (S, S), 0)
    draw_fn(ImageDraw.Draw(m))
    return m.filter(ImageFilter.GaussianBlur(blur)) if blur else m


def circle(d, cx, cy, r, fill=255):
    d.ellipse((cx - r, cy - r, cx + r, cy + r), fill=fill)


img = Image.new("RGBA", (S, S), (0, 0, 0, 0))

# Tile: near-black with a faint warm lift at the top.
top, bottom = np.array([0x1A, 0x16, 0x10]), np.array([0x09, 0x09, 0x0A])
k = np.linspace(0, 1, S)[:, None, None]
bg = Image.fromarray(np.repeat(top * (1 - k) + bottom * k, S, axis=1).astype(np.uint8), "RGB").convert("RGBA")
img.paste(bg, (0, 0), mask(lambda d: d.rounded_rectangle((0, 0, S - 1, S - 1), radius=230, fill=255)))

grad = diagonal_gradient()
cx, cy = 512, 548

# Soft orange glow behind the mane.
glow = grad.copy()
glow.putalpha(mask(lambda d: circle(d, cx, cy + 20, 330, 120), blur=70))
img.alpha_composite(glow)


# Mane: a scalloped ring of circles in the gradient.
def mane(d):
    circle(d, cx, cy, 300)
    for i in range(16):
        ang = 2 * math.pi * i / 16
        circle(d, cx + 285 * math.cos(ang), cy + 285 * math.sin(ang), 92)


img.paste(grad, (0, 0), mask(mane))

# Ears, then the face, both in ink.
for ex in (cx - 168, cx + 168):
    img.paste(INK + (255,), (0, 0), mask(lambda d, ex=ex: circle(d, ex, cy - 175, 70)))
    img.paste(grad, (0, 0), mask(lambda d, ex=ex: circle(d, ex, cy - 175, 34)))
img.paste(INK + (255,), (0, 0), mask(lambda d: d.ellipse((cx - 215, cy - 210, cx + 215, cy + 215), fill=255)))

# Eyes (gold), nose (orange, rounded triangle) and a small mouth.
for ex in (cx - 88, cx + 88):
    img.paste(GOLD + (255,), (0, 0), mask(lambda d, ex=ex: d.rounded_rectangle((ex - 24, cy - 40, ex + 24, cy + 18), radius=24, fill=255)))


def nose(d):
    d.polygon([(cx - 52, cy + 62), (cx + 52, cy + 62), (cx, cy + 118)], fill=255)
    d.line([(cx - 52, cy + 62), (cx + 52, cy + 62), (cx, cy + 118), (cx - 52, cy + 62)], fill=255, width=26, joint="curve")


img.paste(ORANGE + (255,), (0, 0), mask(nose))


def mouth(d):
    d.line([(cx, cy + 118), (cx, cy + 150)], fill=255, width=14)
    d.arc((cx - 62, cy + 104, cx, cy + 168), start=20, end=160, fill=255, width=14)
    d.arc((cx, cy + 104, cx + 62, cy + 168), start=20, end=160, fill=255, width=14)


img.paste(GOLD + (255,), (0, 0), mask(mouth))

img.save(OUT / "ilha.png")
img.save(OUT / "ilha.ico", sizes=[(s, s) for s in (16, 20, 24, 32, 40, 48, 64, 128, 256)])
print("ok", OUT / "ilha.ico")
