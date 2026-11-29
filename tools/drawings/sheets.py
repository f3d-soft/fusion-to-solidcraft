"""The part sheets: one per made part, fully dimensioned (the dimensions dims.py plans).

  1. a sheet and the front view of each part
  2. its top and right views lined up with it, and an isometric where there is room
  3. every dimension and note dims.py plans (a step SolidCraft refuses is logged and dropped;
     an ordinate one of whose targets it refuses keeps the rest)
  4. clean-up: any callout or note whose text overlaps a view, another text or the title
     block is moved to the nearest clear place (its leader follows)
The design is saved after each run that goes through.
"""
import json, math, os, re, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common as C
import dims as D

run, log = C.run, C.log
SHEET_BOX = (12, 12, 285, 198)          # drawing space
TITLE = (105, 8, 289, 61)               # the compact title block, with a margin
GENERAL = (14, 14, 104, 56)             # where the general note goes
GENERAL_MAX = 12                        # lines that fit there (3.2 mm each, from 58 mm down); more go top left
GENERAL_USED = []
WORK = None


def run_dropping(steps, tag, labels):
    steps, labels = list(steps), list(labels)
    while steps:
        res = run(steps, tag)
        e = res.get("error")
        if not e:
            return res, labels
        i = e.get("step")
        if not isinstance(i, int) or i < 0 or i >= len(steps):
            log("  cannot place:", e)
            return res, []
        log(f"  DROPPED {labels[i]}: {str(e.get('error'))[:220]}")
        st = steps[i]
        kind = st["params"].get("kind", {}) if st["command"] == "drawing.dimension.add" else {}
        if "ordinate" in kind and len(kind["ordinate"]["targets"]) > 1 and not labels[i].endswith("(retry)"):
            good = good_targets(st)
            if good:
                st2 = json.loads(json.dumps(st))
                st2["params"]["kind"]["ordinate"]["targets"] = good
                steps[i] = st2
                labels[i] = labels[i] + " (retry)"
                log(f"    kept {len(good)} of {len(kind['ordinate']['targets'])} targets")
                continue
        del steps[i]
        del labels[i]
    return {"results": []}, []


def choose_sides(parts):
    """Each ordinate: of its two ways of picking corners, the one whose numbers land clear."""
    steps, who = [], []
    for p in parts:
        lines = len(GENERAL_USED) + sum(1 for _ in p.notes.get("sheet", [])) * 2
        gh = lines * 3.2
        p.general_box = (GENERAL[0], 58 - gh, GENERAL[0] + 92, 58) if lines <= GENERAL_MAX else (GENERAL[0], 195 - gh, GENERAL[0] + 120, 195)
        for vname, ds in p.dims.items():
            for d in ds:
                for k, var in enumerate(d.get("_variants", [])):
                    steps.append({"command": "drawing.dimension.add", "params": {"view": p.view[vname], "kind": d["kind"], "offset_mm": var, "decimals": 3, "dry_run": True}})
                    who.append((p, vname, d, k))
    if not steps:
        return
    while True:
        res = run(steps, "sides", save=False)
        e = res.get("error")
        if not e:
            break
        i = e.get("step")
        if not isinstance(i, int) or i < 0 or i >= len(steps):
            log("  side check failed; keeping the first choice")
            return
        del steps[i]
        del who[i]
    boxes = {}
    for (p, vname, d, k), r in zip(who, res["results"]):
        out = []
        for tb in r.get("layout", {}).get("text_boxes") or []:
            xs, ys = [q[0] for q in tb], [q[1] for q in tb]
            out.append((min(xs), min(ys), max(xs), max(ys)))
        boxes[(id(d), k)] = out
    # front's first, then the others', each clear of the views, the notes and those chosen before
    for p in parts:
        chosen = []
        for vname in ("front", "right", "top"):
            for d in p.dims.get(vname, []):
                if not d.get("_variants"):
                    continue
                obstacles = [TITLE, p.general_box] + list(p.bound.values()) + chosen
                def bad(k):
                    bs = boxes.get((id(d), k))
                    if bs is None:
                        return 99
                    n = 0
                    for box in bs:
                        if not (SHEET_BOX[0] <= box[0] and box[2] <= SHEET_BOX[2] and SHEET_BOX[1] <= box[1] and box[3] <= SHEET_BOX[3]):
                            n += 3
                        n += sum(1 for o in obstacles if boxes_overlap(box, o, 0.5))
                    # a set split between the view's ends: its numbers on its own end (which
                    # side is read from the layout, not assumed from offset_mm's sign)
                    vb = p.bound.get(vname)
                    if d.get("_prefer") and bs and vb:
                        i = 0 if d["kind"]["ordinate"]["direction"] == "vertical" else 1
                        mid = (vb[i] + vb[i + 2]) / 2
                        at = sum((b[i] + b[i + 2]) / 2 for b in bs) / len(bs)
                        if (at > mid) != (d["_prefer"] == "high"):
                            n += 0.5  # only a tie-break: never over a clear place
                    return n
                k = min(range(len(d["_variants"])), key=bad)
                d["offset_mm"] = d["_variants"][k]
                chosen += boxes.get((id(d), k), [])


