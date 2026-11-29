"""Get a converted design ready to draw, in a work folder.

  1. each part's rebuilt ("... (native)") body moves into its own component, and the copies the
     converter left beside it go: every placement of a part then shows that one body, so the
     parts list counts it
  2. made parts are numbered PREFIX-01, -02 ... (alphabetical by name); parts whose names match
     the purchased pattern are marked purchased, with descriptions from a file if given
  3. each made part's faces and edges (model.faces, model.edges) and the outward normal of each
     of its round faces (inspect.classify_points) are read, for dims.py

Writes in the work folder: design.sc (the prepared design), parts.json, q2.out.json,
geo.out.json, normals.json.
"""
import json, os, re, shutil
import common as C
import dims as D


def prepare(design, work, prefix, purchased=None, descriptions=None, log=print):
    os.makedirs(work, exist_ok=True)
    wd = os.path.join(work, "design.sc")
    shutil.copyfile(design, wd)
    q = C.cli([{"command": "component.list", "params": {"compact": True}},
               {"command": "document.inspect", "params": {"measure": False, "sketches": False, "timeline": False, "joints": False}}],
              os.path.join(work, "q.out.json"), wd)
    comps = q[0]["components"]
    bodies = {b["name"] for b in q[1]["bodies"]}
    top = next(c for c in comps if c["id"] == 1)
    top_occ = top["occurrences"][0]["id"]
    parts = [c for c in comps if c["parent"] == 1]

    # 1. the rebuilt bodies into their components
    cmds, remove = [], []
    for c in parts:
        if c["bodies"] != 0:
            continue
        occ = c["occurrences"]
        names = [f"{c['name']} (native)" if k == 0 else f"{c['name']} ({top['name']}:1/{o['name']}) (native)" for k, o in enumerate(occ)]
        if not all(n in bodies for n in names):
            log(f"  {c['name']}: its rebuilt bodies aren't all there; left as it is")
            continue
        cmds.append({"command": "component.move_bodies", "params": {"bodies": [names[0]], "component": c["id"], "component_path": [top_occ, occ[0]["id"]]}})
        remove += names[1:]
    if remove:
        cmds.append({"command": "solid.remove", "params": {"bodies": remove, "name": "Native copies (shown by their components' placements)"}})

    # 2. part numbers, purchased parts
    pat = re.compile(purchased) if purchased else None
    desc = json.load(open(descriptions, encoding="utf-8")) if descriptions else {}
    made = sorted([c for c in parts if not (pat and pat.search(c["name"]))], key=lambda c: c["name"].lower())
    buy = [c for c in parts if pat and pat.search(c["name"])]
    info = []
    for k, c in enumerate(made, 1):
        pn = f"{prefix}-{k:02d}"
        cmds.append({"command": "component.metadata.set", "params": {"component": c["id"], "part_number": pn}})
        info.append({"pn": pn, "name": c["name"], "comp": c["id"], "occ": [o["id"] for o in c["occurrences"]], "T": c["occurrences"][0]["transform"]})
    for c in buy:
        prm = {"component": c["id"], "bom_type": "purchased"}
        if c["name"] in desc:
            prm["description"] = desc[c["name"]]
        cmds.append({"command": "component.metadata.set", "params": prm})
    if cmds:
        C.cli(cmds, os.path.join(work, "restructure.out.json"), wd, save=wd)
    log(f"  {len(made)} made parts, {len(buy)} purchased; {len(remove)} copies removed")

    # the bodies each part shows now
    q2 = C.cli([{"command": "document.inspect", "params": {"measure": False, "sketches": False, "timeline": False, "joints": False}},
                {"command": "component.list", "params": {"compact": True, "bodies": True}}], os.path.join(work, "q2.out.json"), wd)
    byid = {c["id"]: c for c in q2[1]["components"]}
    for m in info:
        b = byid[m["comp"]].get("bodies")
        m["body"] = b[0] if isinstance(b, list) and b else None
    info = [m for m in info if m["body"]]
    json.dump({"top_occ": top_occ, "made": info, "buy": [{"name": c["name"], "comp": c["id"], "occ": [o["id"] for o in c["occurrences"]]} for c in buy]},
              open(os.path.join(work, "parts.json"), "w"), indent=1)

    # 3. faces, edges, and the round faces' outward normals
    steps = []
    for m in info:
        steps += [{"command": "model.faces", "params": {"body": m["body"]}}, {"command": "model.edges", "params": {"body": m["body"]}}]
    geo = C.cli(steps, os.path.join(work, "geo.out.json"), wd)
    steps, idx = [], []
    for k, m in enumerate(info):
        for f in geo[2 * k]["faces"]:
            if not f.get("plane_normal"):
                steps.append({"command": "inspect.classify_points", "params": {"body": m["body"], "points": [f["point"]], "face": f["name"]}})
                idx.append((m["body"], f["name"]))
    res = C.cli(steps, os.path.join(work, "cls.out.json"), wd) if steps else []
    normals = {}
    for (b, fn), r in zip(idx, res):
        x = r["results"][0]
        if x.get("class") == "on" and x.get("normal"):
            normals.setdefault(b, {})[fn] = x["normal"]
    json.dump(normals, open(os.path.join(work, "normals.json"), "w"))
    find_clearance(wd, work, log)
    return wd, info


