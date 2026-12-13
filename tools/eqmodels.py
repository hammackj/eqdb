"""Readers for the four client model containers, and their gotchas.

Shared by `tools/render-model.py`, and kept separate from it because the
parsing is the part worth trusting and the drawing is the part that lies.
Nothing here is a full implementation of any format: each reader goes as far
as geometry, materials and texture names, which is as far as a question about
what the client ships actually needs.

The four:

    PFS     `.s3d` / `.eqg`   the archive every other file arrives in
    EQGS    `.mds`            skinned model, post-Luclin
    EQGT    `.ter`            zone terrain
    WLD     `.wld`            classic model and object, inside a `.s3d`

# PFS, the archive

Directory offset at byte 0, magic `PFS ` at byte 4, then `(crc, offset,
size)` triples. Entries are zlib in chunks of `(deflated, inflated)` length
pairs, which has to be looped -- a single `decompress` of the first chunk
returns plausible truncated data rather than an error.

One entry is the filename block, identified by `crc == 0x61580AC9` rather
than by position. **The data entries then pair with those names in offset
order, not in directory order.** Reading them in directory order gives every
file the wrong name, and since the names are all plausible siblings the
result looks like a successful extraction.

# EQGS `.mds`, and the stride nobody writes down

Header, string table, materials, 56-byte bones, then mesh headers of
`(material_name, mesh_name, nverts, ntris, nbone_assignments)` as five
little-endian uint32. Rather than walk the material and bone blocks exactly,
this scans for a header whose two name offsets are real string-table offsets
and whose `nba == nverts`, then confirms the guess:

  * vertices are 32 bytes -- **check the normals come back unit length**,
    which they do to 1.0000 +/- 0.0000 and would not at any other stride
  * triangles are 20 bytes, and every index must land inside `nverts`

Both checks are cheap and both actually fail on a wrong guess, which is why
they are here instead of a comment asserting the stride.

# EQGT `.ter`, terrain

Same header shape. Version 3 is 44 bytes a vertex (position, normal, RGBA,
two UV pairs) and 20 a triangle. `strides()` derives it instead: only one
combination divides the body exactly, so the file is asked rather than told.

Terrain can carry **no materials at all** -- `nmat == 0` with every
triangle's material index `-1`, as `lakenerius.eqg` does. That is a real
answer about an unfinished zone, not a parse failure, so it is returned as
such.

# WLD, the classic format

Fragments of `(size, type)` from byte `28 + hashlen`. Only what geometry
needs is read: 0x36 meshes, the 0x31 -> 0x30 -> 0x05 -> 0x04 -> 0x03 chain
for texture names, and for characters the 0x10 skeleton with its 0x13 ->
0x12 tracks (see `skeletons`). Two traps:

  * **The vertex-piece block sits between the polygons and the polygon
    texture runs.** Skipping it (`pt_off = o + nvp * 4`) is the difference
    between the runs covering every polygon and covering 404 of 1,832 with
    material indices out of range.
  * **Resolve materials through the chain, not by reading 0x03 fragments in
    file order.** Those agree only while there is one bitmap per material.
    `sro_v1_chr.wld` has 27 materials and 29 bitmaps, and two of them are the
    same `GENG00`.

Bitmap names are obfuscated with a repeating XOR key.
"""

import struct
import zlib

import numpy as np

XOR = bytes([0x95, 0x3A, 0xC5, 0x2A, 0x95, 0x7A, 0x95, 0x6A])

FILENAME_CRC = 0x61580AC9


# ---------------------------------------------------------------- PFS


def _inflate(blob, off, size):
    """One entry, following the chunk list to the end.

    Chunked as `(deflated, inflated)` length pairs. Decompressing only the
    first chunk returns a short buffer that parses far enough to look like a
    small model, so the loop is the whole point.
    """
    out = b""
    p = off
    while len(out) < size:
        deflated, _inflated = struct.unpack_from("<II", blob, p)
        p += 8
        out += zlib.decompress(blob[p : p + deflated])
        p += deflated
    return out


