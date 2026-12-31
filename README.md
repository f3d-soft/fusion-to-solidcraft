# Fusion to SolidCraft (f3dconvert)

A Windows app that turns Autodesk Fusion designs (`.f3d`) and assemblies (`.f3z`) into
SolidCraft designs (`.sc`), many at a time, and wherever it can, rebuilds each part from
SolidCraft's own features so the result can be edited, not just looked at. It also takes
STEP files (`.step`, `.stp`) and Alibre Design parts (`.ad_prt`).

It is built for the kind of parts model engineers make: blocks and plates machined from
stock, parts turned on a lathe, links and levers, nuts, bolts and studs, with their drilled,
tapped and counterbored holes, pockets and slots.

## What it does

- **Converts in batches.** Add files or whole folders (or drop them on the window), press
  Convert. Each file gets a `.sc`, and optionally a preview picture, a STEP and a listing of
  its Fusion timeline. A CSV log records every run.
- **Shows each part before you convert it.** *View part* (or Space on a row) opens a card
  with Fusion's own picture of the design, where the file has one, and a 3D view drawn from
  the file that you can turn (drag), move (Shift-drag) and zoom (wheel), with the body count
  and overall size. With *Show added files* on, the card comes up by itself for the files
  you just picked with *Add files*, so a wrong pick can be taken off the list there.
- **Has its own help.** *? Help* (or F1) explains every part of the window, the results,
  the fastener maker, the keys and the command line.
- **Rebuilds parts as native SolidCraft features.** A plain import gives a solid you can
  measure, export and print but not cut, join or change (SolidCraft's kernel refuses most
  imported Fusion geometry for booleans). With *Rebuild as native SolidCraft features* on,
  f3d2sc recognises each body's stock (a block at any angle, a turned profile, stacked plate
  sections, a hex or square for fasteners) and its features (holes at any angle with their
  counterbores, tapped holes, threads, pockets, slots, bosses, flats, chamfers and fillets)
  and builds the body again from those.
- **Replays Fusion's timeline.** A one-body Fusion design is first rebuilt the way Fusion
  built it, step by step from its own timeline: its sketches on their planes (and 3D sketches
  drawn on a plane), extrudes (one
  way or symmetric, drafted, or starting or ending on another face; new body, cut, join or
  intersect, through all or two ways, picking each sketch region as Fusion did, or as the finished part shows where its file
  doesn't say or says wrongly), revolves,
  fillets and chamfers on the same edges, shells, offset faces, mirrors, circular patterns,
  straight-line patterns of features or of a body, drilled holes,
  bodies combined, moved, scaled or split by a plane, deleted faces, sweeps along a sketched path, lofts between sketch outlines or flat
  faces, threads and text. Steps on one body among several are followed too, such as a wheel split
  into halves. The result is checked like any rebuild; a design with a step the
  replay can't make yet (3D sketches that leave their plane, sweeps of part of a path or along rails, lofts along rails or to a point, and others), or whose replay doesn't check, is
  recognised from its shape as before. A part that would otherwise come in imported keeps Fusion's first
  steps as features: the rest of the shape is added as fixed pieces, or imported after them.
- **Mirrored pairs come out as one half.** A Fusion part kept as a body and its mirror
  image (casting-pattern halves, left- and right-hand print pairs) is converted as the one
  half, and so are two halves of the same size split across a plane. Pieces that differ in size
  are both kept. Bodies take Fusion's own names.
- **Recognises meshes.** A mesh (an STL, say) converted to a solid in Fusion has no features to
  find: it is brought in as a solid body straight away, and the result says so. A mesh Fusion
  hasn't converted to a solid can't be read.
- **Stops trying after a while.** A part that isn't rebuilt within about 20 minutes (longer for
  several bodies) comes in as a solid body.
- **Splits assemblies into parts** (option). Each distinct part of an assembly is written as
  its own design in a "<name> parts" folder beside it, rebuilt natively where it can be.
