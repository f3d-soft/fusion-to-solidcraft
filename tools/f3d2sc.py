"""SUPERSEDED: the Fusion to SolidCraft app (src/) replaces this script. It links cadmpeg in
instead of running cadmpeg.exe, and rebuilds native features; this one only imports.
Kept for reference.

f3d2sc - batch-convert Autodesk Fusion .f3d designs and .f3z assemblies to SolidCraft .sc.

For each .f3d:
  1. cadmpeg (frozen copy in bin/) decodes the file and writes a STEP.
  2. solidcraft-cli opens that STEP and saves a .sc (an Import base feature).
  3. Optional extras: a PNG preview, the STEP itself, and a text listing
     of the Fusion timeline (feature order, types and named parameters).

Only cadmpeg's documented `convert` command is relied on. The timeline
listing reads cadmpeg's CADIR JSON defensively: if a future cadmpeg changes
that layout, the listing is skipped with a note and the .sc is still made.

Usage:
  f3d2sc.py INPUT [INPUT ...] [-o OUTDIR] [-r] [--overwrite]
            [--keep-step] [--no-preview] [--no-timeline]
            [--cadmpeg EXE] [--solidcraft-cli EXE]
INPUT is a .f3d or .f3z file or a folder (-r also searches subfolders).
Output goes next to each input unless -o is given.
"""
import argparse
import collections
import csv
import datetime
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_CADMPEG = os.path.join(HERE, "bin", "cadmpeg.exe")
DEFAULT_SC_CLI = r"C:\Program Files\SolidCraft\solidcraft-cli.exe"
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)


def run(cmd, timeout):
    """Run a tool without a console window; return (rc, combined output)."""
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8",
                           errors="replace", timeout=timeout, creationflags=NO_WINDOW)
        return p.returncode, (p.stdout or "") + (p.stderr or "")
    except subprocess.TimeoutExpired:
        return -1, f"timed out after {timeout} s"
    except OSError as e:
        return -1, str(e)


EXTS = (".f3d", ".f3z")


def find_inputs(paths, recurse):
    out = []
    for p in paths:
        if os.path.isdir(p):
            if recurse:
                for root, _, files in os.walk(p):
                    out += [os.path.join(root, f) for f in files if f.lower().endswith(EXTS)]
            else:
                out += [os.path.join(p, f) for f in os.listdir(p) if f.lower().endswith(EXTS)]
        elif p.lower().endswith(EXTS) and os.path.isfile(p):
            out.append(p)
        else:
            print(f"skipped (not a .f3d/.f3z file or folder): {p}")
    return sorted(set(os.path.abspath(x) for x in out))


def name_f3z_parts(src, step):
    """An .f3z's linked parts come out of cadmpeg named by their member file
    (f3d:xref:product-definition#<guid>.f3d); give them their Fusion names."""
    try:
        with zipfile.ZipFile(src) as z:
            d = json.loads(z.read("DesignDescription.json"))
        names = {}
        for g in d["designDescription"]["designGraphs"]:
            for o in g["designObjects"]:
                n = o.get("displayName") or o.get("friendlyName")
                if o.get("relativePath") and n:
                    names[o["relativePath"]] = n
    except (KeyError, ValueError, zipfile.BadZipFile, OSError):
        return 0
    with open(step, encoding="latin-1") as f:
        s = f.read()

    def sub(mo):
        n = names.get(mo.group(1))
        if not n:
            return mo.group(0)
        n = n.encode("ascii", "replace").decode()  # STEP strings are plain ASCII here
        return n.replace("'", "''")

    s, k = re.subn(r"f3d:xref:product-definition#([0-9A-Za-z\-]+\.f3d)", sub, s)
    if k:
        with open(step, "w", encoding="latin-1") as f:
            f.write(s)
    return k


