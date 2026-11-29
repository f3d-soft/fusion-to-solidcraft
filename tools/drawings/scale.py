"""Scale a whole design (an assembly) by one factor, about the world origin.

usage:
  python scale.py DESIGN.sc OUT.sc FACTOR

An imported assembly's rigid group is removed (its parts then move one by one).
Every body is scaled about its own component's origin (solid.scale), and every placement's
position is multiplied by the factor (occurrence.move to_matrix, the rotation kept), so each part
ends up where the scaled assembly puts it. Then each body's world box is checked against the
original's times the factor.

Needs solidcraft-cli (C:\\Program Files\\SolidCraft, or SOLIDCRAFT_CLI).
"""
import json, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common as C


def query(design, work, tag):
    return C.cli([{"command": "component.list", "params": {"compact": True, "bodies": True}},
                  {"command": "component.list", "params": {"compact": True}},
                  {"command": "document.inspect", "params": {"measure": True, "sketches": False, "timeline": False, "joints": False}}],
                 os.path.join(work, f"{tag}.out.json"), design)


def scale_design(src, dst, k, work, log=print):
    os.makedirs(work, exist_ok=True)
    before = query(src, work, "scale_before")
    comps = before[0]["components"]
    placed = {c["id"]: c["occurrences"] for c in before[1]["components"]}
    steps = []
    for c in comps:
        names = c.get("bodies")
        if not (isinstance(names, list) and names):
            continue
        # solid.scale's origin is in world terms: the component's own origin, where its first
        # placement (the one activate edits in) puts it
        occ = placed.get(c["id"]) or []
        t = occ[0].get("transform") if occ else None
        # found by trying: the point given is taken through the placement twice, so the
        # component's origin is asked for as T(T(0)) = R.t + t
        origin = [t[3][j] + sum(t[3][i] * t[i][j] for i in range(3)) for j in range(3)] if t else [0, 0, 0]
        steps.append({"command": "component.activate", "params": {"component": c["id"]}})
        steps.append({"command": "solid.scale", "params": {"bodies": names, "factor": k, "origin": origin, "name": f"Scale {k}:1"}})
    steps.append({"command": "component.activate", "params": {"component": 0}})
    # an imported assembly holds its parts in a rigid group, which refuses a move of one part:
    # the group goes (SolidCraft has no command to make it again)
    for c in before[1]["components"]:
        if c.get("children") and c["id"] != 0:
            steps.append({"command": "component.unlock", "params": {"component": c["id"]}})
    for c in before[1]["components"]:
        for o in c["occurrences"]:
            t = o.get("transform")  # columns: three axes, then the position
            if not t:
                continue
            m = [[t[0][0], t[1][0], t[2][0], t[3][0] * k],
                 [t[0][1], t[1][1], t[2][1], t[3][1] * k],
                 [t[0][2], t[1][2], t[2][2], t[3][2] * k]]
            steps.append({"command": "occurrence.move", "params": {"occurrence": o["id"], "to_matrix": m, "space": "local",
                                                                   "move_grounded": True, "tolerance": 1e-6}})
    C.cli(steps, os.path.join(work, "scale.out.json"), src, save=dst)
    after = query(dst, work, "scale_after")
    # every body's world box is the original's times k
    bb = {b["name"]: b["bbox"] for b in before[2]["bodies"] if b.get("bbox")}
    worst, bad = 0.0, []
    for b in after[2]["bodies"]:
        o = bb.get(b["name"])
        if not (o and b.get("bbox")):
            continue
        err = max(abs(b["bbox"][e][i] - k * o[e][i]) for e in ("min", "max") for i in range(3))
        worst = max(worst, err)
        if err > 0.01:
            bad.append((b["name"], round(err, 3)))
    log(f"  scaled {len(bb)} bodies by {k}; largest box error {worst:.4f} mm" + (f"; off: {bad[:8]}" if bad else ""))
    return not bad


if __name__ == "__main__":
    src, dst, k = sys.argv[1], sys.argv[2], float(sys.argv[3])
    ok = scale_design(os.path.abspath(src), os.path.abspath(dst), k, os.path.join(os.path.dirname(os.path.abspath(dst)), "scale work"))
    sys.exit(0 if ok else 1)
