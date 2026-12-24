#!/usr/bin/env python3
"""Writes src/std/timezones.txt from the IANA time zone data in the `tzdata` Python package.

usage: pip install -U tzdata && python3 packaging/timezones.py

One line per zone: `Name|rule|types|changes`, or `Name=Other` for another name of a zone.
  rule     the POSIX rule for all times after the last change, for example CET-1CEST,M3.5.0,M10.5.0/3
  types    `<seconds east of UTC> <short name> <1 in summer time>`, separated by commas; the
           first one holds before the first change
  changes  seconds since the change before it (the first one since 1970), base 36, then the
           type as a capital letter
"""
import os
import struct
import sys

import tzdata

root = os.path.join(os.path.dirname(tzdata.__file__), "zoneinfo")
out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src", "std", "timezones.txt")


def b36(n):
    s = ""
    m = abs(n)
    while True:
        s = "0123456789abcdefghijklmnopqrstuvwxyz"[m % 36] + s
        m //= 36
        if m == 0:
            return ("-" if n < 0 else "") + s


def read(path):
    d = open(path, "rb").read()

    def head(at):
        assert d[at:at + 4] == b"TZif", path
        return struct.unpack(">6l", d[at + 20:at + 44])

    utc, std, leap, times, types, chars = head(0)
    at = 44 + times * 5 + types * 6 + chars + leap * 8 + std + utc
    utc, std, leap, times, types, chars = head(at)
    at += 44
    when = struct.unpack(f">{times}q", d[at:at + times * 8])
    at += times * 8
    kinds = d[at:at + times]
    at += times
    infos = [struct.unpack(">lbB", d[at + i * 6:at + i * 6 + 6]) for i in range(types)]
    at += types * 6
    names = d[at:at + chars]
    at += chars + leap * 12 + std + utc
    rule = d[at:].decode().strip("\n")
    order = [0]
    changes = ""
    before = 0
    last = 0
    for w, k in zip(when, kinds):
        if w < -(1 << 40):
            order[0] = last = k
            continue
        if k not in order:
            order.append(k)
        if infos[k] == infos[last]:
            continue
        changes += b36(w - before) + chr(65 + order.index(k))
        before = w
        last = k
    assert len(order) < 26, path
    shown = [f"{infos[k][0]} {names[infos[k][2]:].split(bytes(1))[0].decode()} {infos[k][1]}" for k in order]
    return f"{rule}|{','.join(shown)}|{changes}"


zones = open(os.path.join(os.path.dirname(tzdata.__file__), "zones")).read().split()
seen = {}
lines = []
# the usual names first, so that the others point to them
old = ("Etc/", "US/", "Canada/", "Brazil/", "Mexico/", "Chile/")
for z in sorted(zones, key=lambda z: ("/" not in z, z.startswith(old), z)):
    if z == "Factory":
        continue
    data = read(os.path.join(root, z))
    if data in seen:
        lines.append(f"{z}={seen[data]}")
    else:
        seen[data] = z
        lines.append(f"{z}|{data}")
with open(out, "w") as f:
    f.write("\n" + "\n".join(sorted(lines)) + "\n")
print(tzdata.IANA_VERSION, len(lines), "names,", len(seen), "zones,", os.path.getsize(out), "bytes")
