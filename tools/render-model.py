#!/usr/bin/env python3
"""Draw a model out of the client, to see what it actually is.

Reads `.mds`, `.wld`, `.mod` or `.ter` -- loose or named inside a `.s3d`/`.eqg` --
and writes PNG. `tools/eqmodels.py` does the parsing; this does the drawing
and the arguing about which way is up.

    tools/render-model.py "$EQL/i36.eqg" -o /tmp/tendon
    tools/render-model.py "$EQL/lakenerius.eqg" --plan -o /tmp/lake
    tools/render-model.py "$EQL/aradunemarker_obj.s3d" --yaw 270 -o /tmp/grave

# Why this exists

A racedata model tag is three letters. Asking what `WBM` or `I36` is means
either finding somebody who knows or looking, and looking is reproducible.
It settled what Legends replaced a goose with, and that `lakenerius.eqg` is
a blockout rather than a zone.

# The part that lies

**A model drawn with the wrong axes is still a model.** There is no error and
no blank frame -- the failure is a confident picture, which ends the
investigation instead of prompting it. Five bugs here, four of them silent
until something in the image could be checked against a known answer:

  * **`.mds` needs `z` negated and `.wld` does not** -- for the war boar.
    The giant bee and the `wsp` wasp stand on their backs with it and on
    their legs without, so it is not per format either: pass `--no-zflip`
    and check that the legs point down.
  * **Yaw has to be applied after the z-up -> y-up swap**, or it spins the
    model about its own Y while up is Z. That tumbles rather than orbits,
    and a tumble looks exactly like an orbit until you go looking for one
    named face and cannot find it from any angle.
  * **Pitch sign.** Positive looked *up* at a terrain, and the underside of
    a flat plate is a convincing flat landscape.
  * **A min-to-max height ramp** paints a whole zone one colour when a
    handful of boundary vertices run to -4,635. Clipped to percentiles.
  * **Texture row order differs by use.** DDS needs flipping to read as a
    2D image and must not be flipped for a render -- the UVs already assume
    stored order. The epitaph came out mirrored.

So: prefer something falsifiable over another camera angle. A face with known
text, a known proportion, unit-length normals, 100% polygon coverage. More
views of a wrong transform are still wrong.

# Characters

A classic `.wld` character stores each vertex relative to a bone, and drawn
as stored its pieces pile up at the origin. `eqmodels.skeletons` reads the
bone chain and `eqmodels.pose` moves the mesh onto it; see the former for
how the quaternion convention was settled. A character archive then holds
every variant at once, so one body, one head and one texture set are drawn:

    tools/render-model.py "$EQL/osk_chr.s3d" --texture 2 -o /tmp/icebone
    tools/render-model.py "$EQL/zom_chr.s3d" --texture 1 -o /tmp/mummy
    tools/render-model.py "$EQL/globalfroglok_chr.s3d" --model FRG -o /tmp/frg

An illusion spell's second number is the texture set: Pet Illusion: Icebone
Skeleton is race 802 set 2, and set 2 renders ice blue. The Mummy is race 70
set 1 -- the wrapped zombie, not `zof`, which is the female one.

The pose is frame 0 of `P01`, the idle stance, where the archive has it;
`--anim rest` gives the T-pose the meshes are bound in. Some archives carry
no animations (the Half Dark Elf and the froglok borrow another race's at
run time) and stay in the T-pose, which the output says. Characters face
+x, so they default to yaw 90.

# Zones

An EQG zone is a terrain and a `.zon` beside the archive saying which of its
`.mod` files stand where. `--zone` draws all of it; `--ceiling` drops what is
wholly above a height, which is the only way into an indoor zone drawn from
above. `zone_scene` says how the placement was settled.

    tools/render-model.py "$EQL/lakenerius.eqg" --zone --pitch -40 --yaw 30 -o /tmp/lake
    tools/render-model.py "$EQL/nektropos.eqg" --zone --ceiling 30 --pitch -50 -o /tmp/nek

One mesh out of an archive of many, such as a weapon in `gequip2026.s3d`, is
`--mesh IT30925_DMSPRITEDEF`; a new robe is `--robe --robe-set 11`.

# What it does not do

Lighting is a flat Lambert and owes nothing to the client's renderer, and
there is no translucency: the gelatinous cube is a solid green block, not
a jelly with bones in it.
"""

import argparse
import glob
import os
import pathlib
import re
import subprocess
import sys
import tempfile

import numpy as np

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import eqmodels  # noqa: E402

MESH_EXT = (".mds", ".wld", ".ter", ".mod")


def texture(raw, flip=False):
    """One DDS/BMP/TGA as `(rgb, alpha)`, via ImageMagick.

    The client's textures are formats no image library here reads (BC7, DXT1,
    DXT5), so this shells out. `flip` is False for rendering and True for
    looking at the image on its own -- see the docstring.

    Alpha comes back separately because it is not decoration: over half of
    `tendon_wall_c.dds` is fully transparent, and drawn without the cutout a
    web renders as a solid slab.
    """
    # A real BMP stores its rows bottom-up and DDS top-down, and the UVs are
    # written against DDS order. A `.bmp` name says nothing about which it
    # is -- the Aradune marker's `.bmp` files are DDS -- so the bytes decide.
    # The Half Dark Elf's are genuine BMPs, and unflipped its face rendered
    # upside down on a head that was the right way up.
    if raw[:2] == b"BM":
        flip = not flip
    with tempfile.TemporaryDirectory() as td:
        src = os.path.join(td, "in")
        rgb_out = os.path.join(td, "rgb.ppm")
        a_out = os.path.join(td, "a.ppm")
        open(src, "wb").write(raw)
        base = ["magick", src] + (["-flip"] if flip else [])
        try:
            subprocess.run(base + [rgb_out], check=True, capture_output=True)
        except (subprocess.CalledProcessError, FileNotFoundError):
            return None                 # no decoder: shade by height instead
        rgb = read_ppm(rgb_out)
        try:
            subprocess.run(base + ["-alpha", "extract", a_out], check=True, capture_output=True)
            a = read_ppm(a_out)[:, :, 0]
            # An image with no real mask reports fully opaque; carrying that
            # around would only cost a comparison per pixel.
            alpha = None if (a > 250).all() else a
        except (subprocess.CalledProcessError, FileNotFoundError):
            alpha = None
        return rgb, alpha