- **Checks every rebuilt body.** Each rebuild is compared face by face with the original:
  size to 0.01 mm, volume to 0.05 %. Only bodies that pass replace their imports; the rest
  stay imported, with the reason given. Each design is reported **Native**, **Partly
  native** or **Imported**. A threaded body may be off by up to 0.5 mm across its thread
  (the helix), never along it, and a rebuild comes out bigger, never smaller, by an edge
  break left sharp (under 0.254 mm; `--keep-breaks` keeps them).
- **Says when a part is incomplete.** Some surfaces can't be read yet (some procedural
  surfaces in Alibre parts). A body missing faces has holes and may be the wrong size, so
  it is never rebuilt, and the result starts with **INCOMPLETE**; in a design of several
  bodies the others are still rebuilt.
- **Says when a part's shape is in doubt.** A part that comes in through SolidCraft's own
  import is measured by cadmpeg as well. Where the two volumes differ by more than 0.5 %, the
  result starts with **CHECK THIS PART** and gives both: one of them misread a face, so compare
  the part with the original in Fusion. (SolidCraft 0.69.1 and earlier can leave the ball end
  off a handle; use 0.70.0 or later.) Parts of an assembly that SolidCraft opens as surfaces,
  not solids, are named in the result.
- **Understands threads.** Fusion's modelled threads are read as threads: a tapped hole is
  cut at its tap-drill size and named for the thread (`1/4-20 UNC tap drill`); a bolt's
  shank is made at the thread's major diameter. In a replayed design, a thread Fusion modelled
  is cut as a real thread and a cosmetic one stays cosmetic; *Make modelled threads cosmetic*
  (`--cosmetic-threads`) makes them all cosmetic. A thread SolidCraft can't cut is cosmetic too.
  The result says when a modelled thread came in smooth, so it can be modelled before printing.
- **Keeps text as text.** Fusion's engraved or raised sketch text comes across as editable
  SolidCraft text, with its words, font, height and angle, where the letters match the
  original's.
- **Keeps assembly part names.** An `.f3z`'s linked parts get their Fusion names back.
- **Makes standard fasteners** (second page of the window): metric ISO, inch ASME and BA
  (BS 93) screws, bolts, nuts and washers, as native SolidCraft parts.
- **Makes drawing sets** (`tools/drawings`, Python): fully dimensioned A4 sets of a
  converted design, with GA sheets, parts list and a sheet per made part, at full size or
  scaled (with BA threads re-called as UNC/UNF or metric). See
  [tools/drawings/README.md](tools/drawings/README.md).

## STEP files: SolidCraft's own open, this app, and Model Importer

SolidCraft opens a STEP file by itself (File > Open); this app and its plugin, Model
Importer, read STEP files too. They give different results:

- **SolidCraft's own open** brings each body in as an **Import**: the solid as the STEP
  describes it, one feature in the timeline. You can measure it, export it and print it, but
  it has no sketches or features to edit, and SolidCraft's kernel refuses many imported bodies
  for booleans, so you often cannot cut, join or change it either.
- **This app** reads the STEP with cadmpeg, recognises each body's stock and features (the
  same recognition as for a Fusion part, without Fusion's timeline: thread sizes come from the
  standard tables) and builds the body again from SolidCraft's own sketches, extrudes,
  revolves, holes, fillets and so on. Each rebuild is checked against the original (size,
  volume, faces); a body that does not pass stays an Import, with the reason in the log.
  Many files at a time, from the app's window or its command line.
- **Model Importer** does the same inside SolidCraft, one file at a time, for Fusion
  (`.f3d`, `.f3z`) and Alibre (`.ad_prt`) files: with the plugin installed, File > Open reads
  them through it. It checks each rebuilt body with a test build in SolidCraft before it
  opens the design, and gives itself about two minutes: bodies not rebuilt by then, or that
  do not check, stay imported, as in the app. It reads STEP files as well, but SolidCraft's
  File > Open always reads a `.step` or `.stp` with its own reader (the *Open STEP* dialog)
  and offers no other; the plugin's STEP reading is reached only by naming it, as a command
  script or an AI agent can (`file.import` with the format `model-importer.open`). To rebuild
  a STEP file yourself, convert it with this app.

