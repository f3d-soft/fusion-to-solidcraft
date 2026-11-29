"""Make a fully dimensioned drawing set of a converted design.

usage:
  python make_drawings.py DESIGN.sc [--out DIR] [--name TITLE] [--prefix PN] [--purchased REGEX]
                          [--descriptions FILE.json] [--part-notes FILE.json] [--hide NAME ...]
                          [--units in|mm] [--taps BA|UNC|UNF|METRIC|none] [--only PN ...] [--work DIR]
                          [--scale K [--retap UN]]

DESIGN.sc is a design Fusion to SolidCraft wrote (an assembly of parts, some rebuilt natively).
The result, beside it (or in --out): "<name> - drawings.sc" (the design with the drawing in it)
and "<name> - drawings.pdf". The design itself isn't changed.

  --name          the drawing's title (default: the design's file name)
  --prefix        part numbers PREFIX-01, -02 ... for the made parts (default PN)
  --purchased     a pattern (regular expression) matching the names of bought parts: they go in
                  the purchased list, not numbered and not drawn (e.g. "^\\d+BA (x|Nut|Washer)\\b")
  --descriptions  {part name: description} for the purchased parts
  --part-notes    {part name: [note line, ...]} added to that part's general note
  --hide          parts to take off for an extra GA view of the inside (GA 4)
  --units         the drawing's unit (default in)
  --taps          name tapped holes by this standard's tapping drills (default BA)
  --only          draw only these part numbers' sheets (a quick try; no GA)
  --work          the work folder (default: "<name> drawings work" beside the output)
  --title         the drawing's title, if shorter than --name is wanted in the title blocks
  --scale         draw the design scaled by K (e.g. 1.6): every part and placement is scaled first;
                  the GA sheets' scales drop to match (1:1 and 1:2 become 1:2 and 1:5 at 1.6)
  --retap UN|METRIC  with --scale: call each BA tapped hole out as the Unified (UNC or UNF) or
                  metric coarse thread that replaces the scaled BA thread, with its own tapping
                  drill, and rename the parts whose names carry a BA size to match. UN: the
                  common size nearest the scaled major, then UNC or UNF by pitch. METRIC: the
                  largest common size (M2, M3, M4, M5, ...) no more than 0.1 mm over the scaled
                  major, so it passes the scaled clearance holes

Needs solidcraft-cli (C:\\Program Files\\SolidCraft, or SOLIDCRAFT_CLI) and Python 3.
"""
import argparse, json, os, shutil, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common as C
import dims as D
import prepare as PR
import sheets as SH
import ga as GA
import scale as SC


def main():
    ap = argparse.ArgumentParser(description="Fully dimensioned drawings of a converted design")
    ap.add_argument("design")
    ap.add_argument("--out")
    ap.add_argument("--name")
    ap.add_argument("--prefix", default="PN")
    ap.add_argument("--purchased")
    ap.add_argument("--descriptions")
    ap.add_argument("--part-notes")
    ap.add_argument("--hide", nargs="*", default=[])
    ap.add_argument("--units", choices=["in", "mm"], default="in")
    ap.add_argument("--taps", default="BA")
    ap.add_argument("--only", nargs="*")
    ap.add_argument("--work")
    ap.add_argument("--scale", type=float)
    ap.add_argument("--title")
    ap.add_argument("--retap", choices=["UN", "METRIC"])
    a = ap.parse_args()

    design = os.path.abspath(a.design)
    name = a.name or os.path.splitext(os.path.basename(design))[0]
    out = os.path.abspath(a.out or os.path.dirname(design))
    work = os.path.abspath(a.work or os.path.join(out, f"{name} drawings work"))
    os.makedirs(out, exist_ok=True)
    os.makedirs(work, exist_ok=True)
    t0 = time.time()
    k = a.scale or 1.0
    if a.scale:
        print(f"scaling {design} by {k}")
        scaled = os.path.join(work, "scaled.sc")
        if not SC.scale_design(design, scaled, k, work):
            raise RuntimeError("the scaled design doesn't match the original times the scale")
        design = scaled
    print(f"preparing {design} in {work}")
    wd, info = PR.prepare(design, work, a.prefix, a.purchased, a.descriptions)
    if a.retap:
        D.configure(a.units, a.taps, None, k, a.retap)
        PR.rename_threads(wd, work, {ba: un for ba, (un, _) in D.RETAP.items()})

    # the drawing
    mk = C.cli([{"command": "drawing.create", "params": {"name": a.title or name, "template": "iso-a4-assembly", "units": a.units, "projection": "third",
                                                          "first_sheet_name": "GA 1", "first_sheet_paper": {"size": {"standard": "a4"}, "orientation": "landscape"}}}],
               os.path.join(work, "mk.out.json"), wd, save=wd)
    drawing = mk[0]["id"]
    C.setup(wd, drawing, os.path.join(work, "drawing.log"))

    unit_word = "INCHES" if a.units == "in" else "MILLIMETRES"
    brk = f"{0.005 * k:.3f}" if a.units == "in" else f"{0.1 * k:.2g}"
    general = ["UNLESS NOTED:", f"DIMENSIONS IN {unit_word}. ORDINATES FROM THE 0 DATUMS.", f"BREAK SHARP EDGES {brk}."]
    if a.scale:
        general.append(f"SCALED {k:g}:1 FROM THE ORIGINAL DESIGN.")
    if a.retap:
        general.append("TAPPED HOLES UNC/UNF, STANDARD TAPPING DRILLS." if a.retap == "UN" else "TAPPED HOLES METRIC COARSE, STANDARD TAPPING DRILLS.")
    elif a.taps and a.taps.lower() != "none":
        general.append(f"{a.taps.upper()} TAP SIZES FROM THE TAPPING DRILL IN THE MODEL.")
    D.configure(a.units, a.taps, json.load(open(a.part_notes, encoding="utf-8")) if a.part_notes else None, k, a.retap)

    print(f"part sheets ({len(info) if not a.only else len(a.only)} parts)")
    SH.build(work, a.only, general)
    if not a.only:
        print("general arrangement and parts list")
        # the GA views at the largest standard scales that keep them as big as at full size or smaller
        iso = [(1, "1:1"), (0.5, "1:2"), (0.2, "1:5"), (0.1, "1:10")]
        ga = next(t for s_, t in iso if s_ * k <= 1.0 + 1e-9)
        ov = next(t for s_, t in iso if s_ * k <= 0.5 + 1e-9)
        GA.make_ga(work, a.title or name, a.prefix, a.hide, ga, ov)

    # the files
    res = C.run([{"command": "drawing.export", "params": {"format": "pdf", "path": os.path.join(work, "drawings.pdf")}}], "pdf", save=False)
    if "error" in res:
        raise RuntimeError(f"PDF: {res['error']}")
    sc_out = os.path.join(out, f"{name} - drawings.sc")
    pdf_out = os.path.join(out, f"{name} - drawings.pdf")
    shutil.copyfile(wd, sc_out)
    shutil.copyfile(os.path.join(work, "drawings.pdf"), pdf_out)
    print(f"done in {time.time() - t0:.0f} s:\n  {sc_out}\n  {pdf_out}\n  log: {os.path.join(work, 'drawing.log')}")


if __name__ == "__main__":
    main()
