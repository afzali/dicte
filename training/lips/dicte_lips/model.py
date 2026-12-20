"""The lip reader: pictures of a mouth in, letters out.

A 3-D convolution sees a few frames at once (movement), a ResNet-18 turns each frame into a
vector, a Transformer reads the vectors as a sentence, and CTC writes letters. The front end is
laid out, and its layers named, like the one in the public lip-reading models (Lipreading-TCN,
Auto-AVSR), so that their weights can be loaded into it as a start (see `load_matching`).
"""

import math

import torch
from torch import nn

from . import text


class Block(nn.Module):
    def __init__(self, inp, out, stride):
        super().__init__()
        self.conv1 = nn.Conv2d(inp, out, 3, stride, 1, bias=False)
        self.bn1 = nn.BatchNorm2d(out)
        self.conv2 = nn.Conv2d(out, out, 3, 1, 1, bias=False)
        self.bn2 = nn.BatchNorm2d(out)
        self.act = nn.SiLU()
        self.downsample = None
        if stride != 1 or inp != out:
            self.downsample = nn.Sequential(nn.Conv2d(inp, out, 1, stride, bias=False), nn.BatchNorm2d(out))

    def forward(self, x):
        y = self.bn2(self.conv2(self.act(self.bn1(self.conv1(x)))))
        return self.act(y + (x if self.downsample is None else self.downsample(x)))


class Trunk(nn.Module):
    def __init__(self, width):
        super().__init__()
        sizes = [width, width * 2, width * 4, width * 8]
        inp = width
        for n, out in enumerate(sizes, 1):
            setattr(self, f"layer{n}", nn.Sequential(Block(inp, out, 1 if n == 1 else 2), Block(out, out, 1)))
            inp = out

    def forward(self, x):
        x = self.layer4(self.layer3(self.layer2(self.layer1(x))))
        return x.mean((2, 3))


class Frontend(nn.Module):
    def __init__(self, width=64):
        super().__init__()
        self.frontend3D = nn.Sequential(
            nn.Conv3d(1, width, (5, 7, 7), (1, 2, 2), (2, 3, 3), bias=False),
            nn.BatchNorm3d(width),
            nn.SiLU(),
            nn.MaxPool3d((1, 3, 3), (1, 2, 2), (0, 1, 1)),
        )
        self.trunk = Trunk(width)
        self.out = width * 8

    def forward(self, x):  # [B, T, H, W], grey values 0..255
        b, t = x.shape[:2]
        x = (x / 255.0 - 0.421) / 0.165
        x = self.frontend3D(x.unsqueeze(1))  # [B, C, T, h, w]
        x = x.transpose(1, 2).flatten(0, 1)  # [B*T, C, h, w]
        return self.trunk(x).view(b, t, -1)