def read_ppm(path):
    data = open(path, "rb").read()
    parts = []
    i = 0
    while len(parts) < 4:
        while data[i : i + 1].isspace():
            i += 1
        if data[i : i + 1] == b"#":
            while data[i : i + 1] != b"\n":
                i += 1
            continue
        j = i
        while not data[j : j + 1].isspace():
            j += 1
        parts.append(data[i:j])
        i = j
    i += 1
    w, h = int(parts[1]), int(parts[2])
    return np.frombuffer(data, np.uint8, count=w * h * 3, offset=i).reshape(h, w, 3)


# The background `--transparent` keys out. Pure magenta, because the shading
# multiplies every texel by a Lambert term under 1.16 and clips, so a model
# pixel lands on exactly (255, 0, 255) only if its texel was already that
# and lit at full strength -- which no client texture here is.
KEY = (255, 0, 255)


def write_png(path, img, transparent=False):
    h, w, _ = img.shape
    ppm = str(path) + ".ppm"
    with open(ppm, "wb") as f:
        f.write(b"P6\n%d %d\n255\n" % (w, h))
        f.write(img.tobytes())
    try:
        key = ["-transparent", "#%02x%02x%02x" % KEY] if transparent else []
        subprocess.run(["magick", ppm, *key, str(path)], check=True, capture_output=True)
        os.unlink(ppm)
        return path
    except (subprocess.CalledProcessError, FileNotFoundError):
        return ppm                                  # PPM is still an image


def draw(parts, width, height, yaw, pitch, zflip, cut, wire, bg=(20, 22, 26), fit=None):
    """Z-buffered, Lambert-shaded, painter-ordered.

    `parts` is a list of `dict(V, N, T, UV, mat, texs)` where `texs[i]` is an
    image or None; a part with no texture is shaded by height instead. Faces
    are drawn two-sided -- an open sheet culls to half a model, and the
    alpha-cut ones are sheets.

    `fit` is the points to frame, where they are not just these: every frame
    of an animation, so the camera holds still while the parts move.
    """
    allP = np.concatenate([p["V"] for p in parts]) if fit is None else fit
    centre = (allP.min(0) + allP.max(0)) / 2
    radius = np.linalg.norm(allP - centre, axis=1).max()
    # Clipped: a few boundary vertices otherwise own the whole range and the
    # playable surface comes out one flat colour.
    lo_h, hi_h = np.percentile(allP[:, 2], [3, 99])

    cy, sy = np.cos(yaw), np.sin(yaw)
    cp, sp = np.cos(pitch), np.sin(pitch)
    M = np.array([[1, 0, 0], [0, cp, -sp], [0, sp, cp]]) @ np.array(
        [[cy, 0, sy], [0, 1, 0], [-sy, 0, cy]]
    )

    img = np.zeros((height, width, 3), np.float32)
    img[:] = np.array(bg) / 255.0
    zbuf = np.full((height, width), 1e9, np.float32)
    light = np.array([0.4, 0.8, 0.45])
    light /= np.linalg.norm(light)
    dist, focal = 3.0, 1.8

    prepared = []
    for p in parts:
        P = (p["V"] - centre) / radius
        N = p["N"].copy()
        if zflip:
            P[:, 2] *= -1
            N[:, 2] *= -1
        # Swap to a y-up screen FIRST, so yaw turns the model about its own
        # vertical. Rotating first tips it end over end instead.
        P = P[:, [0, 2, 1]]
        N = N[:, [0, 2, 1]]
        P = P @ M.T
        N = N @ M.T
        elev = np.clip((p["V"][:, 2] - lo_h) / max(hi_h - lo_h, 1e-6), 0, 1)
        prepared.append((P, N, p, elev))

    scale = 0.0
    framing = [P for P, _N, _p, _e in prepared]
    if fit is not None:
        F = (fit - centre) / radius
        if zflip:
            F[:, 2] *= -1
        framing = [F[:, [0, 2, 1]] @ M.T]
    for P in framing:
        z = P[:, 2] + dist
        scale = max(scale, np.abs(P[:, 0] * focal / z).max(), np.abs(P[:, 1] * focal / z).max())
    k = 0.92 / scale

    order = []
    for idx, (P, N, p, elev) in enumerate(prepared):
        z = P[:, 2] + dist
        sx = (P[:, 0] * focal / z * k * 0.5 + 0.5) * width
        sy_ = (0.5 - P[:, 1] * focal / z * k * 0.5) * height
        T = p["T"]
        far = np.maximum.reduce([z[T[:, 0]], z[T[:, 1]], z[T[:, 2]]])
        order.extend((far[t], idx, t) for t in range(len(T)))
        prepared[idx] = (P, N, p, elev, sx, sy_, z)
    order.sort(key=lambda a: -a[0])

    low = np.array([0.16, 0.26, 0.36])
    high = np.array([0.82, 0.78, 0.68])

    for _far, idx, t in order:
        P, N, p, elev, sx, sy_, z = prepared[idx]
        T, UV = p["T"], p.get("UV")
        texs = p.get("texs") or []
        tex = texs[min(p["mat"][t], len(texs) - 1)] if texs and p["mat"][t] >= 0 else None

        i0, i1, i2 = T[t]
        area = (sx[i1] - sx[i0]) * (sy_[i2] - sy_[i0]) - (sx[i2] - sx[i0]) * (
            sy_[i1] - sy_[i0]
        )
        if area == 0:
            continue
        if area < 0:                                # two-sided: sheets, not solids
            i1, i2 = i2, i1
            area = -area
        x0, y0, x1, y1, x2, y2 = sx[i0], sy_[i0], sx[i1], sy_[i1], sx[i2], sy_[i2]
        minx = max(int(min(x0, x1, x2)), 0)
        maxx = min(int(max(x0, x1, x2)) + 1, width - 1)
        miny = max(int(min(y0, y1, y2)), 0)
        maxy = min(int(max(y0, y1, y2)) + 1, height - 1)
        if minx >= maxx or miny >= maxy:
            continue
        yy, xx = np.mgrid[miny : maxy + 1, minx : maxx + 1]
        xx = xx + 0.5
        yy = yy + 0.5
        w0 = ((x1 - x0) * (yy - y0) - (xx - x0) * (y1 - y0)) / area
        w1 = ((xx - x0) * (y2 - y0) - (x2 - x0) * (yy - y0)) / area
        w2 = 1.0 - w0 - w1
        inside = (w0 >= 0) & (w1 >= 0) & (w2 >= 0)
        if not inside.any():
            continue
        zz = w2 * z[i0] + w1 * z[i1] + w0 * z[i2]
        sub = zbuf[miny : maxy + 1, minx : maxx + 1]
        vis = inside & (zz < sub)
        if not vis.any():
            continue

        if tex is not None and UV is not None:
            rgb, alpha = tex
            th, tw, _ = rgb.shape
            u = w2 * UV[i0, 0] + w1 * UV[i1, 0] + w0 * UV[i2, 0]
            v = w2 * UV[i0, 1] + w1 * UV[i1, 1] + w0 * UV[i2, 1]
            px = np.clip((u % 1.0 * (tw - 1)).astype(int), 0, tw - 1)
            py = np.clip((v % 1.0 * (th - 1)).astype(int), 0, th - 1)
            if alpha is not None:
                # Cut before the depth write, or the discarded pixels still
                # occlude whatever is behind them.
                vis = vis & (alpha[py, px] >= cut)
                if not vis.any():
                    continue
            colour = rgb[py, px].astype(np.float32) / 255.0
        else:
            e = (w2 * elev[i0] + w1 * elev[i1] + w0 * elev[i2])[..., None]
            colour = low + (high - low) * e

        nn = w2[..., None] * N[i0] + w1[..., None] * N[i1] + w0[..., None] * N[i2]
        nl = np.linalg.norm(nn, axis=-1, keepdims=True)
        nl[nl == 0] = 1
        nn /= nl
        lam = np.clip(np.abs(nn @ light), 0, 1)     # two-sided lighting
        colour = np.clip(colour * (0.36 + 0.80 * lam)[..., None], 0, 1)
        if wire:
            edge = np.minimum.reduce([w0, w1, w2]) < 0.012
            colour[edge] *= 0.35

        target = img[miny : maxy + 1, minx : maxx + 1]
        target[vis] = colour[vis]
        sub[vis] = zz[vis]

    return (np.clip(img, 0, 1) * 255).astype(np.uint8)


