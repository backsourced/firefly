#!/usr/bin/env python3
"""Generates the example/test assets (all license-clean: made here from code).

  robot.glb       a skinned two-bone cylinder ("arm") on a textured base, with animation clips
                  "Bend", "Twist" and "Idle"; the base texture is a PNG embedded in the GLB
  robot.gltf      the same model as .gltf with a base64 data: buffer (tests the other path)
  crate.obj/.mtl  a cube with a material, for the OBJ loader

Run: python3 examples/assets/make_assets.py  (writes next to this script)
"""
import base64, json, math, os, struct, zlib

HERE = os.path.dirname(os.path.abspath(__file__))

def png(w, h, rgba_rows):
    raw = b"".join(b"\0" + bytes(r) for r in rgba_rows)
    def chunk(t, d):
        c = struct.pack(">I", len(d)) + t + d
        return c + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")

def checker(n=64, a=(60, 70, 90), b=(200, 205, 215)):
    rows = []
    for y in range(n):
        r = []
        for x in range(n):
            c = a if ((x // 8) + (y // 8)) % 2 == 0 else b
            r += [c[0], c[1], c[2], 255]
        rows.append(r)
    return png(n, n, rows)

def quat_axis(ax, ang):
    s = math.sin(ang / 2)
    return [ax[0] * s, ax[1] * s, ax[2] * s, math.cos(ang / 2)]

class Builder:
    def __init__(self):
        self.bin = bytearray()
        self.views = []
        self.accessors = []
    def view(self, data, target=None):
        while len(self.bin) % 4:
            self.bin += b"\0"
        v = {"buffer": 0, "byteOffset": len(self.bin), "byteLength": len(data)}
        if target:
            v["target"] = target
        self.bin += data
        self.views.append(v)
        return len(self.views) - 1
    def acc(self, fmt, ctype, typ, values, comps, target=None, minmax=False):
        data = struct.pack("<" + fmt * len(values), *values)
        a = {"bufferView": self.view(data, target), "componentType": ctype, "count": len(values) // comps, "type": typ}
        if minmax:
            a["min"] = [min(values[i::comps]) for i in range(comps)]
            a["max"] = [max(values[i::comps]) for i in range(comps)]
        self.accessors.append(a)
        return len(self.accessors) - 1

def robot():
    B = Builder()
    # --- skinned cylinder: radius 0.22, y 0..2, 20 segments, 16 rings
    seg, rings, rad, height = 20, 16, 0.22, 2.0
    pos, nrm, uv, joints, weights, idx = [], [], [], [], [], []
    for r in range(rings + 1):
        y = height * r / rings
        w1 = min(1.0, max(0.0, (y - 0.7) / 0.6))
        w1 = w1 * w1 * (3 - 2 * w1)
        for s in range(seg + 1):
            a = 2 * math.pi * s / seg
            x, z = math.cos(a), -math.sin(a)
            pos += [x * rad, y, z * rad]
            nrm += [x, 0.0, z]
            uv += [s / seg, 1 - r / rings]
            joints += [0, 1, 0, 0]
            weights += [1 - w1, w1, 0.0, 0.0]
    for r in range(rings):
        for s in range(seg):
            a = r * (seg + 1) + s
            b = a + seg + 1
            idx += [a, a + 1, b, a + 1, b + 1, b]
    # cap on top (weighted to bone 1)
    top = len(pos) // 3
    pos += [0.0, height, 0.0]; nrm += [0.0, 1.0, 0.0]; uv += [0.5, 0.5]; joints += [1, 0, 0, 0]; weights += [1.0, 0, 0, 0]
    ring0 = top
    for s in range(seg + 1):
        a = 2 * math.pi * s / seg
        pos += [math.cos(a) * rad, height, -math.sin(a) * rad]; nrm += [0.0, 1.0, 0.0]; uv += [0.5, 0.5]; joints += [1, 0, 0, 0]; weights += [1.0, 0, 0, 0]
    for s in range(seg):
        idx += [top, ring0 + 1 + s, ring0 + 2 + s]
    cyl = {
        "attributes": {
            "POSITION": B.acc("f", 5126, "VEC3", pos, 3, 34962, True),
            "NORMAL": B.acc("f", 5126, "VEC3", nrm, 3, 34962),
            "TEXCOORD_0": B.acc("f", 5126, "VEC2", uv, 2, 34962),
            "JOINTS_0": B.acc("B", 5121, "VEC4", joints, 4, 34962),
            "WEIGHTS_0": B.acc("f", 5126, "VEC4", weights, 4, 34962),
        },
        "indices": B.acc("H", 5123, "SCALAR", idx, 1, 34963),
        "material": 0,
    }
    # --- base: a box 1.2 x 0.2 x 1.2 (y -0.2..0), textured
    bp, bn, bu, bi = [], [], [], []
    hx, hz = 0.6, 0.6
    faces = [((0, 1, 0), [(-hx, 0, hz), (hx, 0, hz), (hx, 0, -hz), (-hx, 0, -hz)]),
             ((0, -1, 0), [(-hx, -0.2, -hz), (hx, -0.2, -hz), (hx, -0.2, hz), (-hx, -0.2, hz)]),
             ((0, 0, 1), [(-hx, -0.2, hz), (hx, -0.2, hz), (hx, 0, hz), (-hx, 0, hz)]),
             ((0, 0, -1), [(hx, -0.2, -hz), (-hx, -0.2, -hz), (-hx, 0, -hz), (hx, 0, -hz)]),
             ((1, 0, 0), [(hx, -0.2, hz), (hx, -0.2, -hz), (hx, 0, -hz), (hx, 0, hz)]),
             ((-1, 0, 0), [(-hx, -0.2, -hz), (-hx, -0.2, hz), (-hx, 0, hz), (-hx, 0, -hz)])]
    for n, quad in faces:
        k = len(bp) // 3
        for (x, y, z), (u, v) in zip(quad, [(0, 1), (1, 1), (1, 0), (0, 0)]):
            bp += [x, y, z]; bn += list(n); bu += [u, v]
        bi += [k, k + 1, k + 2, k, k + 2, k + 3]
    base = {
        "attributes": {
            "POSITION": B.acc("f", 5126, "VEC3", bp, 3, 34962, True),
            "NORMAL": B.acc("f", 5126, "VEC3", bn, 3, 34962),
            "TEXCOORD_0": B.acc("f", 5126, "VEC2", bu, 2, 34962),
        },
        "indices": B.acc("H", 5123, "SCALAR", bi, 1, 34963),
        "material": 1,
    }
    img_view = B.view(checker())
    # --- skin: joints Bone0 (node 1), Bone1 (node 2)
    ibm = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1,
           1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, -1, 0, 1]
    ibm_acc = B.acc("f", 5126, "MAT4", ibm, 16)
    # --- animations
    def clip(name, chans):
        samplers, channels = [], []
        for node, path, times, vals, comps in chans:
            ti = B.acc("f", 5126, "SCALAR", times, 1, None, True)
            vi = B.acc("f", 5126, "VEC4" if comps == 4 else "VEC3", vals, comps)
            samplers.append({"input": ti, "output": vi, "interpolation": "LINEAR"})
            channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": path}})
        return {"name": name, "samplers": samplers, "channels": channels}
    t = [0.0, 0.5, 1.0, 1.5, 2.0]
    bend1 = sum((quat_axis((0, 0, 1), a) for a in [0.0, 0.9, 1.3, 0.9, 0.0]), [])
    bend0 = sum((quat_axis((0, 0, 1), a) for a in [0.0, -0.3, -0.45, -0.3, 0.0]), [])
    twist = sum((quat_axis((0, 1, 0), a) for a in [0.0, math.pi / 2, math.pi, 3 * math.pi / 2, 2 * math.pi]), [])
    tilt = sum((quat_axis((1, 0, 0), a) for a in [0.6, 0.6, 0.6, 0.6, 0.6]), [])
    idle1 = sum((quat_axis((1, 0, 0), a) for a in [0.0, 0.15, 0.0, -0.15, 0.0]), [])
    anims = [
        clip("Bend", [(1, "rotation", t, bend0, 4), (2, "rotation", t, bend1, 4)]),
        clip("Twist", [(1, "rotation", t, twist, 4), (2, "rotation", t, tilt, 4)]),
        clip("Idle", [(2, "rotation", t, idle1, 4), (0, "translation", t, [0, 0, 0, 0, 0.05, 0, 0, 0, 0, 0, 0.05, 0, 0, 0, 0], 3)]),
    ]
    doc = {
        "asset": {"version": "2.0", "generator": "firefly make_assets.py"},
        "scene": 0,
        "scenes": [{"name": "Robot", "nodes": [0, 4]}],
        "nodes": [
            {"name": "Armature", "children": [1, 3]},
            {"name": "Bone0", "children": [2]},
            {"name": "Bone1", "translation": [0, 1, 0]},
            {"name": "Arm", "mesh": 0, "skin": 0},
            {"name": "Base", "mesh": 1},
        ],
        "meshes": [{"name": "ArmMesh", "primitives": [cyl]}, {"name": "BaseMesh", "primitives": [base]}],
        "skins": [{"name": "ArmSkin", "joints": [1, 2], "inverseBindMatrices": ibm_acc, "skeleton": 1}],
        "materials": [
            {"name": "Orange", "pbrMetallicRoughness": {"baseColorFactor": [0.95, 0.35, 0.08, 1.0], "metallicFactor": 0.1, "roughnessFactor": 0.45}},
            {"name": "Checker", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0.0, "roughnessFactor": 0.8}},
        ],
        "textures": [{"source": 0, "sampler": 0}],
        "samplers": [{"magFilter": 9728, "minFilter": 9728}],
        "images": [{"bufferView": img_view, "mimeType": "image/png"}],
        "animations": anims,
        "accessors": B.accessors,
        "bufferViews": B.views,
    }
    return doc, bytes(B.bin)

def write_glb(path, doc, binary):
    doc = dict(doc)
    doc["buffers"] = [{"byteLength": len(binary)}]
    js = json.dumps(doc, separators=(",", ":")).encode()
    js += b" " * (-len(js) % 4)
    binary = binary + b"\0" * (-len(binary) % 4)
    total = 12 + 8 + len(js) + 8 + len(binary)
    with open(path, "wb") as f:
        f.write(struct.pack("<III", 0x46546C67, 2, total))
        f.write(struct.pack("<II", len(js), 0x4E4F534A) + js)
        f.write(struct.pack("<II", len(binary), 0x004E4942) + binary)

def write_gltf(path, doc, binary):
    doc = dict(doc)
    doc["buffers"] = [{"byteLength": len(binary), "uri": "data:application/octet-stream;base64," + base64.b64encode(binary).decode()}]
    with open(path, "w") as f:
        json.dump(doc, f, indent=1)

def crate_obj():
    obj = ["# a crate", "mtllib crate.mtl", "o Crate"]
    v = [(-0.5, -0.5, 0.5), (0.5, -0.5, 0.5), (0.5, 0.5, 0.5), (-0.5, 0.5, 0.5), (-0.5, -0.5, -0.5), (0.5, -0.5, -0.5), (0.5, 0.5, -0.5), (-0.5, 0.5, -0.5)]
    obj += ["v %g %g %g" % p for p in v]
    obj += ["vt 0 0", "vt 1 0", "vt 1 1", "vt 0 1"]
    obj += ["vn 0 0 1", "vn 0 0 -1", "vn 1 0 0", "vn -1 0 0", "vn 0 1 0", "vn 0 -1 0"]
    obj += ["usemtl Wood"]
    obj += ["f 1/1/1 2/2/1 3/3/1 4/4/1", "f 6/1/2 5/2/2 8/3/2 7/4/2", "f 2/1/3 6/2/3 7/3/3 3/4/3", "f 5/1/4 1/2/4 4/3/4 8/4/4"]
    obj += ["usemtl Lid", "f 4/1/5 3/2/5 7/3/5 8/4/5", "f 5/1/6 6/2/6 2/3/6 1/4/6"]
    mtl = ["newmtl Wood", "Kd 0.55 0.33 0.14", "Ns 50", "newmtl Lid", "Kd 0.3 0.5 0.2", "Ns 200"]
    open(os.path.join(HERE, "crate.obj"), "w").write("\n".join(obj) + "\n")
    open(os.path.join(HERE, "crate.mtl"), "w").write("\n".join(mtl) + "\n")

if __name__ == "__main__":
    doc, binary = robot()
    write_glb(os.path.join(HERE, "robot.glb"), doc, binary)
    write_gltf(os.path.join(HERE, "robot.gltf"), doc, binary)
    crate_obj()
    print("wrote robot.glb, robot.gltf, crate.obj, crate.mtl")
