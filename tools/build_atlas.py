#!/usr/bin/env python3
"""Cleans the 28 GIF frames and packs them into a uniform-cell atlas.

* removes fragments bleeding in from neighbouring cells of the original sheet
* anchors every frame at (horizontal centre of mass, lowest paw pixel)
  so the cat's feet stay planted when frames swap
Output: assets/atlas.png (7 cols x 7 rows) and assets/icon32.bgra
"""
import os
import sys
import tempfile
import numpy as np
from PIL import Image, ImageSequence
from scipy import ndimage as ndi

SRC = sys.argv[1] if len(sys.argv) > 1 else "Animated_Pixel_Cat_Sprite_Collection.gif"
SLEEP = sys.argv[2] if len(sys.argv) > 2 else "Sleeping_Tuxedo_Cat_Sprite_Sheet.png"
COLS, ROWS = 7, 7      # atlas layout (28 walk/sit/etc frames + 16 sleep frames)
SRC_COLS = 4           # the original sheet was a 4-column grid

gif = Image.open(SRC)
frames = [np.array(f.convert("RGBA")) for f in ImageSequence.Iterator(gif)]
assert len(frames) == 28, len(frames)

clean, info, strays = [], [], []
H0, W0 = frames[0].shape[:2]
EXT = 90   # rows of extra canvas above each frame for stitched-in ear / tail tips
for i, fr in enumerate(frames):
    a = fr[:, :, 3] > 0
    lab, n = ndi.label(a, structure=np.ones((3, 3)))
    sizes = ndi.sum(a, lab, range(1, n + 1))
    main = 1 + int(np.argmax(sizes))
    near = ndi.binary_dilation(lab == main, iterations=5)
    keep = a & near
    out = fr.copy()
    out[~keep] = 0
    # fragments that touch the bottom edge are the clipped TOP of the cat in the cell below
    rest = a & ~keep
    rl, rn = ndi.label(rest, structure=np.ones((3, 3)))
    sm = np.zeros_like(a)
    for k in range(1, rn + 1):
        m = rl == k
        ys_ = np.where(m.any(axis=1))[0]
        if ys_.max() >= H0 - 3 and ys_.min() >= H0 - EXT:
            sm |= m
    strays.append(fr * sm[:, :, None])
    ys, xs = np.where(keep)
    cx = xs.mean()
    info.append((xs.min(), xs.max(), ys.min(), ys.max(), cx))
    clean.append(out)
    print(f"frame {i:2d}: comps={n} removed={int(a.sum()-keep.sum()):5d}px bbox=({xs.min()},{ys.min()})-({xs.max()},{ys.max()})")

# stitch: frame i gets the stray tips of frame i-SRC_COLS, placed above its own top edge
ext_frames = []
for i, fr in enumerate(clean):
    ext = np.zeros((EXT + H0, W0, 4), np.uint8)
    ext[EXT:] = fr
    if i >= SRC_COLS:
        st = strays[i - SRC_COLS]
        ys_, xs_ = np.where(st[:, :, 3] > 0)
        for y, x in zip(ys_, xs_):
            ty = EXT + (y - H0)
            if 0 <= ty < EXT and ext[ty, x, 3] == 0:
                ext[ty, x] = st[y, x]
    ext_frames.append(ext)
clean = ext_frames
info = []
for ext in clean:
    ys, xs = np.where(ext[:, :, 3] > 0)
    info.append((xs.min(), xs.max(), ys.min(), ys.max(), xs.mean()))

left = max(cx - x0 for x0, x1, y0, y1, cx in info)
right = max(x1 - cx for x0, x1, y0, y1, cx in info)
half = int(np.ceil(max(left, right))) + 2
CW = half * 2
H = max(y1 - y0 + 1 for x0, x1, y0, y1, cx in info)
CH = H + 3
print("cell", CW, "x", CH)

atlas = np.zeros((ROWS * CH, COLS * CW, 4), np.uint8)
for i, (fr, (x0, x1, y0, y1, cx)) in enumerate(zip(clean, info)):
    r, c = divmod(i, COLS)
    dx = int(round(half - cx))
    dy = (CH - 2) - int(y1)          # lowest pixel lands on row CH-2
    crop = fr[y0:y1 + 1, x0:x1 + 1]
    ox = c * CW + dx + x0
    oy = r * CH + dy + y0
    atlas[oy:oy + crop.shape[0], ox:ox + crop.shape[1]] = crop