def archive(path):
    """Every file in a `.s3d` or `.eqg`, as `{name: bytes}`.

    Names come from the entry whose CRC is `0x61580AC9`, and the remaining
    entries pair with them **in offset order**. Directory order is not name
    order, and getting that wrong renames every file to a sibling rather
    than raising.
    """
    blob = open(path, "rb").read()
    dir_off = struct.unpack_from("<I", blob, 0)[0]
    if blob[4:8] != b"PFS ":
        raise ValueError(f"{path}: not a PFS archive (magic {blob[4:8]!r})")
    count = struct.unpack_from("<I", blob, dir_off)[0]
    entries = [
        struct.unpack_from("<III", blob, dir_off + 4 + i * 12)
        for i in range(count)
    ]

    names = None
    for crc, off, size in entries:
        if crc == FILENAME_CRC:
            table = _inflate(blob, off, size)
            n = struct.unpack_from("<I", table, 0)[0]
            p = 4
            names = []
            for _ in range(n):
                ln = struct.unpack_from("<I", table, p)[0]
                p += 4
                names.append(table[p : p + ln - 1].decode("latin-1"))
                p += ln
            break
    if names is None:
        raise ValueError(f"{path}: no filename block")

    data = sorted((off, size) for crc, off, size in entries if crc != FILENAME_CRC)
    return {nm: _inflate(blob, off, size) for (off, size), nm in zip(data, names)}


# ------------------------------------------------------- EQGS / EQGT


def _strings(blob, length, base=0x18):
    """String table as `{offset: text}`, since names are referenced by offset."""
    out = {}
    off = 0
    for part in blob[base : base + length].split(b"\0"):
        out[off] = part.decode("latin-1")
        off += len(part) + 1
    return out


