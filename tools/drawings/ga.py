"""The general arrangement: GA 1 (front, side and isometric), GA 2 and GA 3 (front and side,
every part ballooned in the view that shows a long, wholly visible edge of it), GA 4 (only
when parts are named to leave off: the internals with them taken off, ballooned), the parts
list (made parts by part number; purchased parts with their descriptions), and the sheets put
in that order before the part sheets.

The views look along -Z (front) and -X (side) with Y up, as Fusion designs come in.
"""
import json, math, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common as R

FRONT = {"direction": [0, 0, -1], "up": [0, 1, 0]}
SIDE = {"direction": [-1, 0, 0], "up": [0, 1, 0]}


def wrap(text, width=78):
    out, cur = [], ""
    for w in text.split():
        if cur and len(cur) + len(w) + 1 > width:
            out.append(cur)
            cur = w
        else:
            cur = f"{cur} {w}" if cur else w
    return out + ([cur] if cur else [])


def make_ga(work, title, prefix, hide_names=(), scale_ga="1:1", scale_overview="1:2"):
    parts = json.load(open(os.path.join(work, "parts.json")))
    TOP = parts["top_occ"]
    q = json.load(open(os.path.join(work, "q2.out.json"), encoding="utf-8"))
    comps = q[1]["components"]
    occ_comp = {o["id"]: c for c in comps for o in c["occurrences"]}
    bought = {b["comp"] for b in parts["buy"]}
    HIDE = [[TOP, o["id"]] for c in comps if c.get("parent") == 1 and c["name"] in set(hide_names) for o in c["occurrences"]]
    main(title, prefix, list(hide_names), HIDE, occ_comp, comps, bought, scale_ga, scale_overview)


