"""Plan the views and every dimension of each made part of a design.

Geometry comes from SolidCraft itself (model.faces, model.edges, and the outward normal of each
round face from inspect.classify_points) on the drawn bodies, in the design's frame (each
part's first placement). For each part:

  views    front looking along its holes (or, turned, its axis across the sheet), top and
           right projected from it (third angle), an isometric where there is room
  holes    each size once: "n× Ø THRU" or "n× Ø × depth DEEP", with its counterbore, and the
           BA tap size where the drill is a BA tapping drill
  centres  every hole, boss and arc centre, by ordinate dimensions from a datum, each axis
  levels   every flat face's level along each axis (steps, shoulders, slots, flats), ordinate
  turned   each outside diameter (side-on), each shoulder along the axis, chamfers and rounds
  arcs     each rounded end's radius
  edges    chamfers as leader notes; a general note gives the 0.005 edge breaks
"""
import json, math, re, sys
from collections import defaultdict

# set by configure(): the drawing's unit (mm per unit), the tapping drills to name taps by,
# and extra notes for parts by name
IN = 25.4
TAPS = []
PART_NOTES = {}
TOL = 0.02  # mm
TOP_OCC = None


def sub(a, b): return [a[i] - b[i] for i in range(3)]
def add(a, b): return [a[i] + b[i] for i in range(3)]
def mul(a, k): return [x * k for x in a]
def dot(a, b): return sum(a[i] * b[i] for i in range(3))
def cross(a, b): return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
def norm(a): return math.sqrt(dot(a, a))
def unit(a):
    n = norm(a)
    return [x / n for x in a]
def par(a, b): return abs(abs(dot(unit(a), unit(b))) - 1) < 1e-6
def perp(a, b): return abs(dot(unit(a), unit(b))) < 2e-3
def r5(p): return [round(x, 5) for x in p]
def canon(a):
    a = unit(a)
    m = max(range(3), key=lambda i: abs(a[i]) - 1e-9 * i)
    return a if a[m] > 0 else mul(a, -1)
def ortho(v, a):
    """v made square to a."""
    a = unit(a)
    return unit(sub(v, mul(a, dot(v, a))))

# tapping drills (mm) -> thread, by standard
TAP_TABLES = {
    "BA": [(1.80, "8BA"), (2.65, "5BA"), (1.40, "10BA"), (2.05, "7BA"), (1.55, "9BA"), (2.25, "6BA"), (3.00, "4BA"), (3.40, "3BA"), (4.00, "2BA"), (4.50, "1BA"), (5.10, "0BA")],
    "UNC": [(1.778, "2-56 UNC"), (2.26, "4-40 UNC"), (2.705, "6-32 UNC"), (3.454, "8-32 UNC"), (3.80, "10-24 UNC"), (5.105, "1/4-20 UNC"), (6.528, "5/16-18 UNC"), (7.938, "3/8-16 UNC")],
    "UNF": [(1.854, "2-64 UNF"), (2.375, "4-48 UNF"), (2.870, "6-40 UNF"), (3.454, "8-36 UNF"), (4.039, "10-32 UNF"), (5.41, "1/4-28 UNF"), (6.909, "5/16-24 UNF"), (8.433, "3/8-24 UNF")],
    "METRIC": [(1.6, "M2"), (2.05, "M2.5"), (2.5, "M3"), (3.3, "M4"), (4.2, "M5"), (5.0, "M6"), (6.8, "M8"), (8.5, "M10"), (10.2, "M12")],
}


# BA threads: major diameter and pitch (mm); Unified sizes: major (in) and threads per inch
BA_THREADS = {"0BA": (6.0, 1.0), "1BA": (5.3, 0.9), "2BA": (4.7, 0.81), "3BA": (4.1, 0.73), "4BA": (3.6, 0.66), "5BA": (3.2, 0.59),
              "6BA": (2.8, 0.53), "7BA": (2.5, 0.48), "8BA": (2.2, 0.43), "9BA": (1.9, 0.39), "10BA": (1.7, 0.35)}
UN_SIZES = [("2", 0.086, {"UNC": 56, "UNF": 64}), ("4", 0.112, {"UNC": 40, "UNF": 48}), ("6", 0.138, {"UNC": 32, "UNF": 40}),
            ("8", 0.164, {"UNC": 32, "UNF": 36}), ("10", 0.190, {"UNC": 24, "UNF": 32}), ("1/4", 0.25, {"UNC": 20, "UNF": 28}),
            ("5/16", 0.3125, {"UNC": 18, "UNF": 24}), ("3/8", 0.375, {"UNC": 16, "UNF": 24})]


def ba_to_un(ba, k):
    """The Unified thread for a BA thread scaled by k: the common size nearest its scaled major
    diameter, then of UNC and UNF the pitch nearest its scaled pitch. (name, tapping drill mm)"""
    major, pitch = BA_THREADS[ba]
    size = min(UN_SIZES, key=lambda u: abs(u[1] * 25.4 - major * k))
    series, tpi = min(size[2].items(), key=lambda kv: abs(25.4 / kv[1] - pitch * k))
    name = f"{size[0]}-{tpi} {series}"
    drill = next(d for d, n in TAP_TABLES[series] if n == name)
    return name, drill


METRIC_COMMON = [("M2", 2.0), ("M3", 3.0), ("M4", 4.0), ("M5", 5.0), ("M6", 6.0), ("M8", 8.0), ("M10", 10.0)]


def ba_to_metric(ba, k):
    """The metric coarse thread for a BA thread scaled by k: the largest common size no more than
    0.1 mm over its scaled major diameter, so the screw still passes the scaled clearance holes.
    (name, tapping drill mm)"""
    major = BA_THREADS[ba][0] * k
    fits = [m for m in METRIC_COMMON if m[1] <= major + 0.1]
    name = (fits[-1] if fits else METRIC_COMMON[0])[0]
    drill = next(d for d, n in TAP_TABLES["METRIC"] if n == name)
    return name, drill


