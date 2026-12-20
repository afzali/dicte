"""Prepared data: a folder with `manifest.jsonl` and one `[T, 96, 96]` grey array per sentence.

Each manifest line: {"id", "clip" (path under the folder), "text", "frames", and optionally
"mode" (voiced/silent), "speaker", "confidence" (of the weakest word, when the text came from
speech recognition)}.
"""

import hashlib
import json
import random
from pathlib import Path

import numpy as np
import torch
from torch.utils.data import Dataset, Sampler

from . import text

SIDE = 96
VIEW = 88  # what the model looks at; the spare 8 pixels are room to shift the picture around


class Writer:
    """Adds sentences to a prepared folder."""

    def __init__(self, folder):
        self.folder = Path(folder)
        (self.folder / "clips").mkdir(parents=True, exist_ok=True)
        self.manifest = open(self.folder / "manifest.jsonl", "a", encoding="utf-8")

    def add(self, name: str, frames: np.ndarray, sentence: str, **more) -> bool:
        sentence = text.normalise(sentence)
        # CTC needs at least a frame per letter; shorter than that the pair is wrong or useless.
        if not sentence or len(frames) < len(sentence) or frames.shape[1:] != (SIDE, SIDE):
            return False
        np.save(self.folder / "clips" / f"{name}.npy", frames.astype(np.uint8))
        line = {"id": name, "clip": f"clips/{name}.npy", "text": sentence, "frames": len(frames), **more}
        self.manifest.write(json.dumps(line, ensure_ascii=False) + "\n")
        self.manifest.flush()
        return True


def load(folders, min_confidence=0.0, max_frames=600, modes=None) -> list[dict]:
    items = []
    for folder in folders:
        folder = Path(folder)
        for line in open(folder / "manifest.jsonl", encoding="utf-8"):
            item = json.loads(line)
            item["clip"] = str(folder / item["clip"])
            if item["frames"] > max_frames or item.get("confidence", 1.0) < min_confidence:
                continue
            if modes and item.get("mode", "voiced") not in modes:
                continue
            items.append(item)
    return items


def split(items, fraction: float):
    """Holds a fixed part back for checking; which part depends only on the sentences' names."""
    def held(item):
        return int(hashlib.md5(item["id"].encode()).hexdigest(), 16) % 1000 < fraction * 1000
    return [i for i in items if not held(i)], [i for i in items if held(i)]


class Clips(Dataset):
    def __init__(self, items, train: bool):
        self.items, self.train = items, train

    def __len__(self):
        return len(self.items)

    def __getitem__(self, i):
        item = self.items[i]
        frames = np.load(item["clip"])
        spare = SIDE - VIEW
        if self.train:
            y, x = random.randint(0, spare), random.randint(0, spare)
            frames = frames[:, y : y + VIEW, x : x + VIEW]
            if random.random() < 0.5:
                frames = frames[:, :, ::-1]
            frames = torch.from_numpy(frames.copy()).float()
            # Lighting differs from day to day more than mouths do.
            frames = (frames - 128) * random.uniform(0.8, 1.25) + 128 + random.uniform(-20, 20)
            frames = frames.clamp(0, 255)
            # Hide a stretch now and then, so the model learns to lean on the words around it.
            if len(frames) > 20 and random.random() < 0.5:
                n = random.randint(1, min(10, len(frames) // 5))
                at = random.randint(0, len(frames) - n)
                frames[at : at + n] = frames.mean()
        else:
            frames = torch.from_numpy(frames[:, spare // 2 : spare // 2 + VIEW, spare // 2 : spare // 2 + VIEW].copy()).float()
        return frames, torch.tensor(text.encode(item["text"])), item


def collate(batch):
    frames, targets, items = zip(*batch)
    lengths = torch.tensor([len(f) for f in frames])
    padded = torch.zeros(len(frames), int(lengths.max()), VIEW, VIEW)
    for i, f in enumerate(frames):
        padded[i, : len(f)] = f
    return padded, lengths, torch.cat(targets), torch.tensor([len(t) for t in targets]), items


class ByLength(Sampler):
    """Batches of sentences of similar length, each holding about `frames` frames with padding."""

    def __init__(self, items, frames: int, shuffle: bool):
        self.shuffle = shuffle
        order = sorted(range(len(items)), key=lambda i: items[i]["frames"])
        self.batches, batch, longest = [], [], 0
        for i in order:
            longest = max(longest, items[i]["frames"])
            if batch and longest * (len(batch) + 1) > frames:
                self.batches.append(batch)
                batch, longest = [], items[i]["frames"]
            batch.append(i)
        if batch:
            self.batches.append(batch)

    def __len__(self):
        return len(self.batches)

    def __iter__(self):
        if self.shuffle:
            random.shuffle(self.batches)
        return iter(self.batches)