def main(TITLE, PREFIX, HIDE_NAMES, HIDE, occ_comp, comps, bought, scale_ga, scale_overview):
    q = R.run([{"command": "drawing.inspect", "params": {}}], "ga_inspect", save=False)
    d0 = q["results"][0]
    sheets = {s["name"]: s["id"] for s in d0["sheets"]}
    # the title alone (a long one runs into the identification number); what the sheet is goes
    # in the document type
    title = {"title": TITLE, "document_type": "GA, overview", "identification_number": "GA"}
    steps = [
        {"command": "drawing.sheet.set", "params": {"sheet": "GA 1", "title_block_overrides": title}},
        {"command": "drawing.view.base", "params": {"sheet": "GA 1", "view": FRONT, "scale": scale_overview, "position_mm": [40, 120]}},
        {"command": "drawing.sheet.add", "params": {"name": "GA 2", "after": "GA 1", "size": {"standard": "a4"}, "orientation": "portrait",
                                                     "title_block_overrides": dict(title, document_type="GA, front")}},
        {"command": "drawing.view.base", "params": {"sheet": "GA 2", "view": FRONT, "scale": scale_ga, "position_mm": [105, 180]}},
        {"command": "drawing.sheet.add", "params": {"name": "GA 3", "after": "GA 2", "size": {"standard": "a4"}, "orientation": "portrait",
                                                     "title_block_overrides": dict(title, document_type="GA, side")}},
        {"command": "drawing.view.base", "params": {"sheet": "GA 3", "view": SIDE, "scale": scale_ga, "position_mm": [105, 180]}},
    ]
    ga = ["GA 2", "GA 3"]
    if HIDE:
        ga.append("GA 4")
        steps += [
            {"command": "drawing.sheet.add", "params": {"name": "GA 4", "after": "GA 3", "size": {"standard": "a4"}, "orientation": "portrait",
                                                         "title_block_overrides": dict(title, document_type="GA, internals")}},
            {"command": "drawing.view.base", "params": {"sheet": "GA 4", "view": SIDE, "scale": scale_ga, "position_mm": [105, 180], "hide": HIDE}}]
    steps.append({"command": "drawing.sheet.add", "params": {"name": "Parts list", "after": ga[-1], "size": {"standard": "a4"}, "orientation": "landscape",
                                                              "title_block_overrides": dict(title, document_type="Parts list")}})
    res = R.run(steps, "ga_views")
    if "error" in res:
        raise RuntimeError(f"GA views: {res['error']}")
    v_ga1 = res["results"][1]["view"]
    views = {"GA 2": res["results"][3]["view"], "GA 3": res["results"][5]["view"]}
    if HIDE:
        views["GA 4"] = res["results"][7]["view"]
    steps = [{"command": "drawing.view.projected", "params": {"parent": v_ga1, "side": "right"}},
             {"command": "drawing.view.base", "params": {"sheet": "GA 1", "view": {"direction": [-1, -0.8, -1], "up": [0, 1, 0]}, "scale": scale_overview, "position_mm": [215, 135]}}]
    cols = [{"name": "item", "heading": "ITEM", "align": "centre", "width_mm": 11, "content": [{"field": {"source": "row", "key": "item"}}]},
            {"name": "quantity", "heading": "QTY", "align": "centre", "width_mm": 9, "content": [{"field": {"source": "row", "key": "quantity"}}]},
            {"name": "part_number", "heading": "P/N", "align": "left", "width_mm": 16, "content": [{"field": {"source": "row", "key": "part_number"}}]},
            {"name": "name", "heading": "NAME", "align": "left", "width_mm": 52, "content": [{"field": {"source": "row", "key": "name"}}]}]
    cols_b = [{"name": "item", "heading": "ITEM", "align": "centre", "width_mm": 11, "content": [{"field": {"source": "row", "key": "item"}}]},
              {"name": "quantity", "heading": "QTY", "align": "centre", "width_mm": 9, "content": [{"field": {"source": "row", "key": "quantity"}}]},
              {"name": "name", "heading": "PURCHASED PART", "align": "left", "width_mm": 40, "content": [{"field": {"source": "row", "key": "name"}}]},
              {"name": "description", "heading": "DESCRIPTION", "align": "left", "width_mm": 50, "content": [{"field": {"source": "row", "key": "description"}}]}]
    steps += [
        {"command": "drawing.table.add", "params": {"sheet": "Parts list", "kind": "parts_list", "set": {"list": {"component": 1}, "row_height_mm": 3.4, "cap_mm": 1.6,
            "filter": {"only": "parts", "text": [{"column": "part_number", "contains": f"{PREFIX}-"}]}, "place": {"anchor": {"corner": "top_left"}}, "columns": cols}}},
        {"command": "drawing.table.add", "params": {"sheet": "Parts list", "kind": "parts_list", "set": {"list": {"component": 1}, "row_height_mm": 3.4, "cap_mm": 1.6,
            "filter": {"only": "purchased"}, "place": {"anchor": {"corner": "top_right"}}, "columns": cols_b}}},
    ]
    res = R.run(steps, "ga_more")
    if "error" in res:
        raise RuntimeError(f"GA tables: {res['error']}")
    made_tab, bought_tab = res["results"][2]["table"], res["results"][3]["table"]

    # balloons: every part once, in the GA view that shows a long, wholly visible edge of it
    snaps = []
    plan = [("GA 2", FRONT, None), ("GA 3", SIDE, None)] + ([("GA 4", SIDE, HIDE)] if HIDE else [])
    for sheet, vd, hide in plan:
        prm = {"view": vd, "scale": scale_ga, "position_mm": [105, 180], "sheet": {"size": {"standard": "a4"}, "orientation": "portrait"}}
        if hide:
            prm["hide"] = hide
        snaps.append({"command": "drawing.view.snapshot", "params": prm})
    res = R.run(snaps, "ga_snap", save=False)
    per = {}
    bounds = {}
    for (sheet, _, _), r in zip(plan, res["results"]):
        bmin, bmax = r["boundary_mm"]["min"], r["boundary_mm"]["max"]
        bounds[sheet] = (bmin, bmax)
        for ln in r["lines"]:
            if ln.get("reference") or ln["source"].get("kind") != "edge":
                continue
            if any(pc["visibility"] != "visible" for pc in ln["pieces"]):
                continue
            segs = [s for pc in ln["pieces"] for s in pc["path"] if s["type"] == "line"]
            if not segs:
                continue
            L = sum(math.dist(s["a"], s["b"]) for s in segs)
            if L < 1.0:
                continue
            s = max(segs, key=lambda s: math.dist(s["a"], s["b"]))
            m = [(s["a"][0] + s["b"][0]) / 2, (s["a"][1] + s["b"][1]) / 2]
            c = occ_comp.get(ln["occurrence"][-1])
            if c is None:
                continue
            side = min(m[0] - bmin[0], bmax[0] - m[0])
            score = L - 0.15 * side
            key = (c["id"], sheet)
            if key not in per or score > per[key][0]:
                per[key] = (score, sheet, {"body": ln["body"], "index": ln["source"]["edge"], "path": ln["occurrence"]}, m)
    pl = [c for c in comps if c.get("parent") == 1]
    best = {}
    for c in pl:
        opts = [per[(c["id"], s)] for s in ("GA 2", "GA 3") if (c["id"], s) in per]
        if opts:
            best[c["id"]] = max(opts, key=lambda o: o[0])
        elif HIDE and (c["id"], "GA 4") in per:
            best[c["id"]] = per[(c["id"], "GA 4")]
    load = lambda s: sum(1 for b in best.values() if b[1] == s)
    for k in sorted([c["id"] for c in pl if (c["id"], "GA 2") in per and (c["id"], "GA 3") in per and best[c["id"]][1] == "GA 3"],
                    key=lambda k: per[(k, "GA 3")][0] - per[(k, "GA 2")][0]):
        if load("GA 2") >= load("GA 3") - 1:
            break
        if per[(k, "GA 2")][0] >= 0.5 * per[(k, "GA 3")][0]:
            best[k] = per[(k, "GA 2")]
    missing = [c["name"] for c in pl if c["id"] not in best]
    R.log("not ballooned (hidden in every GA view):", missing)
    steps = []
    for sheet in ga:
        mine = [(k, v) for k, v in best.items() if v[1] == sheet]
        bmin, bmax = bounds[sheet]
        mid = (bmin[0] + bmax[0]) / 2
        for col, x in (([kv for kv in mine if kv[1][3][0] < mid], bmin[0] - 14), ([kv for kv in mine if kv[1][3][0] >= mid], bmax[0] + 14)):
            col.sort(key=lambda kv: -kv[1][3][1])
            n = len(col)
            if not n:
                continue
            gap = min(9.0, (282 - 80) / max(n - 1, 1))
            ym = sum(kv[1][3][1] for kv in col) / n
            y0 = min(282.0, max(80 + gap * (n - 1), ym + gap * (n - 1) / 2))
            for i, (k, v) in enumerate(col):
                comp = next(c for c in pl if c["id"] == k)
                table = bought_tab if comp["id"] in bought else made_tab
                steps.append({"command": "drawing.balloon.add", "params": {"view": views[sheet], "edge": v[2], "at": [round(x - 105, 2), round(y0 - i * gap - 180, 2)], "parts_list": table}})
    note_sheet = ga[-1]
    lines = []
    if HIDE:
        lines += wrap("VIEW WITH " + ", ".join(HIDE_NAMES).upper() + " TAKEN OFF.")
    if missing:
        lines += wrap("NOT SHOWN (COVERED IN EVERY VIEW): " + ", ".join(missing).upper())
    if lines:
        steps.append({"command": "drawing.note.add", "params": {"anchor": {"sheet": note_sheet}, "at": [20, 100], "cap_mm": 2.2, "content": "\n".join(lines)}})
    res, kept = R.run_dropping(steps, "ga_balloons", [str(s["params"].get("edge", "note"))[:60] for s in steps])
    R.log(f"balloons and note: {len(kept)} of {len(steps)}")
    # order: GA 1-4, the parts list, then the part sheets as they are
    q = R.run([{"command": "drawing.inspect", "params": {}}], "ga_inspect2", save=False)
    shs = q["results"][0]["sheets"]
    first = ["GA 1"] + ga + ["Parts list"]
    ids = {s["name"]: s["id"] for s in shs}
    rest = [s["id"] for s in shs if s["name"] not in first]
    R.run([{"command": "drawing.sheet.reorder", "params": {"sheets": [ids[n] for n in first] + rest}}], "ga_order")