def rename_threads(wd, work, mapping, log=print):
    """Rename the components whose names carry a thread size (e.g. "5BA x 0", "Oil Pot (7BA)"),
    each size by mapping ({"5BA": "10-24 UNC", ...}), in the design and in parts.json."""
    pat = re.compile(r"\b(" + "|".join(sorted(map(re.escape, mapping), key=len, reverse=True)) + r")\b")
    parts = json.load(open(os.path.join(work, "parts.json")))
    q = C.cli([{"command": "component.list", "params": {"compact": True}}], os.path.join(work, "rn.out.json"), wd)
    steps, new = [], {}
    for c in q[0]["components"]:
        n2 = pat.sub(lambda m: mapping[m.group(1)], c["name"])
        if n2 != c["name"]:
            steps.append({"command": "component.rename", "params": {"component": c["id"], "name": n2}})
            new[c["id"]] = n2
    if steps:
        C.cli(steps, os.path.join(work, "rename.out.json"), wd, save=wd)
    for m in parts["made"] + parts["buy"]:
        m["name"] = new.get(m["comp"], m["name"])
    json.dump(parts, open(os.path.join(work, "parts.json"), "w"), indent=1)
    q2p = os.path.join(work, "q2.out.json")  # the GA's copy of the component list
    q2 = json.load(open(q2p, encoding="utf-8"))
    for c in q2[1]["components"]:
        c["name"] = new.get(c["id"], c["name"])
    json.dump(q2, open(q2p, "w", encoding="utf-8"))
    log(f"  renamed {len(steps)} components: " + ", ".join(sorted(set(new.values()))))
    return new


def _apply(t, p):
    """A placement (columns: three axes, then the position) applied to a point."""
    return [t[3][j] + sum(p[i] * t[i][j] for i in range(3)) for j in range(3)]


def _inverse(t):
    """The inverse of a rigid placement, in the same column form."""
    r = [[t[i][j] for j in range(3)] for i in range(3)]  # r[i] = image of axis i
    pos = t[3][:3]
    cols = [[r[0][i], r[1][i], r[2][i], 0.0] for i in range(3)]  # transpose
    # its position: -R^T pos
    back = [-sum(pos[i] * r[j][i] for i in range(3)) for j in range(3)]
    return cols + [back + [1.0]]


