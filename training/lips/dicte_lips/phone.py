"""Reading what the Dicte keyboard kept (see `LipData.kt` in the Android app).

One file per sentence: the line `DLIPS1`, a 4-byte length and that much JSON, then every frame as
a 4-byte length and a grey JPEG. Lengths are big-endian; times are milliseconds from the first
frame.
"""

import io
import json
import struct

import numpy as np
from PIL import Image

MAGIC = b"DLIPS1\n"
SIDE = 96
FPS = 25


def read(data: bytes):
    """A kept sentence: its description and its frames, still as JPEG."""
    if not data.startswith(MAGIC):
        raise ValueError("not a Dicte lip file")
    at = len(MAGIC)
    (n,) = struct.unpack_from(">I", data, at)
    meta = json.loads(data[at + 4 : at + 4 + n])
    at += 4 + n
    frames = []
    while at + 4 <= len(data):
        (n,) = struct.unpack_from(">I", data, at)
        frames.append(data[at + 4 : at + 4 + n])
        at += 4 + n
    if len(frames) != len(meta["frames_ms"]):
        raise ValueError("the file is cut short")
    return meta, frames


def write(meta: dict, frames: list[bytes]) -> bytes:
    """The same file the phone writes (used for trying the scripts without a phone)."""
    header = json.dumps(meta, ensure_ascii=False).encode()
    out = [MAGIC, struct.pack(">I", len(header)), header]
    for frame in frames:
        out += [struct.pack(">I", len(frame)), frame]
    return b"".join(out)


def turn(meta: dict) -> int:
    """Degrees clockwise that bring the front camera's picture upright."""
    return (meta.get("sensor_orientation", 270) + meta.get("display_rotation", 0)) % 360


def pictures(meta: dict, frames: list[bytes], rotate: int | None = None) -> np.ndarray:
    """The frames upright, [T, 96, 96] grey, at an even 25 a second."""
    rotate = turn(meta) if rotate is None else rotate
    shots = []
    for jpeg in frames:
        shot = Image.open(io.BytesIO(jpeg)).convert("L")
        if rotate:
            shot = shot.rotate(-rotate)  # PIL turns anticlockwise
        if meta.get("region") == "face":
            # The phone could not find the mouth and kept the whole face: the mouth is in the
            # lower middle of it. Coarse (about 50 pixels across), so worth less than the rest.
            w, h = shot.size
            shot = shot.crop((int(w * 0.2), int(h * 0.55), int(w * 0.8), h))
        if shot.size != (SIDE, SIDE):
            shot = shot.resize((SIDE, SIDE), Image.BILINEAR)
        shots.append(np.asarray(shot))
    # The camera's frames come unevenly; take the nearest one for each 25th of a second.
    times = np.asarray(meta["frames_ms"], dtype=np.float64)
    wanted = np.arange(0, times[-1] + 1, 1000 / FPS)
    nearest = np.abs(times[None, :] - wanted[:, None]).argmin(1)
    return np.stack(shots)[nearest]
