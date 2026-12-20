# Teaching Dicte to read lips

The keyboard can keep small grey pictures of your mouth together with what you said
(Dicte app → *Lip data*; off unless you turn it on). These scripts turn such recordings, and
public video with known text, into a lip-reading model that a phone can run.

They run on a computer with Python 3.10+ and, for anything beyond a trial, an NVIDIA GPU.
Nothing here runs on the phone, and nothing is sent anywhere.

    pip install -r requirements.txt

## The steps

**1. Collect on the phone.** Turn on *Lip data* in the app and the camera chip in the keyboard,
then dictate as usual, facing the phone. Every recognised sentence is kept with the mouth
pictures taken while it was said; the examples given under *Teach lips* are kept as silent ones.
Then *Export…* and copy `dicte-lips.zip` to the computer.

    python prepare_phone.py dicte-lips.zip data/me --sheet check.png

Open `check.png`. Mouths must be upright and fill most of each square. If they lie on their
side, add `--rotate 90` (or 180, 270) and run again into a fresh folder.

**2. A model for everyone.** One person's half hour is far too little to learn lip reading from
nothing. The start has to be a large corpus of Persian video with text (Arman-AV is the largest
known, about 220 hours). Write a list of `video <TAB> text [<TAB> start <TAB> end [<TAB> speaker]]`
from the corpus' own index, then:

    python prepare_video.py list.tsv data/arman --workers 8 --sheet check.png
    python train.py --data data/arman --size base --epochs 60 --out runs/base

Prepared data takes about 0.8 GB per hour of video. `--start-frontend some.pth` takes the
front-end weights of a public lip-reading model (Lipreading-TCN, Auto-AVSR and others share
its layout at `--size base`) as a start, which matters a great deal with this little data.

**3. Your own lips.** Small corrections on top of the model for everyone:

    python train.py --data data/me --start runs/base/best.pt --lora 32 --epochs 30 --rate 3e-4 --out runs/me
    python evaluate.py runs/me/best.pt data/me-later --show 20

`--min-confidence 0.5` leaves out sentences the speech recogniser was unsure of: their text is
the recogniser's guess, and wrong text teaches wrong lips. Check on recordings made on another
day than the ones learnt from, or the numbers flatter.

**4. For the phone.**

    python export_onnx.py runs/me/best.pt lips.onnx

## Trying it without data

    python make_synthetic.py pretend.zip
    python prepare_phone.py pretend.zip data/pretend
    python train.py --data data/pretend --size tiny --epochs 12 --warmup 20 --out runs/pretend
    python export_onnx.py runs/pretend/best.pt lips.onnx

The pretend mouths are ellipses; this shows that the scripts work, not how well lips can be read.

## What has and has not been tried

Tried, on pretend data, on a CPU: reading the phone's file format, preparing, training,
training with `--lora`, evaluating, exporting to ONNX and running the export (it agrees with
PyTorch to five decimal places, at lengths other than the one it was written with).

Not tried: real recordings from a phone (in particular which way up the pictures are),
`prepare_video.py` on real faces, training on a GPU, any real corpus, and loading any public
model's weights with `--start-frontend` (it reports how many tensors it took; if that is zero,
the names did not match). The app does not run `lips.onnx` yet.

Before using a corpus or someone else's weights in something you give to others, read their
licences: many lip-reading corpora and the models taught on them are for research only.
