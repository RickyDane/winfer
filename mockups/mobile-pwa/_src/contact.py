#!/usr/bin/env python3
"""Contact sheet from per-screen screenshots: contact.py <shots dir> <out.png> [scale] [cols] [start] [count]"""
import sys, glob
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont
d, out = Path(sys.argv[1]), sys.argv[2]
scale = float(sys.argv[3]) if len(sys.argv) > 3 else 0.5
cols = int(sys.argv[4]) if len(sys.argv) > 4 else 8
fs = sorted(glob.glob(str(d / "*.png")))
if len(sys.argv) > 6: fs = fs[int(sys.argv[5]):int(sys.argv[5]) + int(sys.argv[6])]
light = "light" in str(d)
w, h = int(390 * scale), int(844 * scale)
rows = (len(fs) + cols - 1) // cols
bg, fg = ((228, 228, 233), (60, 60, 68)) if light else ((20, 20, 23), (170, 170, 178))
try: font = ImageFont.truetype("/System/Library/Fonts/SFNSMono.ttf", max(11, int(22 * scale)))
except Exception: font = ImageFont.load_default()
pad, lab = 14, int(30 * scale) + 8
sheet = Image.new("RGB", (cols * (w + pad) + pad, rows * (h + lab + pad) + pad), bg)
dr = ImageDraw.Draw(sheet)
for i, f in enumerate(fs):
    x = pad + (i % cols) * (w + pad); y = pad + (i // cols) * (h + lab + pad)
    dr.text((x, y), Path(f).stem, fill=fg, font=font)
    sheet.paste(Image.open(f).convert("RGB").resize((w, h), Image.LANCZOS), (x, y + lab))
sheet.save(out); print(out, sheet.size)