def plan(P, T, width=780, height=780):
    """Top-down height map, which reads better than any 3D view of terrain.

    Rasterised in plan and coloured by height, keeping the highest surface per
    pixel so the boundary skirts underneath do not win.
    """
    x, y, z = P[:, 0], P[:, 1], P[:, 2]
    sx = (x - x.min()) / max(x.max() - x.min(), 1e-6) * (width - 1)
    sy = (1 - (y - y.min()) / max(y.max() - y.min(), 1e-6)) * (height - 1)
    top = np.full((height, width), np.nan)
    for t in range(len(T)):
        i0, i1, i2 = T[t]
        area = (sx[i1] - sx[i0]) * (sy[i2] - sy[i0]) - (sx[i2] - sx[i0]) * (sy[i1] - sy[i0])
        if area == 0:
            continue
        if area < 0:
            i1, i2 = i2, i1
            area = -area
        x0, y0, x1, y1, x2, y2 = sx[i0], sy[i0], sx[i1], sy[i1], sx[i2], sy[i2]
        minx = max(int(min(x0, x1, x2)), 0)
        maxx = min(int(max(x0, x1, x2)) + 1, width - 1)
        miny = max(int(min(y0, y1, y2)), 0)
        maxy = min(int(max(y0, y1, y2)) + 1, height - 1)
        if minx >= maxx or miny >= maxy:
            continue
        yy, xx = np.mgrid[miny : maxy + 1, minx : maxx + 1]
        xx = xx + 0.5
        yy = yy + 0.5
        w0 = ((x1 - x0) * (yy - y0) - (xx - x0) * (y1 - y0)) / area
        w1 = ((xx - x0) * (y2 - y0) - (x2 - x0) * (yy - y0)) / area
        w2 = 1.0 - w0 - w1
        inside = (w0 >= 0) & (w1 >= 0) & (w2 >= 0)
        if not inside.any():
            continue
        zz = w2 * z[i0] + w1 * z[i1] + w0 * z[i2]
        sub = top[miny : maxy + 1, minx : maxx + 1]
        take = inside & (np.isnan(sub) | (zz > sub))
        sub[take] = zz[take]

    covered = np.isfinite(top)
    lo, hi = np.nanpercentile(top, [2, 98])
    e = np.clip((np.nan_to_num(top) - lo) / max(hi - lo, 1e-6), 0, 1)
    stops = (
        np.array(
            [[30, 55, 95], [46, 96, 140], [86, 140, 120], [150, 168, 104], [196, 180, 128], [226, 222, 214]],
            float,
        )
        / 255
    )
    idx = e * (len(stops) - 1)
    i = np.clip(np.floor(idx).astype(int), 0, len(stops) - 2)
    f = (idx - i)[..., None]
    img = stops[i] * (1 - f) + stops[i + 1] * f
    filled = np.nan_to_num(top, nan=float(np.nanmedian(top)))
    gy, gx = np.gradient(filled)
    shade = np.clip(0.55 + (gx + gy) / max(np.abs(gx).max(), 1e-6) * 0.28, 0.3, 1.25)
    img = np.clip(img * shade[..., None], 0, 1)
    img[~covered] = np.array([16, 18, 22]) / 255
    return (img * 255).astype(np.uint8)


