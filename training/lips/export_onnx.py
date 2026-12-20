"""Writes a trained model as ONNX, the form a phone can run.

    python export_onnx.py runs/me/best.pt lips.onnx

In: `frames`, [1, T, 88, 88] grey values 0..255 at 25 frames a second.
Out: `log_probs`, [1, T, letters]; `lips.letters.txt` beside it lists the letters, one per line
(the first is the CTC blank; the space and the zero-width non-joiner are written as <space>, <zwnj>).
"""

import argparse
from pathlib import Path

import numpy as np
import torch

from dicte_lips import text
from dicte_lips.model import restore


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("model")
    p.add_argument("out")
    args = p.parse_args()

    model = restore(args.model).eval()
    frames = torch.rand(1, 50, 88, 88) * 255
    torch.onnx.export(
        model, (frames,), args.out, input_names=["frames"], output_names=["log_probs"],
        dynamic_axes={"frames": {1: "time"}, "log_probs": {1: "time"}}, opset_version=17, dynamo=False,
    )
    names = {" ": "<space>", text.ZWNJ: "<zwnj>"}
    Path(args.out).with_suffix(".letters.txt").write_text("\n".join(names.get(c, c) for c in text.VOCAB) + "\n", encoding="utf-8")
    print(f"wrote {args.out}, {Path(args.out).stat().st_size / 1e6:.1f} MB")

    try:
        import onnxruntime
    except ImportError:
        print("onnxruntime is not installed; the file was not tried")
        return
    session = onnxruntime.InferenceSession(args.out)
    for length in (50, 31):  # the length it was written with, and another
        frames = torch.rand(1, length, 88, 88) * 255
        with torch.no_grad():
            want = model(frames).numpy()
        got = session.run(None, {"frames": frames.numpy()})[0]
        print(f"{length} frames: differs from PyTorch by at most {np.abs(want - got).max():.5f}")


if __name__ == "__main__":
    main()