# --- 16-frame napping animation (4x4 sheet, frames 28..43) ---------------------------------
# The nap art is softer / cooler than the GIF sprites, so it is "restyled" to match them:
#   1. one single high-quality downscale to the cat's size
#   2. hard 1-bit edges like the other frames (no soft halo)
#   3. colour grade so blacks / whites / warmth match the awake cat
#   4. unsharp mask + fixed fur grain so the fur has the same speckled texture
sl = Image.open(SLEEP).convert("RGBA")
SW, SH = sl.size[0] // 4, sl.size[1] // 4
SLEEP_SCALE = 0.62
body_cx, body_bottom = 194.5, 235          # body centre / paw line inside each sheet cell
def lum(x): return 0.299 * x[..., 0] + 0.587 * x[..., 1] + 0.114 * x[..., 2]

# reference statistics measured on the awake frames
REF = [0, 1, 2, 3, 8, 9, 12, 13, 16, 17, 20]
def cell_of(i):
    r, c = divmod(i, COLS); return atlas[r * CH:(r + 1) * CH, c * CW:(c + 1) * CW]
refpx = np.concatenate([cell_of(i)[cell_of(i)[..., 3] > 250][:, :3] for i in REF]).astype(float)
rl = lum(refpx)
ref_dark, ref_light = refpx[rl < 70].mean(0), refpx[rl > 190].mean(0)
def hp_std(c, m):
    l = lum(c[..., :3].astype(float)); hp = l - ndi.gaussian_filter(l, 1.5)
    m = ndi.binary_erosion(m, iterations=3) & (l < 90)
    return hp[m].std()
ref_hp = np.mean([hp_std(cell_of(i), cell_of(i)[..., 3] > 250) for i in REF])

tiles = []
for j in range(16):
    r, c = divmod(j, 4)
    cell = sl.crop((c * SW, r * SH, (c + 1) * SW, (r + 1) * SH))
    cell = cell.resize((round(SW * SLEEP_SCALE), round(SH * SLEEP_SCALE)), Image.LANCZOS)
    ox = int(round(half - body_cx * SLEEP_SCALE))
    oy = (CH - 2) - int(round(body_bottom * SLEEP_SCALE))
    tile = Image.new("RGBA", (CW, CH), (0, 0, 0, 0))
    tile.alpha_composite(cell, (max(ox, 0), max(oy, 0)))
    tiles.append(np.array(tile).astype(float))

# measure the nap art's own dark / light tones once, over all frames
allpx = np.concatenate([t[t[..., 3] > 250][:, :3] for t in tiles]); al = lum(allpx)
sl_dark, sl_light = allpx[al < 70].mean(0), allpx[al > 190].mean(0)
gain = (ref_light - ref_dark) / (sl_light - sl_dark)
bias = ref_dark - sl_dark * gain
print("grade gain", gain.round(3), "bias", bias.round(1))

rng_ = np.random.default_rng(7)
noise = ndi.gaussian_filter(rng_.standard_normal((CH, CW)), 0.7)
noise /= noise.std()
coarse = ndi.gaussian_filter(rng_.standard_normal((CH, CW)), 1.8)
coarse /= coarse.std()
noise = 0.75 * noise + 0.6 * coarse

graded = []
for t in tiles:
    solid = t[..., 3] >= 128
    lab, n = ndi.label(solid, structure=np.ones((3, 3)))
    sizes = ndi.sum(solid, lab, range(1, n + 1))
    main = 1 + int(np.argmax(sizes))
    ys_main = np.where(lab == main)[0]
    top, hgt = ys_main.min(), ys_main.max() - ys_main.min()
    zmask = np.zeros_like(solid)
    for k in range(1, n + 1):
        if k == main:
            continue
        cy = np.where(lab == k)[0].mean()
        if cy < top + 0.15 * hgt:        # floating above the body -> it is a "z"
            zmask |= lab == k
    solid = solid & ~zmask
    rgb = t[..., :3].copy()
    # spread opaque colours outwards so blurs/sharpening never pull in transparent black
    idx = ndi.distance_transform_edt(~solid, return_distances=False, return_indices=True)
    rgb = rgb[idx[0], idx[1]]
    rgb = np.clip(rgb * gain + bias, 0, 255)
    blur = np.stack([ndi.gaussian_filter(rgb[..., k], 1.2) for k in range(3)], -1)
    rgb = np.clip(rgb + 0.4 * (rgb - blur), 0, 255)                       # unsharp
    graded.append((rgb, solid, zmask))

