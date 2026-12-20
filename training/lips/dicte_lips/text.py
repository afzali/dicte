"""The letters the model writes, and how a sentence is brought down to them."""

import re
import unicodedata

ZWNJ = "\u200c"
LETTERS = "ءآابپتثجچحخدذرزژسشصضطظعغفقکگلمنوهیئ"
DIGITS = "۰۱۲۳۴۵۶۷۸۹"
LATIN = "abcdefghijklmnopqrstuvwxyz"

# Index 0 is the blank that CTC needs.
VOCAB = ["<blank>", " ", ZWNJ] + list(LETTERS) + list(DIGITS) + list(LATIN)
INDEX = {c: i for i, c in enumerate(VOCAB)}

# Different spellings of one letter, as they arrive from Arabic keyboards and old text.
FOLD = str.maketrans({
    "ي": "ی", "ى": "ی", "ك": "ک", "ة": "ه", "ۀ": "ه", "أ": "ا", "إ": "ا", "ٱ": "ا", "ؤ": "و",
    **{a: p for a, p in zip("٠١٢٣٤٥٦٧٨٩", DIGITS)},
    **{a: p for a, p in zip("0123456789", DIGITS)},
})


def normalise(text: str) -> str:
    """Brings a sentence down to the letters in VOCAB; everything else becomes a space."""
    text = unicodedata.normalize("NFC", text).lower().translate(FOLD)
    # Vowel marks are not written by the model: lips do not tell them apart from the bare letter.
    text = re.sub("[\u064b-\u0652\u0670\u0640]", "", text)
    text = "".join(c if c in INDEX else " " for c in text)
    text = re.sub(f" *{ZWNJ}+ *", ZWNJ, text)
    return re.sub(" +", " ", text).strip(" " + ZWNJ)


def encode(text: str) -> list[int]:
    return [INDEX[c] for c in normalise(text)]


def decode(ids) -> str:
    return "".join(VOCAB[i] for i in ids)


def greedy(log_probs, length: int) -> str:
    """The plainest CTC reading: the likeliest letter per frame, repeats and blanks dropped."""
    out, last = [], 0
    for i in log_probs[:length].argmax(-1).tolist():
        if i != last and i != 0:
            out.append(i)
        last = i
    return decode(out)


def distance(a, b) -> int:
    """How many insertions, deletions and substitutions turn sequence a into b."""
    row = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        prev, row[0] = row[0], i
        for j, y in enumerate(b, 1):
            prev, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, prev + (x != y))
    return row[-1]


class Errors:
    """Running character and word error rates."""

    def __init__(self):
        self.chars = self.char_errors = self.words = self.word_errors = self.count = 0

    def add(self, truth: str, guess: str):
        truth, guess = normalise(truth), normalise(guess)
        self.count += 1
        self.chars += len(truth)
        self.char_errors += distance(truth, guess)
        self.words += len(truth.split())
        self.word_errors += distance(truth.split(), guess.split())

    @property
    def cer(self) -> float:
        return self.char_errors / max(self.chars, 1)

    @property
    def wer(self) -> float:
        return self.word_errors / max(self.words, 1)

    def __str__(self):
        return f"CER {self.cer:.1%}  WER {self.wer:.1%}  ({self.count} sentences)"
