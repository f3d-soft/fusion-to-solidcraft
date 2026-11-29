"""Casting patterns for the Westinghouse twin at 1.6:1, in bronze (gunmetal).

    python patterns_1_6.py OUT.sc

Builds, from SolidCraft primitives (no lettering, every hole closed):
  - the cylinder block as two halves, split on the vertical mid-plane through both bores and
    drawn sideways; 1/16 in machining allowance on the top and bottom; the side panels'
    border and window as cast
  - the cylinder head as two halves, split at mid-height; 1/16 in allowance on all six faces
  - the flywheel as a one-piece ingot pattern following its outline: the rim as a disc and the
    hub as a boss on it (the recesses and bore filled), 1/16 in all round, a fillet at the hub's
    root; the rim's back face is the parting face, with two 3 mm extraction-screw holes
Every face that is drawn from the sand has 2 degrees of draft, added (the pattern grows towards
the parting plane, never below the finished size plus allowance). Each pair of halves has two
tapered locating pins, placed off centre so the halves only go together one way: the head's are
part of its lower half (matching holes 0.15 mm larger in the upper); the block's are pieces of
their own, a straight end glued into the -X half and a taper locating in the +X half, so both
block halves (each with a side panel on its outer face) print on their flat parting faces. Last, every pattern is scaled by 1.015 for the
metal's shrinkage.

Sizes are the 1.6:1 parts' (mm, the design's frame: Y up, the bores along Y).
"""
import json, math, os, subprocess, sys

CLI = os.environ.get("SOLIDCRAFT_CLI", r"C:\Program Files\SolidCraft\solidcraft-cli.exe")
A = 1.6                 # machining allowance (1/16 in)
DRAFT = "2 deg"
T2 = math.tan(math.radians(2))
SHRINK = 1.015          # bronze / gunmetal: 3/16 in per foot
PIN = dict(d=6.0, d_tip=5.0, h=8.0)       # locating pin
HOLE = dict(d=6.3, d_tip=5.3, h=9.0)      # its hole: 0.15 mm a side, 1 mm deeper
GLUE = dict(d=6.0, h=8.0)                 # a loose pin's straight end, glued into one half
GLUE_HOLE = dict(d=6.15, h=8.5)           # its hole

BL, BR = "Block pattern, -X half", "Block pattern, +X half"
HL, HU = "Head pattern, lower half", "Head pattern, upper half"
FW = "Flywheel pattern (ingot)"
BP = ["Block locating pin 1", "Block locating pin 2"]


def draft(body, faces, neutral_x=None, neutral_y=None, pull=None):
    if neutral_x is not None:
        neutral = {"origin": [neutral_x, 0, 0], "normal": [1, 0, 0]}
    else:
        neutral = {"origin": [0, neutral_y, 0], "normal": [0, 1, 0]}
    return {"command": "solid.draft", "params": {"body": body, "faces": faces, "angle": DRAFT, "neutral": neutral, "pull": pull}}


def pins(half_with_pins, other_half, base_axis, places, axis):
    """Tapered pins joined to one half at its parting face, holes cut in the other."""
    st = []
    for p in places:
        base = [p[0] - 0.5 * axis[0], p[1] - 0.5 * axis[1], p[2] - 0.5 * axis[2]]  # 0.5 mm into the half
        st.append({"command": "solid.cone", "params": {"diameter": PIN["d"], "top_diameter": PIN["d_tip"], "height": PIN["h"] + 0.5, "base": base,
                                                       "axis": axis, "operation": "join", "targets": [half_with_pins], "name": "Locating pin"}})
        st.append({"command": "solid.cone", "params": {"diameter": HOLE["d"], "top_diameter": HOLE["d_tip"], "height": HOLE["h"], "base": list(p),
                                                       "axis": axis, "operation": "cut", "targets": [other_half], "name": "Locating pin hole"}})
    return st