# A robe's cloth is `clkVVNN`, VV the robe and NN the piece: clk04 is the
# plain robe every `TAG01` body names, and a new robe ships as another VV
# with the same pieces -- clk11 came with the 22 Oct 2026 patch.
ROBE = re.compile(r"^clk04(\d\d)(\.\w+)$")
TEXTURE_SET = re.compile(r"^([a-z]{3})([a-z]{2})(\d\d)(\d\d)(\.\w+)$")


def character(sk, meshes, siblings, args, archive_name):
    """One posed figure: a body, one head, one texture set.

    A character archive carries every variant at once -- four heads and a
    robe for the Half Dark Elf -- and drawn together they are one figure in
    five hats. So this picks: `TAG` or `TAG01` for the body, `TAGHEnn` for
    the head, and swaps each texture's set digits for `--texture` where the
    archive has that set (`oskch0001` -> `oskch0201` for Icebone). A texture
    with no such variant keeps set 00, and the count is reported, because a
    set that silently falls back renders as the wrong creature.
    """
    tag = sk["tag"].upper()
    body = f"{tag}01_DMSPRITEDEF" if args.robe else f"{tag}_DMSPRITEDEF"
    head = f"{tag}HE{args.head:02d}_DMSPRITEDEF"
    by_name = {m["name"].upper(): m for m in meshes}
    listed = {n.upper() for n in sk["meshes"]}
    # The robe body is posed on the same bones but not always listed: the
    # human skeleton names HUM and HUMHE00 and not HUM01, which is there.
    want = [n for n in (body, head)
            if n in by_name and (not listed or n in listed or (args.robe and n == body))]
    if body not in want:
        print(f"  {archive_name}: {tag} has no {body}; meshes are {sorted(listed)}", file=sys.stderr)
        return []
    if head not in want:
        heads = sorted(n for n in listed if n.startswith(f"{tag}HE"))
        print(f"  {archive_name}: {tag} has no {head}" + (f"; heads are {heads}" if heads else ""),
              file=sys.stderr)

    lower = {k.lower(): v for k, v in siblings.items()}
    parts, swapped, kept = [], 0, 0
    for n in want:
        m = eqmodels.pose(by_name[n], sk)
        texs = []
        for tname in m["textures"]:
            use = (tname or "").lower()
            g = TEXTURE_SET.match(use)
            r = ROBE.match(use)
            if r and args.robe_set:
                alt = f"clk{args.robe_set:02d}{r[1]}{r[2]}"
                if alt in lower:
                    use, swapped = alt, swapped + 1
                else:
                    kept += 1
            elif g and args.texture:
                alt = f"{g[1]}{g[2]}{args.texture:02d}{g[4]}{g[5]}"
                if alt in lower:
                    use, swapped = alt, swapped + 1
                else:
                    kept += 1
            blob = lower.get(use)
            texs.append(texture(blob, flip=False) if blob else None)
        m["texs"] = texs
        parts.append(m)
        print(f"  {archive_name}: {n}, {len(m['V'])} verts, {m['npoly']} polys, posed on "
              f"{sk['name']} ({len(sk['bones'])} bones)", file=sys.stderr)
    if args.robe_set:
        print(f"  {archive_name}: robe clk{args.robe_set:02d}: {swapped} swapped, "
              f"{kept} have no such piece and stay clk04", file=sys.stderr)
    elif args.texture:
        print(f"  {archive_name}: texture set {args.texture:02d}: {swapped} swapped, "
              f"{kept} have no such set and stay 00", file=sys.stderr)
    return parts


