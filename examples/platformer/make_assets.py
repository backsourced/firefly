#!/usr/bin/env python3
"""Generates the platformer's assets (all made here from code, license-clean):
  assets/tiles.png    16x16 tileset (8 x 4)        assets/hero.png   16x16 hero frames
  assets/items.png    16x16 coins / goal flag       assets/level1.tmj Tiled JSON map
  assets/jump.wav coin.wav hurt.wav win.wav          assets/music.ogg  (needs ffmpeg; else music.wav)
Run: python3 examples/platformer/make_assets.py"""
import json, math, os, random, struct, subprocess, wave, zlib

HERE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "assets")
os.makedirs(HERE, exist_ok=True)
random.seed(4)

def png(path, w, h, px):
    raw = b"".join(b"\0" + bytes(sum((list(px[y * w + x]) for x in range(w)), [])) for y in range(h))
    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))

def hexc(s):
    return (int(s[0:2], 16), int(s[2:4], 16), int(s[4:6], 16), 255)

PAL = {".": (0, 0, 0, 0), "k": hexc("1a1c2c"), "g": hexc("38b764"), "G": hexc("a7f070"), "d": hexc("5d275d"), "b": hexc("8b4f39"), "B": hexc("c27c4e"),
       "s": hexc("566c86"), "S": hexc("94b0c2"), "w": hexc("f4f4f4"), "y": hexc("ffcd75"), "o": hexc("ef7d57"), "r": hexc("b13e53"), "u": hexc("3b5dc9"),
       "p": hexc("f4c29a"), "t": hexc("29366f"), "c": hexc("41a6f6"), "l": hexc("73eff7")}