def loose_pins(glued_half, located_half, places, axis, names):
    """Holes in both halves and the pins as pieces of their own: each pin's straight end is
    glued into one half, its tapered end locates in the other's tapered hole. The pins are
    made in place (assembled), so each half prints on its flat parting face."""
    st = []
    for p, name in zip(places, names):
        back = [p[i] - GLUE["h"] * axis[i] for i in range(3)]
        st.append({"command": "solid.cylinder", "params": {"diameter": GLUE_HOLE["d"], "height": GLUE_HOLE["h"] + 0.01,
                                                           "base": [p[i] - GLUE_HOLE["h"] * axis[i] for i in range(3)], "axis": axis,
                                                           "operation": "cut", "targets": [glued_half], "name": "Pin hole (glued end)"}})
        st.append({"command": "solid.cone", "params": {"diameter": HOLE["d"], "top_diameter": HOLE["d_tip"], "height": HOLE["h"], "base": list(p),
                                                       "axis": axis, "operation": "cut", "targets": [located_half], "name": "Pin hole (locating end)"}})
        st.append({"command": "solid.cylinder", "params": {"diameter": GLUE["d"], "height": GLUE["h"] + 0.5, "base": back, "axis": axis,
                                                           "body_name": name, "name": f"{name}, straight end"}})
        st.append({"command": "solid.cone", "params": {"diameter": PIN["d"], "top_diameter": PIN["d_tip"], "height": PIN["h"],
                                                       "base": [p[i] + 0.5 * axis[i] for i in range(3)], "axis": axis,
                                                       "operation": "join", "targets": [name], "name": f"{name}, taper"}})
    return st


def block():
    xo, xp = 39.37, 60.96                   # outer face, parting plane
    y0, y1 = 116.84 - A, 177.8 + A          # bottom and top: machined
    z0, z1 = -120.65, -36.83                # ends: as cast
    zc, yc = (z0 + z1) / 2, (y0 + y1) / 2
    st = [
        {"command": "solid.box", "params": {"corner": [xo, y0, z0], "length": xp - xo, "width": y1 - y0, "height": z1 - z0, "body_name": BL, "name": "Block -X half"}},
        draft(BL, [[50, y0, zc], [50, y1, zc], [50, yc, z0], [50, yc, z1]], neutral_x=xo, pull=[-1, 0, 0]),
        {"command": "solid.chamfer", "params": {"body": BL, "edges": [[xo, yc, z0], [xo, yc, z1]], "distance": 1.3, "tangent_chain": False}},
        # the side panel: a raised border, 45 degree outside, round a recessed window (no lettering)
        {"command": "solid.box", "params": {"corner": [36.83, 129.61, -107.98], "length": xo + 0.5 - 36.83, "width": 167.49 - 129.61, "height": -49.5 + 107.98,
                                            "operation": "join", "targets": [BL], "name": "Side panel border"}},
        {"command": "solid.chamfer", "params": {"body": BL, "edges": [[36.83, 148.55, -107.98], [36.83, 148.55, -49.5], [36.83, 129.61, -78.74], [36.83, 167.49, -78.74]],
                                                "distance": 2.54, "tangent_chain": False}},
        {"command": "solid.box", "params": {"corner": [36.0, 134.62, -105.16], "length": 40.02 - 36.0, "width": 163.07 - 134.62, "height": -52.32 + 105.16,
                                            "operation": "cut", "targets": [BL], "name": "Panel window"}},
        draft(BL, [[38.4, 134.62, -78.74], [38.4, 163.07, -78.74], [38.4, 148.85, -105.16], [38.4, 148.85, -52.32]], neutral_x=40.02, pull=[-1, 0, 0]),
        {"command": "solid.fillet", "params": {"body": BL, "edges": [[38.4, 134.62, -105.16], [38.4, 134.62, -52.32], [38.4, 163.07, -105.16], [38.4, 163.07, -52.32]],
                                               "radius": 2.54, "tangent_chain": False}},
        {"command": "solid.mirror", "params": {"bodies": [BL], "plane": {"origin": [xp, 0, 0], "normal": [1, 0, 0]}}},
    ]
    return st


def head():
    x0, x1 = 39.37 - A, 82.55 + A
    y0, y1 = 178.21 - A, 206.15 + A        # machined all over
    z0, z1 = -120.65 - A, -36.83 + A
    ym = (y0 + y1) / 2                     # parting plane
    xc, zc = (x0 + x1) / 2, (z0 + z1) / 2
    st = [
        {"command": "solid.box", "params": {"corner": [x0, y0, z0], "length": x1 - x0, "width": ym - y0, "height": z1 - z0, "body_name": HL, "name": "Head lower half"}},
        draft(HL, [[x0, (y0 + ym) / 2, zc], [x1, (y0 + ym) / 2, zc], [xc, (y0 + ym) / 2, z0], [xc, (y0 + ym) / 2, z1]], neutral_y=y0, pull=[0, -1, 0]),
        {"command": "solid.box", "params": {"corner": [x0, ym, z0], "length": x1 - x0, "width": y1 - ym, "height": z1 - z0, "body_name": HU, "name": "Head upper half"}},
        draft(HU, [[x0, (ym + y1) / 2, zc], [x1, (ym + y1) / 2, zc], [xc, (ym + y1) / 2, z0], [xc, (ym + y1) / 2, z1]], neutral_y=y1, pull=[0, 1, 0]),
    ]
    st += pins(HL, HU, None, [(46.0, ym, -114.0), (76.0, ym, -52.0)], [0, 1, 0])
    return st