# fur grain: add just enough fixed noise to reach the awake cat's local contrast
cur = np.mean([hp_std(np.dstack([g[0], g[1] * 255]), g[1]) for g in graded[:4]])
sigma = max(float(np.sqrt(max(ref_hp ** 2 - cur ** 2, 0.0)) * 1.35), 6.0)
print("fur grain: have", round(cur, 2), "want", round(ref_hp, 2), "-> noise sigma", round(sigma, 2))
for j, (rgb, solid, zmask) in enumerate(graded):
    lm = lum(rgb)
    amp = np.clip((200 - lm) / 140.0, 0.15, 1.0)        # strongest in dark fur, light on the white
    rgb = np.clip(rgb + (noise * sigma * amp)[..., None], 0, 255)
    out = np.zeros((CH, CW, 4), np.uint8)
    out[..., :3] = rgb.round().astype(np.uint8)
    out[..., 3] = np.where(solid, 255, 0)
    out[~solid] = 0
    if zmask.any():                      # light-blue "z" with a dark rim: readable on any taskbar
        rim = ndi.binary_dilation(zmask, structure=np.ones((3, 3))) & ~zmask & ~solid
        out[rim] = (28, 24, 44, 255)
        out[zmask] = (190, 215, 255, 255)
    ar, ac = divmod(28 + j, COLS)
    atlas[ar * CH:(ar + 1) * CH, ac * CW:(ac + 1) * CW] = out

# --- lossless palette PNG (the source GIF only has <=255 colours + 1-bit alpha) ---
op = atlas[:, :, 3] > 0
cols = np.unique(atlas[op][:, :3], axis=0)
soft_alpha = bool(((atlas[:, :, 3] > 0) & (atlas[:, :, 3] < 255)).any())
if len(cols) <= 255 and not soft_alpha:
    key = (atlas[:, :, 0].astype(np.uint32) << 16) | (atlas[:, :, 1].astype(np.uint32) << 8) | atlas[:, :, 2]
    ck = (cols[:, 0].astype(np.uint32) << 16) | (cols[:, 1].astype(np.uint32) << 8) | cols[:, 2]
    lut = dict(zip(ck.tolist(), range(1, len(ck) + 1)))
    idx = np.zeros(atlas.shape[:2], np.uint8)
    idx[op] = np.vectorize(lut.get)(key[op])
    pim = Image.fromarray(idx, "P")
    pal = [0, 0, 0] + [v for c in cols for v in c.tolist()]
    pim.putpalette(pal + [0] * (768 - len(pal)))
    pim.save("assets/atlas.png", optimize=True, transparency=0)
else:
    Image.fromarray(atlas, "RGBA").save("assets/atlas.png", optimize=True)

# tray icon: frame 0 fitted in 32x32, BGRA straight alpha
f0 = Image.fromarray(atlas[0:CH, 0:CW], "RGBA")
bb = f0.getbbox(); f0 = f0.crop(bb)
s = 30 / max(f0.size)
f0 = f0.resize((max(1, round(f0.width * s)), max(1, round(f0.height * s))), Image.LANCZOS)
ic = Image.new("RGBA", (32, 32), (0, 0, 0, 0))
ic.paste(f0, ((32 - f0.width) // 2, 31 - f0.height), f0)
b = np.array(ic)
open("assets/icon32.bgra", "wb").write(b[:, :, [2, 1, 0, 3]].tobytes())
ic.save(os.path.join(tempfile.gettempdir(), "icon_preview.png"))

# preview
prev = Image.new("RGBA", (COLS * CW, ROWS * CH), (150, 170, 255, 255))
prev.alpha_composite(Image.fromarray(atlas, "RGBA"))
from PIL import ImageDraw
d = ImageDraw.Draw(prev)
for i in range(COLS * ROWS):
    r, c = divmod(i, COLS)
    d.rectangle([c*CW, r*CH, c*CW+CW-1, r*CH+CH-1], outline=(255,0,0,255))
    d.line([c*CW+half, r*CH, c*CW+half, r*CH+CH], fill=(255,255,0,120))
    d.line([c*CW, r*CH+CH-2, c*CW+CW, r*CH+CH-2], fill=(0,255,0,160))
    d.text((c*CW+3, r*CH+3), str(i), fill=(255,255,255,255))
prev.save(os.path.join(tempfile.gettempdir(), "atlas_preview.png"))
