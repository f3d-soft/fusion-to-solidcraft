# Drawings of a converted design

`make_drawings.py` makes a fully dimensioned A4 drawing set of a design Fusion to SolidCraft
converted: general-arrangement sheets with every part ballooned, a parts list, and a sheet
for each made part with every hole, face level, diameter and radius dimensioned.

    python tools\drawings\make_drawings.py "D:\...\my engine.sc" --prefix ME --purchased "^\d+BA (x|Nut|Washer)\b"

Beside the design it writes `<name> - drawings.sc` (the design with the drawing in it) and
`<name> - drawings.pdf`, and leaves the design itself as it was. `--help` lists the options;
`examples\westinghouse\make.cmd` is the Westinghouse twin's set.

It takes 10 to 20 minutes for a 50-part engine. It needs solidcraft-cli (from
`C:\Program Files\SolidCraft`, or `SOLIDCRAFT_CLI`) and Python 3.

## Building at another scale

    python tools\drawings\make_drawings.py "D:\...\my engine.sc" --scale 1.6 --retap UN --title "My engine 1.6:1" ...

`--scale K` draws the design scaled by K: `scale.py` scales every body in its component and every
placement's position, checks each body's box against the original's times K, and the drawing is
made from that copy (the design itself isn't changed). Hole sizes, lengths and the edge-break note
all scale; the GA sheets drop to a smaller standard scale to fit.

`--retap UN` (with `--scale`) calls each BA tapped hole out as the Unified thread nearest the scaled
BA thread: the common size nearest its scaled major diameter, then whichever of UNC and UNF has the
pitch nearest its scaled pitch, with that thread's own tapping drill. Parts whose names carry a BA
size (bought screws, nuts, washers; "Oil Pot (7BA)") are renamed to match; their descriptions come
from `--descriptions` as usual (`examples\westinghouse\descriptions-1.6-un.json`). External threads
aren't recognised: a threaded end is drawn at its scaled diameter, not the new thread's major.

`--retap METRIC` does the same with metric coarse threads: the largest common size (M2, M3, M4,
M5, ...) no more than 0.1 mm over the scaled BA major, so the screw still passes the scaled
clearance holes; the tapping drill is given in mm (`examples\westinghouse\make-1.6-metric.cmd`).

A hole a bought screw passes through with room to spare is a clearance hole, whatever its size:
it gets no tap callout even when its diameter is a tapping drill's.

`python scale.py IN.sc OUT.sc K` scales a design on its own.

## What each part's sheet carries

- views: front (looking along its holes, or for a turned part with its axis across the sheet),
  the top view where something is dimensioned there, the right view, an isometric
- holes: each size once, with its count, THRU or depth, its counterbore, and the tap size
  where the drill is a tapping drill of the chosen standard (`--taps BA|UNC|UNF|METRIC|none`)
- ordinate dimensions from the part's datum faces: every hole, boss and arc centre and every
  flat face's level along each axis, and both ends of a tapered edge
- turned parts: every outside diameter and every shoulder along the axis; hexes and squares
  as "HEX ... ACROSS FLATS"; flats and notches round the axis by note
- arcs' radii; chamfers and rounds by note; cross holes through round parts by note, with
  their centres from the datums
- a general note: units, datums, the edge breaks, the overall size, and lines given with
  `--part-notes`

Then a clean-up pass moves any callout or note that overlaps a view, another text or the
title block to the nearest clear place.

## How it works

| file | |
|---|---|
| `prepare.py` | moves each rebuilt body into its component, numbers the parts, reads every part's faces and edges |
| `dims.py` | plans each part's views and dimensions from its faces and edges (`python dims.py WORK WH-01` prints a plan) |
| `sheets.py` | adds the part sheets, views, dimensions and notes, then the clean-up |
| `ga.py` | the GA sheets, balloons and parts list |
| `scale.py` | a scaled copy of a design (`--scale`) |
| `common.py` | runs steps on the design with solidcraft-cli |

Everything is done through `solidcraft-cli run`, one batch of steps per run; a step SolidCraft
refuses is logged (`drawing.log` in the work folder) and left out, and the rest go in.

## Known limits

- Round-bottomed grooves (a piston's ring grooves) get their radius but not their depth.
- Some SolidCraft drawing commands this would use aren't there yet (individual placement of
  ordinate numbers, among others), so a few crowded views stay crowded.
