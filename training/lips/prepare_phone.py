"""Turns what the Dicte keyboard exported (dicte-lips.zip) into a folder ready for training.

    python prepare_phone.py dicte-lips.zip data/me --speaker me --sheet check.png

Look at the sheet before training: the mouths must be upright and fill the picture. If they lie
on their side, run again with --rotate 0, 90, 180 or 270.
"""

import argparse
import zipfile
from pathlib import Path

import numpy as np
from PIL import Image

from dicte_lips import phone
from dicte_lips.data import Writer


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("source", help="the exported zip, or a folder of .dlips files")
    p.add_argument("out", help="folder to add the prepared sentences to")
    p.add_argument("--speaker", default="me")
    p.add_argument("--rotate", type=int, choices=[0, 90, 180, 270], help="degrees clockwise; worked out from the file if left out")
    p.add_argument("--sheet", help="write a picture with the middle frame of up to 64 sentences, to check by eye")
    args = p.parse_args()

    if Path(args.source).is_dir():
        files = [(f.name, f.read_bytes) for f in sorted(Path(args.source).glob("*.dlips"))]
    else:
        archive = zipfile.ZipFile(args.source)
        files = [(n, lambda n=n: archive.read(n)) for n in sorted(archive.namelist()) if n.endswith(".dlips")]

    writer = Writer(args.out)
    kept, frames_kept, samples, by_mode = 0, 0, [], {}
    for name, load in files:
        try:
            meta, frames = phone.read(load())
            shots = phone.pictures(meta, frames, args.rotate)
        except Exception as e:
            print(f"skipped {name}: {e}")
            continue
        confidence = min((w["confidence"] for w in meta.get("words", [])), default=1.0)
        ok = writer.add(
            f"{args.speaker}-{Path(name).stem}", shots, meta["text"],
            mode=meta.get("mode", "voiced"), speaker=args.speaker, confidence=confidence, region=meta.get("region", "mouth"),
        )
        if ok:
            kept += 1
            frames_kept += len(shots)
            by_mode[meta.get("mode", "voiced")] = by_mode.get(meta.get("mode", "voiced"), 0) + 1
            if len(samples) < 64:
                samples.append(shots[len(shots) // 2])
    print(f"{kept} of {len(files)} sentences kept, {frames_kept / phone.FPS / 60:.1f} minutes: {by_mode}")
    if args.sheet and samples:
        side = int(np.ceil(np.sqrt(len(samples))))
        sheet = np.zeros((side * 96, side * 96), np.uint8)
        for i, shot in enumerate(samples):
            sheet[i // side * 96 :, i % side * 96 :][:96, :96] = shot
        Image.fromarray(sheet).save(args.sheet)
        print(f"look at {args.sheet}")


if __name__ == "__main__":
    main()