def configure(units="in", taps="BA", part_notes=None, model_scale=1.0, retap=None):
    """taps: the standard the model's tapping drills are in; model_scale: how much the model was
    scaled after it was drawn with them; retap "UN": call each out as its Unified equivalent."""
    global IN, TAPS, PART_NOTES, MODEL_SCALE, RETAP
    IN = 25.4 if units == "in" else 1.0
    TAPS = [] if not taps or taps.upper() == "NONE" else TAP_TABLES[taps.upper()]
    PART_NOTES = part_notes or {}
    MODEL_SCALE = model_scale
    if retap and retap.upper() == "UN":
        RETAP = {ba: ba_to_un(ba, model_scale) for ba in BA_THREADS}
    elif retap and retap.upper() == "METRIC":
        RETAP = {ba: ba_to_metric(ba, model_scale) for ba in BA_THREADS}
    else:
        RETAP = None


MODEL_SCALE, RETAP = 1.0, None
SCALES = ((5, "5:1"), (2, "2:1"), (1, "1:1"), (0.5, "1:2"), (0.2, "1:5"))


def on_arc(ctr, ax, e, q):
    """Is the point q (on the arc's circle) on the arc start-mid-end?"""
    x = unit(sub(e["start"], ctr))
    y = cross(ax, x)
    ang = lambda p: math.atan2(dot(sub(p, ctr), y), dot(sub(p, ctr), x)) % (2 * math.pi)
    am, ae, aq = ang(e["mid"]), ang(e["end"]), ang(q)
    if am <= ae or ae < 1e-9:
        ae = ae if ae > 1e-9 else 2 * math.pi
        return aq <= ae if am <= ae else aq >= ae
    return aq >= ae


def split_top(name):
    out, depth, cur = [], 0, ""
    for ch in name:
        depth += (ch == "(") - (ch == ")")
        if ch == "|" and depth == 0:
            out.append(cur)
            cur = ""
        else:
            cur += ch
    out.append(cur)
    # (an edge's name may end "~2", telling apart edges between the same two faces)
    return [re.sub(r"~\d+$", "", x) for x in out]


def fmt(mm):
    return f"{mm / IN:.3f}"


