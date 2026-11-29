"""Builds src/fastener_data.json, the dimension tables of the fastener maker.

Metric and inch tables come from the FreeCAD Fasteners workbench (LGPL-2.1,
github.com/shaise/FreeCAD_FastenersWB, FsData/*.csv; all in mm). BA sizes come from
BS 93:2008 as published by EICAC (inches), with pitch and diameter from BS 57's formulas
(pitch 0.9^n mm, diameter 6 p^1.2 mm).

    python tools/make_fastener_data.py <FastenersWB FsData folder>
"""
import csv, json, os, re, sys

FS = sys.argv[1]
OUT = os.path.join(os.path.dirname(__file__), "..", "src", "fastener_data.json")


def tables(fn):
    """Every table in a workbench CSV: name -> (header, rows). Names listed one after
    another share the header and rows that follow."""
    out, names, header, rows = {}, [], None, []
    def flush():
        for n in names:
            out[n] = (header, rows)
    for r in csv.reader(open(os.path.join(FS, fn), encoding="utf-8")):
        if not r or not any(x.strip() for x in r):
            continue
        if len(r) == 1:
            if header is not None:
                flush()
                names, header, rows = [], None, []
            names.append(r[0])
        elif header is None:
            header = r
        else:
            rows.append(r)
    if header is not None:
        flush()
    return out


def inch(s):
    """'1 1/2in', '3/8in', '12in' -> mm"""
    s = s.replace("in", "").strip()
    v = 0.0
    for part in s.split():
        if "/" in part:
            a, b = part.split("/")
            v += float(a) / float(b)
        else:
            v += float(part)
    return v * 25.4


def length_mm(s):
    return inch(s) if "in" in s else float(s)


def family(fid, label, system, kind, fn, table, keys, lengths=None, rng=None, lfile=None):
    t = tables(fn)
    head, rows = t[table]
    sizes = []
    for r in rows:
        d = dict(zip(head, r))
        name = d["Dia"].strip("()")
        size = {"name": name}
        for k in keys:
            size[k] = float(d[k])
        sizes.append(size)
    fam = {"id": fid, "label": label, "system": system, "kind": kind, "standard": table.replace("def", ""), "sizes": sizes}
    if lengths:
        lt = tables(lfile or fn)[lengths][1]
        fam["lengths"] = sorted({length_mm(r[0]) for r in lt})
        names = [r[0] for r in lt]
        fam["length_names"] = {f"{length_mm(n):g}": n.replace("in", '"') for n in names}
    if rng:
        rt = tables(fn)[rng][1]
        fam["range"] = {r[0].strip("()"): [length_mm(r[1]), length_mm(r[2])] for r in rt}
    return fam


fams = [
    family("iso4017", "Hex head screw (ISO 4017)", "Metric", "hex_screw", "iso4017head.csv", "ISO4017def",
           ["P", "c", "dw", "e", "k", "r", "s"], "ISO4017length", "ISO4017range"),
    family("iso4762", "Socket head cap screw (ISO 4762)", "Metric", "socket_cap", "iso4762def.csv", "ISO4762def",
           ["P", "b", "dk_max", "k", "r", "s_mean", "t"], "ISO4762length", "ISO4762range"),
    family("iso1207", "Slotted cheese head screw (ISO 1207)", "Metric", "cheese_slot", "iso1207def.csv", "ISO1207def",
           ["P", "b", "dk", "k", "n_min", "r", "t_min"], "ISO1207length", "ISO1207range"),
    family("iso4032", "Hex nut (ISO 4032)", "Metric", "hex_nut", "iso4032def.csv", "ISO4032def",
           ["P", "c", "damax", "dw", "e", "m", "s_nom"]),
    family("iso7089", "Plain washer (ISO 7089)", "Metric", "washer", "iso7089def.csv", "ISO7089def",
           ["d1_min", "d2_max", "h"]),
    family("b18216", "Hex cap screw, UNC (ASME B18.2.1)", "Inch", "hex_screw", "asmeb18.2.1.6def.csv", "ASMEB18.2.1.6def",
           ["b", "P", "c", "dw", "e", "k", "r", "s"], "ASMEB18.2.1.6length", "ASMEB18.2.1.6range"),
    family("b1831a", "Socket head cap screw, UNC (ASME B18.3)", "Inch", "socket_cap", "asmeb18.3.1adef.csv", "ASMEB18.3.1Adef",
           ["P", "b", "dk_max", "k", "r", "s_mean", "t"], "ASMEB18.3.1Alength", "ASMEB18.3.1Arange", lfile="inch_fs_length.csv"),
    family("b18224a", "Hex nut, UNC (ASME B18.2.2)", "Inch", "hex_nut", "asmeb18.2.2.4def.csv", "ASMEB18.2.2.4Adef",
           ["P", "da", "e", "m_a", "s"]),
    family("b18221a", "Hex machine screw nut, UNC (ASME B18.2.2)", "Inch", "hex_nut", "asmeb18.2.2.1def.csv", "ASMEB18.2.2.1Adef",
           ["P", "da", "e", "m", "s"]),
]

