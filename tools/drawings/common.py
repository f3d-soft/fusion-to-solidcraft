"""Running steps on a drawing with solidcraft-cli: one run per call, its results back.

setup() names the design, the drawing and the log; run() opens the drawing, runs the steps
(saving the design when they all go through) and gives the results; run_dropping() goes
again without each step SolidCraft refuses, logging it.
"""
import json, os, subprocess, time

CLI = os.environ.get("SOLIDCRAFT_CLI", r"C:\Program Files\SolidCraft\solidcraft-cli.exe")
DESIGN = DRAWING = WORK = None
LOG = None


def setup(design, drawing, logpath):
    global DESIGN, DRAWING, WORK, LOG
    DESIGN, DRAWING, WORK = design, drawing, os.path.dirname(design)
    LOG = open(logpath, "a", encoding="utf-8")


def cli(steps, out_json, design, save=None):
    """Run steps on a design (no drawing opened); the results, or {error, results}."""
    sp = out_json[:-5] + ".steps.json"
    json.dump({"commands": steps}, open(sp, "w"))
    args = [CLI, "run", sp, "--in", design, "--results", "--json-out", out_json, "--quiet"]
    if save:
        args[5:5] = ["--save", save]
    if os.path.exists(out_json):
        os.remove(out_json)
    r = subprocess.run(args, capture_output=True, text=True, creationflags=0x08000000)
    if not os.path.exists(out_json):
        raise RuntimeError(f"solidcraft-cli: {r.stderr[-400:]}")
    res = json.load(open(out_json, encoding="utf-8"))
    if isinstance(res, dict) and res.get("error"):
        raise RuntimeError(f"solidcraft-cli: {res['error']}")
    return res


def log(*a):
    print(*a, file=LOG, flush=True)
    print(*a, flush=True)


def run(steps, tag, save=True):
    sp, rp = os.path.join(WORK, f"s_{tag}.json"), os.path.join(WORK, f"r_{tag}.json")
    json.dump({"commands": [{"command": "drawing.open", "params": {"drawing": DRAWING}}] + steps}, open(sp, "w"))
    if os.path.exists(rp):
        os.remove(rp)
    args = [CLI, "run", sp, "--in", DESIGN, "--results", "--json-out", rp, "--quiet"]
    if save:
        args[5:5] = ["--save", DESIGN]
    t = time.time()
    r = subprocess.run(args, capture_output=True, text=True, creationflags=0x08000000)
    res = json.load(open(rp, encoding="utf-8")) if os.path.exists(rp) else {"error": {"error": r.stderr[-400:] or "no results"}}
    if isinstance(res, list):
        res = {"results": res}
    if isinstance(res.get("results"), list):
        res["results"] = res["results"][1:]
    e = res.get("error")
    if isinstance(e, dict) and isinstance(e.get("step"), int):
        e["step"] -= 2
    log(f"  run {tag}: {len(steps)} steps, {time.time() - t:.0f} s, {'ok' if 'error' not in res else 'error at ' + str(e.get('step')) + ': ' + str(e.get('error'))[:200]}")
    return res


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
        del steps[i]
        del labels[i]
    return {"results": []}, []