In both, a body that is not rebuilt stays in the design as SolidCraft's own open would bring
it in, so nothing of the original is lost.

## How it relates to cadmpeg

[cadmpeg](https://github.com/cadmpeg/cadmpeg) (Apache-2.0) is an open-source reader and
converter of native CAD files. f3d2sc could not exist without it: cadmpeg is what reads
Fusion's own file format. f3d2sc builds on it and adds what is needed to land the result in
SolidCraft as an editable design.

**What f3d2sc takes from cadmpeg.** Six of its library crates, built into the app (no
separate cadmpeg program is run), pinned to one commit (0.7.4+, `0bc96bf`):

| Crate | Used for |
|---|---|
| `cadmpeg-registry` (only its `f3d`, `step`, `alibre` and `sat` codecs) | detecting and decoding Fusion `.f3d` files (and the designs inside an `.f3z`), STEP files and Alibre `.ad_prt` parts (their ACIS body), writing STEP, reading STEP back |
| `cadmpeg-core` | the decode context, limits and policies |
| `cadmpeg-ir` | cadmpeg's neutral model (CADIR): bodies, faces, the Fusion timeline's feature order and named dimensions |
| `cadmpeg-container` | reading the file's container (the detection prefix) |
| `cadmpeg-measure` | measuring each face: its kind (plane, cylinder, cone...), axis, radius, area |
| `cadmpeg-tessellate` | meshing the bodies for the *View part* 3D view |

**What f3d2sc adds.**

- SolidCraft output: cadmpeg doesn't write `.sc`. f3d2sc drives SolidCraft's command-line
  tool to import the STEP and to build the native features.
- Feature recognition: cadmpeg gives faces and their measurements; f3d2sc works out from
  them how the part would be made (stock, then holes, pockets, threads, chamfers and
  fillets in the order they depend on each other) and writes that as a SolidCraft build.
- Verification of each rebuild against cadmpeg's decode of the original.
- Thread recognition and naming, edge-break handling, `.f3z` part names, batch runs, the
  window, the log.
- The fastener maker and the drawing tools, which don't use cadmpeg at all.

**What neither does yet.** Only part of Fusion's history is replayed (sketches, extrudes,
revolves, fillets, chamfers, shells, offset faces, mirrors, circular and straight-line patterns, drilled holes, combines, moves, scales,
plane splits, deleted faces, sweeps, lofts between outlines, threads and text); a design with any other step is rebuilt from the finished shape. A newer cadmpeg that
reads more of Fusion's files can be taken by moving the pinned commit (see
[cadmpeg](#cadmpeg) below).

## Needs

- Windows 10 or 11 (x64), or Linux (x64; built from source, see [Build](#build)).
- SolidCraft with its command-line tool
  (`C:\Program Files\SolidCraft\solidcraft-cli.exe`; on Linux `solidcraft-cli` on the `PATH` or in
  `~/.local/bin`, where SolidCraft's AppImage puts it; or set the path in the app).
- To build: Rust (stable), the Tauri 2 prerequisites (WebView2, MSVC build tools), and
  Node.js for the installer (`npx` fetches the Tauri command-line tool). On Linux: Rust and
  [Tauri's Linux prerequisites](https://v2.tauri.app/start/prerequisites/#linux) (WebKitGTK 4.1).
  Cargo fetches cadmpeg from GitHub on the first build.
- For the drawing tools: Python 3.

Fusion and Autodesk are trademarks of Autodesk, Inc.; SolidCraft is named only for the file
format and tool this app works with. This project is not affiliated with or endorsed by
either.

## License

Apache License 2.0 (`LICENSE`); `NOTICE` lists the work this project includes and its licenses.
`src/fastener_data.json` keeps the LGPL-2.1 credit of the FreeCAD Fasteners tables it comes from.

## Credits

Designed and directed by f3d-soft. The code, documentation and drawing tools were written
with [Claude Code](https://claude.com/claude-code), Anthropic's AI coding assistant (Claude
Opus), working with its designer session by session; commits carry a `Co-Authored-By: Claude` line.
Fusion files are read by [cadmpeg](https://github.com/cadmpeg/cadmpeg); fastener dimensions
come from the [FreeCAD Fasteners workbench](https://github.com/shaise/FreeCAD_FastenersWB)
and BS 93 / BS 57.

## How a conversion runs

For each file:

1. **cadmpeg** (an open-source reader of native CAD files, linked into the app) reads
   the Fusion file and writes a STEP. An `.f3z`'s linked parts get their Fusion
   names back from the archive's `DesignDescription.json`.
2. **SolidCraft's command-line tool** (`C:\Program Files\SolidCraft\solidcraft-cli.exe`)
   opens the STEP and saves it as an `.sc`: the **import**, a solid you can look at,
   measure, export and print, but not cut or join (SolidCraft's kernel refuses most
   Fusion geometry for booleans).
3. With **Rebuild as native SolidCraft features** on, every body machined from a block or
   turned on a lathe is rebuilt from SolidCraft's own features (`src/recognise.rs`):
   - the stock: a block (square to the world or turned at any angle, as parts are in an
     assembly) as a rectangle sketched and extruded, or a turned part, its half-profile
     (diameters, shoulders, chamfers, tapers, rounded edges, domed ends, bores and drill
     points) drawn and revolved, or a ball;
   - fasteners and other flat-sided turned parts: a hex or square (a nut, a bolt head, a
     hex standoff, a square nut), with corner chamfers, domed heads and rounded corners, is
     revolved round and then cut to its flats; flats on a shaft are cut one by one; a
     screwdriver slot is cut across the head down to its floor; a hex or square socket is
     cut down to its floor (flat, or a drill point inside the socket's flats);
   - rounded edges between two flat faces (outside, and inside ones on turned parts, such
     as a slot's floor) are made sharp and then filleted at their radius; flat chamfers
     likewise, then chamfered, in the order they depend on each other (corners first, then
     a chamfer round the top that turns those corners);
   - with **Leave off small edge breaks** on (the default; `--keep-breaks` on the command
     line turns it off), deburring chamfers and rounds of 0.010 in (0.254 mm) or less, on
     outside edges and round the mouths of holes, are left off: the rebuild is sharp there,
     and the check leaves those faces out and allows for the material they took off;
   - modelled threads on bolts, studs and rods (Fusion's free-form helix faces round the
     axis): the shank is made at the thread's major diameter (a tapped bore in a turned
     part at its tap drill), one thread per threaded length, and the check allows for the
     grooves; a bolt or rod with no plain round face takes its axis from its end faces;
   - plates, levers and links: flat sections stacked along one direction (outline of
     straight, round, elliptic and spline walls, bosses, steps), each drawn and extruded,
     joined; a spline wall is drawn with Fusion's own control points and knots;
     drafted walls (up to 20°) as tapered extrudes; a round boss through several layers
     (a connecting rod's eye with rings either side) as one column; a round boss standing
     out of a plate's side joined after it;
   - surfaces stored as free-form (NURBS) that are really flat, round, conical, spherical
     or toroidal (common in Alibre parts and STEP imports) are read as those exact shapes;
   - rounded edges where a hole or a round wall meets a flat face, and the ball corners
     where such rounds meet, filleted after the sharp edge is built;
   - every hole, at any angle, with its counterbores and steps: holes alike (size,
     direction, start, depth) drawn as circles on one sketch and cut together;
     Fusion's modelled threads are read as threads: the hole is cut at the tap-drill
     size and named for the thread (`Hole 3 ⌀5.116 (1/4-20 UNC tap drill)`);
   - every straight-walled pocket, slot or boss as a sketch (lines and arcs) extruded
     into the stock.
   Every sketch is fully constrained: the block and the holes are drawn with their sizes and
   positions as dimensions, and every other sketch is given its constraints and dimensions
   by SolidCraft's Auto Constrain (only what holds exactly), so a size can be changed in the
   timeline. (A sketch of more than 250 pieces, such as a gear's teeth, is left unconstrained:
   Auto Constrain would take minutes over it.) A body SolidCraft can't build that way, or whose build doesn't match, is built
   again the plain way (a box, cylinder cuts, unconstrained sketches) before it is imported.
   Each body is built on its own in SolidCraft (each feature checked by its kernel as it
   is made), exported and compared with the original (`src/verify.rs`): every face of the
   one must be in the other, the size to 0.01 mm and the volume to 0.05 % (at least
   0.02 mm³, allowing for thread grooves the rebuild doesn't cut). Bodies that pass take the
   place of their imported ones (one Remove feature, then each rebuilt body, named
   `<name> (native)`: SolidCraft keeps a removed body's name); the others stay imported,
   with the assembly's components. The finished design must have as many bodies as the
   import. Result: **Native** (every body), **Partly native**, or **Imported**, with the
   reasons in the Notes column and the log.
4. Optional: a preview picture (`.png`), the Fusion timeline listing (`.timeline.txt`:
   every step in order with its named dimensions, from cadmpeg's decode of the design
   history), and the STEP.

A CSV log of every run goes next to the files (or in the output folder).

## Make fasteners

The window's second page makes standard screws, bolts, nuts and washers as native SolidCraft
parts: pick a family, tick its sizes and lengths (only the lengths the standard gives each
size are made; other lengths can be typed in), choose a folder, Make. Each part is one `.sc`
named for it (`M8 x 30 Hex head screw (ISO 4017).sc`), with an optional picture and STEP.

| System | Families |
|---|---|
| Metric | hex head screw ISO 4017, socket head cap screw ISO 4762, slotted cheese head screw ISO 1207, hex nut ISO 4032, plain washer ISO 7089 |
| Inch (UNC) | hex cap screw ASME B18.2.1, socket head cap screw ASME B18.3, hex nut and hex machine screw nut ASME B18.2.2 |
| BA | hex head bolt, socket head cap screw, full nut, small and large flat washers, BS 93 |

Each is built as the converter rebuilds a fastener (`src/fasteners.rs`): the half-profile
(head, its corner chamfer and washer face, the fillet under it, the shank with its end
chamfered to the thread's minor diameter) revolved, then cut to its hex; a socket is a hex
cut with a 118 degree drill point under it, a slot a cut across the head. Metric threads get
a cosmetic thread (SolidCraft's Thread feature, `M8`); SolidCraft has no UNC or BA thread
form, so those shanks are plain at the major diameter and the part is named for the size.

Dimensions: `src/fastener_data.json`, made by `tools/make_fastener_data.py` from the tables
of the FreeCAD Fasteners workbench (github.com/shaise/FreeCAD_FastenersWB, LGPL-2.1, data in
mm) and, for BA, BS 93:2008 as tabulated by EICAC (hex heads, full nuts, socket caps,
washers), with BS 57's diameters and pitches (pitch 0.9^n mm, diameter 6 p^1.2 mm, rounded
as the standard tabulates them). EICAC prints the 4BA socket key as 1/16"; 3/32" is used
(5BA and 3BA are 3/32" and 1/8"). Not made yet: countersunk, button and pan heads, thin and
lock nuts, inch washers, modelled threads.

Without the window: `f3dconvert --fastener <family id> <size> <length mm or -> <folder>`
(family ids are in the data file, e.g. `iso4017 M8 30`, `ba_nut 8BA -`).

What native mode doesn't do yet: cross-head recesses in a turned part, sockets whose drill
point runs into their corners, sweeps of part of a path or along rails, lofts along rails, to a point or closed into a ring, inside rounded edges of a block's
pockets other than their upright corners, holes whose drill point breaks into a cavity, a threaded length with two
diameters, free-form surfaces, pockets at an angle to the stock or with floors at several
depths, and named parameters for the dimensions. A part recognised from its shape, rather than
replayed, also has no threads cut as grooves and no patterns (each hole is its own feature). Rebuilt bodies of an assembly sit at the design's top level, not in their
components. The timeline replay covers sketches, extrudes, revolves, fillets, chamfers,
shells, offsets of flat and cylindrical faces, mirrors, circular and straight-line patterns, drilled holes, combines, moved or scaled
bodies, splits by a plane, deleted faces, sweeps along a sketched path, lofts between sketch outlines or flat faces, threads and
text only.

## Files

- `src/main.rs` - the window's commands; `--cli` for runs without the window
- `src/convert.rs` - one file start to finish
- `src/cad.rs` - cadmpeg, linked in: reading Fusion and STEP files, writing STEP and CADIR
  JSON, measuring faces (each on its own thread, with a time limit)
- `src/brep.rs` - a solid's faces, from cadmpeg's CADIR JSON and face measurements
- `src/recognise.rs` - native rebuild: stock, holes, threads, pockets -> a solidcraft-cli script
- `src/replay.rs` - Fusion's timeline, replayed step by step -> a solidcraft-cli script
- `src/regions.rs` - which areas of a sketch a step used, told from the finished part
- `src/text.rs` - Fusion's sketch text, placed on the original's letters
- `src/urn.rs` - linked designs a Fusion file names by URN alone, completed for cadmpeg
- `src/verify.rs` - the comparison of rebuild and original
- `src/tools.rs` - running solidcraft-cli (no console window, time limit)
- `src/fasteners.rs`, `src/fastener_data.json` - the fastener maker and its tables (`tools/make_fastener_data.py`)
- `ui/` - the window (plain HTML/CSS/JS); opened in a browser it shows sample data
- `tools/f3d2sc.py` - the first, script-only converter (import only), kept for reference:
  replaced by the app, it still runs cadmpeg's command-line program (`bin/cadmpeg.exe`, not
  in the repository), which the app no longer uses

## cadmpeg

cadmpeg (github.com/cadmpeg/cadmpeg, Apache-2.0) is linked in as six of its crates
(`cadmpeg-registry` with only its `f3d`, `step`, `alibre` and `sat` codecs, `-core`, `-ir`, `-container`,
`-measure`, `-tessellate`), pinned in `Cargo.toml` to one commit (0.7.4+, `0bc96bf`); Cargo fetches them
from GitHub on the first build. A newer cadmpeg reads more of Fusion's files; to take one,
move the `rev` of all six in `Cargo.toml` and `CADMPEG_REV` in `build.rs` together, rebuild,
and run the regression set. Until then nothing about cadmpeg changes.

Settings: `%APPDATA%\Fusion to SolidCraft\config.ini` (Linux: `~/.config/Fusion to SolidCraft/config.ini`).

New versions: the window's title shows the version, and at start the app asks GitHub's API
for the latest release of f3d-soft/fusion-to-solidcraft (the only time it goes online; nothing
about you or your files is sent). A newer release shows a **Download** button beside Help that
opens the release page. Help › About has the setting to turn the check off
(`check_updates=0` in the settings file).

## Build

    powershell -ExecutionPolicy Bypass -File installer\build.ps1

makes `installer\Fusion to SolidCraft_<version>_x64-setup.exe`, a per-machine installer that
puts the app in `C:\Program Files\Fusion to SolidCraft`. The version is in both `Cargo.toml`
and `tauri.conf.json`.

On Linux there is no installer; this makes the program, `target/release/f3dconvert`, which runs
from anywhere:

    cargo build --release --locked --features tauri/custom-protocol

Without the window (a debug build prints to its console):

    target\debug\f3dconvert.exe --cli [--no-native] [--overwrite] [-o DIR] FILE|FOLDER...

`F3DCONVERT_KEEP=1` keeps each file's work folder (the STEPs, the rebuild script
`native.json`, cadmpeg's face lists); `f3dconvert --plan <work folder>` re-runs the
recognition on one, and `F3DCONVERT_DEBUG=1` lists the hole groups it found.