def animate(stem, frames, delay, args):
    """Draw every frame from one still camera and join them into GIF and MP4.

    The camera is fitted to all the frames at once: fitted per frame it
    zooms as the parts swing out and in, which reads as the model pulsing.

    `--orbit SECONDS` circles the camera once over that long while the
    model keeps animating, and writes `-orbit` files. IT30929's rings turn
    in their own planes, so from one side they hardly seem to move.
    """
    fit = np.concatenate([p["V"] for parts in frames for p in parts])
    if args.close:
        # Only what moves: the vertices whose position differs between any
        # two frames. A staff's animated head is a tenth of its length, and
        # framed with the shaft its motion is a few pixels.
        stack = np.stack([np.concatenate([p["V"] for p in parts]) for parts in frames])
        moving = np.ptp(stack, axis=0).max(axis=1) > 1e-4
        if moving.any():
            # Doubled about their centre, so what they turn inside -- the
            # cage round IT30928's gem -- stays in frame.
            fit = stack[:, moving].reshape(-1, 3)
            mid = (fit.min(0) + fit.max(0)) / 2
            fit = np.concatenate([fit, mid + 2.0 * (fit - mid)])
    start = 0.0 if args.yaw is None else args.yaw
    fps = 1000.0 / delay
    count = len(frames)
    if args.close:
        stem = f"{stem}-close"
    if args.orbit:
        count = max(int(round(args.orbit * fps)), 1)
        stem = f"{stem}-orbit"
    with tempfile.TemporaryDirectory() as td:
        for i in range(count):
            yaw = start + (360.0 * i / count if args.orbit else 0.0)
            img = draw(frames[i % len(frames)], args.size[0], args.size[1], np.radians(yaw),
                       np.radians(args.pitch), False, args.cut, args.wire, fit=fit)
            write_png(os.path.join(td, f"f{i:04d}.png"), img)
        src = ["-framerate", f"{fps:.4f}", "-i", os.path.join(td, "f%04d.png")]
        gif = f"{args.out}-{stem}.gif"
        mp4 = f"{args.out}-{stem}.mp4"
        # ImageMagick, not ffmpeg: ffmpeg's GIF writer kept 9 of an orbit's
        # 97 frames. GIF delays are centiseconds.
        subprocess.run(["magick", "-delay", str(max(round(delay / 10), 2)), "-loop", "0",
                        *sorted(glob.glob(os.path.join(td, "f*.png"))),
                        "-layers", "Optimize", gif], check=True)
        subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-stream_loop",
                        str(0 if args.orbit else max(args.loops, 1) - 1), *src, "-c:v", "libx264", "-pix_fmt",
                        "yuv420p", "-crf", "16", "-r", "30", mp4], check=True)
    print(f"render-model: {gif}, {mp4}  ({count} frames, {delay} ms each)",
          file=sys.stderr)
    return 1


def eqg_parts(mesh, lower, decoded):
    """One EQGM/EQGT mesh as a drawable part, its textures from `lower`.

    `decoded` is shared across calls so a zone decodes each texture once.
    Polygons whose material names no texture are left out when others in
    the mesh have one -- the same invisible-boundary rule as a `.wld` zone.
    """
    texs = []
    for tname in mesh["textures"]:
        key = (tname or "").lower()
        if key not in decoded:
            blob = lower.get(key)
            decoded[key] = texture(blob) if blob else None
        texs.append(decoded[key])
    T, mat = mesh["T"], mesh["mat"]
    if any(t is not None for t in texs):
        keep = np.array([0 <= k < len(texs) and texs[k] is not None for k in mat], bool)
        T, mat = T[keep], mat[keep]
    if not len(T):
        return None
    return dict(V=mesh["V"], N=mesh["N"], UV=mesh["UV"], T=T, mat=mat, texs=texs)


def _rot(a, axis):
    c, s = np.cos(a), np.sin(a)
    if axis == "z":
        return np.array([[c, -s, 0], [s, c, 0], [0, 0, 1]])
    if axis == "y":
        return np.array([[c, 0, s], [0, 1, 0], [-s, 0, c]])
    return np.array([[1, 0, 0], [0, c, -s], [0, s, c]])


def zone_scene(path, margin=50.0):
    """An EQG zone with everything its `.zon` places, as drawable parts.

    The `.zon` sits loose beside the `.eqg`. Its first placement is the
    terrain, which is drawn **as stored**: its vertices are already in the
    frame the other placements use, and putting the dots of every object
    over a plan of the terrain lands Lake Nerius' 263 trees and props on it
    only that way. Its own position and heading are not applied.

    An object is scaled, turned and moved. The first rotation is a turn
    about z, counter-clockwise, and that sign was measured rather than
    picked: placed that way, 96% of the footprint of Nektropos' big room
    meshes lies over its terrain, against 72% unturned and 65% turned the
    other way. The other two rotations are nonzero only on four pieces of
    Nektropos' organ, authored in centimetres; applied as a roll they stand
    the organ upright, which is as far as they were checked.

    A placement more than `margin` units outside the terrain's footprint is
    left out and counted. Nektropos furnishes a room 120 units west of its
    terrain with no walls around it, and Nektrunder stacks barrels past its
    east edge; drawn, they float in the void and shrink the zone to fit.
    """
    files = eqmodels.archive(path)
    lower = {k.lower(): v for k, v in files.items()}
    zon_path = pathlib.Path(path).with_suffix(".zon")
    blob = lower.get(zon_path.name.lower())
    if blob is None:
        if not zon_path.exists():
            sys.exit(f"render-model: --zone needs {zon_path.name} beside {path}")
        blob = open(zon_path, "rb").read()
    placed = eqmodels.zon(blob)
    decoded, meshes, parts = {}, {}, []
    skipped = outside = 0
    box = None
    for i, o in enumerate(placed):
        key = o["model"].lower()
        if key not in meshes:
            raw = lower.get(key)
            meshes[key] = eqmodels.eqg_mesh(raw) if raw else None
        mesh = meshes[key]
        if mesh is None:
            skipped += 1
            continue
        part = eqg_parts(mesh, lower, decoded)
        if part is None:
            continue
        if i == 0 and key.endswith(".ter"):
            parts.append(part)
            box = (part["V"][:, :2].min(0) - margin, part["V"][:, :2].max(0) + margin)
            continue
        if box is not None and not (
            (box[0] <= (o["x"], o["y"])).all() and ((o["x"], o["y"]) <= box[1]).all()
        ):
            outside += 1
            continue
        rx, ry, rz = o["rot"]
        R = _rot(rx, "z") @ _rot(ry, "y") @ _rot(rz, "x")
        part = dict(part, V=(part["V"] * o["scale"]) @ R.T + [o["x"], o["y"], o["z"]],
                    N=part["N"] @ R.T)
        parts.append(part)
    ntri = sum(len(p["T"]) for p in parts)
    print(f"  {pathlib.Path(path).name}: {len(placed)} placements, {len(meshes)} models, "
          f"{len(decoded)} textures, {ntri} triangles"
          + (f"; {skipped} placement(s) name a model not in the archive" if skipped else "")
          + (f"; {outside} placement(s) off the terrain left out" if outside else ""),
          file=sys.stderr)
    return parts