class Part:
    def __init__(self, info, faces, edges, normals):
        self.info = info
        self.body = info["body"]
        self.path = [TOP_OCC, info["occ"][0]]
        self.faces = {f["name"]: f for f in faces}
        self.edges = edges
        self.normals = normals
        for e in edges:
            e["faces"] = split_top(e["name"])
            e["closed"] = norm(sub(e["start"], e["end"])) < 1e-6
        self.verts = []
        for e in edges:
            if not e["closed"]:
                for p in (e["start"], e["end"]):
                    if not any(norm(sub(p, q)) < 1e-4 for q in self.verts):
                        self.verts.append(p)
        self.pts = self.verts + [e["mid"] for e in edges]

    def lettering(self):
        if not hasattr(self, "_letter"):
            free = {fn for fn, f in self.faces.items() if not f.get("plane_normal") and not f.get("cylinder") and f["area"] < 5 * MODEL_SCALE ** 2}
            self._letter = set()
            if len(free) > 40:
                for e in self.edges:
                    if any(g in free for g in e["faces"]):
                        self._letter.update(e["faces"])
                self._letter.update(fn for fn, f in self.faces.items() if f["area"] < 3 * MODEL_SCALE ** 2)
        return self._letter

    def face_size(self, fn):
        es = [e["length"] for e in self.edges if fn in e["faces"]]
        return max(es) if es else 0.0

    def normal(self, fn):
        f = self.faces.get(fn)
        if f and f.get("plane_normal"):
            return f["plane_normal"]
        return self.normals.get(fn)

    def ext(self, a):
        """The part's reach along a, round edges' far sides included."""
        vs = [dot(p, a) for p in self.pts]
        if not hasattr(self, "_rounds"):
            self._rounds = []
            for f in self.faces.values():
                c = f.get("cylinder")
                if c:
                    ax = unit(c["axis"])
                    for e in self.edges:
                        if f["name"] in e["faces"]:
                            t = dot(sub(e["mid"], c["origin"]), ax)
                            ctr = add(c["origin"], mul(ax, t))
                            if abs(norm(sub(e["mid"], ctr)) - c["radius"]) < 0.01 and abs(dot(sub(e["start"], e["mid"]), ax)) < 0.01:
                                self._rounds.append((ctr, ax, c["radius"], e))
        ua = unit(a)
        for ctr, ax, r, e in self._rounds:
            pd = sub(ua, mul(ax, dot(ua, ax)))
            if norm(pd) < 1e-9:
                continue
            pd = unit(pd)
            for sgn in (1, -1):
                q = add(ctr, mul(pd, sgn * r))
                if e["closed"] or on_arc(ctr, ax, e, q):
                    vs.append(dot(q, a))
        return min(vs), max(vs)

    # ---- circles and arcs on round faces
    def circles(self):
        out = []
        for e in self.edges:
            for fn in e["faces"]:
                f = self.faces.get(fn)
                if not (f and f.get("cylinder")):
                    continue
                c = f["cylinder"]
                a = canon(c["axis"])
                t0 = dot(sub(e["mid"], c["origin"]), a)
                centre = add(c["origin"], mul(a, t0))
                t = dot(centre, a)  # along the axis, from the design's origin: alike for every face on it
                if abs(norm(sub(e["mid"], centre)) - c["radius"]) > 0.01:
                    continue
                if not e["closed"] and abs(dot(unit(sub(e["end"], e["start"])), a)) > 0.99:
                    continue  # a straight edge along it
                if abs(dot(sub(e["end"], e["start"]), a)) > 0.01 or abs(dot(sub(e["mid"], e["start"]), a)) > 0.01:
                    continue  # not square to the axis (a cross hole's mouth on a round face)
                if any(self.faces.get(g, {}).get("cylinder") and not par(self.faces[g]["cylinder"]["axis"], a) for g in e["faces"] if g != fn):
                    continue  # it meets a round face at an angle: a cross hole's mouth, not a circle
                if any(self.faces.get(g, {}).get("plane_normal") and not par(self.faces[g]["plane_normal"], a) for g in e["faces"] if g != fn):
                    continue  # it lies on a flat at an angle to the axis: an ellipse
                out.append({"edge": e, "face": fn, "centre": centre, "axis": a, "r": c["radius"], "closed": e["closed"], "t": t,
                            "other": [g for g in e["faces"] if g != fn]})
        return out

    def frame(self, circ):
        T = self.info["T"]
        ax = [unit(T[i][:3]) for i in range(3)]
        cyls = [f for f in self.faces.values() if f.get("cylinder")]
        tot = sum(f["area"] for f in self.faces.values())
        # turned: an outside round face a third of the part's reach from its axis, and the
        # faces round that axis (with the flats square to it) most of the part's area
        self.turned, best = None, 0
        for f in cyls:
            a, o = unit(f["cylinder"]["axis"]), f["cylinder"]["origin"]
            n = self.normals.get(f["name"])
            foot = add(o, mul(a, dot(sub(f["point"], o), a)))
            if n is None or dot(n, sub(f["point"], foot)) <= 0:
                continue
            reach = max(norm(cross(sub(p, o), a)) for p in self.pts)
            if f["cylinder"]["radius"] < 0.33 * reach:
                continue
            share = 0
            for g in self.faces.values():
                if g.get("cylinder"):
                    if par(g["cylinder"]["axis"], a) and norm(cross(sub(g["cylinder"]["origin"], o), a)) < TOL:
                        share += g["area"]
                elif g.get("plane_normal"):
                    if par(g["plane_normal"], a):
                        share += g["area"]
                else:
                    share += g["area"] * 0.5
            if share > best:
                best, self.turned = share, (a, o)
        if best < 0.75 * tot:
            self.turned = None
        # the holes' axes, the commonest first
        hole_axes = []
        for c in circ:
            if c["closed"]:
                n = self.normals.get(c["face"])
                f = self.faces[c["face"]]
                if n is not None and dot(n, sub(c["centre"], f["point"])) > 0:
                    k = next((i for i, (h, _) in enumerate(hole_axes) if par(h, c["axis"])), None)
                    if k is None:
                        hole_axes.append([c["axis"], 1])
                    else:
                        hole_axes[k][1] += 1
        hole_axes.sort(key=lambda h: -h[1])
        if self.turned:
            r = self.turned[0]
            cross_holes = [h for h, _ in hole_axes if perp(h, r)]
            if cross_holes:
                d = unit(cross_holes[0])
            else:
                d = ortho(max(ax, key=lambda a: 1 - abs(dot(a, r))), r)
            u = cross(r, d)
        else:
            exts = [self.ext(a)[1] - self.ext(a)[0] for a in ax]
            order = sorted(range(3), key=lambda i: -exts[i])
            aL, aM, aS = (ax[i] for i in order)
            d, u = mul(aS, -1), aM
            if hole_axes and not any(par(hole_axes[0][0], a) for a in ax):
                d = unit(hole_axes[0][0])
                u = ortho(max(ax, key=lambda a: 1 - abs(dot(a, d))), d)
            r = cross(d, u)
            # the longer way across the sheet
            if self.ext(u)[1] - self.ext(u)[0] > self.ext(r)[1] - self.ext(r)[0] + 0.01:
                u, r = r, mul(u, -1)
        self.d, self.u, self.r = d, u, r
        L = self.ext(r)[1] - self.ext(r)[0]
        M = self.ext(u)[1] - self.ext(u)[0]
        S = self.ext(d)[1] - self.ext(d)[0]
        self.size = (L, M, S)
        self.iso = unit(add(add(d, mul(u, -0.8)), mul(r, -1.0)))

    def layout(self, need_top):
        """Paper layout (mm): the front view clear of the title block, with room left of it and
        above it for ordinates (below it too for a turned part, whose datum is its axis), the
        top view above it if anything is dimensioned there, the right view beside it."""
        L, M, S = self.size
        bottom = 95 if self.turned else 62
        # ordinate numbers to the right of the front view push the right view over
        gap = 18 + (24 if any(d.get("_far") for d in getattr(self, "dims", {}).get("front", [])) else 0)
        for s, txt in SCALES:
            if 47 + s * L + gap + s * S + 30 <= 282 and bottom + s * M + (32 + s * S if need_top else 0) + 28 <= 196:
                break
        self.scale = (s, txt)
        self.right_x = 47 + s * L + gap + s * S / 2
        # an isometric in the top right-hand corner, if there is room
        x0 = 47 + s * L + gap + s * S + 30
        y_iso = bottom + s * M + 10
        self.iso_at = None
        for si, ti in SCALES:
            size = si * max(L, M, S) * 1.2
            if si <= s and x0 + size <= 282 and y_iso + size <= 196:
                self.iso_at = ([(x0 + 282) / 2, (y_iso + 196) / 2], ti)
                break
        # spare height, with the isometric off to the right: the views go up into half of it,
        # clear of the general note below
        spare = 196 - (bottom + s * M + (32 + s * S if need_top else 0) + 28)
        extra = 0
        if spare > 10 and not self.turned and (self.iso_at or s * L > 150):
            # some of it between the front and top views, where both views' numbers meet
            extra = min(0.4 * spare, 25) if need_top else 0
            bottom += (spare - extra) / 2
        self.front_at = [47 + s * L / 2, bottom + s * M / 2]
        self.top_y = bottom + s * M + 32 + extra + s * S / 2 if need_top else None
        if not self.iso_at:
            y0 = bottom + s * M + (32 + s * S + 26 if need_top else 26)
            for si, ti in SCALES:
                size = si * max(L, M, S) * 1.2
                if si <= s and size + 10 <= 282 - (47 + s * L * 0.6) and y0 + size <= 196:
                    self.iso_at = ([282 - size / 2 - 5, (y0 + 196) / 2], ti)
                    break

    def max_scale(self):
        """The largest scale the front and right views could be drawn at (paper mm per model mm)."""
        L, M, S = self.size
        return next((s for s, _ in SCALES if 47 + s * L + 18 + s * S + 30 <= 282 and 62 + s * M + 28 <= 196), SCALES[-1][0])

    def views(self):
        return {"front": (self.d, self.r, self.u), "top": (mul(self.u, -1), self.r, self.d), "right": (mul(self.r, -1), self.d, self.u)}

    def view_seeing(self, axis, end_on=True):
        for name, (vd, x, y) in self.views().items():
            if end_on and par(vd, axis):
                return name
            if not end_on and perp(vd, axis):
                return name
        return None

    def plan(self):
        circ = self.circles()
        self.frame(circ)
        V = self.views()
        P = self.path
        dims = defaultdict(list)
        notes = defaultdict(list)
        levels = defaultdict(dict)   # (view, x|y) -> level -> corner
        sides = {}                   # (view, x|y) -> where its numbers go: above, left, right
        pick = lambda p: {"point": r5(p), "path": P}
        cpick = lambda c: {"centre": r5(c["edge"]["mid"]), "path": P}

        def add_level(view, along, coord, corner):
            k = round(coord, 3)
            if not any(abs(k - j) < 0.02 for j in levels[(view, along)]):
                levels[(view, along)][k] = corner

        turned = self.turned
        def on_main(centre, a):
            return bool(turned) and par(a, turned[0]) and norm(cross(sub(centre, turned[1]), turned[0])) < TOL

        # ---- round faces: holes, bosses, arcs
        by_face = defaultdict(list)
        for c in circ:
            by_face[c["face"]].append(c)
        holes, outside, arcs = [], [], []
        self.cross = []
        for fn, cs in by_face.items():
            c0 = cs[0]
            if c0["r"] < 0.35:
                continue  # an edge break's round: the general note
            f = self.faces[fn]
            n = self.normals.get(fn)
            inside = n is not None and dot(n, sub(c0["centre"], f["point"])) > 0
            ts = sorted(c["t"] for c in cs)
            full = any(c["closed"] for c in cs)
            if full and inside:
                length = max(ts[-1] - ts[0], f["area"] / (2 * math.pi * c0["r"]))
                lo_a, hi_a = self.ext(c0["axis"])
                if length < min(0.3, 0.8 * (hi_a - lo_a)):
                    continue  # a sliver
                if ts[-1] - ts[0] < 0.01:
                    # one flat end: the other runs out on a round face
                    ts = [ts[0], ts[0] + length] if dot(sub(f["point"], c0["centre"]), c0["axis"]) > 0 else [ts[0] - length, ts[0]]
                holes.append({"face": fn, "cs": cs, "axis": c0["axis"], "r": c0["r"], "t0": ts[0], "t1": ts[-1], "centre": c0["centre"]})
            elif full:
                outside.append((fn, c0, ts))
            else:
                arcs.append((fn, cs))

        # cross holes through a round part: no flat circle; size and centres by note
        for fn, f in self.faces.items():
            c = f.get("cylinder")
            if not c or fn in by_face or c["radius"] < 0.35:
                continue
            n = self.normals.get(fn)
            a = canon(c["axis"])
            foot = add(c["origin"], mul(a, dot(sub(f["point"], c["origin"]), a)))
            if n is None or dot(n, sub(foot, f["point"])) <= 0:
                continue
            es = [e for e in self.edges if fn in e["faces"]]
            if not es or not any(e["closed"] for e in es):
                continue
            self.cross.append({"face": fn, "axis": a, "r": c["radius"], "centre": foot, "edge": max(es, key=lambda e: e["length"])})

        # holes on one line: the drill and its counterbore
        def same_line(h, g):
            return par(h["axis"], g["axis"]) and norm(cross(sub(g["centre"], h["centre"]), h["axis"])) < TOL
        def open_end(h, which):
            """Does the hole's end open to the outside (or into another hole)?"""
            t = h["t0"] if which == 0 else h["t1"]
            mid = (h["t0"] + h["t1"]) / 2
            for c in h["cs"]:
                if abs(c["t"] - t) < 0.01:
                    for g in c["other"]:
                        n = self.normal(g)
                        if n is not None:
                            return dot(n, h["axis"]) * (t - mid) > 0
            return True
        groups = defaultdict(list)
        used = set()
        for h in sorted(holes, key=lambda h: h["r"]):
            if h["face"] in used:
                continue
            cb = None
            for g in holes:
                if g is not h and g["r"] > h["r"] + 0.05 and same_line(h, g) and (abs(g["t0"] - h["t1"]) < 0.02 or abs(g["t1"] - h["t0"]) < 0.02):
                    cb = g
            span = (min(h["t0"], cb["t0"]) if cb else h["t0"], max(h["t1"], cb["t1"]) if cb else h["t1"])
            ends_open = [open_end(h, 0) if not (cb and abs(cb["t1"] - h["t0"]) < 0.02) else open_end(cb, 0),
                         open_end(h, 1) if not (cb and abs(cb["t0"] - h["t1"]) < 0.02) else open_end(cb, 1)]
            thru = all(ends_open)
            if cb:
                used.add(cb["face"])
            key = (round(h["r"], 3), "THRU" if thru else round(h["t1"] - h["t0"], 3),
                   (round(cb["r"], 3), round(cb["t1"] - cb["t0"], 3)) if cb else None, tuple(round(abs(x), 3) for x in h["axis"]))
            groups[key].append((h, cb))
            used.add(h["face"])
        for (rr, dep, cbk, _), members in groups.items():
            h0 = members[0][0]
            view = self.view_seeing(h0["axis"], True)
            n = len(members)
            dmm = 2 * rr
            tap = next((ba for drill, ba in TAPS if abs(drill - dmm / MODEL_SCALE) < 0.03), None)
            if any(h["face"] in getattr(self, "clear", ()) for h, cb in members):
                tap = None  # a screw passes through it: a clearance hole of that size
            depth = "THRU" if dep == "THRU" else f"× {fmt(dep)} DEEP"
            head = f"{n}× " if n > 1 else ""
            if tap and RETAP and tap in RETAP:
                # the scaled model's hole is a scaled BA drill: the callout gives the new thread's own drill
                un, drill = RETAP[tap]
                dr = f"Ø{drill:g} mm" if un.startswith("M") else f"Ø{fmt(drill)}"
                txt = f"{head}{un} TAP, {dr} DRILL {depth}"
            else:
                txt = f"{head}{tap} TAP, {{value}} DRILL {depth}" if tap else f"{head}{{value}} {depth}"
            if cbk:
                txt += f"\nC'BORE Ø{fmt(2 * cbk[0])} × {fmt(cbk[1])} DEEP"
            if not view:
                notes["sheet"].append(f"{head}Ø{fmt(dmm)} {depth} ON AN ANGLED AXIS (SEE ISOMETRIC)")
                continue
            vd = V[view][0]
            rep = min(h0["cs"], key=lambda c: dot(c["centre"], vd))
            dims[view].append({"kind": {"radial": {"edge": pick(rep["edge"]["mid"]), "diameter": True}}, "decimals": 3, "override_text": txt,
                               "_what": f"hole {txt.splitlines()[0].replace('{value}', 'Ø' + fmt(dmm))}", "_move": True})
            for h, cb in members:
                if on_main(h["centre"], h["axis"]):
                    continue
                c = h["cs"][0]
                for along, axv in (("x", V[view][1]), ("y", V[view][2])):
                    add_level(view, along, dot(c["centre"], axv), cpick(c))

        # outside round faces: diameters, and the centres of those off the main axis
        count = defaultdict(int)
        for fn, c0, ts in outside:
            count[(round(c0["r"], 3), on_main(c0["centre"], c0["axis"]))] += 1
        done = set()
        for fn, c0, ts in outside:
            a = c0["axis"]
            key = (round(c0["r"], 3), on_main(c0["centre"], a))
            side = self.view_seeing(a, False)
            endv = self.view_seeing(a, True)
            if key not in done:
                done.add(key)
                n = count[key]
                if side and (turned and par(a, turned[0])) or (side and not endv):
                    dd = {"kind": {"cylinder": {"face": pick(self.faces[fn]["point"])}}, "decimals": 3, "_what": f"OD Ø{fmt(2 * c0['r'])}", "_move": True}
                    if n > 1 and not key[1]:
                        dd["override_text"] = f"{n}× {{value}}"
                    dims[side].append(dd)
                elif endv:
                    dd = {"kind": {"radial": {"edge": pick(c0["edge"]["mid"]), "diameter": True}}, "decimals": 3, "_what": f"boss Ø{fmt(2 * c0['r'])}", "_move": True}
                    if n > 1:
                        dd["override_text"] = f"{n}× {{value}}"
                    dims[endv].append(dd)
            if endv and not on_main(c0["centre"], a):
                for along, axv in (("x", V[endv][1]), ("y", V[endv][2])):
                    add_level(endv, along, dot(c0["centre"], axv), cpick(c0))
            if side and not endv and not on_main(c0["centre"], a):
                # a round along a view (a rod across a link): its centre line's level
                axv = V[side][1] if perp(V[side][1], a) else V[side][2]
                along = "x" if axv is V[side][1] else "y"
                add_level(side, along, dot(c0["centre"], axv), cpick(c0))

        # arcs: each radius once, every centre
        done = set()
        for fn, cs in arcs:
            c0 = cs[0]
            endv = self.view_seeing(c0["axis"], True)
            if not endv:
                continue
            if round(c0["r"], 3) not in done:
                done.add(round(c0["r"], 3))
                dia = on_main(c0["centre"], c0["axis"])
                dims[endv].append({"kind": {"radial": {"edge": pick(c0["edge"]["mid"]), "diameter": dia}}, "decimals": 3,
                                   "_what": f"{'Ø' + fmt(2 * c0['r']) if dia else 'R' + fmt(c0['r'])}", "_move": True})
            if not on_main(c0["centre"], c0["axis"]):
                for along, axv in (("x", V[endv][1]), ("y", V[endv][2])):
                    add_level(endv, along, dot(c0["centre"], axv), cpick(c0))

        # flat faces: each level along each axis, in one view that sees them edge-on
        def corner_on(f):
            n = unit(f["plane_normal"])
            h = dot(f["point"], n)
            vs = [p for p in self.verts if abs(dot(p, n) - h) < 1e-3]
            if vs:
                return {"_cands": vs}
            for c in circ:
                if c["closed"] and abs(dot(c["centre"], n) - h) < 1e-3 and par(c["axis"], n):
                    return cpick(c)
            return None
        home = {}
        for vname in ("front", "right", "top"):
            vd, x, y = V[vname]
            for along, axv in (("x", x), ("y", y)):
                k = tuple(round(abs(c), 3) for c in axv)
                home.setdefault(k, (vname, along, axv))
        for f in self.faces.values():
            n = f.get("plane_normal")
            if not n or f["area"] < 0.3 * MODEL_SCALE ** 2 or self.face_size(f["name"]) < 1.0 * MODEL_SCALE or f["name"] in self.lettering():
                continue
            for k, (vname, along, axv) in home.items():
                if par(n, axv):
                    corner = corner_on(f)
                    if corner:
                        add_level(vname, along, dot(f["point"], axv), corner)
        # flat faces at an angle in a view: both ends located
        for f in self.faces.values():
            n = f.get("plane_normal")
            if not n or f["area"] < 0.3 * MODEL_SCALE ** 2 or self.face_size(f["name"]) < 1.5 * MODEL_SCALE or f["name"] in self.lettering():
                continue
            for vname, (vd, x, y) in V.items():
                if perp(n, vd) and not par(n, x) and not par(n, y):
                    ends = [e for e in self.edges if f["name"] in e["faces"] and not e["closed"] and par(sub(e["end"], e["start"]), vd)]
                    comps = sorted(abs(dot(unit(n), a)) for a in (self.r, self.u, self.d))
                    if comps[0] > 0.05:
                        continue  # a corner face
                    if len(ends) >= 2 and not (abs(abs(dot(unit(n), x)) - abs(dot(unit(n), y))) < 0.01 and f["area"] < 30 * MODEL_SCALE ** 2):
                        for e in (ends[0], ends[-1]):
                            for along, axv in (("x", x), ("y", y)):
                                add_level(vname, along, dot(e["start"], axv), {"point": r5(e["start"]), "path": P})
                    break

        # ordinates: from a datum on the side the numbers should go
        self.datum = {}
        for vname, (vd, x, y) in V.items():
            for along, axv in (("x", x), ("y", y)):
                if (vname, along) not in levels:
                    self.datum[(vname, along)] = self.ext(axv)[0]
        want = {("front", "x"): "above", ("front", "y"): "left", ("top", "x"): "above", ("top", "y"): "left",
                ("right", "x"): "above", ("right", "y"): "right"}
        for (vname, along), lv in levels.items():
            vd, x, y = V[vname]
            axv = x if along == "x" else y
            other = y if along == "x" else x
            origin = None
            if turned and perp(axv, turned[0]):
                c = next((c for c in circ if c["closed"] and on_main(c["centre"], c["axis"])), None)
                if c:
                    origin = (dot(c["centre"], axv), cpick(c))
            if not origin:
                # the part's own datum along this axis (its lowest corner), alike in every view
                glo = self.ext(axv)[0]
                cands = [p for p in self.verts if abs(dot(p, axv) - glo) < 0.01]
                if cands:
                    origin = (glo, {"_cands": cands})
                else:
                    lo = min(lv)
                    cands = [p for p in self.verts if abs(dot(p, axv) - lo) < 0.01]
                    origin = (lo, {"_cands": cands} if cands else lv[lo])
            o_lvl, o_corner = origin
            if min(lv) < o_lvl - 0.01:
                # features both sides of the axis: from the lowest hole or arc centre (else the
                # lowest level), the axis among the targets; levels below it can't be measured
                lv[round(o_lvl, 3)] = o_corner
                centres = [k for k, c in lv.items() if "centre" in c and k < o_lvl - 0.01]
                lo = min(centres) if centres else min(lv)
                o_lvl, o_corner = lo, lv[lo]
                for k in [k for k in lv if k < lo - 0.01]:
                    del lv[k]
            self.datum[(vname, along)] = o_lvl
            targets = [lv[k] for k in sorted(lv) if abs(k - o_lvl) > 0.01]
            if targets:
                def resolve(c, hi):
                    if "_cands" not in c:
                        return c
                    p = (max if hi else min)(c["_cands"], key=lambda q: dot(q, other))
                    return {"point": r5(p), "path": P}
                # crowded (numbers closer on paper than a text's height) with targets at both ends
                # of the view: the far end's targets get a set of their own, its numbers on that side
                lo_o, hi_o = self.ext(other)
                span = hi_o - lo_o
                def where(c):
                    if "_cands" in c:
                        vs = [dot(q, other) for q in c["_cands"]]
                    else:
                        vs = [dot(c.get("point") or c.get("centre"), other)]
                    if min(vs) - lo_o <= 0.35 * span:
                        return "low"
                    return "high" if hi_o - max(vs) <= 0.35 * span else "mid"
                ks = sorted([o_lvl] + [k for k in sorted(lv) if abs(k - o_lvl) > 0.01])
                crowded = any((b - a) * self.max_scale() < 4.5 for a, b in zip(ks, ks[1:]))
                groups = [(targets, False, [10, -10], "", None)]
                if crowded and len(targets) > 2 and along == "y" and not turned:
                    high = [t for t in targets if where(t) == "high"]
                    rest = [t for t in targets if where(t) != "high"]
                    if high and rest:
                        groups = [(rest, False, [10, -10], " near", "low"), (high, True, [10, -10], " far", "high")]
                # the numbers go 10 mm past the view on the side offset_mm's sign gives: both tried
                for tg, hi, var, tag, prefer in groups:
                    kind = {"ordinate": {"origin": resolve(o_corner, hi), "targets": [resolve(t, True if not tag else hi) for t in tg[:64]],
                                         "direction": "horizontal" if along == "x" else "vertical"}}
                    dims[vname].append({"kind": kind, "offset_mm": var[0], "_variants": var, "decimals": 3, "_far": hi and along == "y", "_prefer": prefer,
                                        "_what": f"ordinate {vname} {along}{tag} ({len(tg)})"})

        # flats and notches along a turned part's axis: depth from the centre, angle round it
        if turned:
            a, o = turned
            flats = {}
            for f in self.faces.values():
                n = f.get("plane_normal")
                if not n or f["area"] < 0.3 * MODEL_SCALE ** 2 or not perp(n, a):
                    continue
                nn = unit(n)
                edge_on = par(nn, self.u) or par(nn, self.d)  # its level is an ordinate already
                h = dot(sub(f["point"], o), nn)
                vs = [q for e in self.edges if f["name"] in e["faces"] and not e["closed"] for q in (e["start"], e["end"])]
                if not vs:
                    continue
                ts = [dot(sub(q, o), a) for q in vs]
                # the wall's direction from the centre, in the end (right) view: x = d, y = u
                w = [dot(nn, self.d), dot(nn, self.u)]
                flats.setdefault((round(min(ts), 2), round(max(ts), 2)), []).append((h, w, min(ts), max(ts), edge_on))
            lo_t = self.ext(a)[0] - dot(o, a)
            main_r = [f["cylinder"]["radius"] for f in self.faces.values() if f.get("cylinder") and par(f["cylinder"]["axis"], a)
                      and norm(cross(sub(f["cylinder"]["origin"], o), unit(a))) < TOL]
            wrote = False
            # a hex, square or octagon: 4, 6 or 8 flats the same distance from the axis, whatever
            # their lengths (a chamfered head's corners shorten some)
            byh = defaultdict(list)
            for span, walls in flats.items():
                for wl in walls:
                    if not any(abs(abs(wl[0]) - r) < 0.02 for r in main_r) and abs(wl[0]) > 0.01:
                        byh[round(abs(wl[0]), 1)].append((span, wl))
            for hk, ws in byh.items():
                if len(ws) in (4, 6, 8):
                    t0 = min(wl[2] for _, wl in ws)
                    t1 = max(wl[3] for _, wl in ws)
                    shape = {4: "SQUARE", 6: "HEX", 8: "OCTAGON"}[len(ws)]
                    notes["sheet"].append(f"{shape} {2 * abs(ws[0][1][0]) / IN:.4f} ACROSS FLATS, "
                                          f"{(t0 - lo_t) / IN:.3f} TO {(t1 - lo_t) / IN:.3f} FROM THE LEFT END (FRONT VIEW)")
                    for span, wl in ws:
                        flats[span] = [x for x in flats[span] if x is not wl]
            for span, walls in sorted(flats.items()):
                if not walls:
                    continue
                t0, t1 = walls[0][2], walls[0][3]
                where = f"{(t0 - lo_t) / IN:.3f} TO {(t1 - lo_t) / IN:.3f} FROM THE LEFT END (FRONT VIEW)"
                walls = [w for w in walls if not any(abs(abs(w[0]) - r) < 0.02 for r in main_r)]
                if not walls:
                    continue
                if not (len(walls) >= 3 and max(abs(w[0]) for w in walls) - min(abs(w[0]) for w in walls) < 0.02):
                    walls = [w for w in walls if not w[4]]  # single flats: those the views don't show
                    if not walls:
                        continue
                hs = sorted(abs(w[0]) for w in walls)
                if len(walls) >= 3 and hs[-1] - hs[0] < 0.02:
                    shape = {4: "SQUARE", 6: "HEX", 8: "OCTAGON"}.get(len(walls), f"{len(walls)} FLATS")
                    across = 2 * hs[0] / IN
                    if len(walls) in (4, 6, 8):
                        notes["sheet"].append(f"{shape} {across:.4f} ACROSS FLATS, {where}")
                        continue
                wrote = True
                if len(walls) == 2 and all(abs(w[0]) < 0.01 for w in walls):
                    # a sector cut to the centre: its two walls' angles (each wall runs square to its normal)
                    angs = []
                    for wl in walls:
                        angs.append(math.degrees(math.atan2(wl[1][1], wl[1][0])))
                    mid = math.degrees(math.atan2(sum(math.sin(math.radians(x)) for x in angs), sum(math.cos(math.radians(x)) for x in angs)))
                    width = 180 - abs((angs[0] - angs[1] + 180) % 360 - 180)
                    notes["sheet"].append(f"NOTCH CUT TO THE CENTRE, {width:.0f}° WIDE, CENTRED AT {mid % 360:.0f}°, {where}")
                else:
                    for wl in walls:
                        ang = math.degrees(math.atan2(wl[1][1], wl[1][0])) % 360
                        notes["sheet"].append(f"FLAT {abs(wl[0]) / IN:.3f} FROM CENTRE, FACING {ang:.0f}°, {where}")
            if wrote:
                notes["sheet"].append("ANGLES ROUND THE AXIS AS SEEN IN THE RIGHT VIEW, ANTICLOCKWISE FROM ITS RIGHT-HAND SIDE"
                                      + (" (THE CROSS HOLES' AXIS)" if any(perp(h, a) for h in [self.d]) else ""))

        crossg = defaultdict(list)
        for h in self.cross:
            crossg[(round(h["r"], 3), tuple(round(abs(x), 3) for x in h["axis"]))].append(h)
        for (rr, _), hs in crossg.items():
            view = self.view_seeing(hs[0]["axis"], True) or "front"
            vd, x, y = V[view]
            where = []
            for along, axv in (("x", x), ("y", y)):
                o = self.datum.get((view, along))
                if turned and perp(axv, turned[0]):
                    o = dot(turned[1], axv)  # across a turned part: from its axis
                if o is None:
                    continue
                vals = sorted({round((dot(h["centre"], axv) - o) / IN, 3) for h in hs})
                if any(abs(v) > 0.0005 for v in vals):
                    if along == "x":
                        where.append("ACROSS " + ", ".join(f"{v:.3f}" for v in vals))
                    else:
                        where.append(", ".join(f"{'UP' if v >= 0 else 'DOWN'} {abs(v):.3f}" for v in vals))
            n = len(hs)
            head = f"{n}× " if n > 1 else ""
            # a cross hole at a tapping drill's size is tapped (a grub screw's), as other holes are
            tap = next((ba for drill, ba in TAPS if abs(drill - 2 * rr / MODEL_SCALE) < 0.03), None)
            if any(h.get("face") in getattr(self, "clear", ()) for h in hs):
                tap = None
            if tap and RETAP and tap in RETAP:
                un, drill = RETAP[tap]
                dr = f"Ø{drill:g} mm" if un.startswith("M") else f"Ø{fmt(drill)}"
                txt = f"{head}{un} TAP, {dr} DRILL THRU"
            elif tap:
                txt = f"{head}{tap} TAP, Ø{fmt(2 * rr)} DRILL THRU"
            else:
                txt = f"{head}Ø{fmt(2 * rr)} THRU"
            if where:
                txt += chr(10) + "CENTRES " + "; ".join(where) + " FROM THE 0 DATUMS"
            notes["chamfer"].append((txt, hs[0]["edge"], view))

        # chamfers on flat edges: once per size
        cham = defaultdict(list)
        for f in self.faces.values():
            n = f.get("plane_normal")
            if not n or f["area"] < 0.3 * MODEL_SCALE ** 2 or f["name"] in self.lettering():
                continue
            if turned and perp(n, turned[0]):
                continue
            comps = sorted([abs(dot(unit(n), a)) for a in (self.r, self.u, self.d)], reverse=True)
            if comps[0] < 0.99 and comps[1] > 0.3 and comps[2] < 0.05:
                es = [e for e in self.edges if f["name"] in e["faces"] and not e["closed"]]
                if es:
                    longest = max(es, key=lambda e: e["length"])
                    width = f["area"] / max(longest["length"], 1e-6)
                    dl = unit(sub(longest["end"], longest["start"]))
                    pars = [e for e in es if e is not longest and par(sub(e["end"], e["start"]), dl)]
                    if pars:
                        v = sub(pars[0]["mid"], longest["start"])
                        width = norm(sub(v, mul(dl, dot(v, dl))))
                    if abs(comps[0] - comps[1]) < 0.02:
                        leg = width / math.sqrt(2)
                        cham[("45", round(leg / IN, 3))].append(longest)
                    else:
                        cham[("x", round(width * comps[1] / IN, 3), round(width * comps[0] / IN, 3))].append(longest)
        # chamfers and rounds of a turned part: the faces between two circles on its axis
        if turned:
            a, o = turned
            for fn, f in self.faces.items():
                if f.get("plane_normal") or f.get("cylinder"):
                    continue
                es = [e for e in self.edges if fn in e["faces"] and e["closed"]]
                if len(es) != 2:
                    continue
                pr = []
                for e in es:
                    t = dot(sub(e["mid"], o), a)
                    rr = norm(cross(sub(e["mid"], o), a))
                    pr.append((t, rr))
                dt, dr = abs(pr[0][0] - pr[1][0]), abs(pr[0][1] - pr[1][1])
                if dt < 0.01 or dr < 0.01 or max(dt, dr) < 0.14 * MODEL_SCALE:
                    continue
                slant = math.hypot(dt, dr)
                cone_area = math.pi * (pr[0][1] + pr[1][1]) * slant
                if abs(cone_area - f["area"]) < 0.03 * f["area"]:
                    if abs(dt - dr) < 0.01:
                        cham[("45", round(dt / IN, 3))].append(es[0])
                    else:
                        cham[("x", round(dr / IN, 3), round(dt / IN, 3))].append(es[0])
                elif abs(dt - dr) < 0.02:
                    cham[("R", round(dt / IN, 3))].append(es[0])
        merged = {}
        for k in sorted(cham):
            m = next((m for m in merged if m[0] == k[0] and all(abs(a - b) <= 0.006 for a, b in zip(m[1:], k[1:]))), None)
            if m is None:
                merged[k] = list(cham[k])
            else:
                merged[m] += cham[k]
        for k, es in merged.items():
            if k[0] in ("45", "R") and k[1] < 0.006 * MODEL_SCALE or k[0] == "x" and max(k[1], k[2]) < 0.006 * MODEL_SCALE:
                continue
            n = len(es)
            head = f"{n}× " if n > 1 else ""
            if k[0] == "45":
                txt = f"{head}{fmt(k[1] * IN)} × 45° CHAMFER"
            elif k[0] == "x":
                txt = f"{head}{fmt(k[1] * IN)} × {fmt(k[2] * IN)} CHAMFER"
            else:
                txt = f"{head}R{fmt(k[1] * IN)}"
            notes["chamfer"].append((txt, es[0], None))
        L, M, S = self.size
        notes["sheet"].insert(0, f"OVERALL {L / IN:.4f} × {M / IN:.4f} × {S / IN:.4f} (FRONT VIEW: ACROSS × UP × DEEP).")
        for line in PART_NOTES.get(self.info["name"], []):
            notes["sheet"].append(line)
        if sum(1 for f in self.faces.values() if not f.get("plane_normal") and not f.get("cylinder") and f["area"] < 5 * MODEL_SCALE ** 2) > 40:
            notes["sheet"].append("RAISED / ENGRAVED LETTERING ON THE SIDES: NOT DIMENSIONED (DECORATIVE)")
        self.dims, self.notes = dims, notes
        self.layout(bool(dims.get("top")) or any(v == "top" for _, _, v in notes.get("chamfer", [])))
        return dims, notes


