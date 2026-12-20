"""Cuts mouth pictures out of video files with known text (a public corpus such as Arman-AV).

    python prepare_video.py list.tsv data/arman --workers 8 --sheet check.png

list.tsv has one sentence per line, tab-separated:

    video path <TAB> text [<TAB> start seconds <TAB> end seconds [<TAB> speaker]]

How a corpus lays out its files differs from one to the next; writing that list from the corpus'
own index is left to you. With `mediapipe` installed the mouth itself is found; without it, the
face is found with OpenCV and the mouth is taken to be in its lower part, which is rougher.
"""

import argparse
import hashlib
from multiprocessing import Pool
from pathlib import Path

import numpy as np

SIDE, FPS = 96, 25
_mesh = _cascade = None


def mouth_box(frame):
    """Where the mouth is in one colour frame: (centre x, centre y, side) or None."""
    global _mesh, _cascade
    import cv2

    h, w = frame.shape[:2]
    if _mesh is None and _cascade is None:
        try:
            import mediapipe as mp
            _mesh = mp.solutions.face_mesh.FaceMesh(static_image_mode=True, max_num_faces=1)
        except Exception:
            if not hasattr(cv2, "CascadeClassifier"):
                raise SystemExit("this OpenCV has no face finder of its own; install mediapipe, or opencv-python-headless below 5")
            _cascade = cv2.CascadeClassifier(cv2.data.haarcascades + "haarcascade_frontalface_default.xml")
    if _mesh is not None:
        found = _mesh.process(cv2.cvtColor(frame, cv2.COLOR_BGR2RGB)).multi_face_landmarks
        if not found:
            return None
        points = found[0].landmark
        left, right, top, bottom = points[61], points[291], points[13], points[14]
        width = abs(right.x - left.x) * w
        return (left.x + right.x) / 2 * w, (top.y + bottom.y) / 2 * h, width * 1.8
    faces = _cascade.detectMultiScale(cv2.cvtColor(frame, cv2.COLOR_BGR2GRAY), 1.2, 5)
    if len(faces) == 0:
        return None
    x, y, fw, fh = max(faces, key=lambda f: f[2] * f[3])
    return x + fw / 2, y + fh * 0.78, fw * 0.55


def cut(job):
    """One sentence: [T, 96, 96] grey at 25 frames a second, or None when no mouth was found."""
    import cv2

    path, start, end = job
    video = cv2.VideoCapture(path)
    rate = video.get(cv2.CAP_PROP_FPS) or FPS
    if start:
        video.set(cv2.CAP_PROP_POS_MSEC, start * 1000)
    frames = []
    while True:
        at = video.get(cv2.CAP_PROP_POS_MSEC) / 1000
        ok, frame = video.read()
        if not ok or (end and at > end) or len(frames) > 60 * rate:
            break
        frames.append(frame)
    video.release()
    if len(frames) < 5:
        return None
    # Even 25 a second, whatever the file's own rate.
    take = np.minimum(np.round(np.arange(0, len(frames) / rate, 1 / FPS) * rate).astype(int), len(frames) - 1)
    frames = [frames[i] for i in take]
    # Look for the mouth every fifth frame and follow it smoothly in between.
    marks = [(i, mouth_box(frames[i])) for i in range(0, len(frames), 5)]
    marks = [(i, b) for i, b in marks if b is not None]
    if len(marks) < max(1, len(frames) // 10):
        return None
    at = np.arange(len(frames))
    xs, ys = (np.interp(at, [i for i, _ in marks], [b[k] for _, b in marks]) for k in (0, 1))
    side = float(np.median([b[2] for _, b in marks]))
    out = np.zeros((len(frames), SIDE, SIDE), np.uint8)
    for i, frame in enumerate(frames):
        grey = cv2.cvtColor(frame, cv2.COLOR_BGR2GRAY)
        move = np.float32([[SIDE / side, 0, SIDE / 2 - xs[i] * SIDE / side], [0, SIDE / side, SIDE / 2 - ys[i] * SIDE / side]])
        out[i] = cv2.warpAffine(grey, move, (SIDE, SIDE), flags=cv2.INTER_AREA, borderMode=cv2.BORDER_REPLICATE)
    return out


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("list")
    p.add_argument("out")
    p.add_argument("--workers", type=int, default=4)
    p.add_argument("--sheet", help="write a picture with the middle frame of up to 64 sentences, to check by eye")
    args = p.parse_args()

    from dicte_lips.data import Writer

    rows = []
    for line in open(args.list, encoding="utf-8"):
        parts = line.rstrip("\n").split("\t")
        if len(parts) < 2 or not parts[0]:
            continue
        start, end = (float(parts[2]), float(parts[3])) if len(parts) >= 4 else (0.0, 0.0)
        rows.append((parts[0], parts[1], start, end, parts[4] if len(parts) >= 5 else ""))

    writer = Writer(args.out)
    kept, frames_kept, samples = 0, 0, []
    with Pool(args.workers) as pool:
        cuts = pool.imap(cut, [(r[0], r[2], r[3]) for r in rows], chunksize=4)
        for n, ((path, sentence, start, end, speaker), shots) in enumerate(zip(rows, cuts), 1):
            if shots is not None:
                name = f"{Path(path).stem}-{hashlib.md5(f'{path}{start}'.encode()).hexdigest()[:8]}"
                if writer.add(name, shots, sentence, mode="voiced", speaker=speaker):
                    kept += 1
                    frames_kept += len(shots)
                    if len(samples) < 64:
                        samples.append(shots[len(shots) // 2])
            if n % 200 == 0:
                print(f"{n}/{len(rows)}: {kept} kept, {frames_kept / FPS / 3600:.1f} hours", flush=True)
    print(f"{kept} of {len(rows)} sentences kept, {frames_kept / FPS / 3600:.2f} hours")
    if args.sheet and samples:
        from PIL import Image
        side = int(np.ceil(np.sqrt(len(samples))))
        sheet = np.zeros((side * SIDE, side * SIDE), np.uint8)
        for i, shot in enumerate(samples):
            sheet[i // side * SIDE :, i % side * SIDE :][:SIDE, :SIDE] = shot
        Image.fromarray(sheet).save(args.sheet)


if __name__ == "__main__":
    main()