def wld_parts(raw, lower, decoded, name, only=None, quiet=False):
    """A classic `.wld`'s meshes as drawable parts, textures from `lower`.

    One decode per texture name, through `decoded`. A zone's meshes all
    share one material list, so decoding per mesh ran ImageMagick 28,000
    times for Nektulos' 44 textures and took ten minutes.
    """
    parts = []
    dropped = 0
    for m in eqmodels.wld(raw):
        if only and m["name"].upper() != only.upper():
            continue
        if m["coverage"] != m["npoly"]:
            print(
                f"  {name}: WARNING texture runs cover {m['coverage']} of "
                f"{m['npoly']} polygons -- the mesh is mis-parsed, not just untextured",
                file=sys.stderr,
            )
        texs = []
        for tname in m["textures"]:
            key = (tname or "").lower()
            if key not in decoded:
                blob = lower.get(key)
                decoded[key] = texture(blob, flip=False) if blob else None
            texs.append(decoded[key])
        m["texs"] = texs
        # A polygon whose material has no texture, in a mesh that has
        # textured ones, is the zone's invisible boundary: walls and a
        # lid the client never draws. Drawn, they sealed Nektulos in a
        # grey box. A mesh with no textures at all is left alone, so
        # an untextured object still shades by height.
        if any(t is not None for t in texs):
            keep = np.array([0 <= k < len(texs) and texs[k] is not None for k in m["mat"]])
            dropped += int((~keep).sum())
            m = dict(m, T=m["T"][keep], mat=m["mat"][keep])
            if not len(m["T"]):
                continue
        parts.append(m)
        if not quiet:
            print(f"  {name}: {len(m['V'])} verts, {m['npoly']} polys, "
                  f"materials {m['textures']}", file=sys.stderr)
    if dropped:
        print(f"  {name}: {dropped} untextured polygon(s) left out -- the "
              f"invisible boundary", file=sys.stderr)
    return parts


def s3d_zone_scene(path):
    """A classic zone with the trees, rocks and ruins its `objects.wld` places.

    The zone archive holds the ground (`<zone>.wld`) and the placements
    (`objects.wld`, 0x15 fragments); the meshes they place are in
    `<zone>_obj.s3d` beside it, `GPINE_ACTORDEF` drawn by
    `GPINE_DMSPRITEDEF`. An actor is scaled, turned and moved the way an EQG
    object is -- first rotation about z, counter-clockwise, second as a
    tilt about y. The heading sign is the one measured on Nektropos and is
    **not** separately checked here: Nektulos' only long asymmetric object,
    its bridge, is turned 178 degrees, which reads the same either way.
    The tilt is on rocks, a fallen trunk and three pines.
    """
    p = pathlib.Path(path)
    files = eqmodels.archive(path)
    lower = {k.lower(): v for k, v in files.items()}
    zone_wld = lower.get(f"{p.stem.lower()}.wld")
    if zone_wld is None:
        # A zone re-issued under a new archive name keeps its old world:
        # `permafrosteql.s3d` (1 Dec 2026) carries `permafrost.wld`. Taken
        # only when it is the one candidate, so nothing is guessed.
        rest = [k for k in lower if k.endswith(".wld") and k not in ("objects.wld", "lights.wld")]
        if len(rest) == 1:
            zone_wld = lower[rest[0]]
    if zone_wld is None:
        sys.exit(f"render-model: --zone: no {p.stem}.wld in {p.name}")
    parts = wld_parts(zone_wld, lower, {}, f"{p.stem}.wld", quiet=True)
    obj_path = p.with_name(f"{p.stem}_obj.s3d")
    placed = eqmodels.actors(lower["objects.wld"]) if "objects.wld" in lower else []
    if not placed or not obj_path.exists():
        print(f"  {p.name}: no objects placed", file=sys.stderr)
        return parts
    ofiles = eqmodels.archive(obj_path)
    olower = {k.lower(): v for k, v in ofiles.items()}
    odecoded, meshes = {}, {}
    for k, raw in ofiles.items():
        if k.lower().endswith(".wld"):
            for m in wld_parts(raw, olower, odecoded, k, quiet=True):
                meshes[m["name"].upper()] = m
    missing = 0
    for a in placed:
        m = meshes.get(a["actor"].upper().replace("_ACTORDEF", "_DMSPRITEDEF"))
        if m is None:
            missing += 1
            continue
        r1, r2, _r3 = a["rot"]
        R = _rot(r1, "z") @ _rot(r2, "y")
        parts.append(dict(m, V=(m["V"] * a["scale"]) @ R.T + [a["x"], a["y"], a["z"]],
                          N=m["N"] @ R.T))
    print(f"  {p.name}: {len(placed)} objects from {obj_path.name}, {len(meshes)} models"
          + (f"; {missing} name no mesh" if missing else ""), file=sys.stderr)
    return parts