def flywheel():
    cx, cy = 60.96, 49.532                  # the flywheel's axis (along Z) in the 1.6:1 design
    # the finished flywheel: rim Ø58.42 from its back face (z -147.32) to its hub-side face
    # (z -132.08); hub Ø20.32 standing 10.16 proud of that, to z -121.92
    z_par = -147.32 - A                     # rim back face: the parting face (large end)
    z_rim = -132.08 + A                     # rim's hub-side face
    z_top = -121.92 + A                     # hub end
    h_rim, h_hub = z_rim - z_par, z_top - z_rim
    d_rim = 58.42 + 2 * A                   # finished OD plus allowance, at the rim's far face
    d_hub = 20.32 + 2 * A                   # finished hub plus allowance, at its end
    st = [{"command": "solid.cone", "params": {"diameter": d_rim + 2 * h_rim * T2, "top_diameter": d_rim, "height": h_rim, "base": [cx, cy, z_par],
                                               "axis": [0, 0, 1], "body_name": FW, "name": "Flywheel ingot, rim"}},
          {"command": "solid.cone", "params": {"diameter": d_hub + 2 * (h_hub + 0.5) * T2, "top_diameter": d_hub, "height": h_hub + 0.5, "base": [cx, cy, z_rim - 0.5],
                                               "axis": [0, 0, 1], "operation": "join", "targets": [FW], "name": "Flywheel ingot, hub"}},
          # a fillet where the hub meets the rim face: metal added in the corner, none taken
          {"command": "solid.fillet", "params": {"body": FW, "edges": [[cx + d_hub / 2 + h_hub * T2, cy, z_rim]], "radius": 1.5, "tangent_chain": True}}]
    for dx in (-15.0, 15.0):                # extraction screws into the parting face
        st.append({"command": "solid.cylinder", "params": {"diameter": 3.0, "height": 8.5, "base": [cx + dx, cy, z_par - 0.5], "axis": [0, 0, 1],
                                                           "operation": "cut", "targets": [FW], "name": "Extraction screw hole"}})
    return st


def main(out):
    st = block()
    st.append({"command": "document.inspect", "params": {"measure": False, "sketches": False, "timeline": False, "joints": False}})
    run(st, out, None)
    # the mirror's body: rename it, then pins
    names = [b["name"] for b in inspect(out)["bodies"]]
    mirrored = next(n for n in names if n != BL)
    st = [{"command": "body.rename", "params": {"body": mirrored, "name": BR}}]
    st += loose_pins(BL, BR, [(60.96, 124.0, -112.0), (60.96, 171.0, -50.0)], [1, 0, 0], BP)
    st += head() + flywheel()
    st.append({"command": "solid.scale", "params": {"bodies": [BL, BR, HL, HU, FW] + BP, "factor": SHRINK, "origin": [0, 0, 0], "name": "Shrinkage 1.5% (bronze)"}})
    run(st, out, out)


def run(steps, out, src):
    sp = out + ".steps.json"
    json.dump({"commands": steps}, open(sp, "w"), indent=1)
    args = [CLI, "run", sp, "--save", out, "--results", "--json-out", out + ".out.json", "--quiet"]
    if src:
        args[3:3] = ["--in", src]
    r = subprocess.run(args, capture_output=True, text=True, creationflags=0x08000000)
    res = json.load(open(out + ".out.json", encoding="utf-8"))
    if isinstance(res, dict) and res.get("error"):
        raise RuntimeError(res["error"])
    return res


def inspect(design):
    sp = design + ".q.json"
    json.dump({"commands": [{"command": "document.inspect", "params": {"measure": True, "sketches": False, "timeline": False, "joints": False}}]}, open(sp, "w"))
    subprocess.run([CLI, "run", sp, "--in", design, "--results", "--json-out", sp + ".out", "--quiet"], creationflags=0x08000000)
    return json.load(open(sp + ".out", encoding="utf-8"))[0]


if __name__ == "__main__":
    main(os.path.abspath(sys.argv[1]))