def good_targets(st):
    """The targets of an ordinate SolidCraft takes, tried one at a time (dry runs)."""
    tg = st["params"]["kind"]["ordinate"]["targets"]
    trial = []
    for k, t in enumerate(tg):
        s = json.loads(json.dumps(st))
        s["params"]["kind"]["ordinate"]["targets"] = [t]
        s["params"]["dry_run"] = True
        trial.append((k, s))
    while trial:
        res = run([s for _, s in trial], "targets", save=False)
        e = res.get("error")
        if not e:
            return [tg[k] for k, _ in trial]
        i = e.get("step")
        if not isinstance(i, int) or i < 0 or i >= len(trial):
            return []
        del trial[i]
    return []


def boxes_overlap(a, b, pad=1.5):
    return a[0] < b[2] + pad and b[0] < a[2] + pad and a[1] < b[3] + pad and b[1] < a[3] + pad


def text_box(layout):
    bs = layout.get("text_boxes") or []
    if not bs:
        return None
    xs = [p[0] for b in bs for p in b]
    ys = [p[1] for b in bs for p in b]
    return (min(xs), min(ys), max(xs), max(ys))


def line_boxes(layout):
    out = []
    for key in ("extension_lines", "dimension_lines"):
        for seg in layout.get(key) or []:
            (x0, y0), (x1, y1) = seg[0], seg[-1]
            out.append((min(x0, x1), min(y0, y1), max(x0, x1), max(y0, y1)))
    return out