def load(work, only=None):
    """The made parts of the prepared work folder (prepare.py), or those of them named."""
    global TOP_OCC
    parts = json.load(open(f"{work}\\parts.json"))
    TOP_OCC = parts["top_occ"]
    geo = json.load(open(f"{work}\\geo.out.json", encoding="utf-8"))
    normals = json.load(open(f"{work}\\normals.json"))
    try:
        clear = json.load(open(f"{work}\\clearance.json"))
    except FileNotFoundError:
        clear = {}
    out = []
    for k, m in enumerate(parts["made"]):
        if only and m["pn"] not in only:
            continue
        out.append(Part(m, geo[2 * k]["faces"], geo[2 * k + 1]["edges"], normals.get(m["body"], {})))
        out[-1].clear = set(clear.get(m["body"], []))
    return out


if __name__ == "__main__":
    # dims.py WORK [part numbers]: print what each part's sheet would carry
    for p in load(sys.argv[1], sys.argv[2:]):
        dims, notes = p.plan()
        print(p.info["pn"], p.info["name"], "turned" if p.turned else "", p.scale[1], "iso" if p.iso_at else "no iso",
              {k: [d["_what"] for d in v] for k, v in dims.items()}, [t for t, e, v in notes.get("chamfer", [])], notes.get("sheet", []))