def find_clearance(wd, work, log=print):
    """Which holes in the made parts a bought screw passes through with room to spare.

    A hole whose diameter happens to equal a tapping drill isn't tapped if a screw's shank runs
    through it and is the smaller of the two: it's a clearance hole. Every placement of every
    bought part is checked against the made parts' first placement (the one their faces are
    measured in). Writes clearance.json: {body: [face names]}.
    """
    parts = json.load(open(os.path.join(work, "parts.json")))
    q2 = json.load(open(os.path.join(work, "q2.out.json"), encoding="utf-8"))
    bodies = {c["id"]: c.get("bodies") for c in q2[1]["components"]}
    q = C.cli([{"command": "component.list", "params": {"compact": True}}], os.path.join(work, "cl.out.json"), wd)
    placed = {c["id"]: [o["transform"] for o in c["occurrences"] if o.get("transform")] for c in q[0]["components"]}
    buy = [(b, bodies.get(b["comp"])[0]) for b in parts["buy"] if isinstance(bodies.get(b["comp"]), list) and bodies.get(b["comp"])]
    if not buy:
        json.dump({}, open(os.path.join(work, "clearance.json"), "w"))
        return {}
    steps = []
    for _, body in buy:
        steps += [{"command": "model.faces", "params": {"body": body}}, {"command": "model.edges", "params": {"body": body}}]
    geo_b = C.cli(steps, os.path.join(work, "buygeo.out.json"), wd)

    def unit(v):
        n = sum(x * x for x in v) ** 0.5
        return [x / n for x in v]

    def dot(a, b):
        return sum(a[i] * b[i] for i in range(3))

    def span(face, edges, o, a):
        ts = [dot([e["mid"][i] - o[i] for i in range(3)], a) for e in edges if face in D.split_top(e["name"])]
        return (min(ts), max(ts)) if ts else None

    # the shanks: each bought body's round faces whose material is inside (outward normal away
    # from the axis), in world terms for every placement of the part
    shanks = []
    for k, (b, body) in enumerate(buy):
        faces, edges = geo_b[2 * k]["faces"], geo_b[2 * k + 1]["edges"]
        ts = placed.get(b["comp"]) or []
        if not ts:
            continue
        inv0 = _inverse(ts[0])
        for f in faces:
            c = f.get("cylinder")
            if not c:
                continue
            o, a = c["origin"], unit(c["axis"])
            v = [f["point"][i] - o[i] for i in range(3)]
            radial = [v[i] - a[i] * dot(v, a) for i in range(3)]
            sp = span(f["name"], edges, o, a)
            if not sp:
                continue
            for t in ts:
                po = _apply(t, _apply(inv0, o))
                pa = unit([x - y for x, y in zip(_apply(t, _apply(inv0, [o[i] + a[i] for i in range(3)])), po)])
                shanks.append({"name": b["name"], "r": c["radius"], "o": po, "a": pa, "t": sp})
    # which faces of the made parts are holes with a shank through them
    geo = json.load(open(os.path.join(work, "geo.out.json"), encoding="utf-8"))
    normals = json.load(open(os.path.join(work, "normals.json")))
    clear, tapped = {}, {}
    for k, m in enumerate(parts["made"]):
        faces, edges = geo[2 * k]["faces"], geo[2 * k + 1]["edges"]
        nm = normals.get(m["body"], {})
        for f in faces:
            c = f.get("cylinder")
            n = nm.get(f["name"])
            if not c or not n:
                continue
            o, a = c["origin"], unit(c["axis"])
            v = [f["point"][i] - o[i] for i in range(3)]
            radial = [v[i] - a[i] * dot(v, a) for i in range(3)]
            if dot(radial, n) >= 0:
                continue  # an outside face, not a hole
            hs = span(f["name"], edges, o, a)
            if not hs:
                continue
            for s in shanks:
                if abs(abs(dot(a, s["a"])) - 1) > 1e-4:
                    continue
                d = [s["o"][i] - o[i] for i in range(3)]
                off = [d[i] - a[i] * dot(d, a) for i in range(3)]
                if dot(off, off) ** 0.5 > 0.05:
                    continue
                # the shank's run along the hole's axis, in the hole's terms
                t0 = dot(d, a) + s["t"][0] * dot(s["a"], a)
                t1 = dot(d, a) + s["t"][1] * dot(s["a"], a)
                lo, hi = min(t0, t1), max(t0, t1)
                if hi < hs[0] + 0.05 or lo > hs[1] - 0.05:
                    continue
                if c["radius"] > s["r"] + 0.005:
                    clear.setdefault(m["body"], set()).add(f["name"])
                elif c["radius"] < s["r"] - 0.005:
                    tapped.setdefault(m["body"], set()).add(f["name"])
    out = {b: sorted(fs - tapped.get(b, set())) for b, fs in clear.items()}
    json.dump(out, open(os.path.join(work, "clearance.json"), "w"), indent=1)
    log(f"  clearance holes (a screw through them): {sum(len(v) for v in out.values())} faces in {len(out)} parts")
    return out