def declutter(parts):
    """Move callouts and notes whose text overlaps something, to the nearest clear place."""
    for rnd in range(3):
        steps = []
        for p in parts:
            for v in p.view.values():
                steps.append({"command": "drawing.view.inspect", "params": {"view": v}})
        res = run(steps, f"inspect{rnd}", save=False)
        k = 0
        dim_ids = {}
        for p in parts:
            for vn, v in p.view.items():
                r = res["results"][k]
                k += 1
                p.bound[vn] = (r["boundary_mm"]["min"][0], r["boundary_mm"]["min"][1], r["boundary_mm"]["max"][0], r["boundary_mm"]["max"][1])
                for d in r.get("dimensions", []):
                    dim_ids[d] = (p, vn)
        steps = [{"command": "drawing.dimension.inspect", "params": {"dimension": d}} for d in dim_ids]
        steps += [{"command": "drawing.scene", "params": {"sheet": p.sheet}} for p in parts]
        # a note's text box: the scene's bounds take in its leader and note.inspect gives no
        # layout, but it does give the text's exact span when the text is off the paper, so
        # each note is moved 1000 mm up (in this unsaved run) and its span read back
        note_list = [(p, n, vn) for p in parts for n, vn in p.note_ids]
        steps += [{"command": "drawing.note.inspect", "params": {"note": n}} for _, n, _ in note_list]
        res = run(steps, f"inspectd{rnd}", save=False)
        rs = res["results"]
        recs = rs[len(dim_ids) + len(parts):]
        probe = []
        for (p, n, vn), r in zip(note_list, recs):
            at = (r.get("record") or {}).get("at")
            if at:
                probe += [{"command": "drawing.note.edit", "params": {"note": n, "set": {"at": [at[0], at[1] + 1000]}}},
                          {"command": "drawing.note.inspect", "params": {"note": n}}]
        ntext, nat = {}, {}
        if probe:
            pr = run(probe, f"notebox{rnd}", save=False).get("results") or []
            for st, r in zip(probe[1::2], pr[1::2]):
                for w in (r or {}).get("warnings", []):
                    m = re.search(r"spans ([-\d.]+) to ([-\d.]+) mm across and ([-\d.]+) to ([-\d.]+) mm up", w)
                    if m:
                        x0, x1, y0, y1 = map(float, m.groups())
                        n = st["params"]["note"]
                        ntext[n] = (x0, y0 - 1000, x1, y1 - 1000)
                        nat[n] = [q["params"]["set"]["at"] for q in probe[0::2] if q["params"]["note"] == n][0]
        lay = {}
        for d, r in zip(dim_ids, rs[:len(dim_ids)]):
            lay[d] = r
        nlay = {}
        for p, sc in zip(parts, rs[len(dim_ids):]):
            p.notes_all = []
            for o in sc.get("objects", []):
                if o.get("kind") == "note":
                    b = o["bounds_mm"]
                    nlay[o["object"]] = {"bounds_mm": b}
                    p.notes_all.append((o["object"], (b["min"][0], b["min"][1], b["max"][0], b["max"][1])))
        edits = []
        for p in parts:
            fixed, movable = [TITLE], []
            fixed += list(p.bound.values())
            for d, (pp, vn) in dim_ids.items():
                if pp is not p:
                    continue
                r = lay[d]
                tb = text_box(r.get("layout", {}))
                kind = list(r["record"]["kind"].keys())[0]
                if tb is None:
                    continue
                if kind in ("radial", "cylinder"):
                    movable.append(("dim", d, tb, vn))
                else:
                    fixed.append(tb)
                    fixed += [b for b in line_boxes(r.get("layout", {})) if (b[2] - b[0]) < 0.5 or (b[3] - b[1]) < 0.5]
            ids = {n for n, _ in p.note_ids}
            fixed += [box for n, box in getattr(p, "notes_all", []) if n not in ids]  # the general note
            for n, mv in p.note_ids:
                r = nlay.get(n, {})
                tb = text_box(r.get("layout", {})) if r.get("layout") else ntext.get(n)
                if tb is None and r.get("bounds_mm"):
                    tb = (r["bounds_mm"]["min"][0], r["bounds_mm"]["min"][1], r["bounds_mm"]["max"][0], r["bounds_mm"]["max"][1])
                if tb is None:
                    continue
                if mv:
                    movable.append(("note", n, tb, mv))
                else:
                    fixed.append(tb)
            placed = []
            for kind, ident, tb, extra in movable:
                w, h = tb[2] - tb[0], tb[3] - tb[1]
                cx, cy = (tb[0] + tb[2]) / 2, (tb[1] + tb[3]) / 2
                others = fixed + placed
                inside = SHEET_BOX[0] <= tb[0] and tb[2] <= SHEET_BOX[2] and SHEET_BOX[1] <= tb[1] and tb[3] <= SHEET_BOX[3]
                if inside and not any(boxes_overlap(tb, o) for o in others):
                    placed.append(tb)
                    continue
                best = None
                for rad in range(4, 120, 3):
                    for j in range(32):
                        a = 2 * math.pi * j / 32
                        x, y = cx + rad * math.cos(a), cy + rad * math.sin(a)
                        b = (x - w / 2, y - h / 2, x + w / 2, y + h / 2)
                        if not (SHEET_BOX[0] <= b[0] and b[2] <= SHEET_BOX[2] and SHEET_BOX[1] <= b[1] and b[3] <= SHEET_BOX[3]):
                            continue
                        if any(boxes_overlap(b, o) for o in others):
                            continue
                        best = (x, y, b)
                        break
                    if best:
                        break
                if not best:
                    log(f"  {p.info['pn']}: no clear place for {kind} {ident}")
                    placed.append(tb)
                    continue
                x, y, b = best
                placed.append(b)
                if kind == "dim":
                    edits.append({"command": "drawing.dimension.edit", "params": {"dimension": ident, "set": {"text_to_mm": [round(x, 2), round(y, 2)]}}})
                else:
                    # a note's place: from the sheet's corner (on a sheet) or its view's centre; its text starts there
                    if ident in nat:
                        # the text box measured against its place: move the place by as much as the box
                        tb0, at = ntext[ident], nat[ident]
                        dx, dy = x - (tb0[0] + tb0[2]) / 2, y - (tb0[1] + tb0[3]) / 2
                        edits.append({"command": "drawing.note.edit", "params": {"note": ident, "set": {"at": [round(at[0] + dx, 2), round(at[1] - 1000 + dy, 2)]}}})
                        continue
                    vb = p.bound.get(extra) if isinstance(extra, str) else None
                    ox, oy = ((vb[0] + vb[2]) / 2, (vb[1] + vb[3]) / 2) if vb else (0, 0)
                    edits.append({"command": "drawing.note.edit", "params": {"note": ident, "set": {"at": [round(x - w / 2 - ox, 2), round(y - oy, 2)]}}})
        if not edits:
            return
        run_dropping(edits, f"declutter{rnd}", [str(e["params"]) [:80] for e in edits])


