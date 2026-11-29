@rem The Westinghouse twin at 1.6:1 (1 in pistons), BA threads called out as metric coarse (M5, M4, M3, M2).
@rem %1: the converted design (westinghouse like twin v2.sc)
python "%~dp0..\..\make_drawings.py" %1 --name "westinghouse like twin 1.6 to 1 metric" --title "Westinghouse 1.6:1 metric" --prefix WH --scale 1.6 --retap METRIC ^
  --purchased "^\d+BA (x|Nut|Washer)\b" --descriptions "%~dp0descriptions-1.6-metric.json" --part-notes "%~dp0part-notes.json" ^
  --hide "Cylinder Block" "Cylinder Head" "Cylinder Block Gasket" "Inlet Manifold" "Inlet Manifold Connector" "Inlet Manifold Gasket" "Exhaust Tube" "Exhaust Tube Gasket" "Crank Link Arm" "Valve Operating Arm" "Valve Operating Arm Link" "Piston Rod" ^
  --units in --taps BA
