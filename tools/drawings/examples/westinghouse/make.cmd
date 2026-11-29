@rem The Westinghouse twin's drawing set, as made on 2026-11-28.
@rem %1: the converted design (westinghouse like twin v2.sc)
python "%~dp0..\..\make_drawings.py" %1 --name "westinghouse like twin v2" --prefix WH ^
  --purchased "^\d+BA (x|Nut|Washer)\b" --descriptions "%~dp0descriptions.json" --part-notes "%~dp0part-notes.json" ^
  --hide "Cylinder Block" "Cylinder Head" "Cylinder Block Gasket" "Inlet Manifold" "Inlet Manifold Connector" "Inlet Manifold Gasket" "Exhaust Tube" "Exhaust Tube Gasket" "Crank Link Arm" "Valve Operating Arm" "Valve Operating Arm Link" "Piston Rod" ^
  --units in --taps BA
