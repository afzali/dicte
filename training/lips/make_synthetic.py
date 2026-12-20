"""Makes pretend phone recordings, for trying the scripts end to end without a phone.

    python make_synthetic.py pretend.zip --sentences 300

Each letter is drawn as a "mouth" (an ellipse) of its own width, height and brightness, so there
is something to learn. It says nothing about how well real lips can be read.
"""

import argparse
import io
import random
import zipfile

import numpy as np
from PIL import Image, ImageDraw

from dicte_lips import phone, text

WORDS = "سلام خوبی من تو کتاب آب نان خانه میرزا بنویس پاک کن خط جدید امروز فردا هوا خوب است".split()


def mouth(letter: str, noise) -> bytes:
    i = text.INDEX.get(letter, 1)
    shot = Image.new("L", (96, 96), 110)
    w, h = 12 + (i * 7) % 30, 3 + (i * 5) % 22
    ImageDraw.Draw(shot).ellipse((48 - w, 48 - h, 48 + w, 48 + h), fill=30 + (i * 11) % 60)
    grey = np.asarray(shot, np.float32) + noise.normal(0, 4, (96, 96))
    # As the phone keeps it: lying on its side, the way the front camera's sensor sees it.
    out = io.BytesIO()
    Image.fromarray(grey.clip(0, 255).astype(np.uint8)).rotate(270).save(out, "JPEG", quality=85)
    return out.getvalue()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("out")
    p.add_argument("--sentences", type=int, default=300)
    args = p.parse_args()
    random.seed(0)
    noise = np.random.default_rng(0)
    with zipfile.ZipFile(args.out, "w", zipfile.ZIP_STORED) as archive:
        for n in range(args.sentences):
            sentence = " ".join(random.choice(WORDS) for _ in range(random.randint(1, 4)))
            frames, times, at = [], [], 0.0
            for letter in sentence:
                for _ in range(random.randint(2, 4)):
                    frames.append(mouth(letter, noise))
                    times.append(int(at))
                    at += random.uniform(28, 40)  # a phone camera does not tick evenly
            mode = "silent" if n % 10 == 0 else "voiced"
            meta = dict(version=1, text=sentence, mode=mode, width=96, height=96, frames_ms=times, words=[],
                        sensor_orientation=270, display_rotation=0, region="mouth", duration_ms=times[-1])
            archive.writestr(f"{1700000000000 + n}-{mode}.dlips", phone.write(meta, frames))
    print(f"wrote {args.out}")


if __name__ == "__main__":
    main()