def key_lines(log):
    """The useful lines of a cadmpeg log (drops the long per-record ones)."""
    keep = []
    for line in log.splitlines():
        s = line.strip()
        if s.startswith(("check:", "wrote ", "decode report", "error")):
            keep.append(s)
        elif s.startswith("[warning/geometry]") and "procedural_curve#" not in s:
            keep.append(s)
    return keep


def timeline_text(cadir_path):
    """Feature order, types and named parameters from cadmpeg's CADIR JSON."""
    with open(cadir_path, encoding="utf-8") as f:
        d = json.load(f)
    ds = d["design"]
    feats = {x["id"]: x for x in ds["features"]}
    params = collections.defaultdict(list)
    for p in ds.get("parameters", []):
        try:
            owner = p["owner"]["value"]
        except (KeyError, TypeError):
            continue
        text = None
        try:
            if p["definition"]["kind"] == "expression":
                text = p["definition"]["value"]["value"].get("text")
        except (KeyError, TypeError, AttributeError):
            pass
        if text is None:
            v = p.get("value") or {}
            text = v.get("value") if isinstance(v, dict) else None
        params[owner].append(f"{p.get('name')}={text}")
    lines = []
    for c in ds.get("containers", []):
        members = c.get("value", {}).get("members", [])
        for m in members:
            x = feats.get(m.get("value"))
            if not x:
                continue
            op = x.get("definition", {}).get("operation", {})
            kind = op.get("kind", "")
            fam = op.get("value", {}).get("family", "") if kind == "unresolved" else kind
            extra = ""
            if kind == "thread":
                spec = op.get("value", {}).get("spec", {}).get("standard", {})
                size = spec.get("size", {}).get("value", "")
                extra = f" [{size} {spec.get('class', '')}]".rstrip()
            sup = x.get("suppressed", {}).get("value")
            flag = " (suppressed)" if sup is True else ""
            lines.append(f"{x.get('name', '?'):<20}{fam:<14}{' '.join(params.get(x['id'], []))}{extra}{flag}")
    if not lines:
        return None
    return lines