def sheet(cells, cols, rows):
    w, h = cols * 16, rows * 16
    px = [(0, 0, 0, 0)] * (w * h)
    for i, cell in enumerate(cells):
        cx, cy = (i % cols) * 16, (i // cols) * 16
        for y, row in enumerate(cell):
            for x, ch in enumerate(row):
                px[(cy + y) * w + cx + x] = PAL[ch]
    return w, h, px

def noise_tile(top, fill, speck):
    rows = []
    for y in range(16):
        r = ""
        for x in range(16):
            if top and y < 3:
                r += "G" if y == 0 or (y == 1 and random.random() < 0.7) else ("g" if random.random() < 0.8 else "b")
            else:
                r += speck if random.random() < 0.08 else fill
        rows.append(r)
    return rows

brick = ["ssssssssssssssss", "sSSSSSSsSSSSSSSs", "sSSSSSSsSSSSSSSs", "sSSSSSSsSSSSSSSs", "ssssssssssssssss", "SSSsSSSSSSSsSSSS", "SSSsSSSSSSSsSSSS", "SSSsSSSSSSSsSSSS",
         "ssssssssssssssss", "sSSSSSSsSSSSSSSs", "sSSSSSSsSSSSSSSs", "sSSSSSSsSSSSSSSs", "ssssssssssssssss", "SSSsSSSSSSSsSSSS", "SSSsSSSSSSSsSSSS", "ssssssssssssssss"]
plat = ["BBBBBBBBBBBBBBBB", "bBBBbBBBBbBBBBBb", "bbbbbbbbbbbbbbbb", "k..............k"] + ["." * 16] * 12
spikes = ["." * 16] * 8 + ["...w.......w....", "...S.......S....", "..wSS.....wSS...", "..SSS.....SSS...", ".wSSSS...wSSSS..", ".SSSSS...SSSSS..", "wSSSSSS.wSSSSSS.", "ssssssssssssssss"]
crate = ["kkkkkkkkkkkkkkkk", "kBBBBBBBBBBBBBBk", "kBbbbbbbbbbbbbBk", "kBbBBBBBBBBBBbBk", "kBbBbBBBBBBbBbBk", "kBbBBbBBBBbBBbBk", "kBbBBBbBBbBBBbBk", "kBbBBBBbbBBBBbBk",
         "kBbBBBBbbBBBBbBk", "kBbBBBbBBbBBBbBk", "kBbBBbBBBBbBBbBk", "kBbBbBBBBBBbBbBk", "kBbBBBBBBBBBBbBk", "kBbbbbbbbbbbbbBk", "kBBBBBBBBBBBBBBk", "kkkkkkkkkkkkkkkk"]
cloud = ["." * 16] * 5 + ["......www.......", "....wwwwwww.....", "..wwwwwwwwwww...", ".wwwwwwwwwwwwww.", ".SwwwwwwwwwwwwS.", "..SSSSSSSSSSSS..", "." * 16, "." * 16, "." * 16, "." * 16, "." * 16]
bush = ["." * 16] * 9 + ["......gg........", "....gggGgg......", "...gGgggggg.....", "..gggggGgggg....", ".ggGgggggggGg...", "gggggggggggggg..", "dddddddddddddd.."]
tiles = [noise_tile(True, "b", "B"), noise_tile(False, "b", "B"), brick, plat, spikes, crate, cloud, bush]
w, h, px = sheet(tiles, 8, 4)
png(os.path.join(HERE, "tiles.png"), w, h, px)

# hero: 0-1 idle, 2-5 run, 6 jump, 7 fall
def hero(leg, arm, squash=0, up=False):
    head = ["....rrrrrr......", "...rrrrrrrr.....", "...kppppppk.....", "...ppkppkpp.....", "...pppppppp.....", "....pppppp......"]
    body = ["...uuuuuuuu.....", "..puuuuuuuup....", "..puuuuuuuup....", "....uuuuuu......"]
    legs = {0: ["....uu..uu......", "....uu..uu......", "...kkk..kkk.....", "..........."], 1: ["...uu....uu.....", "..uu......uu....", "..kk.......kk...", "..........."],
            2: [".....uuuu.......", ".....uu.uu......", "....kkk.kkk.....", "..........."], 3: ["....uu.uu.......", "...uu...uu......", "...kk....kk.....", "..........."]}[leg]
    rows = ["." * 16] * (2 + squash) + head + body + [l.ljust(16, ".") for l in legs]
    if up:
        rows[8 + squash] = ".p.uuuuuuuu.p..."
        rows[9 + squash] = "...uuuuuuuu....."
    return [r[:16] for r in rows[:16]]
frames = [hero(0, 0), hero(0, 0, 1), hero(1, 0), hero(2, 0), hero(3, 0), hero(2, 0), hero(1, 0, 0, True), hero(3, 0, 0, True)]
w, h, px = sheet(frames, 8, 1)
png(os.path.join(HERE, "hero.png"), w, h, px)

coin = lambda k: ["." * 16] * 3 + [("." * (8 - k) + "y" * (2 * k)).ljust(16, ".") if k else "......." for _ in range(0)] + [
    "......yyyy......"[:16], ".....yyyyyy.....", "....yyoyyyyy....", "....yyoyyyyy....", "....yyoyyyyy....", "....yyyyyyyy....", ".....yyyyyy.....", "......yyyy......"] + ["." * 16] * 5
def squeeze(rows, k):
    out = []
    for r in rows:
        mid = r[4:12]
        if k == 1: mid = "." + mid[1:7] + "."
        if k == 2: mid = ".." + mid[2:6] + ".."
        if k == 3: mid = "...yy..."
        out.append(r[:4] + mid + r[12:])
    return out
c0 = coin(0)
flag = ["...rrrrrrr......", "...rrrrrrrrr....", "...rrrrrrr......", "...w............"] + ["...w............"] * 10 + ["..sss...........", ".sssss.........."]
items = [c0, squeeze(c0, 1), squeeze(c0, 2), squeeze(c0, 3), flag]
w, h, px = sheet(items, 8, 1)
png(os.path.join(HERE, "items.png"), w, h, px)

# ---- sounds (16-bit mono 22050 Hz)
RATE = 22050
def wav(path, samples):
    with wave.open(path, "wb") as f:
        f.setnchannels(1); f.setsampwidth(2); f.setframerate(RATE)
        f.writeframes(b"".join(struct.pack("<h", int(max(-1, min(1, s)) * 32000)) for s in samples))
def sweep(f0, f1, dur, vol=0.35, square=True):
    out, ph = [], 0.0
    n = int(dur * RATE)
    for i in range(n):
        t = i / n
        f = f0 + (f1 - f0) * t
        ph += f / RATE
        v = (1 if (ph % 1) < 0.5 else -1) if square else math.sin(2 * math.pi * ph)
        out.append(v * vol * (1 - t) ** 1.5)
    return out
wav(os.path.join(HERE, "jump.wav"), sweep(220, 660, 0.18))
wav(os.path.join(HERE, "coin.wav"), sweep(988, 988, 0.06, 0.3) + sweep(1319, 1319, 0.16, 0.3))
wav(os.path.join(HERE, "hurt.wav"), [random.uniform(-1, 1) * 0.4 * (1 - i / 6000) for i in range(6000)])
wav(os.path.join(HERE, "win.wav"), sum((sweep(f, f, 0.12, 0.3) for f in [523, 659, 784, 1047]), []))
# music: 8 bars of a simple chiptune loop, 120 bpm
notes = [60, 64, 67, 72, 67, 64, 60, 64, 62, 65, 69, 74, 69, 65, 62, 65, 57, 60, 64, 69, 64, 60, 57, 60, 59, 62, 67, 71, 67, 62, 59, 62]
bass = [36, 36, 38, 38, 33, 33, 35, 35]
step = 0.25
mus = [0.0] * int(len(notes) * step * RATE)
for i, nn in enumerate(notes):
    f = 440 * 2 ** ((nn - 69) / 12)
    s0 = int(i * step * RATE)
    for k in range(int(step * RATE * 0.9)):
        t = k / RATE
        mus[s0 + k] += 0.12 * (1 if (f * t) % 1 < 0.25 else -1) * math.exp(-t * 6)
for i, nn in enumerate(bass):
    f = 440 * 2 ** ((nn - 69) / 12)
    s0 = int(i * 1.0 * RATE)
    for k in range(int(RATE * 0.95)):
        if s0 + k < len(mus):
            t = k / RATE
            mus[s0 + k] += 0.18 * (2 * abs(2 * ((f * t) % 1) - 1) - 1)
tmp = os.path.join(HERE, "_music.wav")
wav(tmp, mus)
try:
    subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-i", tmp, "-c:a", "libvorbis", "-q:a", "2", os.path.join(HERE, "music.ogg")], check=True)
    os.remove(tmp)
except Exception:
    os.replace(tmp, os.path.join(HERE, "music.wav"))

# ---- the level (Tiled JSON). Legend: # ground (grass on top), = brick, - platform (one way),
# ^ spikes, C crate (physics), o coin, P player, F goal flag, b bush, c cloud
LEVEL = [
    "............................................................................",
    "............................................................................",
    "......c..................c.........................c.................c......",
    "..............................................ooo...........................",
    "...........................ooo...............-----.....................F....",
    ".........................=====........o...................ooo.......=====...",
    "..........ooo....................................C......=====...............",
    "........-------..........................---...=====........................",
    "...........................C.......ooo......................................",
    "...P.................C....===....-------............ooo.......C.............",
    "..................b.====.......................b..-----.........b........b..",
    "#########......##########....####^^^^####...############......###############",
    "#########......##########....############...############^^^^^^###############",
    "#########......##########....############...#################################",
    "#########^^^^^^##########....############...#################################",
    "#############################################################################",
]
W, H = max(len(r) for r in LEVEL), len(LEVEL)
LEVEL = [r.ljust(W, ".") for r in LEVEL]
ground, deco, objects = [], [], []
oid = 1
for y, row in enumerate(LEVEL):
    for x, ch in enumerate(row):
        g = d = 0
        if ch == "#":
            g = 1 if y == 0 or LEVEL[y - 1][x] != "#" else 2
        elif ch == "=": g = 3
        elif ch == "-": g = 4
        elif ch == "^": g = 5
        elif ch == "b": d = 8
        elif ch == "c": d = 7
        elif ch in "oPFC":
            typ = {"o": "coin", "P": "spawn", "F": "goal", "C": "crate"}[ch]
            objects.append({"id": oid, "name": typ if ch in "PF" else "", "type": typ, "x": x * 16, "y": y * 16, "width": 16, "height": 16, "rotation": 0, "visible": True})
            oid += 1
        ground.append(g); deco.append(d)
tmj = {
    "type": "map", "version": "1.10", "tiledversion": "1.10.2", "orientation": "orthogonal", "renderorder": "right-down",
    "width": W, "height": H, "tilewidth": 16, "tileheight": 16, "infinite": False, "backgroundcolor": "#5fcde4",
    "properties": [{"name": "title", "type": "string", "value": "Green Hills"}],
    "tilesets": [{"firstgid": 1, "name": "tiles", "image": "tiles.png", "imagewidth": 128, "imageheight": 64, "tilewidth": 16, "tileheight": 16, "columns": 8, "tilecount": 32, "margin": 0, "spacing": 0,
                  "tiles": [{"id": 0, "properties": [{"name": "solid", "type": "bool", "value": True}]}, {"id": 1, "properties": [{"name": "solid", "type": "bool", "value": True}]},
                            {"id": 2, "properties": [{"name": "solid", "type": "bool", "value": True}]}, {"id": 3, "properties": [{"name": "one_way", "type": "bool", "value": True}]},
                            {"id": 4, "properties": [{"name": "hazard", "type": "bool", "value": True}]}]}],
    "layers": [
        {"id": 1, "name": "decoration", "type": "tilelayer", "width": W, "height": H, "x": 0, "y": 0, "opacity": 1, "visible": True, "data": deco},
        {"id": 2, "name": "ground", "type": "tilelayer", "width": W, "height": H, "x": 0, "y": 0, "opacity": 1, "visible": True, "data": ground},
        {"id": 3, "name": "objects", "type": "objectgroup", "x": 0, "y": 0, "opacity": 1, "visible": True, "objects": objects},
    ],
    "nextlayerid": 4, "nextobjectid": oid,
}
json.dump(tmj, open(os.path.join(HERE, "level1.tmj"), "w"), indent=1)
print("assets written to", HERE)
