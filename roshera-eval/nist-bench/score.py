"""Score one candidate STEP against one ground-truth STEP with CADGenBench's own scorer.

Usage: score.py <candidate.step> <ground_truth.step> <out_dir>

Run it with the Python of a CADGenBench checkout (github.com/huggingface/cadgenbench,
Apache-2.0) installed with build123d 0.10 on OCP 7.9, the stack its pyproject names.
Writes <out_dir>/result/result.json and prints a one-line JSON summary.

The interface axis needs hand-authored jig sub-volumes, which the NIST parts do
not have, so the CAD score here is shape 0.4 + topology 0.2, renormalised --
CADGenBench's own rule for a fixture without jigs.
"""
import json
import shutil
import sys
from pathlib import Path

from cadgenbench.eval.evaluate import evaluate_result


def main() -> int:
    cand, gt, out = (Path(a) for a in sys.argv[1:4])
    gt_dir = out / "gt"
    res_dir = out / "result"
    gt_dir.mkdir(parents=True, exist_ok=True)
    res_dir.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(gt, gt_dir / "ground_truth.step")
    shutil.copyfile(cand, res_dir / "output.step")
    evaluate_result(res_dir, gt_dir, candidate_step=res_dir / "output.step", force_align=True)
    data = json.loads((res_dir / "result.json").read_text())
    g = data.get("gt_metrics", {})
    t = data.get("topology_metrics", {})
    d = data.get("shape_diagnostics", {})
    v = data.get("validation", {})
    print(json.dumps({
        "status": data.get("status"),
        "cad_score": round(float(data.get("cad_score", 0.0)), 4),
        "shape": g.get("shape_similarity_score"),
        "surface_f1": g.get("shape_surface_distance_f1"),
        "volume_iou": g.get("shape_volume_iou"),
        "mean_distance_mm": d.get("surface_distance_mean_chamfer"),
        "topology": t.get("score"),
        "betti_candidate": {k: (t.get("candidate") or {}).get(k) for k in ("b0", "b1", "b2")},
        "betti_nist": {k: (t.get("gt") or {}).get(k) for k in ("b0", "b1", "b2")},
        "valid": v.get("is_valid"),
        "alignment_rmse": data.get("alignment", {}).get("rmse"),
    }))
    return 0


if __name__ == "__main__":
    sys.exit(main())
