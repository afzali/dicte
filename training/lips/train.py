"""Teaches the lip reader.

A model for everyone, from a large corpus (days on one good GPU):

    python train.py --data data/arman --size base --epochs 60 --out runs/base

The same, starting from a public lip-reading model's front end:

    python train.py --data data/arman --size base --start-frontend vsr_model.pth --out runs/base

One person's lips, starting from the model for everyone (minutes to an hour):

    python train.py --data data/me --start runs/base/best.pt --lora 32 --epochs 30 --rate 3e-4 --out runs/me
"""

import argparse
import math
import random
import time
from pathlib import Path

import torch
from torch import nn
from torch.utils.data import DataLoader

from dicte_lips import data, text
from dicte_lips.model import SIZES, LipReader, add_lora, load_matching, merge_lora, restore, save


def check(model, loader, device) -> text.Errors:
    errors = text.Errors()
    model.eval()
    with torch.no_grad():
        for frames, lengths, _, _, items in loader:
            out = model(frames.to(device), lengths.to(device)).cpu()
            for row, n, item in zip(out, lengths, items):
                errors.add(item["text"], text.greedy(row, int(n)))
    return errors


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--data", nargs="+", required=True, help="prepared folders to learn from")
    p.add_argument("--check", nargs="*", help="prepared folders to check on; otherwise a part of --data is held back")
    p.add_argument("--held", type=float, default=0.05, help="part of --data held back for checking when --check is not given")
    p.add_argument("--out", required=True)
    p.add_argument("--size", choices=SIZES, default="small")
    p.add_argument("--start", help="a model saved by this script to continue from")
    p.add_argument("--start-frontend", help="someone else's checkpoint to take matching front-end weights from")
    p.add_argument("--lora", type=int, default=0, help="learn only small corrections of this rank (for one person's data)")
    p.add_argument("--epochs", type=int, default=40)
    p.add_argument("--rate", type=float, default=1e-3, help="peak learning rate")
    p.add_argument("--warmup", type=int, default=1000, help="steps over which the rate climbs")
    p.add_argument("--frames", type=int, default=2400, help="frames per batch with padding; lower it if memory runs out")
    p.add_argument("--min-confidence", type=float, default=0.0, help="leave out sentences whose weakest word the recogniser trusted less than this")
    p.add_argument("--workers", type=int, default=4)
    p.add_argument("--seed", type=int, default=1)
    args = p.parse_args()

    torch.manual_seed(args.seed)
    random.seed(args.seed)
    device = "cuda" if torch.cuda.is_available() else "cpu"
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)

    items = data.load(args.data, args.min_confidence)
    if args.check:
        learn, held = items, data.load(args.check)
    else:
        learn, held = data.split(items, args.held)
    hours = sum(i["frames"] for i in learn) / 25 / 3600
    print(f"{len(learn)} sentences to learn from ({hours:.2f} hours), {len(held)} to check on; running on {device}")

    model = restore(args.start) if args.start else LipReader(**SIZES[args.size])
    if args.start_frontend:
        state = torch.load(args.start_frontend, map_location="cpu", weights_only=True)
        for key in ("state_dict", "model_state_dict", "model", "state"):
            if isinstance(state.get(key), dict):
                state = state[key]
        taken = load_matching(model.frontend, state)
        print(f"took {taken} of {len(model.frontend.state_dict())} front-end tensors from {args.start_frontend}")
    if args.lora:
        add_lora(model, args.lora)
    model.to(device)
    learning = [p for p in model.parameters() if p.requires_grad]
    print(f"{sum(p.numel() for p in model.parameters()) / 1e6:.1f}M numbers, {sum(p.numel() for p in learning) / 1e6:.2f}M of them learning")

    loader = DataLoader(data.Clips(learn, True), batch_sampler=data.ByLength(learn, args.frames, True), collate_fn=data.collate, num_workers=args.workers)
    checker = DataLoader(data.Clips(held, False), batch_sampler=data.ByLength(held, args.frames, False), collate_fn=data.collate, num_workers=args.workers)

    optimiser = torch.optim.AdamW(learning, lr=args.rate, weight_decay=0.01)
    total = max(args.epochs * len(loader), 1)
    warmup = min(args.warmup, total // 5)
    schedule = torch.optim.lr_scheduler.LambdaLR(
        optimiser, lambda s: (s + 1) / max(warmup, 1) if s < warmup else 0.5 * (1 + math.cos(math.pi * (s - warmup) / max(total - warmup, 1)))
    )
    ctc = nn.CTCLoss(blank=0, zero_infinity=True)
    scaler = torch.amp.GradScaler(enabled=device == "cuda")

    best = float("inf")
    if held and args.start:
        print(f"before: {check(model, checker, device)}")
    for epoch in range(1, args.epochs + 1):
        model.train()
        if args.lora:
            # The running averages inside the normalisations belong to the model for everyone.
            for m in model.modules():
                if isinstance(m, (nn.BatchNorm2d, nn.BatchNorm3d)):
                    m.eval()
        began, loss_sum = time.time(), 0.0
        for frames, lengths, targets, target_lengths, _ in loader:
            with torch.autocast(device, enabled=device == "cuda"):
                log_probs = model(frames.to(device), lengths.to(device))
            loss = ctc(log_probs.float().transpose(0, 1), targets, lengths, target_lengths)
            optimiser.zero_grad()
            scaler.scale(loss).backward()
            scaler.unscale_(optimiser)
            nn.utils.clip_grad_norm_(learning, 5.0)
            scaler.step(optimiser)
            scaler.update()
            schedule.step()
            loss_sum += loss.item()
        line = f"epoch {epoch}: loss {loss_sum / max(len(loader), 1):.3f}, {time.time() - began:.0f}s"
        score = loss_sum
        if held:
            errors = check(model, checker, device)
            line += f", {errors}"
            score = errors.cer
        print(line, flush=True)
        if score <= best:
            best = score
            keep = model
            if args.lora:
                # Saved as a plain model, with the corrections folded in.
                import copy
                keep = copy.deepcopy(model)
                merge_lora(keep)
            save(keep.cpu() if keep is not model else model, out / "best.pt", epoch=epoch, cer=score if held else None)
            model.to(device)
    print(f"best kept in {out / 'best.pt'}")


if __name__ == "__main__":
    main()