def load(path, member, lenders=()):
    """Everything drawable at `path`, as `(kind, name, parts)` triples.

    `lenders` are archives whose files are added beside the model's own,
    without replacing any: an armor set ships as textures alone
    (`global17_amr.s3d`), drawn on a body from `global_chr.s3d`.
    """
    p = pathlib.Path(path)
    if p.suffix.lower() in MESH_EXT:
        return [(p.suffix.lower()[1:], p.name, open(p, "rb").read(), {})]
    files = eqmodels.archive(path)
    for lender in lenders:
        for name, raw in eqmodels.archive(lender).items():
            if pathlib.Path(name).suffix.lower() not in MESH_EXT:
                files.setdefault(name, raw)
    out = []
    for name, raw in sorted(files.items()):
        ext = pathlib.Path(name).suffix.lower()
        if ext in MESH_EXT and (member is None or member.lower() == name.lower()):
            out.append((ext[1:], name, raw, files))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("path", help="a .s3d/.eqg archive, or a loose .mds/.wld/.ter")
    ap.add_argument("-o", "--out", default="render", help="output prefix")
    ap.add_argument("-m", "--member", help="one file inside the archive")
    ap.add_argument("--yaw", type=float, default=None,
                    help="degrees (default 0, or 90 for a character, which faces +x)")
    ap.add_argument("--pitch", type=float, default=10.0, help="degrees, negative looks down")
    ap.add_argument("--turntable", type=int, metavar="N", help="N views around")
    ap.add_argument("--size", type=int, nargs=2, default=(700, 700), metavar=("W", "H"))
    ap.add_argument("--plan", action="store_true", help="top-down height map (terrain)")
    ap.add_argument("--wire", action="store_true", help="draw triangle edges")
    ap.add_argument("--cut", type=int, default=110, help="alpha cutout threshold")
    ap.add_argument("--no-zflip", action="store_true", help="override the per-format default")
    ap.add_argument("--transparent", action="store_true",
                    help="no background, for a picture placed on a page")
    ap.add_argument("--model", help="one skeleton by its tag, e.g. FRG out of globalfroglok_chr.s3d")
    ap.add_argument("--anim", default="P01",
                    help="pose from frame 0 of this animation (default P01, the idle "
                         "stance); 'rest' for the T-pose the meshes are bound in")
    ap.add_argument("--head", type=int, default=0, help="head mesh variant, TAGHEnn (default 0)")
    ap.add_argument("--robe", action="store_true", help="the robed body, TAG01, instead of TAG")
    ap.add_argument("--robe-set", type=int, default=0, metavar="VV",
                    help="with --robe, the robe's cloth: clkVVNN for the plain clk04NN")
    ap.add_argument("--animate", action="store_true",
                    help="with --mesh, every frame of the mesh's own bone tracks, as GIF and MP4")
    ap.add_argument("--orbit", type=float, metavar="SECONDS",
                    help="with --animate, circle the camera once over this long")
    ap.add_argument("--close", action="store_true",
                    help="with --animate, frame only the parts that move")
    ap.add_argument("--loops", type=int, default=1, help="with --animate, times round in the MP4")
    ap.add_argument("--mesh", help="one mesh of a .wld by name, e.g. IT30925_DMSPRITEDEF")
    ap.add_argument("--frame-percentile", type=float, metavar="P",
                    help="frame on the vertices between the P and 100-P "
                         "percentiles on each axis, not their extremes: for a "
                         "zone with a few objects placed far from the rest")
    ap.add_argument("--within", type=float, nargs=4, metavar=("X0", "Y0", "X1", "Y1"),
                    help="keep only triangles touching this x/y box: one area of "
                         "a zone that holds two far apart")
    ap.add_argument("--ceiling", type=float, metavar="Z",
                    help="leave out triangles wholly above this height: a cutaway of an indoor zone")
    ap.add_argument("--zone", action="store_true",
                    help="a zone with its objects: an EQG's .zon, or a classic .s3d's objects.wld")
    ap.add_argument("--texture", type=int, default=0,
                    help="texture set: the VV in tag+part+VV+NN (default 0). An illusion's "
                         "second number is this: Darkbone 1, Icebone 2, Mummy 1")
    ap.add_argument("--textures-from", action="append", default=[], metavar="ARCHIVE",
                    help="also take textures from this archive (repeatable): an armor "
                         "set's globalNN_amr.s3d, with --texture NN")
    args = ap.parse_args()

    found = [] if args.zone else load(args.path, args.member, args.textures_from)
    if not found and not args.zone:
        sys.exit(f"render-model: nothing drawable in {args.path}")

    found_parts = []
    animations = []
    if args.zone:
        scene = s3d_zone_scene if args.path.lower().endswith(".s3d") else zone_scene
        found_parts.append((pathlib.Path(args.path).stem, scene(args.path), False, 0.0))
    decoded = {}
    for kind, name, raw, siblings in found:
        stem = pathlib.Path(name).stem
        if kind in ("ter", "mod"):
            m = eqmodels.eqg_mesh(raw)
            lower = {k.lower(): v for k, v in siblings.items()}
            part = eqg_parts(m, lower, decoded)
            print(
                f"  {name}: {len(m['V'])} verts, {len(m['T'])} tris, "
                f"{len(m['textures'])} materials"
                + ("" if any(m["textures"]) else "  -- no textures: shaded by height"),
                file=sys.stderr,
            )
            parts = [part] if part else []
            zflip = False
        elif kind == "mds":
            meshes = eqmodels.mds(raw)
            want = eqmodels.mds_diffuse(raw)
            img = None
            for cand, blob in siblings.items():
                if want and cand.lower() == want.lower():
                    img = texture(blob)
                    break
            if want and img is None:
                print(f"  {name}: diffuse {want!r} not in this archive", file=sys.stderr)
            parts = []
            for mesh_name, V, T in meshes:
                parts.append(
                    dict(
                        V=V[:, :3].copy(),
                        N=V[:, 3:6].copy(),
                        UV=V[:, 6:8].copy(),
                        T=T[:, :3].copy(),
                        mat=np.zeros(len(T), np.int32),
                        texs=[img] if img is not None else [],
                    )
                )
                print(
                    f"  {name}: mesh {mesh_name}, {len(V)} verts, {len(T)} tris"
                    + (f", diffuse {want}" if img is not None else ""),
                    file=sys.stderr,
                )
            zflip = True
        elif args.mesh and any(args.mesh.upper() in {n.upper() for n in sk["meshes"]}
                               for sk in eqmodels.skeletons(raw)):
            # One mesh out of an archive of many, on the skeleton that lists
            # it: a jointed weapon's pieces are bone-relative too.
            anim = None if args.anim.lower() == "rest" else args.anim.upper()
            by_name = {m["name"].upper(): m for m in eqmodels.wld(raw)}
            lower = {k.lower(): v for k, v in siblings.items()}
            for sk in eqmodels.skeletons(raw, anim):
                if args.mesh.upper() in {n.upper() for n in sk["meshes"]}:
                    m = eqmodels.pose(by_name[args.mesh.upper()], sk)
                    m["texs"] = [texture(lower[t.lower()]) if t and t.lower() in lower else None
                                 for t in m["textures"]]
                    label = f"{stem}-{args.mesh.split('_')[0].lower()}"
                    if args.animate:
                        # The bones' own tracks, every frame of them, each
                        # posed afresh: the textures are decoded once above.
                        posed = []
                        for f in range(sk["frames"]):
                            skf = next(k for k in eqmodels.skeletons(raw, anim, frame=f)
                                       if k["name"] == sk["name"])
                            posed.append([dict(eqmodels.pose(by_name[args.mesh.upper()], skf),
                                               texs=m["texs"])])
                        animations.append((label, posed, sk["delay"] or 100))
                        print(f"  {name}: {args.mesh}: {sk['frames']} frames at "
                              f"{sk['delay'] or 100} ms", file=sys.stderr)
                    else:
                        found_parts.append((label, [m], False, 0.0))
                    break
            continue
        elif eqmodels.skeletons(raw) and not args.mesh:
            anim = None if args.anim.lower() == "rest" else args.anim.upper()
            for sk in eqmodels.skeletons(raw, anim):
                if args.model and sk["tag"].lower() != args.model.lower():
                    continue
                parts = character(sk, eqmodels.wld(raw), siblings, args, name)
                if parts:
                    if anim:
                        print(f"  {name}: {anim} poses {sk['animated']} of {len(sk['bones'])} "
                              f"bones" + ("; the rest stay in the T-pose" if sk["animated"]
                                          < len(sk["bones"]) else ""), file=sys.stderr)
                    found_parts.append((f"{stem}-{sk['tag'].lower()}", parts, False, 90.0))
            continue
        else:
            lower = {k.lower(): v for k, v in siblings.items()}
            parts = wld_parts(raw, lower, {}, name, args.mesh)
            zflip = False
        if parts:
            found_parts.append((stem, parts, zflip and not args.no_zflip, 0.0))

    if args.ceiling is not None:
        cut_parts = []
        for stem, parts, zflip, facing in found_parts:
            kept = []
            for p in parts:
                below = (p["V"][p["T"], 2] <= args.ceiling).any(1)
                if below.any():
                    kept.append(dict(p, T=p["T"][below], mat=p["mat"][below]))
            cut_parts.append((stem, kept, zflip, facing))
        found_parts = cut_parts

    if args.within is not None:
        x0, y0, x1, y1 = args.within
        boxed = []
        for stem, parts, zflip, facing in found_parts:
            kept = []
            for p in parts:
                v = p["V"][p["T"]]
                inside = ((v[..., 0] >= x0) & (v[..., 0] <= x1)
                          & (v[..., 1] >= y0) & (v[..., 1] <= y1)).any(1)
                if inside.any():
                    kept.append(dict(p, T=p["T"][inside], mat=p["mat"][inside]))
            boxed.append((stem, kept, zflip, facing))
        found_parts = boxed

    written = 0
    for stem, frames, delay in animations:
        written += animate(stem, frames, delay, args)

    for stem, parts, zflip, facing in found_parts:
        start = facing if args.yaw is None else args.yaw
        if args.plan:
            P = np.concatenate([p["V"] for p in parts])
            T = parts[0]["T"]
            out = write_png(f"{args.out}-{stem}-plan.png", plan(P, T))
            print(f"render-model: {out}", file=sys.stderr)
            written += 1
            continue

        views = (
            [(start + 360.0 * i / args.turntable, args.pitch) for i in range(args.turntable)]
            if args.turntable
            else [(start, args.pitch)]
        )
        # Bounding by the extremes lets one stray placement a mile out shrink
        # the zone to a corner of the frame (the Plane of Madness, 1 Dec
        # 2026). Opt-in: for a single model every vertex is the model.
        fit = None
        if args.frame_percentile is not None:
            P = np.concatenate([p["V"] for p in parts])
            lo, hi = np.percentile(P, [args.frame_percentile, 100 - args.frame_percentile], axis=0)
            fit = P[((P >= lo) & (P <= hi)).all(1)]
        for i, (yaw, pitch) in enumerate(views):
            img = draw(
                parts,
                args.size[0],
                args.size[1],
                np.radians(yaw),
                np.radians(pitch),
                zflip,
                args.cut,
                args.wire,
                fit=fit,
                **({"bg": KEY} if args.transparent else {}),
            )
            suffix = f"-{i}" if len(views) > 1 else ""
            out = write_png(f"{args.out}-{stem}{suffix}.png", img, args.transparent)
            print(f"render-model: {out}  (yaw {yaw:.0f}, pitch {pitch:.0f})", file=sys.stderr)
            written += 1

    if not written:
        sys.exit("render-model: nothing written")


if __name__ == "__main__":
    main()