def convert(src, outdir, a, log_rows):
    name = os.path.splitext(os.path.basename(src))[0]
    dest_dir = outdir or os.path.dirname(src)
    os.makedirs(dest_dir, exist_ok=True)
    sc_path = os.path.join(dest_dir, name + ".sc")
    if os.path.exists(sc_path) and not a.overwrite:
        print(f"  exists, skipped (use --overwrite): {sc_path}")
        log_rows.append([src, "skipped-exists", "", "", ""])
        return True
    t0 = time.time()
    work = tempfile.mkdtemp(prefix="f3d2sc-")
    try:
        step = os.path.join(work, name + ".step")  # its name becomes the component name
        rc, out = run([a.cadmpeg, "convert", src, "-o", step, "--force", "--reject-empty"], a.timeout)
        lines = key_lines(out)
        if rc != 0 or not os.path.exists(step):
            print(f"  cadmpeg failed (rc {rc}):")
            for l in (lines or out.strip().splitlines()[-8:]):
                print("    " + l[:300])
            log_rows.append([src, "failed-cadmpeg", "", "", " | ".join(lines)[:500]])
            return False
        check = next((l for l in lines if l.startswith("check:")), "")
        print(f"  STEP: {check or 'written'}")
        if src.lower().endswith(".f3z"):
            k = name_f3z_parts(src, step)
            if k:
                print(f"  named {k} linked part(s) from the archive")

        rc, out = run([a.sc_cli, "run", "--in", step, "--save", sc_path, "--quiet"], a.timeout)
        if rc != 0 or not os.path.exists(sc_path):
            print(f"  solidcraft-cli failed (rc {rc}):")
            for l in out.strip().splitlines()[-8:]:
                print("    " + l[:300])
            log_rows.append([src, "failed-solidcraft", "", check, out.strip()[-500:]])
            return False

        # measure the saved design
        vol = ""
        rc, out = run([a.sc_cli, "eval", "--in", sc_path], a.timeout)
        try:
            m = json.loads(out[out.index("{"):])
            vol = f"{m['total']['volume_mm3']:.1f}"
            print(f"  .sc: {m.get('body_count', '?')} bodies, {vol} mm3")
        except (ValueError, KeyError, TypeError):
            print("  .sc saved (could not read its measurement)")

        if a.keep_step:
            shutil.copy2(step, os.path.join(dest_dir, name + ".step"))
        if a.preview:
            png = os.path.join(dest_dir, name + ".png")
            rc, _ = run([a.sc_cli, "snapshot", "--in", sc_path, "--out", png, "--view", "iso",
                         "--width", "800", "--height", "600", "--no-grid"], a.timeout)
            if rc != 0:
                print("  (preview failed)")
        note = ""
        if a.timeline:
            cadir = os.path.join(work, name + ".cadir.json")
            rc, _ = run([a.cadmpeg, "convert", src, "-o", cadir, "--full-decode", "--force"], a.timeout)
            try:
                tl = timeline_text(cadir) if rc == 0 else None
            except Exception as e:  # layout changed in a newer cadmpeg
                tl, note = None, f"timeline not read ({type(e).__name__})"
            if tl:
                with open(os.path.join(dest_dir, name + ".timeline.txt"), "w", encoding="utf-8") as f:
                    f.write(f"Fusion timeline of {os.path.basename(src)} (decoded by cadmpeg; "
                            f"order, types and named parameters only)\n\n")
                    f.write("\n".join(tl) + "\n")
                print(f"  timeline: {len(tl)} steps")
            elif not note:
                note = "no timeline decoded"
        if note:
            print("  " + note)
        log_rows.append([src, "ok", vol, check, note])
        print(f"  done in {time.time() - t0:.0f} s -> {sc_path}")
        return True
    finally:
        shutil.rmtree(work, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser(description="Batch-convert Fusion .f3d/.f3z files to SolidCraft .sc")
    ap.add_argument("inputs", nargs="+", help=".f3d files or folders")
    ap.add_argument("-o", "--outdir", help="write all outputs here (default: next to each input)")
    ap.add_argument("-r", "--recurse", action="store_true", help="search folders recursively")
    ap.add_argument("--overwrite", action="store_true", help="replace existing .sc files")
    ap.add_argument("--keep-step", action="store_true", help="also keep the intermediate STEP")
    ap.add_argument("--no-preview", dest="preview", action="store_false", help="no PNG preview")
    ap.add_argument("--no-timeline", dest="timeline", action="store_false", help="no timeline listing")
    ap.add_argument("--cadmpeg", default=DEFAULT_CADMPEG)
    ap.add_argument("--solidcraft-cli", dest="sc_cli", default=DEFAULT_SC_CLI)
    ap.add_argument("--timeout", type=int, default=900, help="seconds per tool run (default 900)")
    a = ap.parse_args()

    for exe in (a.cadmpeg, a.sc_cli):
        if not os.path.isfile(exe):
            sys.exit(f"not found: {exe}")
    files = find_inputs(a.inputs, a.recurse)
    if not files:
        sys.exit("no .f3d files found")
    print(f"{len(files)} file(s) to convert")
    rows, ok = [], 0
    for i, f in enumerate(files, 1):
        print(f"[{i}/{len(files)}] {f}")
        ok += convert(f, a.outdir, a, rows)
    log_dir = a.outdir or os.path.dirname(files[0])
    log = os.path.join(log_dir, f"f3d2sc-log-{datetime.datetime.now():%Y%m%d-%H%M%S}.csv")
    with open(log, "w", newline="", encoding="utf-8") as fh:
        w = csv.writer(fh)
        w.writerow(["file", "result", "volume_mm3", "step_check", "notes"])
        w.writerows(rows)
    print(f"\n{ok} of {len(files)} converted. Log: {log}")
    return 0 if ok == len(files) else 1


if __name__ == "__main__":
    sys.exit(main())
