#!/usr/bin/env python3
"""Builds assets/shizuka.ico (multi-size) and assets/icon32.bgra (tray icon) from the atlas."""
import os
import tempfile
import numpy as np
from PIL import Image, ImageDraw, ImageFilter

atlas = Image.open("assets/atlas.png").convert("RGBA")
CW, CH = atlas.width // 7, atlas.height // 7
c = atlas.crop((8 * 0 + (8 % 7) * CW, (8 // 7) * CH, (8 % 7) * CW + CW, (8 // 7) * CH + CH))   # frame 8: sitting, facing us
bb = c.getbbox()
face = c.crop((bb[0], bb[1], bb[2], bb[1] + int((bb[3] - bb[1]) * 0.5)))

S = 1024                                   # draw big, shrink for quality
bg = Image.new("RGBA", (S, S), (0, 0, 0, 0))
grad = np.zeros((S, S, 4), np.uint8)
t = np.linspace(0, 1, S)[:, None]
top, bot = np.array([186, 214, 255]), np.array([232, 205, 245])   # sky blue -> soft lilac
grad[..., :3] = (top * (1 - t) + bot * t)[:, None, :].repeat(S, 1).astype(np.uint8).reshape(S, S, 3) if False else (top[None, None, :] * (1 - t[:, :, None]) + bot[None, None, :] * t[:, :, None]).repeat(S, 1)
grad[..., 3] = 255
tile = Image.fromarray(grad, "RGBA")
mask = Image.new("L", (S, S), 0)
ImageDraw.Draw(mask).rounded_rectangle([0, 0, S - 1, S - 1], radius=int(S * 0.22), fill=255)
bg.paste(tile, (0, 0), mask)

fw = int(S * 0.94)
fh = int(face.height * fw / face.width)
f = face.resize((fw, fh), Image.LANCZOS)
sh = Image.new("RGBA", (S, S), (0, 0, 0, 0))                       # soft drop shadow
oy = int(S * 0.58 - fh / 2)
sh.paste((40, 30, 80, 90), ((S - fw) // 2, oy + 6), f.split()[3])
bg.alpha_composite(sh.filter(ImageFilter.GaussianBlur(14)))
layer = Image.new("RGBA", (S, S), (0, 0, 0, 0))
layer.paste(f, ((S - fw) // 2, oy), f)
layer = Image.composite(layer, Image.new("RGBA", (S, S), (0, 0, 0, 0)), mask)   # clip to the rounded tile
bg.alpha_composite(layer)

sizes = [16, 24, 32, 48, 64, 128, 256]
imgs = [bg.resize((s, s), Image.LANCZOS) for s in sizes]
imgs[-1].save("assets/shizuka.ico", format="ICO", sizes=[(s, s) for s in sizes], append_images=imgs[:-1])
bg.resize((256, 256), Image.LANCZOS).save(os.path.join(tempfile.gettempdir(), "icon_preview256.png"))
i32 = np.array(bg.resize((32, 32), Image.LANCZOS))
open("assets/icon32.bgra", "wb").write(i32[:, :, [2, 1, 0, 3]].tobytes())
print("ok")