# BA: BS 93:2008 (inches), via EICAC. n, hex head thickness, across flats; socket cap head
# height, head diameter, key a/f, socket depth; full nut thickness; washers small and large
# (inside, outside, thickness).
BA = {
    0: (0.166, 0.413, 0.189, 0.413, "5/32", 0.090, 0.189, (0.242, 0.500, 0.040), (0.250, 0.625, 0.050)),
    1: (0.147, 0.365, 0.175, 0.365, "5/32", 0.082, 0.167, (0.215, 0.450, 0.036), (0.221, 0.560, 0.045)),
    2: (0.130, 0.324, 0.161, 0.324, "1/8", 0.075, 0.148, (0.191, 0.415, 0.032), (0.196, 0.500, 0.040)),
    3: (0.114, 0.282, 0.150, 0.285, "1/8", 0.070, 0.129, (0.166, 0.365, 0.030), (0.172, 0.435, 0.036)),
    # (EICAC prints the 4BA socket key as 1/16; between 5BA's 3/32 and 3BA's 1/8, 3/32 is meant)
    4: (0.101, 0.248, 0.142, 0.248, "3/32", 0.066, 0.114, (0.147, 0.320, 0.028), (0.152, 0.375, 0.030)),
    5: (0.092, 0.220, 0.134, 0.230, "3/32", 0.064, 0.101, (0.131, 0.285, 0.024), (0.136, 0.340, 0.028)),
    6: (0.081, 0.193, 0.125, 0.210, "3/32", 0.062, 0.091, (0.116, 0.250, 0.022), (0.120, 0.300, 0.024)),
    7: (0.072, 0.172, 0.118, 0.180, "5/64", 0.059, 0.080, (0.104, 0.220, 0.020), (0.108, 0.270, 0.024)),
    8: (0.063, 0.152, 0.110, 0.157, "5/64", 0.055, 0.071, (0.092, 0.195, 0.018), (0.096, 0.250, 0.022)),
    9: (0.054, 0.131, 0.075, 0.163, "1/16", 0.044, 0.062, (0.080, 0.170, 0.016), (0.084, 0.220, 0.020)),
    10: (0.048, 0.117, 0.067, 0.148, "1/16", 0.033, 0.055, (0.072, 0.150, 0.014), (0.076, 0.200, 0.020)),
}
IN = 25.4
ba_len_names = ["1/8", "3/16", "1/4", "5/16", "3/8", "7/16", "1/2", "5/8", "3/4", "7/8", "1", "1 1/4", "1 1/2", "1 3/4", "2", "2 1/2", "3"]
ba_lengths = [inch(n + "in") for n in ba_len_names]
ba_names = {f"{inch(n + 'in'):g}": n + '"' for n in ba_len_names}


def ba_size(n):
    p = 0.9 ** n
    d = 6 * p ** 1.2
    # (BS 57 tabulates them rounded: diameter to 0.1 mm, pitch to 0.01 mm)
    return {"name": f"{n}BA", "P": round(p, 2), "d": round(d, 1)}


def ba_range(n):
    d = ba_size(n)["d"]
    return [inch("1/8in"), inch("3in") if n <= 4 else inch("2in")]


def ba_fam(fid, label, kind, f, lengths=True):
    fam = {"id": fid, "label": label, "system": "BA", "kind": kind, "standard": "BS 93", "sizes": []}
    for n, row in BA.items():
        s = ba_size(n)
        s.update(f(row))
        fam["sizes"].append(s)
    if lengths:
        fam["lengths"] = ba_lengths
        fam["length_names"] = ba_names
        fam["range"] = {f"{n}BA": ba_range(n) for n in BA}
    return fam


fams += [
    # hex head: no washer face (c 0, dw = s), corner chamfer as ISO's, no fillet under the head
    ba_fam("ba_hex", "Hex head bolt (BA, BS 93)", "hex_screw",
           lambda r: {"k": r[0] * IN, "s": r[1] * IN, "c": 0.0, "dw": r[1] * IN, "r": 0.0}),
    ba_fam("ba_socket", "Socket head cap screw (BA, BS 93)", "socket_cap",
           lambda r: {"k": r[2] * IN, "dk_max": r[3] * IN, "s_mean": inch(r[4] + "in"), "t": r[5] * IN, "r": 0.0}),
    ba_fam("ba_nut", "Full nut (BA, BS 93)", "hex_nut",
           lambda r: {"m": r[6] * IN, "s": r[1] * IN}, lengths=False),
    ba_fam("ba_washer_s", "Small flat washer (BA, BS 93)", "washer",
           lambda r: {"d1_min": r[7][0] * IN, "d2_max": r[7][1] * IN, "h": r[7][2] * IN}, lengths=False),
    ba_fam("ba_washer_l", "Large flat washer (BA, BS 93)", "washer",
           lambda r: {"d1_min": r[8][0] * IN, "d2_max": r[8][1] * IN, "h": r[8][2] * IN}, lengths=False),
]

# Nominal diameters of the workbench sizes.
def nominal(name):
    if name.startswith("M"):
        return float(name[1:].split("x")[0])
    if name.startswith("#"):
        return (0.060 + 0.013 * int(name[1:])) * IN
    return inch(name)


for f in fams:
    for s in f["sizes"]:
        if "d" not in s:
            s["d"] = round(nominal(s["name"]), 4)

json.dump({"source": "FreeCAD Fasteners workbench tables (LGPL-2.1); BA: BS 93:2008 via EICAC, BS 57 formulas",
           "families": fams}, open(OUT, "w", encoding="utf-8"), indent=1)
print(OUT, sum(len(f["sizes"]) for f in fams), "sizes in", len(fams), "families")
