# Drawing scorecard

Scores one drawing sheet against its STEP file the way a shop checker would: gates G1 to G4, scores S1 to S11
(`.scratch-conformance/benchmarks/PLAN.md` section 1.3). The headline is the worst row. "not measured" is never a pass.

    python score.py part.step sheet.svg --human human/<id>.txt     one sheet
    python run_ours.py exe/<copy>.exe runs/<label>                 draw the 50 work parts
    python run_all.py --ours runs/<label> ; python summary.py      score them and the human sheets
    python -m pytest -q test_score.py                              the proof: sheets with one known fault each

- The truth is the STEP read by OCCT (`truth.py`). Nothing from our own kernel's report is read, only the SVG a person sees.
- The conventions that count without a printed dimension are listed at the top of `model.py`; both sides get the same rule.
- Held-out parts are refused by name and by file hash unless `--final` is given (`guard.py`).
- `human/<id>.txt` are transcriptions made by eye; `human/REVIEW.txt` gives the verdict on each value the STEP contradicts.
- A thread, a fit or a surface finish is not in these STEP files, so it is recorded and not checked.

The drawings and STEP files are from **DraftCAD-Bench** (Meng et al., AAAI 2027,
https://huggingface.co/datasets/AICAD/Draft2CAD-Bench), licensed CC BY 4.0. The transcriptions in `human/` are derived from it.