def strides(body_bytes, nvert, ntri):
    """Every `(vertex, triangle)` stride pair that divides the body exactly.

    Asked rather than hardcoded. For a v3 `.ter` exactly one pair survives,
    which is a stronger statement than a constant in the source.
    """
    out = []
    for vs in (32, 36, 40, 44, 48):
        rest = body_bytes - nvert * vs
        if rest > 0 and ntri and rest % ntri == 0:
            out.append((vs, rest // ntri))
    return out


def mds(blob):
    """Meshes in an EQGS `.mds`, as `[(texture, V, T)]`.

    `V` is `(n, 8)` -- position, normal, uv. `T` is `(n, 5)`, of which the
    first three columns are the triangle.

    The mesh header is found by scanning past the string table for five
    uint32 that are two valid string offsets followed by counts with
    `nba == nverts`. The guess is then confirmed by unit-length normals and
    in-range indices, and a candidate failing either is dropped rather than
    returned.
    """
    magic, _ver, slen, _nmat, _nbone, _nmodel = struct.unpack_from("<4sIIIII", blob, 0)
    if magic != b"EQGS":
        raise ValueError(f"not EQGS (magic {magic!r})")
    names = _strings(blob, slen)

    out = []
    for p in range(0x18 + slen, len(blob) - 20):
        a, b, nv, nt, nba = struct.unpack_from("<IIIII", blob, p)
        if a not in names or b not in names:
            continue
        if not (0 < nv < 40000 and 0 < nt < 80000 and nba == nv):
            continue
        q = p + 20
        if q + nv * 32 + nt * 20 > len(blob):
            continue
        V = np.frombuffer(blob, np.float32, count=nv * 8, offset=q).reshape(nv, 8).copy()
        T = (
            np.frombuffer(blob, np.int32, count=nt * 5, offset=q + nv * 32)
            .reshape(nt, 5)
            .copy()
        )
        if T[:, :3].max() >= nv or T[:, :3].min() < 0:
            continue
        lengths = np.linalg.norm(V[:, 3:6], axis=1)
        if abs(lengths.mean() - 1.0) > 0.01 or lengths.std() > 0.01:
            continue                    # wrong stride, caught rather than drawn
        out.append((names[b], V, T))
    return out


def mds_diffuse(blob):
    """The diffuse texture an EQGS model wants, from its string table.

    The mesh header names the mesh (`I3600`) and the shader (`cgfxShader1`),
    neither of which is a filename -- the texture is a separate string table
    entry. The convention across these models is `<name>_c.dds` for colour
    and `_n.dds` for normal, so the colour map is picked by suffix and the
    normal explicitly rejected. Falls back to the first image-looking string
    when nothing matches, which is a guess and is meant to look like one.
    """
    _magic, _ver, slen, _nmat, _nbone, _nmodel = struct.unpack_from("<4sIIIII", blob, 0)
    entries = [s for s in _strings(blob, slen).values() if s]
    images = [s for s in entries if s.lower().endswith((".dds", ".bmp", ".tga"))]
    for s in images:
        if s.lower().endswith("_c.dds"):
            return s
    for s in images:
        if not s.lower().endswith("_n.dds"):
            return s
    return images[0] if images else None


def ter(blob):
    """An EQGT `.ter`, as `dict(P, N, T, nmat, textured)`.

    `textured` is False when the terrain carries no materials -- `nmat == 0`
    and every triangle's material index `-1`. That is the shipped state of an
    unfinished zone, so it is reported rather than treated as an error.
    """
    magic, ver, slen, nmat, nv, nt = struct.unpack_from("<4sIIIII", blob, 0)
    if magic != b"EQGT":
        raise ValueError(f"not EQGT (magic {magic!r})")
    body = 0x18 + slen
    pairs = strides(len(blob) - body, nv, nt)
    if not pairs:
        raise ValueError(f"EQGT v{ver}: no stride divides {len(blob) - body} bytes")
    vs, _ts = pairs[0]
    floats = vs // 4
    V = np.frombuffer(blob, np.float32, count=nv * floats, offset=body).reshape(nv, floats)
    T = (
        np.frombuffer(blob, np.int32, count=nt * 5, offset=body + nv * vs)
        .reshape(nt, 5)
        .copy()
    )
    return {
        "P": V[:, 0:3].copy(),
        "N": V[:, 3:6].copy(),
        "T": T[:, :3].copy(),
        "mat": T[:, 3].copy(),
        "nmat": nmat,
        "textured": bool(nmat) and bool((T[:, 3] >= 0).any()),
        "version": ver,
    }


# ---------------------------------------------------------------- WLD


def _unscramble(raw):
    return bytes(c ^ XOR[i % 8] for i, c in enumerate(raw))


def fragments(blob):
    """Every fragment as `(type, body_offset, size)`, in file order."""
    _magic, _ver, nfrag, _u1, _u2, hashlen, _u3 = struct.unpack_from("<IIIIIII", blob, 0)
    p = 28 + hashlen
    out = []
    while p < len(blob) - 8 and len(out) < nfrag:
        size, typ = struct.unpack_from("<II", blob, p)
        out.append((typ, p + 8, size))
        p = p + 8 + size
    return out


def _bitmap_names(blob, off):
    o = off + 4
    count = struct.unpack_from("<I", blob, o)[0] + 1
    o += 4
    out = []
    for _ in range(count):
        ln = struct.unpack_from("<H", blob, o)[0]
        o += 2
        out.append(_unscramble(blob[o : o + ln]).rstrip(b"\0").decode("latin-1").lower())
        o += ln
    return out


def material_list(blob, frags, ref):
    """Texture name per material slot, for one 0x31 material list.

    Walks 0x31 -> 0x30 -> 0x05 -> 0x04 -> 0x03. Reading 0x03 fragments in
    file order instead agrees exactly while there is one bitmap per material
    and stops agreeing the moment there is not, which is the kind of
    shortcut that survives every model you test it on and then quietly
    mis-textures the one you care about.
    """
    typ, off, _size = frags[ref - 1]
    if typ != 0x31:
        raise ValueError(f"fragment {ref} is 0x{typ:02x}, not a material list")
    p = off + 8                                     # nameref, flags
    n = struct.unpack_from("<I", blob, p)[0]
    p += 4
    refs = struct.unpack_from(f"<{n}i", blob, p)

    out = []
    for r30 in refs:
        try:
            _t30, o30, _ = frags[r30 - 1]
            ref05 = struct.unpack_from("<i", blob, o30 + 24)[0]
            if ref05 <= 0:
                out.append(None)
                continue
            _t05, o05, _ = frags[ref05 - 1]
            ref04 = struct.unpack_from("<i", blob, o05 + 4)[0]
            _t04, o04, _ = frags[ref04 - 1]
            q = o04 + 4
            flags = struct.unpack_from("<I", blob, q)[0]
            q += 8                                  # flags, count
            if flags & 4:
                q += 4
            if flags & 8:
                q += 4
            ref03 = struct.unpack_from("<i", blob, q)[0]
            _t03, o03, _ = frags[ref03 - 1]
            names = _bitmap_names(blob, o03)
            out.append(names[0] if names else None)
        except Exception:
            out.append(None)                        # a slot with no texture
    return out


def wld(blob):
    """Every 0x36 mesh, as `[dict(V, UV, N, T, mat, textures, coverage)]`.

    `mat` is the material slot per polygon, expanded from the polygon texture
    runs; `coverage` is how many polygons those runs actually accounted for.
    **Check it equals the polygon count.** When the vertex-piece block is not
    skipped the runs still parse, still fill part of the array, and still
    render -- just with out-of-range slots on four fifths of the model.
    """
    frags = fragments(blob)
    name = names(blob)
    out = []
    for typ, body, _size in frags:
        if typ != 0x36:
            continue
        o = body
        nameref, _flags, matref, _anim, _f3, _f4 = struct.unpack_from("<6i", blob, o)
        o += 24
        cx, cy, cz = struct.unpack_from("<3f", blob, o)
        o += 12
        o += 12 + 4 + 24                            # params2, max_distance, bounds
        (nv, ntc, nn, nc, npoly, nvp, npt, _nvt, _s9, scale) = struct.unpack_from(
            "<10h", blob, o
        )
        o += 20
        div = float(1 << scale)
        V = np.frombuffer(blob, "<i2", count=nv * 3, offset=o).reshape(nv, 3).astype(
            np.float32
        ) / div
        o += nv * 6
        UV = np.frombuffer(blob, "<i2", count=ntc * 2, offset=o).reshape(ntc, 2).astype(
            np.float32
        ) / 256.0
        o += ntc * 4
        N = np.frombuffer(blob, "<i1", count=nn * 3, offset=o).reshape(nn, 3).astype(
            np.float32
        ) / 127.0
        o += nn * 3
        o += nc * 4                                 # vertex colours
        P = np.frombuffer(blob, "<i2", count=npoly * 4, offset=o).reshape(npoly, 4)
        o += npoly * 8
        # Vertex pieces: `(count, bone)` runs saying which skeleton bone each
        # vertex is stored relative to. Only skinned meshes use them; for the
        # rest they are skipped exactly as before -- see the docstring.
        pieces = np.frombuffer(blob, "<u2", count=nvp * 2, offset=o).reshape(nvp, 2)
        o += nvp * 4
        bone = np.repeat(pieces[:, 1], pieces[:, 0]).astype(np.int32)
        runs = np.frombuffer(blob, "<u2", count=npt * 2, offset=o).reshape(npt, 2)

        mat = np.zeros(npoly, np.int32)
        i = 0
        for count, slot in runs:
            mat[i : i + count] = slot
            i += count

        out.append(
            {
                "name": name(nameref),
                "bone": bone if len(bone) == nv else None,
                "V": V + np.array([cx, cy, cz], np.float32),
                "UV": UV.copy(),
                "N": N.copy(),
                "T": P[:, 1:4].astype(np.int32),
                "mat": mat,
                "textures": material_list(blob, frags, matref) if matref else [],
                "coverage": i,
                "npoly": npoly,
            }
        )
    return out


def names(blob):
    """The name lookup for one `.wld`: a fragment's negative nameref -> str.

    Names live in the XOR-scrambled hash block after the header, and a
    fragment points into it with a negative offset. Zero and positive refs
    are not names.
    """
    hashlen = struct.unpack_from("<I", blob, 20)[0]
    table = _unscramble(blob[28 : 28 + hashlen])

    def name(ref):
        if ref >= 0 or -ref >= len(table):
            return ""
        s = table[-ref:]
        return s[: s.find(b"\0") if b"\0" in s else len(s)].decode("latin-1")

    return name


def _quaternion(w, x, y, z):
    n = (w * w + x * x + y * y + z * z) ** 0.5 or 1.0
    w, x, y, z = w / n, x / n, y / n, z / n
    return np.array(
        [
            [1 - 2 * (y * y + z * z), 2 * (x * y - w * z), 2 * (x * z + w * y)],
            [2 * (x * y + w * z), 1 - 2 * (x * x + z * z), 2 * (y * z - w * x)],
            [2 * (x * z - w * y), 2 * (y * z + w * x), 1 - 2 * (x * x + y * y)],
        ],
        np.float32,
    )


def skeletons(blob, anim=None, frame=0):
    """Every 0x10 skeleton, posed at rest, as `[dict(name, tag, bones, meshes)]`.

    A classic character mesh stores each vertex relative to its bone, so
    without this its pieces pile up at the origin. Each bone (a "dag") names
    a 0x13 track instance, which names a 0x12 track whose first frame is the
    rest pose: eight int16s, a rotation quaternion `(w, x, y, z)` and a shift
    `(x, y, z)` over its own denominator. Bones compose parent to child,
    `world = parent ∘ local`.

    **The quaternion is used as stored, not conjugated.** Both conventions
    give a plausible figure -- the werewolf stands either way, with its arms
    out or down -- so the convention was settled by something that can fail:
    vertex normals are stored per bone too, and on triangles that span two
    bones they only agree with the posed face when the rotation is right.
    As stored: 1.000 on the skeleton, the female zombie and two Half Dark Elf
    meshes, 0.949 on the werewolf. Conjugated: 0.933, 0.945, 0.915/0.872 and
    0.756. A triangle on one bone moves rigidly under either, so only the
    cross-bone ones count.

    `bones[i]` is `(name, parent, R, T)` in world terms; `meshes` names the
    0x36 meshes the skeleton lists through its 0x2D references.

    `anim` poses from the first frame of an animation instead of the rest
    pose, which is a T-pose and reads as a diagram rather than a creature.
    Animations are more 0x13 tracks named `<code><bone>_TRACK` -- `P01`, the
    idle stance, is `P01WERPE_TRACK` for `WERPE_DAG` -- in the same format.
    A bone with no track for that code keeps its rest pose; `animated`
    counts the ones that had one, because an archive can carry no
    animations at all (the Half Dark Elf borrows another race's).

    `frame` poses from that frame of each track instead of the first, taken
    modulo the track's length. A 0x12 track is `(name, flags, count)` and
    then 16 bytes a frame -- IT30929's 48-frame tracks are 780 bytes, 12 +
    16 x 48 exactly -- and an item that moves on its own, like IT30929's
    five orbiting parts, keeps the motion in its bones' own tracks rather
    than a named animation. `frames` is the longest track, and `delay` the
    milliseconds a frame where a 0x13 instance gives one (flag bit 0): 103
    for IT30929, so its loop runs about five seconds.
    """
    frags = fragments(blob)
    name = names(blob)
    tracks = {}
    if anim:
        for i, (typ, o, _size) in enumerate(frags, 1):
            if typ == 0x13:
                tracks[name(struct.unpack_from("<i", blob, o)[0]).upper()] = i
    out = []
    for typ, o, size in frags:
        if typ != 0x10:
            continue
        nameref, flags, ndag, _ref = struct.unpack_from("<iIIi", blob, o)
        p = o + 16 + (12 if flags & 1 else 0) + (4 if flags & 2 else 0)
        dags = []
        for _ in range(ndag):
            dn, _df, track, _sprite, nchild = struct.unpack_from("<iIiiI", blob, p)
            p += 20
            dags.append((name(dn), track, struct.unpack_from(f"<{nchild}i", blob, p)))
            p += 4 * nchild
        meshes = []
        if flags & 0x200:
            nmesh = struct.unpack_from("<I", blob, p)[0]
            p += 4
            for ref in struct.unpack_from(f"<{nmesh}i", blob, p):
                t2d, o2d, _ = frags[ref - 1]
                if t2d == 0x2D:
                    _t36, o36, _ = frags[struct.unpack_from("<i", blob, o2d + 4)[0] - 1]
                    meshes.append(name(struct.unpack_from("<i", blob, o36)[0]))
            p += 8 * nmesh

        local = []
        animated = 0
        frames, delay = 1, None
        for dn, track, _children in dags:
            moved = tracks.get(f"{anim}{dn[:-4]}_TRACK".upper()) if anim and dn.endswith("_DAG") else None
            if moved:
                track, animated = moved, animated + 1
            _t13, o13, _ = frags[track - 1]
            if struct.unpack_from("<I", blob, o13 + 8)[0] & 1:
                delay = delay or struct.unpack_from("<I", blob, o13 + 12)[0]
            _t12, o12, _ = frags[struct.unpack_from("<i", blob, o13 + 4)[0] - 1]
            nf = max(struct.unpack_from("<I", blob, o12 + 8)[0], 1)
            frames = max(frames, nf)
            rw, rx, ry, rz, sx, sy, sz, sd = struct.unpack_from(
                "<8h", blob, o12 + 12 + 16 * (frame % nf))
            T = np.array([sx, sy, sz], np.float32) / sd if sd else np.zeros(3, np.float32)
            local.append((_quaternion(rw, rx, ry, rz), T))
        parent = [-1] * ndag
        world = [None] * ndag
        world[0] = local[0]
        for i, (_dn, _track, children) in enumerate(dags):
            for c in children:
                parent[c] = i
                Rp, Tp = world[i]
                Rc, Tc = local[c]
                world[c] = (Rp @ Rc, Rp @ Tc + Tp)
        nm = name(nameref)
        out.append(
            {
                "name": nm,
                "tag": nm.split("_")[0],
                "bones": [(dags[i][0], parent[i], *world[i]) for i in range(ndag)],
                "meshes": meshes,
                "animated": animated,
                "frames": frames,
                "delay": delay,
            }
        )
    return out


def pose(mesh, skeleton):
    """`mesh` with V and N moved from bone space to the skeleton's rest pose."""
    bone = mesh.get("bone")
    if bone is None or not len(bone) or bone.max() >= len(skeleton["bones"]):
        return mesh
    R = np.stack([b[2] for b in skeleton["bones"]])[bone]
    T = np.stack([b[3] for b in skeleton["bones"]])[bone]
    posed = dict(mesh)
    posed["V"] = np.einsum("nij,nj->ni", R, mesh["V"]) + T
    posed["N"] = np.einsum("nij,nj->ni", R, mesh["N"])
    return posed


# ---------------------------------------------------------------- EQGM / EQGT, with materials


def eqg_mesh(blob):
    """An EQGM `.mod` or EQGT `.ter`, as `dict(V, N, UV, T, mat, textures)`.

    One reader for both: a header, a string table, a material block, then
    vertices and 20-byte triangles `(a, b, c, material, flags)`. The header
    is 0x1C bytes for EQGM (it carries a bone count) and 0x18 for EQGT.

    **The material block has to be walked.** Each material is four uint32
    -- index, name, shader, property count -- and then 12 bytes a property,
    `(name, type, value)` with type 2 meaning the value is a string offset.
    `ter()` skips it and so only reads a terrain with no materials, which
    was true of Lake Nerius until the 22 Oct 2026 patch gave it 57.

    Version 3 is 44 bytes a vertex -- position, normal, RGBA, two UV pairs
    -- and that is checked rather than assumed: across every `.mod` in the
    four zone and house archives that patch touched, and the new Lake Nerius
    terrain, 44 is the only stride that fills the body exactly with unit
    normals (unit, or zero where a flat house sign leaves them unset). A skinned `.mod` carries bone data after the triangles; its
    bind pose is the model and it is ignored.

    `textures[i]` is material `i`'s `e_TextureDiffuse0`, or None.
    """
    magic = blob[:4]
    if magic == b"EQGM":
        _ver, slen, nmat, nv, nt, _nbone = struct.unpack_from("<6I", blob, 4)
        hdr = 0x1C
    elif magic == b"EQGT":
        _ver, slen, nmat, nv, nt = struct.unpack_from("<5I", blob, 4)
        hdr = 0x18
    else:
        raise ValueError(f"not EQGM or EQGT (magic {magic!r})")
    table = blob[hdr : hdr + slen]

    def s(i):
        return table[i : table.find(b"\0", i)].decode("latin-1") if 0 <= i < len(table) else ""

    p = hdr + slen
    textures = []
    for _ in range(nmat):
        _idx, _name, _shader, nprop = struct.unpack_from("<4I", blob, p)
        p += 16
        diffuse = None
        for _ in range(nprop):
            pname, typ, val = struct.unpack_from("<3I", blob, p)
            p += 12
            if typ == 2 and s(pname).lower() == "e_texturediffuse0":
                diffuse = s(val).lower()
        textures.append(diffuse)

    for vs in (44, 36, 32, 40, 48):
        if p + nv * vs + nt * 20 > len(blob):
            continue
        V = np.frombuffer(blob, np.float32, count=nv * vs // 4, offset=p).reshape(nv, vs // 4)
        T = np.frombuffer(blob, np.int32, count=nt * 5, offset=p + nv * vs).reshape(nt, 5)
        if nt and (T[:, :3].min() < 0 or T[:, :3].max() >= nv):
            continue
        with np.errstate(all="ignore"):
            L = np.linalg.norm(V[:, 3:6], axis=1)
        # Unit or zero: a flat house sign leaves some normals unset.
        if nv and not np.all((np.abs(L - 1.0) < 0.02) | (L < 1e-6)):
            continue
        uv = (7, 9) if vs == 44 else (6, 8) if vs in (32, 36) else (7, 9)
        return {
            "V": V[:, 0:3].copy(),
            "N": V[:, 3:6].copy(),
            "UV": V[:, uv[0] : uv[1]].copy(),
            "T": T[:, :3].astype(np.int32),
            "mat": T[:, 3].astype(np.int32),
            "textures": textures,
            "npoly": nt,
        }
    raise ValueError(f"{magic.decode()}: no vertex stride fits {nv} verts, {nt} tris")


def zon(blob):
    """An EQGZ `.zon`: what is placed where, as `[dict(model, x, y, z, heading, rot, scale)]`.

    A header of six uint32 -- version, string table length, then model,
    object, region and light counts -- the string table, one string offset
    per model, then the objects. An object is 36 bytes: model index, name,
    position, three rotations and a scale. **Version 2 follows each object
    with its baked vertex lighting**, a count and four bytes a vertex, which
    is where nearly all of a 2.7 MB `.zon` goes; skipping it is what makes
    the second object parse. Regions are 40 bytes and lights 32 after that,
    and the three counts account for every byte of the three zones the
    22 Oct 2026 patch shipped, exactly.

    The first rotation is the heading -- it takes 196 distinct values across
    Lake Nerius' trees, and the other two are zero but for a handful of
    tilted objects in Nektropos. `rot` is all three, radians.
    """
    magic, ver, slen, nmodel, nobj, _nreg, _nlight = struct.unpack_from("<4s6I", blob, 0)
    if magic != b"EQGZ":
        raise ValueError(f"not EQGZ (magic {magic!r})")
    table = blob[28 : 28 + slen]

    def s(i):
        return table[i : table.find(b"\0", i)].decode("latin-1") if 0 <= i < len(table) else ""

    p = 28 + slen
    models = [s(i) for i in struct.unpack_from(f"<{nmodel}i", blob, p)]
    p += 4 * nmodel
    out = []
    for _ in range(nobj):
        mid, name, x, y, z, rx, ry, rz, scale = struct.unpack_from("<2i7f", blob, p)
        p += 36
        if ver >= 2:
            p += 4 + 4 * struct.unpack_from("<I", blob, p)[0]
        out.append(
            {
                "model": models[mid] if 0 <= mid < nmodel else "",
                "name": s(name),
                "x": x, "y": y, "z": z,
                "heading": rx,
                "rot": (rx, ry, rz),
                "scale": scale,
            }
        )
    return out


def actors(blob):
    """The 0x15 placements of a classic zone's `objects.wld`.

    `[dict(actor, x, y, z, rot, scale)]`, where `actor` is the placed
    definition's name (`GPINE_ACTORDEF`) and its mesh is the
    `<name>_DMSPRITEDEF` of the zone's `_obj.s3d` -- all 24 of Nektulos'
    actors match one, and none of them has a skeleton. A record is 60 bytes:
    four int32 (name, actor name, flags, a sphere), position, three
    rotations in 512ths of a turn, three scales of which the first is
    always 0 and the other two are equal, then a vertex colour reference.
    `rot` is the three rotations in radians and `scale` the second scale.
    """
    out = []
    name = names(blob)
    for typ, o, _size in fragments(blob):
        if typ != 0x15:
            continue
        actor = name(struct.unpack_from("<i", blob, o + 4)[0])
        x, y, z, r1, r2, r3, _s0, s1, _s2 = struct.unpack_from("<9f", blob, o + 16)
        turn = 2 * np.pi / 512
        out.append({"actor": actor, "x": x, "y": y, "z": z,
                    "rot": (r1 * turn, r2 * turn, r3 * turn), "scale": s1})
    return out