class Attention(nn.Module):
    def __init__(self, dim, heads):
        super().__init__()
        self.heads = heads
        self.q, self.k, self.v, self.o = (nn.Linear(dim, dim) for _ in range(4))

    def forward(self, x, hidden):  # hidden: [B, T], true where there is only padding
        b, t, d = x.shape
        shape = (b, t, self.heads, d // self.heads)
        q, k, v = (f(x).view(shape).transpose(1, 2) for f in (self.q, self.k, self.v))
        scores = q @ k.transpose(-1, -2) / math.sqrt(d // self.heads)
        scores = scores.masked_fill(hidden[:, None, None, :], float("-inf"))
        return self.o((scores.softmax(-1) @ v).transpose(1, 2).reshape(b, t, d))


class Layer(nn.Module):
    def __init__(self, dim, heads, dropout):
        super().__init__()
        self.norm1, self.norm2 = nn.LayerNorm(dim), nn.LayerNorm(dim)
        self.attention = Attention(dim, heads)
        self.up, self.down = nn.Linear(dim, dim * 4), nn.Linear(dim * 4, dim)
        self.drop = nn.Dropout(dropout)

    def forward(self, x, hidden):
        x = x + self.drop(self.attention(self.norm1(x), hidden))
        return x + self.drop(self.down(self.drop(nn.functional.silu(self.up(self.norm2(x))))))


# What fits where. "small" is meant for a phone; "base" is for finding out how good it can get.
SIZES = {
    "tiny": dict(width=16, dim=128, layers=3, heads=4),
    "small": dict(width=32, dim=256, layers=6, heads=4),
    "base": dict(width=64, dim=384, layers=12, heads=6),
}


class LipReader(nn.Module):
    def __init__(self, width=64, dim=256, layers=6, heads=4, dropout=0.1, letters=len(text.VOCAB)):
        super().__init__()
        self.config = dict(width=width, dim=dim, layers=layers, heads=heads, letters=letters)
        self.frontend = Frontend(width)
        self.enter = nn.Linear(self.frontend.out, dim)
        self.layers = nn.ModuleList(Layer(dim, heads, dropout) for _ in range(layers))
        self.norm = nn.LayerNorm(dim)
        self.head = nn.Linear(dim, letters)

    def forward(self, frames, lengths=None):
        """[B, T, 88, 88] grey values 0..255 -> [B, T, letters] log-probabilities."""
        x = self.enter(self.frontend(frames))
        b, t, d = x.shape
        steps = torch.arange(t, device=x.device)
        if lengths is None:
            hidden = torch.zeros(b, t, dtype=torch.bool, device=x.device)
        else:
            hidden = steps[None, :] >= lengths[:, None].to(x.device)
        # Where in the sentence each frame is, as sines of many wavelengths.
        rates = torch.exp(torch.arange(0, d, 2, device=x.device) * (-math.log(10000.0) / d))
        angles = steps[:, None] * rates[None, :]
        x = x + torch.stack((angles.sin(), angles.cos()), -1).flatten(1)[None]
        for layer in self.layers:
            x = layer(x, hidden)
        return self.head(self.norm(x)).log_softmax(-1)


# ---- starting from someone else's weights

def load_matching(model: nn.Module, state: dict) -> int:
    """Copies every tensor of `state` whose name ends like one of the model's and has its shape.

    Public lip-reading checkpoints wrap the same front end in different prefixes
    (`encoder.frontend.trunk.layer1.0.conv1.weight`, ...); matching on the tail of the name takes
    them without knowing the prefix. Returns how many tensors were taken.
    """
    own = model.state_dict()
    taken = {}
    for name, value in state.items():
        parts = name.split(".")
        for cut in range(len(parts)):
            tail = ".".join(parts[cut:])
            hits = [k for k in own if k == tail or k.endswith("." + tail)]
            if len(hits) == 1 and own[hits[0]].shape == value.shape and hits[0] not in taken:
                taken[hits[0]] = value
                break
            if len(hits) > 1:
                continue
    model.load_state_dict(taken, strict=False)
    return len(taken)


# ---- learning one person cheaply (LoRA)

class LoRA(nn.Module):
    """A frozen layer plus a small correction: two thin matrices, the only part that learns."""

    def __init__(self, base: nn.Linear, rank: int):
        super().__init__()
        self.base = base
        self.a = nn.Linear(base.in_features, rank, bias=False)
        self.b = nn.Linear(rank, base.out_features, bias=False)
        nn.init.zeros_(self.b.weight)  # starts as no correction at all

    def forward(self, x):
        return self.base(x) + self.b(self.a(x))

    def merged(self) -> nn.Linear:
        self.base.weight.data += self.b.weight.data @ self.a.weight.data
        return self.base


def add_lora(model: LipReader, rank: int):
    """Freezes the model and gives every layer of the sentence reader a small correction."""
    for p in model.parameters():
        p.requires_grad = False
    for parent in [model, *model.modules()]:
        for name, child in list(parent.named_children()):
            if isinstance(child, nn.Linear) and child is not model.head:
                setattr(parent, name, LoRA(child, rank))
    # The scale and shift of each normalisation are few numbers and say a lot about one face.
    for m in model.modules():
        if isinstance(m, (nn.BatchNorm2d, nn.BatchNorm3d, nn.LayerNorm)):
            for p in m.parameters():
                p.requires_grad = True


def merge_lora(model: LipReader):
    """Folds the corrections into the layers, leaving a plain model again."""
    for parent in [model, *model.modules()]:
        for name, child in list(parent.named_children()):
            if isinstance(child, LoRA):
                setattr(parent, name, child.merged())


def save(model: LipReader, path, **more):
    torch.save({"config": model.config, "vocab": text.VOCAB, "state": model.state_dict(), **more}, path)


def restore(path) -> LipReader:
    saved = torch.load(path, map_location="cpu", weights_only=True)
    if saved["vocab"] != text.VOCAB:
        raise ValueError("this model was taught a different set of letters")
    config = dict(saved["config"])
    model = LipReader(**config)
    model.load_state_dict(saved["state"])
    return model