def build(work, only=None, general_lines=None):
    """Every made part's sheet (or those named). `general`: the general note's lines."""
    global WORK, GENERAL_USED
    WORK = work
    GENERAL_USED = list(GENERAL_LINES if general_lines is None else general_lines)
    parts = D.load(work, only or None)
    q = run([{"command": "drawing.inspect", "params": {}}], "inspect", save=False)
    src = q["results"][0]["sources"][0]["id"]
    for p in parts:
        p.plan()
        p.sheet = f'{p.info["pn"]} {p.info["name"]}'
        p.bound = {}
    # 1. sheets and front views
    steps = []
    for p in parts:
        steps.append({"command": "drawing.sheet.add", "params": {"name": p.sheet, "size": {"standard": "a4"}, "orientation": "landscape", "title_block": "compact",
                      "documents": {"source": src, "component": p.info["comp"]}, "title_block_overrides": {"identification_number": p.info["pn"]}}})
        steps.append({"command": "drawing.view.base", "params": {"sheet": p.sheet, "view": {"direction": D.r5(p.d), "up": D.r5(p.u)}, "scale": p.scale[1],
                      "position_mm": [round(x, 2) for x in p.front_at], "source": {"occurrences": [p.path]}}})
    res = run(steps, "views1")
    if "error" in res:
        raise RuntimeError(f"part views: {res['error']}")
    for k, p in enumerate(parts):
        r = res["results"][2 * k + 1]
        p.view = {"front": r["view"]}
        b = r["boundary_mm"]
        p.bound = {"front": (b["min"][0], b["min"][1], b["max"][0], b["max"][1])}
    # 2. top and right lined up with it; an isometric where there is room
    steps, what = [], []
    for p in parts:
        if p.top_y is not None:
            steps.append({"command": "drawing.view.projected", "params": {"parent": p.view["front"], "side": "above", "place": {"aligned": round(p.top_y, 2)}}})
            what.append((p, "top"))
        steps.append({"command": "drawing.view.projected", "params": {"parent": p.view["front"], "side": "right", "place": {"aligned": round(p.right_x, 2)}}})
        what.append((p, "right"))
        if p.iso_at:
            steps.append({"command": "drawing.view.base", "params": {"sheet": p.sheet, "view": {"direction": D.r5(p.iso), "up": D.r5(p.u)}, "scale": p.iso_at[1],
                          "position_mm": [round(x, 2) for x in p.iso_at[0]], "source": {"occurrences": [p.path]}}})
            what.append((p, "iso"))
    res = run(steps, "views2")
    if "error" in res:
        raise RuntimeError(f"projected views: {res['error']}")
    for (p, vn), r in zip(what, res["results"]):
        p.view[vn] = r["view"]
        b = r["boundary_mm"]
        p.bound[vn] = (b["min"][0], b["min"][1], b["max"][0], b["max"][1])
    choose_sides(parts)
    # 3. dimensions and notes
    steps, labels, owners = [], [], []
    for p in parts:
        p.note_ids = []
        for vname, ds in p.dims.items():
            for d in ds:
                prm = {k: v for k, v in d.items() if not k.startswith("_")}
                prm["view"] = p.view[vname]
                steps.append({"command": "drawing.dimension.add", "params": prm})
                labels.append(f'{p.info["pn"]} {vname} {d["_what"]}')
                owners.append(None)
        for txt, e, want in p.notes.get("chamfer", []):
            for vn in ((want,) if want else [v for v in ("front", "top", "right") if v in p.view]):
                ed = D.unit(D.sub(e["end"], e["start"])) if not e["closed"] else None
                if ed is None or not D.par(ed, p.views()[vn][0]):
                    break
            steps.append({"command": "drawing.note.add", "params": {"anchor": {"edge": {"view": p.view[vn], "edge": {"point": D.r5(e["mid"]), "path": p.path}}},
                          "at": [0, -30], "content": txt, "cap_mm": 2.5}})
            labels.append(f'{p.info["pn"]} note {txt}')
            owners.append((p, vn))
        general = list(GENERAL_LINES if general_lines is None else general_lines)
        for line in p.notes.get("sheet", []):
            cur = ""
            for w in line.split():
                if cur and len(cur) + len(w) + 1 > 62:
                    general.append(cur)
                    cur = "   " + w
                else:
                    cur = f"{cur} {w}" if cur else w
            general.append(cur)
        # short: bottom left; long: top left
        h = len(general) * 3.2
        at = [GENERAL[0], 58 - h / 2] if len(general) <= GENERAL_MAX else [GENERAL[0], 195 - h / 2]
        steps.append({"command": "drawing.note.add", "params": {"anchor": {"sheet": p.sheet}, "at": at, "content": "\n".join(general), "cap_mm": 2.0}})
        labels.append(f'{p.info["pn"]} general note')
        owners.append(None)
    # labels unique, so a dropped step can't be taken for a kept one of the same name
    labels = [f"{l} [{i}]" for i, l in enumerate(labels)]
    res, kept = run_dropping(steps, "dims", labels)
    log(f"placed {len(kept)} of {len(labels)} dimensions and notes")
    # the notes' ids, for the clean-up (the general note stays put)
    own = dict(zip(labels, owners))
    for l, r in zip(kept, res["results"]):
        o = own.get(l.removesuffix(" (retry)"))
        if o is not None and "note" in r:
            p, vn = o
            p.note_ids.append((r["note"], vn))
    declutter(parts)
    json.dump({p.info["pn"]: {"sheet": p.sheet, "views": p.view} for p in parts}, open(os.path.join(WORK, "sheets.json"), "w"), indent=1)
    return parts


GENERAL_LINES = ["UNLESS NOTED:", "DIMENSIONS IN INCHES. ORDINATES FROM THE 0 DATUMS.", "BREAK SHARP EDGES 0.005."]
