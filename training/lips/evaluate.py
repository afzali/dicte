"""How well a model reads prepared sentences, voiced and silent apart.

    python evaluate.py runs/me/best.pt data/me-test --show 20
"""

import argparse

import torch
from torch.utils.data import DataLoader

from dicte_lips import data, text
from dicte_lips.model import restore


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("model")
    p.add_argument("data", nargs="+")
    p.add_argument("--show", type=int, default=0, help="print this many sentences next to what was read")
    args = p.parse_args()

    device = "cuda" if torch.cuda.is_available() else "cpu"
    model = restore(args.model).to(device).eval()
    items = data.load(args.data)
    loader = DataLoader(data.Clips(items, False), batch_sampler=data.ByLength(items, 2400, False), collate_fn=data.collate)
    by_mode, shown = {}, 0
    with torch.no_grad():
        for frames, lengths, _, _, batch in loader:
            out = model(frames.to(device), lengths.to(device)).cpu()
            for row, n, item in zip(out, lengths, batch):
                guess = text.greedy(row, int(n))
                by_mode.setdefault(item.get("mode", "voiced"), text.Errors()).add(item["text"], guess)
                if shown < args.show:
                    shown += 1
                    print(f"said: {item['text']}\nread: {guess}\n")
    for mode, errors in sorted(by_mode.items()):
        print(f"{mode}: {errors}")


if __name__ == "__main__":
    main()
